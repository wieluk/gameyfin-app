//! Drives Ludusavi through `--api` JSON. Always with `--force`, or it waits for a prompt.

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use crate::api::{ApiOutput, BackupsGame, FoundGame, ScanGame};
use crate::error::{SaveError, SaveResult};
use crate::runner::{CommandOutput, CommandRunner, ProcessRunner};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameQuery {
    /// Exact and deterministic. Preferred whenever the Steam AppID is known.
    SteamId(u32),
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
        Self::with_runner(binary, config_dir, Box::new(ProcessRunner::default()))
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

    /// Whether Ludusavi may refresh the database itself, where a failure does not break a backup.
    pub fn auto_update_manifest(mut self, auto: bool) -> Self {
        self.auto_update_manifest = auto;
        self
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Just the config folder, for `manifest update`, which the automatic policy must not stop.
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

    /// Runs Ludusavi and logs its reply, so an empty scan does not look like none.
    async fn run(&self, command: &str, args: &[String]) -> SaveResult<CommandOutput> {
        let program = self.binary.to_string_lossy();
        let mut output = self.runner.run(&program, args).await?;
        output.stdout = output.stdout.trim().to_string();
        output.stderr = output.stderr.trim().to_string();
        tracing::debug!(
            command,
            status = output.status,
            response = output.stdout,
            stderr = output.stderr,
            "ludusavi replied"
        );
        Ok(output)
    }

    async fn run_api<T: DeserializeOwned>(
        &self,
        command: &str,
        args: Vec<String>,
    ) -> SaveResult<T> {
        let output = self.run(command, &args).await?;

        // A non-zero exit still carries JSON, so prefer that when it parses.
        match serde_json::from_str(&output.stdout) {
            Ok(parsed) => Ok(parsed),
            Err(_) if !output.success() => Err(failed(command, output)),
            Err(_) if output.stdout.is_empty() => Err(SaveError::EmptyOutput {
                command: command.to_string(),
            }),
            Err(source) => Err(SaveError::Parse {
                command: command.to_string(),
                source,
            }),
        }
    }

    /// A `backup` or `restore` run against the backups in `path`, without any prompt.
    fn scan_args(&self, command: &str, preview: bool, path: &Path) -> Vec<String> {
        let mut args = self.base_args();
        args.extend([command.into(), "--api".into()]);
        if preview {
            args.push("--preview".into());
        }
        args.extend([
            "--force".into(),
            "--no-cloud-sync".into(),
            "--path".into(),
            path.to_string_lossy().into_owned(),
        ]);
        args
    }

    /// Scans one game, refusing a title the database does not know.
    async fn scan(
        &self,
        command: &str,
        title: &str,
        mut args: Vec<String>,
    ) -> SaveResult<ApiOutput<ScanGame>> {
        push_title(&mut args, title);
        let result = self.run_api(command, args).await;
        let out: ApiOutput<ScanGame> = unknown_game_panic(title, result)?;
        // Its own error, so the caller knows the game needs identifying.
        if out.unknown_games().iter().any(|g| g == title) {
            return Err(SaveError::NoMatch {
                title: title.to_string(),
            });
        }
        Ok(out)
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

    /// Backs one game up into `staging`. One full backup, as the store owns the history.
    pub async fn backup(&self, title: &str, staging: &Path) -> SaveResult<ApiOutput<ScanGame>> {
        let mut args = self.scan_args("backup", false, staging);
        // zstd gives the best ratio-to-time for small, highly compressible save data.
        let options = "--format zip --compression zstd --full-limit 1 --differential-limit 0";
        args.extend(options.split(' ').map(String::from));
        self.scan("backup", title, args).await
    }

    /// What a backup would capture, without writing. Reports the live paths.
    pub async fn preview(&self, title: &str, staging: &Path) -> SaveResult<ApiOutput<ScanGame>> {
        let args = self.scan_args("backup", true, staging);
        self.scan("preview", title, args).await
    }

    /// What a backup would capture for every known game on this machine.
    pub async fn preview_all(&self, staging: &Path) -> SaveResult<ApiOutput<ScanGame>> {
        let args = self.scan_args("backup", true, staging);
        self.run_api("preview-all", args).await
    }

    pub async fn restore(&self, title: &str, source: &Path) -> SaveResult<ApiOutput<ScanGame>> {
        let args = self.scan_args("restore", false, source);
        self.scan("restore", title, args).await
    }

    /// What a restore would change, without writing. Also how two machines' saves are compared.
    pub async fn restore_preview(
        &self,
        title: &str,
        source: &Path,
    ) -> SaveResult<ApiOutput<ScanGame>> {
        let args = self.scan_args("restore", true, source);
        self.scan("restore", title, args).await
    }

    /// Refreshes the save database. Without `force`, Ludusavi checks once a day.
    pub async fn update_manifest(&self, force: bool) -> SaveResult<()> {
        let mut args = self.config_args();
        args.extend(["manifest".into(), "update".into()]);
        if force {
            args.push("--force".into());
        }

        // No `--api` on this one: it prints nothing on success and a message on failure.
        let output = self.run("manifest update", &args).await?;
        if !output.success() {
            return Err(failed("manifest update", output));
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

/// Ludusavi panics on a title it has a backup of but no entry for: here, an unknown game.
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

fn failed(command: &str, output: CommandOutput) -> SaveError {
    SaveError::CommandFailed {
        command: command.to_string(),
        status: output.status,
        stderr: output.stderr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::FakeRunner;
    use std::sync::Arc;

    fn ludusavi(runner: Arc<FakeRunner>) -> Ludusavi {
        Ludusavi::with_runner("/opt/ludusavi", "/cfg", Box::new(runner))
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
                // May refresh the database, but a failed check must not fail the backup.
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
            .backup("Celeste", Path::new("/tmp/stage"))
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
        let err = lud.backup("Nope", Path::new("/s")).await.unwrap_err();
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
            .backup("Towers of Babble", Path::new("/s"))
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
        let err = lud.backup("Celeste", Path::new("/s")).await.unwrap_err();
        assert!(matches!(err, SaveError::CommandFailed { status: 101, .. }));
    }

    #[tokio::test]
    async fn unknown_other_game_does_not_fail_this_backup() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::ok(
            r#"{"errors":{"unknownGames":["Other"]},"games":{"Celeste":{"decision":"Processed","files":{"a":{"bytes":1}}}}}"#,
        )]));
        let lud = ludusavi(runner);
        let out = lud.backup("Celeste", Path::new("/s")).await.unwrap();
        assert!(out.games["Celeste"].produced_data());
    }

    #[tokio::test]
    async fn non_zero_exit_is_reported_with_stderr() {
        let runner = Arc::new(FakeRunner::new(vec![FakeRunner::failure(1, "boom")]));
        let lud = ludusavi(runner);
        let err = lud.backup("G", Path::new("/s")).await.unwrap_err();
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
