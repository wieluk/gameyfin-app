//! App updates: Windows and macOS replace themselves, a Flatpak asks the host, deb and rpm only tell.

use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gameyfin_core::Host;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::error::{CommandError, CommandResult, Context};
use crate::progress::Throttle;
use crate::sandbox::{host_command, host_flatpak, info_value, printed};
use crate::state::AppState;

/// Every release rather than the latest: it brings the notes in between, and an older Mac build.
const RELEASES_URL: &str = "https://api.github.com/repos/wieluk/gameyfin-app/releases?per_page=100";

/// Where a user is sent when their package cannot update itself.
const RELEASES_PAGE: &str = "https://github.com/wieluk/gameyfin-app/releases/latest";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum Channel {
    /// Tauri's signed updater replaces the bundle in place. NSIS and the Mac app.
    SelfInstall,
    /// `flatpak update`, run on the host because we are inside the sandbox.
    Flatpak,
    /// apt or dnf owns the files; we can only report that a release exists.
    SystemPackage,
    /// Running from a build tree. Never offer an update.
    Development,
}

impl Channel {
    pub fn can_install(self) -> bool {
        matches!(self, Channel::SelfInstall | Channel::Flatpak)
    }
}

/// One Linux executable ships in four packages, so the environment says which.
pub fn detect_channel() -> Channel {
    // A debug build is a build tree by definition, whatever the surroundings look like.
    if cfg!(debug_assertions) {
        return Channel::Development;
    }
    if std::env::var_os("FLATPAK_ID").is_some() {
        return Channel::Flatpak;
    }
    if cfg!(any(windows, target_os = "macos")) {
        return Channel::SelfInstall;
    }
    // Any other Linux release build is owned by apt or dnf, so it can only report a release.
    Channel::SystemPackage
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateStatus {
    pub current_version: String,
    /// The newest published release, or null when the check could not be made.
    pub latest_version: Option<String>,
    /// True only when the newest release is genuinely newer than what is running.
    pub available: bool,
    pub channel: Channel,
    pub can_install: bool,
    pub release_url: String,
    /// What each version after the running one changed, newest first.
    pub releases: Vec<ReleaseNotes>,
    /// True when a newer version is installed already, by us or by the system.
    pub restart_needed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReleaseNotes {
    pub version: String,
    /// Markdown, empty when the release has none.
    pub notes: String,
    pub published_at: Option<String>,
}

impl UpdateStatus {
    /// Offers the newest release built for `host`, with the notes of every version up to it.
    fn offer(&mut self, releases: Vec<Release>, host: Host) {
        let mut published: Vec<_> = releases
            .into_iter()
            .filter(|release| !release.draft && !release.prerelease)
            .filter_map(|release| Some((parse_version(&release.tag_name)?, release)))
            .collect();
        published.sort_by(|(a, _), (b, _)| b.cmp(a));
        let Some(newest) = published.iter().position(|(_, r)| r.is_for(host)) else {
            return;
        };

        let (version, release) = &published[newest];
        self.latest_version = Some(version.to_string());
        if let Some(url) = &release.html_url {
            self.release_url = url.clone();
        }
        let Some(running) = parse_version(&self.current_version) else {
            return;
        };
        self.releases = published
            .drain(newest..)
            .take_while(|(version, _)| *version > running)
            .map(|(version, release)| ReleaseNotes {
                version: version.to_string(),
                notes: release.body.unwrap_or_default().trim().to_string(),
                published_at: release.published_at,
            })
            .collect();
        self.available = !self.releases.is_empty();
    }
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateOutcome {
    pub message: String,
    /// True when the new version is on disk and only a restart stands between it and the user.
    pub restart_needed: bool,
}

impl UpdateOutcome {
    fn installed() -> Self {
        Self {
            message: "Updated. Restart Gameyfin to run the new version.".to_string(),
            restart_needed: true,
        }
    }
}

/// Carries an install's progress to the banner and the About section.
const PROGRESS_EVENT: &str = "update-progress";

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateProgress {
    /// The step being done, since not every format can count what it is doing.
    pub phase: String,
    pub received_bytes: u64,
    /// Zero until the download knows how big it is.
    pub total_bytes: u64,
    /// For formats that report a percentage of their own rather than byte counts.
    pub percent: Option<u8>,
}

impl UpdateProgress {
    /// A step with nothing to count yet, so the bar runs indeterminate under the phase.
    fn step(phase: &str) -> Self {
        Self {
            phase: phase.to_string(),
            received_bytes: 0,
            total_bytes: 0,
            percent: None,
        }
    }
}

fn emit_progress(app: &AppHandle, progress: UpdateProgress) {
    let _ = app.emit(PROGRESS_EVENT, progress);
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
}

impl Release {
    /// A release goes out without the Mac build when that failed its checks.
    fn is_for(&self, host: Host) -> bool {
        let is_mac_update = |asset: &Asset| asset.name.ends_with(".app.tar.gz");
        host != Host::Mac || self.assets.iter().any(is_mac_update)
    }
}

/// None for a tag that is not semver, which is never offered, or it would nag forever.
fn parse_version(tag: &str) -> Option<semver::Version> {
    semver::Version::parse(tag.trim().trim_start_matches(['v', 'V'])).ok()
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// How long one answer from GitHub stands in for another check.
const CHECK_REUSE: Duration = Duration::from_secs(60 * 60);

/// The last answer, behind an async lock so the startup check and the window share one request.
static LAST_CHECK: tokio::sync::Mutex<Option<(Instant, UpdateStatus)>> =
    tokio::sync::Mutex::const_new(None);

/// Set once an update is on disk, since a window rebuilt from the tray has forgotten it.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Flatpak puts this file into the copy that is running when it installs another.
const FLATPAK_UPDATED: &str = "/app/.updated";

fn restart_needed() -> bool {
    INSTALLED.load(Ordering::Relaxed)
        || (detect_channel() == Channel::Flatpak && Path::new(FLATPAK_UPDATED).exists())
}

/// [`check`], reusing a recent answer unless `force`. A failed check is never reused.
pub async fn check_cached(state: &AppState, force: bool) -> UpdateStatus {
    let mut last = LAST_CHECK.lock().await;
    let recent = last
        .as_ref()
        .filter(|(at, status)| !force && status.error.is_none() && at.elapsed() < CHECK_REUSE);
    let status = match recent {
        Some((_, status)) => status.clone(),
        None => {
            let mut status = check(state).await;
            // Going offline does not take back an offer already made.
            if let (Some(_), Some((_, before))) = (&status.error, last.take()) {
                status = UpdateStatus {
                    error: status.error,
                    ..before
                };
            }
            *last = Some((Instant::now(), status.clone()));
            status
        }
    };
    // Never from the cache: the system can update a Flatpak at any time.
    UpdateStatus {
        restart_needed: restart_needed(),
        ..status
    }
}

/// Announces each release once, however long Gameyfin sits in the tray.
pub async fn watch_for_updates(app: AppHandle) {
    const CHECK_EVERY: Duration = Duration::from_secs(12 * 60 * 60);
    // A start with the login often comes before the network does.
    const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
    let state = app.state::<AppState>();
    let mut announced = None;
    loop {
        let mut wait = CHECK_EVERY;
        // Read every time, so the switch in Settings needs no restart.
        if state.settings().check_for_updates {
            let status = check_cached(&state, false).await;
            if status.error.is_some() {
                wait = RETRY_AFTER;
            }
            if let Some(version) = unannounced(&status, announced.as_deref()) {
                crate::notify::update_available(&app, &version).await;
                announced = Some(version);
            }
            let _ = app.emit("update-status", status);
        }
        tokio::time::sleep(wait).await;
    }
}

/// The version to announce, if an update is out that was not announced yet.
fn unannounced(status: &UpdateStatus, announced: Option<&str>) -> Option<String> {
    status
        .latest_version
        .clone()
        .filter(|version| status.available && !status.restart_needed && announced != Some(version))
}

async fn published_releases(state: &AppState) -> Result<Vec<Release>, String> {
    let response = state
        .http()
        .get(RELEASES_URL)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|e| {
            tracing::debug!("update check failed: {e}");
            "could not reach GitHub to check for updates".to_string()
        })?;
    if !response.status().is_success() {
        return Err(format!(
            "the release feed answered HTTP {}",
            response.status()
        ));
    }
    response
        .json()
        .await
        .map_err(|e| format!("could not read the release feed: {e}"))
}

/// Never fails: offline and rate-limited are normal, so the reason travels in `error`.
pub async fn check(state: &AppState) -> UpdateStatus {
    let channel = detect_channel();
    let mut status = UpdateStatus {
        current_version: current_version().to_string(),
        latest_version: None,
        available: false,
        channel,
        can_install: channel.can_install(),
        release_url: RELEASES_PAGE.to_string(),
        releases: Vec::new(),
        restart_needed: false,
        error: None,
    };

    // A build from the working tree has nothing newer to update to.
    if channel == Channel::Development {
        return status;
    }

    match published_releases(state).await {
        Ok(releases) => status.offer(releases, Host::current()),
        Err(reason) => status.error = Some(reason),
    }

    if status.available {
        tracing::info!(
            latest = ?status.latest_version,
            current = current_version(),
            ?channel,
            "an update is available"
        );
    }
    status
}

/// The repository a Flatpak install must track for `flatpak update` to find releases.
const FLATPAK_REPO_FILE: &str =
    "https://wieluk.github.io/gameyfin-app/repo/gameyfin-app.flatpakrepo";

/// The URL of `origin` in `flatpak remotes` output, if fetched over the network.
fn network_remote_url<'a>(remotes: &'a str, origin: &str) -> Option<&'a str> {
    remotes
        .lines()
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            Some((columns.next()?, columns.next()?))
        })
        .filter(|(name, _)| *name == origin)
        .map(|(_, url)| url)
        .find(|url| url.starts_with("https://") || url.starts_with("http://"))
}

