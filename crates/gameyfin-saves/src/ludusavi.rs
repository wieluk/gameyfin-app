//! The Ludusavi driver: a subprocess speaking `--api` JSON, which is versioned where the library
//! crate is not. Every call passes `--force`, or it waits on a confirmation prompt.

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use crate::api::{ApiOutput, BackupsGame, FoundGame, ScanGame};
use crate::error::{SaveError, SaveResult};
use crate::runner::{CommandRunner, ProcessRunner};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupFormat {
    /// One zip per backup, the sensible unit to upload to a server.
    Zip,
    Simple,
}

impl BackupFormat {
    fn as_str(self) -> &'static str {
        match self {
            BackupFormat::Zip => "zip",
            BackupFormat::Simple => "simple",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameQuery {
    /// Exact and deterministic. Preferred whenever the Steam AppID is known.
    SteamId(u32),
    GogId(u64),
    Title {
        title: String,
        normalized: bool,
        fuzzy: bool,
    },
}

pub struct Ludusavi {
    binary: PathBuf,
    config_dir: PathBuf,
    runner: Box<dyn CommandRunner>,
    auto_update_manifest: bool,
}

impl Ludusavi {
    pub fn new(binary: impl Into<PathBuf>, config_dir: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            config_dir: config_dir.into(),
            runner: Box::new(ProcessRunner::default()),
            auto_update_manifest: true,
        }
    }

    pub fn with_runner(
        binary: impl Into<PathBuf>,
        config_dir: impl Into<PathBuf>,
        runner: Box<dyn CommandRunner>,
    ) -> Self {
        Self {
            binary: binary.into(),
            config_dir: config_dir.into(),
            runner,
            auto_update_manifest: true,
        }
    }

    /// Whether Ludusavi may refresh the database itself: a daily check in the middle of a
    /// backup, whose failure is made non-fatal rather than breaking that backup.
    pub fn auto_update_manifest(mut self, auto: bool) -> Self {
        self.auto_update_manifest = auto;
        self
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Just the config directory, for `manifest update`, which is the explicit request and
    /// must not be talked out of it by the automatic-update policy.
    fn config_args(&self) -> Vec<String> {
        vec![
            "--config".into(),
            self.config_dir.to_string_lossy().into_owned(),
        ]
    }

    /// Global flags that precede every subcommand that scans.
    fn base_args(&self) -> Vec<String> {
        let mut args = self.config_args();
        args.push(if self.auto_update_manifest {
            // A database check that fails must not take the backup down with it.
            "--try-manifest-update".into()
        } else {
            "--no-manifest-update".into()
        });
        args
    }

    async fn run_api<T: DeserializeOwned>(
        &self,
        command: &str,
        args: Vec<String>,
    ) -> SaveResult<T> {
        let output = self
            .runner
            .run(&self.binary.to_string_lossy(), &args)
            .await?;

        // A non-zero exit still carries a full JSON payload (e.g. an unrecognised game),
        // so prefer the payload whenever it parses; the exit code only shapes the error.
        let stdout = output.stdout.trim();
        // The only record of what Ludusavi did: without it a scan that found nothing looks like one
        // that never ran.
        tracing::debug!(
            command,
            status = output.status,
            response = stdout,
            "ludusavi replied"
        );
        if !output.stderr.trim().is_empty() {
            tracing::debug!(
                command,
                stderr = output.stderr.trim(),
                "ludusavi wrote to stderr"
            );
        }

        let parse_error = if stdout.is_empty() {
            None
        } else {
            match serde_json::from_str::<T>(stdout) {
                Ok(parsed) => return Ok(parsed),
                Err(source) => Some(source),
            }
        };

        if !output.success() {
            return Err(SaveError::CommandFailed {
                command: command.to_string(),
                status: output.status,
                stderr: output.stderr.trim().to_string(),
            });
        }

        Err(match parse_error {
            Some(source) => SaveError::Parse {
                command: command.to_string(),
                source,
            },
            None => SaveError::EmptyOutput {
                command: command.to_string(),
            },
        })
    }

    pub async fn find(&self, query: &GameQuery) -> SaveResult<ApiOutput<FoundGame>> {
        let mut args = self.base_args();
        args.push("find".into());
        args.push("--api".into());
        // Without it a title known only from a staged backup matches, and cannot be backed up.
        args.push("--backup".into());

        match query {
            GameQuery::SteamId(id) => {
                args.push("--steam-id".into());
                args.push(id.to_string());
            }
            GameQuery::GogId(id) => {
                args.push("--gog-id".into());
                args.push(id.to_string());
            }
            GameQuery::Title {
                title,
                normalized,
                fuzzy,
            } => {
                if *normalized {
                    args.push("--normalized".into());
                }
                if *fuzzy {
                    args.push("--fuzzy".into());
                    // The caller needs the alternatives to ask the user about.
                    args.push("--multiple".into());
                }
                push_title(&mut args, title);
            }
        }

        self.run_api("find", args).await
    }

    /// The title the database files a game under now, when `title` has become an alias of it.
    pub async fn primary_title(&self, title: &str) -> SaveResult<Option<String>> {
        let found = self
            .find(&GameQuery::Title {
                title: title.to_string(),
                normalized: false,
                fuzzy: false,
            })
            .await?;
        Ok(found.games.into_keys().next())
    }

    /// Back a single game up into `staging`; retention is one full backup, no
    /// differentials, because the server owns version history.
    pub async fn backup(
        &self,
        title: &str,
        staging: &Path,
        format: BackupFormat,
    ) -> SaveResult<ApiOutput<ScanGame>> {
        let mut args = self.base_args();
        args.extend([
            "backup".into(),
            "--api".into(),
            "--force".into(),
            "--no-cloud-sync".into(),
            "--format".into(),
            format.as_str().into(),
            "--full-limit".into(),
            "1".into(),
            "--differential-limit".into(),
            "0".into(),
            "--path".into(),
            staging.to_string_lossy().into_owned(),
        ]);
        if format == BackupFormat::Zip {
            // zstd gives the best ratio-to-time for small, highly compressible save data.
            args.extend(["--compression".into(), "zstd".into()]);
        }
        push_title(&mut args, title);

        let out: ApiOutput<ScanGame> =
            unknown_game_panic(title, self.run_api("backup", args).await)?;
        reject_unknown_game("backup", title, &out)?;
        Ok(out)
    }

    /// What a backup would capture, without writing. Reports live paths, which the manifest's
    /// patterns cannot.
    pub async fn preview(&self, title: &str, staging: &Path) -> SaveResult<ApiOutput<ScanGame>> {
        let mut args = self.base_args();
        args.extend([
            "backup".into(),
            "--api".into(),
            "--preview".into(),
            "--force".into(),
            "--no-cloud-sync".into(),
            "--path".into(),
            staging.to_string_lossy().into_owned(),
        ]);
        push_title(&mut args, title);
        let out: ApiOutput<ScanGame> =
            unknown_game_panic(title, self.run_api("preview", args).await)?;
        reject_unknown_game("preview", title, &out)?;
        Ok(out)
    }

    /// What a backup would capture for every known game on this machine, including ones Gameyfin
    /// never installed.
    pub async fn preview_all(&self, staging: &Path) -> SaveResult<ApiOutput<ScanGame>> {
        let mut args = self.base_args();
        args.extend([
            "backup".into(),
            "--api".into(),
            "--preview".into(),
            "--force".into(),
            "--no-cloud-sync".into(),
            "--path".into(),
            staging.to_string_lossy().into_owned(),
        ]);
        self.run_api("preview-all", args).await
    }

    pub async fn restore(&self, title: &str, source: &Path) -> SaveResult<ApiOutput<ScanGame>> {
        self.run_restore(title, source, false).await
    }

    /// What a restore would change on this PC, without writing. A file the same as the backup's
    /// is reported unchanged, which is how two machines' saves are compared.
    pub async fn restore_preview(
        &self,
        title: &str,
        source: &Path,
    ) -> SaveResult<ApiOutput<ScanGame>> {
        self.run_restore(title, source, true).await
    }

    async fn run_restore(
        &self,
        title: &str,
        source: &Path,
        preview: bool,
    ) -> SaveResult<ApiOutput<ScanGame>> {
        let mut args = self.base_args();
        args.extend(["restore".into(), "--api".into()]);
        if preview {
            args.push("--preview".into());
        }
        args.extend([
            "--force".into(),
            "--no-cloud-sync".into(),
            "--path".into(),
            source.to_string_lossy().into_owned(),
        ]);
        push_title(&mut args, title);

        let out: ApiOutput<ScanGame> = self.run_api("restore", args).await?;
        reject_unknown_game("restore", title, &out)?;
        Ok(out)
    }

    /// Refreshes the database of save locations. `force` is what a button press means:
    /// Ludusavi otherwise skips any check made in the last day.
    pub async fn update_manifest(&self, force: bool) -> SaveResult<()> {
        let mut args = self.config_args();
        args.extend(["manifest".into(), "update".into()]);
        if force {
            args.push("--force".into());
        }

        // No `--api` on this one: it prints nothing on success and a message on failure.
        let output = self
            .runner
            .run(&self.binary.to_string_lossy(), &args)
            .await?;
        tracing::debug!(
            status = output.status,
            stdout = output.stdout.trim(),
            stderr = output.stderr.trim(),
            "ludusavi manifest update"
        );

        if !output.success() {
            return Err(SaveError::CommandFailed {
                command: "manifest update".into(),
                status: output.status,
                stderr: output.stderr.trim().to_string(),
            });
        }
        Ok(())
    }

    pub async fn backups(&self, path: &Path) -> SaveResult<ApiOutput<BackupsGame>> {
        let mut args = self.base_args();
        args.extend([
            "backups".into(),
            "--api".into(),
            "--path".into(),
            path.to_string_lossy().into_owned(),
        ]);

        self.run_api("backups", args).await
    }
}

/// Adds the title last, behind `--`, or one such as "-KLAUS-" is read as options.
fn push_title(args: &mut Vec<String>, title: &str) {
    args.extend(["--".into(), title.to_string()]);
}

/// Ludusavi accepts a title it holds a backup of but has no entry for, then panics looking it up.
/// That happens with a save from another PC's hand-set folders, and means the game is unknown here.
fn unknown_game_panic<T>(title: &str, result: SaveResult<T>) -> SaveResult<T> {
    match result {
        Err(SaveError::CommandFailed {
            status: 101,
            ref stderr,
            ..
        }) if stderr.contains("no entry found for key") => {
            tracing::warn!(
                title,
                stderr,
                "ludusavi has no entry for this game and panicked"
            );
            Err(SaveError::NoMatch {
                title: title.to_string(),
            })
        }
        other => other,
    }
}

/// Map Ludusavi's `errors.unknownGames` to [`SaveError::NoMatch`] so the caller knows the
/// game needs identifying rather than seeing an opaque command failure.
fn reject_unknown_game(command: &str, title: &str, out: &ApiOutput<ScanGame>) -> SaveResult<()> {
    if out.unknown_games().iter().any(|g| g == title) {
        return Err(SaveError::NoMatch {
            title: title.to_string(),
        });
    }
    let _ = command;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::FakeRunner;
    use std::sync::Arc;

    fn ludusavi(runner: Arc<FakeRunner>) -> Ludusavi {
        struct Shared(Arc<FakeRunner>);
        #[async_trait::async_trait]
        impl CommandRunner for Shared {
            async fn run(
                &self,
                program: &str,
                args: &[String],
            ) -> SaveResult<crate::runner::CommandOutput> {
                self.0.run(program, args).await
            }
        }
        Ludusavi::with_runner("/opt/ludusavi", "/cfg", Box::new(Shared(runner)))
    }

    #[tokio::test]
    async fn find_by_steam_id_is_exact() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"games":{"Celeste":{}}}"#,
        )]));
        let lud = ludusavi(runner.clone());
        let out = lud.find(&GameQuery::SteamId(504230)).await.unwrap();

        assert!(out.games.contains_key("Celeste"));
        let args = runner.call(0);
        assert_eq!(
            args,
            vec![
                "--config",
                "/cfg",
                // Left to refresh the database on its own, but never fatally: a failed
                // check must not take a backup down with it.
                "--try-manifest-update",
                "find",
                "--api",
                "--backup",
                "--steam-id",
                "504230"
            ]
        );
    }

    #[tokio::test]
    async fn turning_off_automatic_updates_says_so_on_every_run() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"games":{"Celeste":{}}}"#,
        )]));
        let lud = ludusavi(runner.clone()).auto_update_manifest(false);
        lud.find(&GameQuery::SteamId(504230)).await.unwrap();

        assert!(runner.call(0).contains(&"--no-manifest-update".to_string()));
    }

    #[tokio::test]
    async fn an_explicit_update_is_never_talked_out_of_it() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok("")]));
        let lud = ludusavi(runner.clone()).auto_update_manifest(false);
        lud.update_manifest(true).await.unwrap();

        let args = runner.call(0);
        assert!(!args.contains(&"--no-manifest-update".to_string()));
        assert!(args.contains(&"--force".to_string()));
    }

    #[tokio::test]
    async fn fuzzy_find_requests_multiple_candidates() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"games":{"Celeste":{"score":0.91}}}"#,
        )]));
        let lud = ludusavi(runner.clone());
        lud.find(&GameQuery::Title {
            title: "celeste".into(),
            normalized: false,
            fuzzy: true,
        })
        .await
        .unwrap();

        let args = runner.call(0);
        assert!(args.contains(&"--fuzzy".to_string()));
        assert!(args.contains(&"--multiple".to_string()));
        assert_eq!(args.last().unwrap(), "celeste");
    }

    #[tokio::test]
    async fn backup_is_non_interactive_and_scoped() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"games":{"Celeste":{"decision":"Processed","files":{"a":{"bytes":5}}}}}"#,
        )]));
        let lud = ludusavi(runner.clone());
        let out = lud
            .backup("Celeste", Path::new("/tmp/stage"), BackupFormat::Zip)
            .await
            .unwrap();

        assert!(out.games["Celeste"].produced_data());
        let args = runner.call(0);
        assert!(args.contains(&"--force".to_string()));
        assert!(args.contains(&"--no-cloud-sync".to_string()));
        assert!(args.windows(2).any(|w| w == ["--format", "zip"]));
        assert!(args.windows(2).any(|w| w == ["--compression", "zstd"]));
        assert!(args.windows(2).any(|w| w == ["--path", "/tmp/stage"]));
        assert!(args.windows(2).any(|w| w == ["--full-limit", "1"]));
        assert!(args.windows(2).any(|w| w == ["--differential-limit", "0"]));
        assert_eq!(args.last().unwrap(), "Celeste");
    }

    #[tokio::test]
    async fn simple_format_omits_compression() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(r#"{"games":{}}"#)]));
        let lud = ludusavi(runner.clone());
        lud.backup("G", Path::new("/s"), BackupFormat::Simple)
            .await
            .unwrap();

        let args = runner.call(0);
        assert!(args.windows(2).any(|w| w == ["--format", "simple"]));
        assert!(!args.contains(&"--compression".to_string()));
    }

    #[tokio::test]
    async fn restore_targets_the_downloaded_directory() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"games":{"Celeste":{"decision":"Processed","files":{}}}}"#,
        )]));
        let lud = ludusavi(runner.clone());
        lud.restore("Celeste", Path::new("/tmp/dl")).await.unwrap();

        let args = runner.call(0);
        assert!(args.contains(&"restore".to_string()));
        assert!(args.contains(&"--force".to_string()));
        assert!(args.windows(2).any(|w| w == ["--path", "/tmp/dl"]));
        assert!(!args.contains(&"--preview".to_string()));
    }

    #[tokio::test]
    async fn a_restore_preview_writes_nothing() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"games":{"Celeste":{"decision":"Processed","files":{}}}}"#,
        )]));
        let lud = ludusavi(runner.clone());
        lud.restore_preview("Celeste", Path::new("/tmp/dl"))
            .await
            .unwrap();
        assert!(runner.call(0).contains(&"--preview".to_string()));
    }

    #[tokio::test]
    async fn unknown_game_is_an_error_despite_a_zero_exit() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"errors":{"unknownGames":["Nope"]},"overall":{"totalGames":0},"games":{}}"#,
        )]));
        let lud = ludusavi(runner);
        let err = lud
            .backup("Nope", Path::new("/s"), BackupFormat::Zip)
            .await
            .unwrap_err();
        assert!(matches!(err, SaveError::NoMatch { ref title } if title == "Nope"));
    }

    #[tokio::test]
    async fn the_missing_entry_panic_is_an_unknown_game() {
        let panic = "thread 'main' (16568) panicked at src\\cli.rs:287:39:\nno entry found for key\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace";
        let runner = Arc::new(FakeRunner::new(vec![
            FakeRunner::failure(101, panic),
            FakeRunner::failure(101, panic),
        ]));
        let lud = ludusavi(runner);
        let err = lud
            .backup("Towers of Babble", Path::new("/s"), BackupFormat::Zip)
            .await
            .unwrap_err();
        assert!(matches!(err, SaveError::NoMatch { ref title } if title == "Towers of Babble"));
        let err = lud
            .preview("Towers of Babble", Path::new("/s"))
            .await
            .unwrap_err();
        assert!(matches!(err, SaveError::NoMatch { .. }));
    }

    #[tokio::test]
    async fn another_panic_stays_a_failure() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::failure(
            101,
            "thread 'main' panicked at src/path.rs:1:1:\nsomething else",
        )]));
        let lud = ludusavi(runner);
        let err = lud
            .backup("Celeste", Path::new("/s"), BackupFormat::Zip)
            .await
            .unwrap_err();
        assert!(matches!(err, SaveError::CommandFailed { status: 101, .. }));
    }

    #[tokio::test]
    async fn unknown_other_game_does_not_fail_this_backup() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"errors":{"unknownGames":["Other"]},"games":{"Celeste":{"decision":"Processed","files":{"a":{"bytes":1}}}}}"#,
        )]));
        let lud = ludusavi(runner);
        let out = lud
            .backup("Celeste", Path::new("/s"), BackupFormat::Zip)
            .await
            .unwrap();
        assert!(out.games["Celeste"].produced_data());
    }

    #[tokio::test]
    async fn non_zero_exit_is_reported_with_stderr() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::failure(1, "boom")]));
        let lud = ludusavi(runner);
        let err = lud
            .backup("G", Path::new("/s"), BackupFormat::Zip)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            SaveError::CommandFailed { status: 1, ref stderr, .. } if stderr == "boom"
        ));
    }

    #[tokio::test]
    async fn empty_stdout_is_distinguished_from_bad_json() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok("   ")]));
        let lud = ludusavi(runner);
        let err = lud.find(&GameQuery::SteamId(1)).await.unwrap_err();
        assert!(matches!(err, SaveError::EmptyOutput { .. }));
    }

    #[tokio::test]
    async fn malformed_json_is_a_parse_error() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok("not json")]));
        let lud = ludusavi(runner);
        let err = lud.find(&GameQuery::SteamId(1)).await.unwrap_err();
        assert!(matches!(err, SaveError::Parse { .. }));
    }
}