pub fn flatpak_app_id() -> String {
    std::env::var("FLATPAK_ID").unwrap_or_else(|_| "org.gameyfin.gameyfin-app".into())
}

/// What an update run came to, from the builds running, installed before and installed after.
fn flatpak_outcome(
    running: Option<&str>,
    before: Option<&str>,
    after: Option<&str>,
) -> CommandResult<UpdateOutcome> {
    let (Some(after), Some(known)) = (after, before.or(running)) else {
        return Err(CommandError::msg(
            "Flatpak finished, but Gameyfin could not read which version is installed now. \
             Restart Gameyfin, then check the version in Settings, About.",
        ));
    };
    if known != after {
        return Ok(UpdateOutcome::installed());
    }
    if running.is_some_and(|running| running != after) {
        return Ok(UpdateOutcome {
            message: "Already updated. Restart Gameyfin to run the new version.".to_string(),
            restart_needed: true,
        });
    }
    // GitHub announces a release before the Flatpak repository has it, so say so honestly.
    Err(CommandError::msg(
        "The Flatpak repository has no newer build yet. Try again in a few minutes.",
    ))
}

/// How far a line such as `Updating 2/3… ███ 45%` is through all its parts, in percent.
fn percent_in(line: &str) -> Option<u8> {
    let percent = line
        .split_whitespace()
        .filter_map(|token| token.strip_suffix('%')?.parse::<u32>().ok())
        .next_back()?
        .min(100);
    // The words around the count are translated, and not always set off by a space.
    let count = |token: &str| {
        let (part, parts) = token
            .trim_matches(|c: char| !c.is_ascii_digit())
            .split_once('/')?;
        let (part, parts) = (part.parse::<u32>().ok()?, parts.parse::<u32>().ok()?);
        (1..=parts).contains(&part).then_some((part, parts))
    };
    let (part, parts) = line.split_whitespace().find_map(count).unwrap_or((1, 1));
    Some((((part - 1) * 100 + percent) / parts) as u8)
}

/// Reads a pipe to its end, showing flatpak's progress. Splits on `\r` for the bars.
async fn follow_flatpak(app: Option<&AppHandle>, pipe: Option<impl AsyncRead + Unpin>) -> String {
    let mut text = String::new();
    let Some(mut pipe) = pipe else { return text };
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let mut throttle = Throttle::new(200);
    while let Ok(read @ 1..) = pipe.read(&mut chunk).await {
        buffer.extend_from_slice(&chunk[..read]);
        while let Some(at) = buffer.iter().position(|b| matches!(b, b'\n' | b'\r')) {
            let line = String::from_utf8_lossy(&buffer[..at]).trim().to_string();
            buffer.drain(..=at);
            if line.is_empty() {
                continue;
            }
            tracing::debug!("flatpak: {line}");
            text.push_str(&line);
            text.push('\n');
            let (Some(app), percent @ Some(_)) = (app, percent_in(&line)) else {
                continue;
            };
            if throttle.ready() {
                let step = UpdateProgress::step("Updating…");
                emit_progress(app, UpdateProgress { percent, ..step });
            }
        }
    }
    text.push_str(String::from_utf8_lossy(&buffer).trim());
    text.trim().to_string()
}

/// Runs `flatpak update` on the host, following its output so the bar can move.
/// Not with `--noninteractive`, which prints no progress. `-y` already asks nothing.
async fn host_flatpak_update(app: &AppHandle, app_id: &str) -> CommandResult<()> {
    let mut child = host_command("flatpak")
        .args(["update", "-y", app_id])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not ask the system to run flatpak")?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (stdout, stderr, status) = tokio::join!(
        follow_flatpak(Some(app), stdout),
        follow_flatpak(None, stderr),
        child.wait()
    );
    if status.context("flatpak could not be run")?.success() {
        return Ok(());
    }
    Err(printed(stderr, stdout))
}

async fn flatpak_update(app: &AppHandle) -> CommandResult<UpdateOutcome> {
    let app_id = flatpak_app_id();
    let fail = |step: &str, e: CommandError| {
        CommandError::msg(format!(
            "{step}: {e}. Run `flatpak update {app_id}` yourself."
        ))
    };

    emit_progress(
        app,
        UpdateProgress::step("Checking how Gameyfin was installed…"),
    );
    // Without a tracked repository `flatpak update` succeeds with nothing to do, forever.
    let origin = host_flatpak(&["info", "--show-origin", &app_id])
        .await
        .map_err(|e| fail("could not read how Gameyfin was installed", e))?;
    let remotes = host_flatpak(&["remotes", "--columns=name,url"])
        .await
        .map_err(|e| fail("could not list the Flatpak repositories", e))?;
    if network_remote_url(&remotes, &origin).is_none() {
        tracing::info!(%origin, "flatpak install tracks no online repository");
        return Err(CommandError::msg(format!(
            "This Flatpak was installed from a file or a local build, so it has no repository \
             to update from. Add the repository and reinstall once: \
             flatpak remote-add --user --if-not-exists gameyfin-app {FLATPAK_REPO_FILE} && \
             flatpak install --user --reinstall gameyfin-app {app_id}"
        )));
    }

    let before = host_flatpak(&["info", "--show-commit", &app_id]).await.ok();
    emit_progress(app, UpdateProgress::step("Updating…"));
    host_flatpak_update(app, &app_id)
        .await
        .map_err(|e| fail("the update did not complete", e))?;
    tracing::info!("flatpak update finished");
    emit_progress(app, UpdateProgress::step("Finishing…"));
    let after = host_flatpak(&["info", "--show-commit", &app_id]).await.ok();

    // The build this process started from, which an update leaves running.
    let info = crate::sandbox::info();
    let running = info_value(&info, "app-commit");
    flatpak_outcome(running, before.as_deref(), after.as_deref())
}

#[tauri::command]
pub async fn update_status(
    state: tauri::State<'_, AppState>,
    force: Option<bool>,
) -> CommandResult<UpdateStatus> {
    Ok(check_cached(&state, force.unwrap_or(false)).await)
}

/// Installs an update where the format allows. Returns what happens next, for the user.
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> CommandResult<UpdateOutcome> {
    static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_only) = INSTALLING.try_lock() else {
        return Err(CommandError::msg("An update is already being installed."));
    };
    // Windows' installer ends this process to replace it.
    if cfg!(windows) {
        refuse_during_game()?;
    }
    let outcome = match detect_channel() {
        Channel::Flatpak => flatpak_update(&app).await,
        Channel::SelfInstall => self_install(&app).await,
        Channel::SystemPackage => Err(CommandError::msg(
            "This copy of Gameyfin was installed by your system's package manager, so it \
             updates with the rest of your system. Update it there, or download the new \
             package from the releases page.",
        )),
        Channel::Development => Err(CommandError::msg(
            "This is a development build; there is nothing to update it to.",
        )),
    }?;
    if outcome.restart_needed {
        INSTALLED.store(true, Ordering::Relaxed);
    }
    Ok(outcome)
}

/// Leaving now would lose the upload of the running game's saves.
fn refuse_during_game() -> CommandResult<()> {
    if crate::tray::is_game_running() {
        return Err(CommandError::msg(
            "A game is still running. Close it first, then try again.",
        ));
    }
    Ok(())
}

/// The signed manifest of one release, so what is installed is what the notes described.
fn manifest_url(version: &str) -> CommandResult<url::Url> {
    url::Url::parse(&format!(
        "https://github.com/wieluk/gameyfin-app/releases/download/v{version}/latest.json"
    ))
    .context("could not read the address of the update")
}

/// Applies a signed update. Reports a build without a signing key, which cannot.
async fn self_install(app: &AppHandle) -> CommandResult<UpdateOutcome> {
    use tauri_plugin_updater::UpdaterExt;

    emit_progress(app, UpdateProgress::step("Looking for the new version…"));
    let mut builder = app.updater_builder();
    // Without an answer from GitHub's API the configured address, the latest release, stands.
    if let Some(version) = check_cached(&app.state::<AppState>(), false)
        .await
        .latest_version
    {
        builder = builder
            .endpoints(vec![manifest_url(&version)?])
            .context("could not look for the update")?;
    }
    let updater = builder.build().map_err(|e| {
        CommandError::msg(format!(
            "the updater is not available in this build: {e}. \
             Download the new version from the releases page instead."
        ))
    })?;

    let update = updater
        .check()
        .await
        .context("could not check for an update")?;

    let Some(update) = update else {
        return Ok(UpdateOutcome {
            message: "Gameyfin is already up to date.".to_string(),
            restart_needed: false,
        });
    };

    tracing::info!(version = %update.version, "installing an update");
    let downloading = app.clone();
    let installing = app.clone();
    let mut throttle = Throttle::new(200);
    let mut received = 0u64;
    update
        .download_and_install(
            move |chunk, total| {
                received += chunk as u64;
                if !throttle.ready() {
                    return;
                }
                emit_progress(
                    &downloading,
                    UpdateProgress {
                        received_bytes: received,
                        total_bytes: total.unwrap_or(0),
                        ..UpdateProgress::step("Downloading…")
                    },
                );
            },
            // Writing the new bundle over the old one has nothing to count.
            move || emit_progress(&installing, UpdateProgress::step("Installing…")),
        )
        .await
        .context("the update could not be installed")?;

    Ok(UpdateOutcome::installed())
}

/// Runs on the host. Waits for this sandbox to close, or the new copy hands over to it.
/// In the background: `flatpak-spawn` keeps the sandbox open until the script returns.
const FLATPAK_RELAUNCH: &str = r#"{
  i=0
  while [ "$i" -lt 50 ] && flatpak ps --columns=application | grep -qx "$1"; do
    sleep 0.2
    i=$((i + 1))
  done
  exec flatpak run "$1"
} &"#;

/// Starts the updated copy. Async, so the exit handlers release the single-instance lock.
#[tauri::command]
pub async fn restart_app(app: tauri::AppHandle) -> CommandResult<()> {
    refuse_during_game()?;
    if detect_channel() != Channel::Flatpak {
        app.restart();
    }

    // Restarting inside this sandbox would run the old deploy again.
    host_command("sh")
        .args(["-c", FLATPAK_RELAUNCH, "sh", &flatpak_app_id()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start the new version")?;
    crate::tray::quit_now(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn the_relaunch_script_does_not_hold_the_sandbox_open() {
        // Stands in for the host's flatpak, where this app never closes.
        let script = format!("flatpak() {{ echo org.example.App; }}\n{FLATPAK_RELAUNCH}");
        let started = std::time::Instant::now();
        let status = std::process::Command::new("sh")
            .args(["-c", &script, "sh", "org.example.App"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn a_release_is_announced_once() {
        let mut status = UpdateStatus {
            current_version: "1.0.0".into(),
            latest_version: Some("1.1.0".into()),
            available: true,
            channel: Channel::Flatpak,
            can_install: true,
            release_url: String::new(),
            releases: Vec::new(),
            restart_needed: false,
            error: None,
        };
        assert_eq!(unannounced(&status, None), Some("1.1.0".into()));
        assert_eq!(unannounced(&status, Some("1.1.0")), None);
        assert_eq!(unannounced(&status, Some("1.0.5")), Some("1.1.0".into()));

        // Installed by the system already, so there is nothing left to fetch.
        status.restart_needed = true;
        assert_eq!(unannounced(&status, None), None);
        status.restart_needed = false;

        status.available = false;
        assert_eq!(unannounced(&status, None), None);
    }

    fn offered(current: &str, host: Host, releases: serde_json::Value) -> UpdateStatus {
        let mut status = UpdateStatus {
            current_version: current.into(),
            latest_version: None,
            available: false,
            channel: Channel::SelfInstall,
            can_install: true,
            release_url: String::new(),
            releases: Vec::new(),
            restart_needed: false,
            error: None,
        };
        status.offer(serde_json::from_value(releases).unwrap(), host);
        status
    }

    fn versions(status: &UpdateStatus) -> Vec<&str> {
        status.releases.iter().map(|r| r.version.as_str()).collect()
    }

    #[test]
    fn every_version_since_the_running_one_brings_its_notes() {
        // Out of order, as a patch for an older line would be.
        let status = offered(
            "1.0.0",
            Host::Linux,
            serde_json::json!([
                {"tag_name": "v1.0.1", "body": "- Two\n", "published_at": "2026-12-23T00:00:00Z"},
                {"tag_name": "v1.10.0", "body": "- Four", "html_url": "https://example.org/1.10.0"},
                {"tag_name": "v1.9.0", "body": null},
                {"tag_name": "v2.0.0-beta.1", "prerelease": true},
                {"tag_name": "v3.0.0", "draft": true},
                {"tag_name": "nightly"},
                {"tag_name": "v1.0.0", "body": "- One"},
            ]),
        );
        assert!(status.available);
        assert_eq!(status.latest_version.as_deref(), Some("1.10.0"));
        assert_eq!(status.release_url, "https://example.org/1.10.0");
        assert_eq!(versions(&status), ["1.10.0", "1.9.0", "1.0.1"]);
        assert_eq!(status.releases[1].notes, "");
        assert_eq!(status.releases[2].notes, "- Two");
    }

    #[test]
    fn a_mac_is_offered_the_newest_release_built_for_it() {
        let releases = serde_json::json!([
            {"tag_name": "v2.1.0", "assets": [{"name": "gameyfin-app_2.1.0_x64-setup.exe"}]},
            {"tag_name": "v2.0.0", "assets": [{"name": "gameyfin-app_2.0.0_aarch64.app.tar.gz"}]},
        ]);
        let mac = offered("1.0.0", Host::Mac, releases.clone());
        assert_eq!(versions(&mac), ["2.0.0"]);
        assert!(!offered("2.0.0", Host::Mac, releases.clone()).available);
        let windows = offered("1.0.0", Host::Windows, releases);
        assert_eq!(versions(&windows), ["2.1.0", "2.0.0"]);
    }

    #[test]
    fn versions_compare_as_semver_and_refuse_to_guess() {
        for (candidate, current, expected, why) in [
            ("v0.2.0", "0.1.0", true, "minor bump"),
            ("0.1.1", "0.1.0", true, "patch bump"),
            ("v1.0.0", "0.9.9", true, "major bump"),
            ("v0.1.0", "0.1.0", false, "same version"),
            ("v0.1.0", "0.2.0", false, "older than current"),
            // A local build ahead of any release must not be told to downgrade.
            ("v0.1.0", "0.1.1", false, "behind a local build"),
            (
                "0.2.0",
                "v0.1.0",
                true,
                "leading v is optional on the current side",
            ),
            ("V0.2.0", "0.1.0", true, "and its case does not matter"),
            // Semver's own rule: 1.0.0-rc1 is not an update for someone on 1.0.0.
            ("v1.0.0-rc1", "1.0.0", false, "prerelease below its release"),
            ("v1.0.0", "1.0.0-rc1", true, "release above its prerelease"),
            // Guessing here would nag every user forever about a nonexistent release.
            ("nightly", "0.1.0", false, "unparseable candidate"),
            ("", "0.1.0", false, "empty candidate"),
            ("v1.2", "0.1.0", false, "not a full version"),
            ("v0.2.0", "not-a-version", false, "unparseable current"),
        ] {
            let releases = serde_json::json!([{"tag_name": candidate}]);
            let status = offered(current, Host::Linux, releases);
            assert_eq!(status.available, expected, "{why}");
        }
    }

    #[test]
    fn only_the_formats_that_own_their_files_can_install() {
        assert!(Channel::SelfInstall.can_install());
        assert!(Channel::Flatpak.can_install());
        // apt and dnf own theirs, and a developer's build tree is nobody's business.
        assert!(!Channel::SystemPackage.can_install());
        assert!(!Channel::Development.can_install());
    }

    #[test]
    fn a_percentage_is_read_off_a_progress_line() {
        // As flatpak 1.16 prints them into a pipe.
        assert_eq!(
            percent_in("Updating…                        0%  0 bytes/s"),
            Some(0)
        );
        assert_eq!(
            percent_in("Updating… █████████▍             45%  1.2 MB/s  00:12"),
            Some(45)
        );
        // With a new runtime there are several parts, each counting to 100 on its own.
        assert_eq!(percent_in("Installing 1/2… ████ 100%"), Some(50));
        assert_eq!(percent_in("Updating 2/2… ██ 50%  3 MB/s"), Some(75));
        assert_eq!(percent_in("正在更新2/2… ██ 50%"), Some(75));
        assert_eq!(percent_in("Updating 0/0… 50%"), Some(50));
        // A count past 100 would push the bar out of its track.
        assert_eq!(percent_in("120%"), Some(100));
        assert_eq!(percent_in("Info: nothing to count here"), None);
        assert_eq!(percent_in("error: %"), None);
    }

    #[test]
    fn only_an_online_origin_can_be_updated_from() {
        let remotes = "flathub\thttps://dl.flathub.org/repo/\n\
                       gameyfin-app\thttps://wieluk.github.io/gameyfin-app/repo/\n\
                       gameyfin_app-origin\tfile:///home/me/gameyfin-app/.flatpak-builder/repo\n\
                       gameyfin1-origin\n";
        assert_eq!(
            network_remote_url(remotes, "gameyfin-app"),
            Some("https://wieluk.github.io/gameyfin-app/repo/")
        );
        // `flatpak-builder --install` leaves a local origin, a bundle without a URL leaves none.
        assert_eq!(network_remote_url(remotes, "gameyfin_app-origin"), None);
        assert_eq!(network_remote_url(remotes, "gameyfin1-origin"), None);
        assert_eq!(network_remote_url(remotes, "missing"), None);
        // A prefix of a remote name is not that remote.
        assert_eq!(network_remote_url(remotes, "gameyfin"), None);
    }

    #[test]
    fn an_update_installed_behind_our_back_asks_for_a_restart() {
        let info = "[Application]\nname=org.gameyfin.gameyfin-app\n\n\
                    [Instance]\napp-commit=old\nruntime-commit=other\n";
        let running = info_value(info, "app-commit");
        assert_eq!(running, Some("old"));
        assert_eq!(
            info_value("[Instance]\nruntime-commit=other\n", "app-commit"),
            None
        );

        let restart = |before, after| {
            flatpak_outcome(running, before, after).is_ok_and(|outcome| outcome.restart_needed)
        };
        assert!(restart(Some("old"), Some("new")), "updated just now");
        assert!(
            restart(Some("new"), Some("new")),
            "updated before the click"
        );
        assert!(
            !restart(Some("old"), Some("old")),
            "nothing newer to install"
        );
        // Not knowing what is installed now is no reason to claim an update.
        assert!(flatpak_outcome(running, Some("old"), None).is_err());
        assert!(flatpak_outcome(None, None, Some("new")).is_err());
        // An older Flatpak may not say what is running.
        assert!(flatpak_outcome(None, Some("old"), Some("old")).is_err());
    }

    #[test]
    fn a_debug_build_is_always_development() {
        // `cargo run` must never replace itself. `--release` has no debug assertions.
        if cfg!(debug_assertions) {
            assert_eq!(detect_channel(), Channel::Development);
        } else {
            assert_ne!(detect_channel(), Channel::Development);
        }
    }

    #[test]
    fn the_current_version_is_real_semver() {
        assert!(
            semver::Version::parse(current_version()).is_ok(),
            "the crate version {} must parse, or every comparison silently says 'no'",
            current_version()
        );
    }
}
