//! Save sync: Ludusavi locally, a store remotely. The decisions are in `save_sync`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gameyfin_api::saves::{SaveVersion, UploadOutcome};
use gameyfin_api::ApiError;
use gameyfin_core::save_store::{FolderStore, SaveStore, ServerStore, WebDavStore};
use gameyfin_core::save_sync::{self, LocalSaveState, SaveSync, SaveSyncState, ThisPc};
use gameyfin_core::{prefix, save_tool, ConflictChoice, Host, InstallLayout};
use gameyfin_saves::api::{ApiOutput, ScanGame};
use gameyfin_saves::config::{Redirect, RedirectKind};
use gameyfin_saves::staging::retitle;
use gameyfin_saves::{ConfigBuilder, GameIdentity, Ludusavi, SavePlatform, TitleMatch};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use time::format_description::well_known::Rfc3339;

use crate::error::{CommandError, CommandResult, Context};
use crate::library_state::{GameRecord, SaveRestoreStrategy};
use crate::settings::{SaveBackend, Settings};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveStateEvent {
    game_id: i64,
    state: SaveSyncState,
}

fn emit_state(app: &AppHandle, game_id: i64, state: &SaveSyncState) {
    let state = state.clone();
    let _ = app.emit("save-state", SaveStateEvent { game_id, state });
}

/// The home a portable save is recorded against.
fn home() -> Option<PathBuf> {
    crate::integrations::home().ok()
}

struct GameContext {
    game_id: i64,
    title: String,
    steam_app_id: Option<u32>,
    /// Where Ludusavi reads and writes this game's backup.
    staging: PathBuf,
    /// Holds every game's staging directory and the packed archives beside them.
    saves_root: PathBuf,
    install_dir: PathBuf,
    prefix_dir: PathBuf,
    record_saves: LocalSaveState,
    installed_at: Option<String>,
    installed: bool,
    /// The user mapped the folders and takes saves from any system.
    any_platform: bool,
    redirects: Vec<Redirect>,
    /// Whether this game runs as a Windows program here. `None` when nothing on disk says.
    runs_as_windows: Option<bool>,
    /// The server no longer has the game.
    unlisted: bool,
}

impl GameContext {
    /// Neither installed nor ever matched or synced, so this PC knows nothing of its saves.
    fn untouched(&self) -> bool {
        !self.installed && self.record_saves == LocalSaveState::default()
    }

    /// The title Ludusavi knows this game by here, which hand-set folders have to go under too.
    fn save_title(&self) -> &str {
        self.record_saves
            .ludusavi_title
            .as_deref()
            .unwrap_or(&self.title)
    }

    fn platform(&self) -> SavePlatform {
        match self.runs_as_windows {
            Some(windows) => SavePlatform::for_game(windows),
            // Interchangeable with everything, so a game with no files never mismatches.
            None => SavePlatform::Unknown,
        }
    }

    fn here<'a>(&self, settings: &'a Settings) -> ThisPc<'a> {
        ThisPc {
            platform: self.platform(),
            installation_id: settings.installation_id.as_deref(),
            any_platform: self.any_platform,
        }
    }

    /// Whether the game keeps saves in a prefix that exists. Never on Windows or for native games.
    fn prefix_ready(&self) -> bool {
        self.saves_in_prefix() && prefix::drive_c(&self.prefix_dir).is_dir()
    }

    /// Whether this game's saves live inside a Wine prefix rather than in the Linux home.
    fn saves_in_prefix(&self) -> bool {
        !cfg!(windows) && self.runs_as_windows == Some(true)
    }

    /// When this install began. The prefix counts, as an installer may start the game.
    fn install_began(&self) -> Option<time::OffsetDateTime> {
        let installed = self.installed_at.as_deref();
        let installed = installed.and_then(|at| time::OffsetDateTime::parse(at, &Rfc3339).ok());
        let prefix_made = self
            .saves_in_prefix()
            .then(|| prefix::drive_c(&self.prefix_dir))
            .and_then(|drive| std::fs::metadata(drive).and_then(|m| m.created()).ok())
            .map(time::OffsetDateTime::from);
        match (installed, prefix_made) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

/// Whether a game runs as a Windows program here. `None` over a guess, which would mistag saves.
fn runs_as_windows(
    host: Host,
    record: &GameRecord,
    install_dir: &Path,
    prefix_dir: &Path,
) -> Option<bool> {
    match host {
        // Everything runs as a Windows program there, and `needs_proton` says so too.
        Host::Windows => return Some(true),
        // Nothing does, and there are no prefixes.
        Host::Mac => return Some(false),
        Host::Linux => {}
    }
    if let Some(executable) = &record.executable {
        let absolute = install_dir.join(executable);
        if absolute.is_file() {
            return Some(
                gameyfin_core::needs_proton(&absolute)
                    || gameyfin_core::looks_like_windows_program(&absolute),
            );
        }
        // Gone from disk: the name it was recorded under still says what it was.
        return Some(gameyfin_core::needs_proton(Path::new(executable)));
    }
    // A prefix that has been booted means this game has already run as Windows here.
    if prefix::drive_c(prefix_dir).is_dir() {
        return Some(true);
    }
    match record.saves.platform {
        Some(SavePlatform::Windows | SavePlatform::Proton) => Some(true),
        Some(SavePlatform::Linux | SavePlatform::MacOS) => Some(false),
        _ => None,
    }
}

async fn context(state: &AppState, game_id: i64) -> CommandResult<GameContext> {
    let (game, unlisted) = state.game_or_local(game_id).await?;
    let layout = InstallLayout::new(crate::ipc::root_for_game(state, game_id)?);
    let record = state.library().record(game_id);
    let install_dir = record
        .install_dir
        .clone()
        .unwrap_or_else(|| layout.install_dir(game_id, &game.title));
    let prefix_dir = layout.prefix_dir(game_id);
    let runs_as_windows = runs_as_windows(Host::current(), &record, &install_dir, &prefix_dir);

    Ok(GameContext {
        game_id,
        steam_app_id: game.steam_app_id(),
        staging: layout.saves_dir(game_id),
        saves_root: layout.saves_root(),
        install_dir,
        prefix_dir,
        record_saves: record.saves.clone(),
        installed_at: record.installed_at.clone(),
        installed: record.is_installed(),
        any_platform: record.save_restore_strategy == SaveRestoreStrategy::CrossOs,
        redirects: record
            .save_redirects
            .iter()
            .map(|(source, target)| Redirect {
                kind: RedirectKind::Bidirectional,
                source: source.clone(),
                target: target.clone(),
            })
            .collect(),
        runs_as_windows,
        title: game.title,
        unlisted,
    })
}

/// This PC's folders behind each synthetic root, in Ludusavi's order. The prefix's home first.
fn portable_roots(context: &GameContext) -> Vec<(PathBuf, String)> {
    use gameyfin_saves::config::{DOCUMENTS_TARGET, HOME_TARGET, HOST_HOME_TARGET, INSTALL_TARGET};

    let mut roots = vec![(real(&context.install_dir), INSTALL_TARGET.to_string())];
    let prefix_home = context
        .prefix_ready()
        .then(|| prefix::prefix_home(&context.prefix_dir))
        .flatten();
    match (prefix_home, home()) {
        (Some(prefix_home), host_home) => {
            // Ahead of both homes: Ludusavi reports where a link leads, which is the Linux home.
            for (name, target) in linked_folders(&prefix_home) {
                roots.push((target, format!("{HOME_TARGET}/{name}")));
            }
            roots.push((real(&prefix_home), HOME_TARGET.to_string()));
            if let Some(host_home) = host_home {
                roots.push((real(&host_home), HOST_HOME_TARGET.to_string()));
            }
        }
        (None, Some(host_home)) => {
            // Ahead of the home: a moved Documents would otherwise travel by its own path.
            if let Some(documents) = documents_folder()
                .map(|documents| real(&documents))
                .filter(|documents| *documents != real(&host_home.join("Documents")))
            {
                roots.push((documents, DOCUMENTS_TARGET.to_string()));
            }
            roots.push((real(&host_home), HOME_TARGET.to_string()));
        }
        (None, None) => {}
    }
    roots
}

/// Folders of a prefix's home that Wine links into the Linux home. Proton makes real ones.
fn linked_folders(prefix_home: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(prefix_home) else {
        return Vec::new();
    };
    let mut linked: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
        .filter_map(|entry| {
            let target = std::fs::canonicalize(entry.path()).ok()?;
            target
                .is_dir()
                .then(|| (entry.file_name().to_string_lossy().into_owned(), target))
        })
        .collect();
    linked.sort();
    linked
}

/// Where a restore puts files from a Linux home on a PC without one for this game.
fn unplaced_dir(context: &GameContext) -> PathBuf {
    context
        .saves_root
        .join("unplaced")
        .join(context.game_id.to_string())
}

/// Windows' Documents, which can be moved out of the profile but has to travel as part of it.
#[cfg(windows)]
fn documents_folder() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_Documents, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
    };

    let mut raw: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: every pointer is valid for the call, and the string it hands back is freed once below.
    let result = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_Documents,
            KF_FLAG_DEFAULT as u32,
            std::ptr::null_mut(),
            &mut raw,
        )
    };
    let path = (result == 0 && !raw.is_null()).then(|| {
        // SAFETY: a successful call returns a NUL-terminated UTF-16 string.
        let wide = unsafe {
            let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
            std::slice::from_raw_parts(raw, len)
        };
        PathBuf::from(std::ffi::OsString::from_wide(wide))
    });
    // SAFETY: allocated by the shell for the caller to free, and freeing null is allowed.
    unsafe { CoTaskMemFree(raw as *const core::ffi::c_void) };
    path
}

/// Only Windows moves Documents: a Linux game in a prefix uses the prefix's own.
#[cfg(not(windows))]
fn documents_folder() -> Option<PathBuf> {
    None
}

/// `path` with its root swapped for that root's partner, `None` under none of them.
fn rebase<'a>(path: &str, pairs: impl IntoIterator<Item = (String, &'a str)>) -> Option<String> {
    let path = path.replace('\\', "/");
    for (from, to) in pairs {
        let from = from.replace('\\', "/");
        let from = from.trim_end_matches('/');
        let Some(head) = path.get(..from.len()) else {
            continue;
        };
        let same = if cfg!(windows) {
            head.eq_ignore_ascii_case(from)
        } else {
            head == from
        };
        let rest = &path[from.len()..];
        if same && (rest.is_empty() || rest.starts_with('/')) {
            return Some(format!("{}{rest}", to.trim_end_matches('/')));
        }
    }
    None
}

/// Beside the backup in the archive: folders set by hand, so another PC knows them too.
const CARRIED_FILE: &str = "gameyfin.json";

#[derive(Debug, Default, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CarriedFixes {
    /// Hand-set save folders, under the synthetic roots where they sit under one.
    #[serde(default)]
    custom_paths: Vec<String>,
}

/// Writes this PC's hand-set folders into the staging directory, in the form every PC can read.
async fn write_carried(context: &GameContext) {
    let file = context.staging.join(CARRIED_FILE);
    if context.record_saves.custom_paths.is_empty() {
        let _ = tokio::fs::remove_file(&file).await;
        return;
    }
    let roots: Vec<(String, String)> = portable_roots(context)
        .into_iter()
        .map(|(path, target)| (path.to_string_lossy().into_owned(), target))
        .collect();
    let carried = CarriedFixes {
        custom_paths: context
            .record_saves
            .custom_paths
            .iter()
            .map(|path| {
                let pairs = roots.iter().map(|(from, to)| (from.clone(), to.as_str()));
                rebase(path, pairs).unwrap_or_else(|| path.clone())
            })
            .collect(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&carried) {
        if let Err(e) = tokio::fs::write(&file, text).await {
            tracing::warn!(error = %e, "could not record the hand-set save folders");
        }
    }
}

/// The hand-set folders a save carries, as paths here. Others are kept only if they exist.
fn read_carried(context: &GameContext) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(context.staging.join(CARRIED_FILE)) else {
        return Vec::new();
    };
    let Ok(carried) = serde_json::from_str::<CarriedFixes>(&text) else {
        return Vec::new();
    };
    let roots = portable_roots(context);
    let back: Vec<(String, &str)> = roots
        .iter()
        .map(|(path, target)| (target.clone(), path.to_str().unwrap_or_default()))
        .collect();
    carried
        .custom_paths
        .into_iter()
        .filter_map(|path| match rebase(&path, back.iter().cloned()) {
            Some(here) if cfg!(windows) => Some(here.replace('/', "\\")),
            Some(here) => Some(here),
            None => Path::new(&path).exists().then_some(path),
        })
        .collect()
}

/// Takes the folders another PC was told by hand, when this one was told none.
async fn adopt_carried(state: &AppState, context: &GameContext) {
    if !context.record_saves.custom_paths.is_empty() {
        return;
    }
    let carried = read_carried(context);
    if carried.is_empty() {
        return;
    }
    tracing::info!(game_id = context.game_id, folders = ?carried, "using save folders set on another PC");
    state
        .library()
        .update_record(context.game_id, move |record| {
            record.saves.custom_paths = carried
        })
        .await;
}

/// The real path, as Ludusavi reports those and a redirect through a symlink never matches.
fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A helper run, holding the lock on the one config folder that every game shares.
struct LudusaviSession {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    tool: Ludusavi,
}

impl std::ops::Deref for LudusaviSession {
    type Target = Ludusavi;

    fn deref(&self) -> &Ludusavi {
        &self.tool
    }
}

fn ludusavi_config_dir(app_config: &Path) -> PathBuf {
    app_config.join("ludusavi")
}

/// A user-installed helper wins: the bundled one is read-only in a Flatpak or system install.
fn ludusavi_binary(app: &AppHandle, app_config: &Path) -> CommandResult<PathBuf> {
    if let Some(installed) = save_tool::installed(app_config) {
        return Ok(installed.binary);
    }
    crate::sidecar::bundled(app, "ludusavi")
        .ok_or_else(|| CommandError::msg("The save backup helper is missing from this build."))
}

async fn ludusavi_for(
    app: &AppHandle,
    state: &AppState,
    context: &GameContext,
) -> CommandResult<LudusaviSession> {
    let guard = state.ludusavi_lock().lock_owned().await;
    let app_config = state.config_dir();
    let binary = ludusavi_binary(app, &app_config)?;
    let settings = state.settings();

    let mut builder = ConfigBuilder::new(&context.staging)
        .manual_redirects(
            context
                .redirects
                .iter()
                .map(|redirect| Redirect {
                    source: real(Path::new(&redirect.source))
                        .to_string_lossy()
                        .into_owned(),
                    ..redirect.clone()
                })
                .collect::<Vec<_>>(),
        )
        .custom_save_paths(
            context.save_title(),
            context.record_saves.custom_paths.clone(),
        );
    if context.prefix_ready() {
        builder = builder.wine_prefix(&real(&context.prefix_dir));
    }
    let roots = portable_roots(context);
    let host_home_mapped = roots
        .iter()
        .any(|(_, target)| target == gameyfin_saves::config::HOST_HOME_TARGET);
    for (source, target) in roots {
        builder = builder.portable(&source, target);
    }
    if !host_home_mapped {
        builder = builder.restore_redirect(
            gameyfin_saves::config::HOST_HOME_TARGET,
            &unplaced_dir(context),
        );
    }
    let config_dir = ludusavi_config_dir(&app_config);
    builder
        .write(&config_dir)
        .await
        .context("could not configure save backup")?;
    Ok(LudusaviSession {
        _guard: guard,
        tool: Ludusavi::new(binary, config_dir)
            .auto_update_manifest(settings.save_manifest_auto_update),
    })
}

enum Resolution {
    Title(String),
    /// Near misses only, so the user has to choose.
    Candidates(Vec<String>),
    Unknown,
}

impl Resolution {
    /// The title to back up under, or the state the UI should show instead.
    fn require_title(self) -> Result<String, SaveSyncState> {
        match self {
            Resolution::Title(title) => Ok(title),
            Resolution::Candidates(candidates) => Err(SaveSyncState::Unmatched { candidates }),
            Resolution::Unknown => Err(SaveSyncState::Unmatched {
                candidates: Vec::new(),
            }),
        }
    }
}

/// Identifies a game once per database version, since a search costs four subprocesses.
async fn resolve_saves(
    app: &AppHandle,
    state: &AppState,
    context: &GameContext,
) -> CommandResult<Resolution> {
    if let Some(title) = &context.record_saves.ludusavi_title {
        return Ok(Resolution::Title(title.clone()));
    }
    // Hand-set paths are registered under this exact title, so nothing is left to identify.
    if !context.record_saves.custom_paths.is_empty() {
        return Ok(Resolution::Title(context.save_title().to_string()));
    }
    let searched_this_database = context.record_saves.match_manifest.is_some()
        && context.record_saves.match_manifest == manifest_stamp(state);
    let resolution = if context.record_saves.match_attempted && searched_this_database {
        let cached = context.record_saves.match_candidates.clone();
        if cached.is_empty() {
            Resolution::Unknown
        } else {
            Resolution::Candidates(cached)
        }
    } else {
        identify(app, state, context).await?
    };
    if let Resolution::Title(_) = resolution {
        return Ok(resolution);
    }

    // Identified on another PC, by hand or by a newer database: that answer travels with the save.
    let Some(title) = stored_title(state, context.game_id).await else {
        return Ok(resolution);
    };
    tracing::info!(
        game_id = context.game_id,
        title,
        "using the title another PC matched"
    );
    remember_title(state, context.game_id, &title).await;
    Ok(Resolution::Title(title))
}

async fn remember_title(state: &AppState, game_id: i64, title: &str) {
    let title = title.to_string();
    state
        .library()
        .update_record(game_id, move |record| {
            record.saves.ludusavi_title = Some(title);
            record.saves.match_candidates.clear();
        })
        .await;
}

/// The title Ludusavi answered under, which differs when the database renamed a game.
fn answered_title<'a>(scan: &'a ApiOutput<ScanGame>, asked: &'a str) -> &'a str {
    if scan.games.contains_key(asked) {
        return asked;
    }
    scan.games.keys().next().map_or(asked, String::as_str)
}

fn keeps_registry(scan: &ApiOutput<ScanGame>) -> bool {
    let mut games = scan.games.values();
    games.any(|game| game.registry_kept().next().is_some())
}

/// The title the newest stored version that names one was filed under.
async fn stored_title(state: &AppState, game_id: i64) -> Option<String> {
    let settings = state.settings();
    if !settings.save_sync_enabled {
        return None;
    }
    let store = store_for(state, &settings).await.ok()?;
    let versions = store.list(game_id).await.ok()?;
    versions.into_iter().find_map(|v| v.ludusavi_title)
}

/// Runs the database search and remembers the answer.
async fn identify(
    app: &AppHandle,
    state: &AppState,
    context: &GameContext,
) -> CommandResult<Resolution> {
    let ludusavi = ludusavi_for(app, state, context).await?;
    let identity = GameIdentity {
        title: context.title.clone(),
        steam_app_id: context.steam_app_id,
    };
    let resolved = gameyfin_saves::resolve(&ludusavi, &identity)
        .await
        .context("could not identify this game")?;

    // A fuzzy match is never accepted without the user, so only a certain one becomes the title.
    let resolution = match resolved {
        TitleMatch::Certain(title) => Resolution::Title(title),
        TitleMatch::Ambiguous(found) => {
            Resolution::Candidates(found.into_iter().map(|c| c.title).collect())
        }
        TitleMatch::None => Resolution::Unknown,
    };
    let (title, candidates) = match &resolution {
        Resolution::Title(title) => (Some(title.clone()), Vec::new()),
        Resolution::Candidates(found) => (None, found.clone()),
        Resolution::Unknown => (None, Vec::new()),
    };
    tracing::info!(
        game_id = context.game_id,
        ?title,
        candidates = candidates.len(),
        "identified game"
    );
    // Read after the search, which may have updated the database itself.
    let manifest = manifest_stamp(state);
    state
        .library()
        .update_record(context.game_id, move |record| {
            record.saves.ludusavi_title = title;
            record.saves.match_candidates = candidates;
            record.saves.match_attempted = true;
            record.saves.match_manifest = manifest;
        })
        .await;
    Ok(resolution)
}

/// When the game database was last written. Ludusavi leaves the file alone when nothing changed.
fn manifest_stamp(state: &AppState) -> Option<String> {
    save_tool::manifest_info(&ludusavi_config_dir(&state.config_dir()))
        .and_then(|info| info.updated_at)
}

/// The store the user chose. Explicit rather than inferred, so it is clear which is in use.
async fn store_for(state: &AppState, settings: &Settings) -> CommandResult<Box<dyn SaveStore>> {
    store_of(state, settings, settings.save_backend).await
}

/// Any backend, not only the active one: a migration has to reach the previous one.
async fn store_of(
    state: &AppState,
    settings: &Settings,
    backend: SaveBackend,
) -> CommandResult<Box<dyn SaveStore>> {
    let versions = settings.save_max_versions.max(1) as usize;
    match backend {
        SaveBackend::Server => Ok(Box::new(ServerStore::new(state.require_client()?))),
        SaveBackend::Folder => {
            let folder = settings.save_folder.as_deref().unwrap_or_default().trim();
            if folder.is_empty() {
                return Err(CommandError::msg(
                    "No save folder is set. Choose one under Settings, Saves.",
                ));
            }
            Ok(Box::new(FolderStore::new(folder, versions)))
        }
        SaveBackend::WebDav => {
            let url = settings.webdav_url.as_deref().unwrap_or_default().trim();
            if url.is_empty() {
                return Err(CommandError::msg(
                    "No WebDAV address is set. Add one under Settings, Saves.",
                ));
            }
            Ok(Box::new(WebDavStore::new(
                url,
                settings.webdav_username.clone(),
                settings.webdav_password.clone(),
                state.transfer_http(),
                versions,
            )))
        }
    }
}

async fn sync_for(
    state: &AppState,
    context: &GameContext,
    settings: &Settings,
) -> CommandResult<SaveSync> {
    let store = store_for(state, settings).await?;
    // The saves root, not this game's directory: `SaveSync` appends the game id itself.
    Ok(SaveSync::new(store, context.saves_root.clone())
        .identified_as(settings.installation_id.clone(), device_name(settings)))
}

/// A host name says little about which machine a save came from, so the user's own name wins.
fn device_name(settings: &Settings) -> Option<String> {
    settings
        .device_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .or_else(hostname)
}

/// `HOSTNAME` is a shell variable a desktop entry lacks, so Linux reads `/etc/hostname`.
#[cfg(windows)]
fn system_name() -> Option<String> {
    None
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_name() -> Option<String> {
    let text = std::fs::read_to_string("/etc/hostname").ok()?;
    Some(text.trim().to_string()).filter(|name| !name.is_empty())
}

/// The name under System Settings, General, Sharing. Asked for once, as it starts a program.
#[cfg(target_os = "macos")]
fn system_name() -> Option<String> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let printed = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
            .ok()?;
        let name = String::from_utf8_lossy(&printed.stdout).trim().to_string();
        (!name.is_empty()).then_some(name)
    })
    .clone()
}

pub(crate) fn hostname() -> Option<String> {
    if let Some(name) = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|name| !name.trim().is_empty())
    {
        return Some(name.trim().to_string());
    }
    system_name()
}

/// What a backup scan captured. "Found nothing" and "never tried" are different answers.
#[derive(Debug, Clone)]
struct ScanSummary {
    /// Whether Ludusavi's database knows the title, found files or not.
    matched: bool,
    /// Files and registry keys.
    captured: usize,
    /// The title the backup is filed under.
    title: String,
}

/// Runs Ludusavi into the staging folder. Packing happens at upload.
async fn back_up(
    app: &AppHandle,
    state: &AppState,
    context: &GameContext,
    title: &str,
) -> CommandResult<ScanSummary> {
    let ludusavi = ludusavi_for(app, state, context).await?;
    tokio::fs::create_dir_all(&context.staging)
        .await
        .context("could not create the save folder")?;
    // Compared with, and replaced by, the new backup rather than uploaded beside it.
    retitle(&context.staging, title, None).context("could not prepare the save folder")?;
    let output = match ludusavi.backup(title, &context.staging).await {
        Err(gameyfin_saves::SaveError::NoMatch { .. }) => {
            return Ok(ScanSummary {
                matched: false,
                captured: 0,
                title: title.to_string(),
            })
        }
        result => result.context("save backup failed")?,
    };

    if let Some(message) = partial_backup(&output) {
        tracing::warn!(game_id = context.game_id, title, message, "partial backup");
        return Err(CommandError::msg(message));
    }

    // A known game with no saves is left out of the reply, so only `NoMatch` means unknown.
    let filed_under = answered_title(&output, title);
    let captured = output.games.get(filed_under).map_or(0, |game| {
        game.placed().count() + game.registry_kept().count()
    });
    if filed_under != title {
        tracing::info!(title, filed_under, "the save database renamed this game");
        remember_title(state, context.game_id, filed_under).await;
        retitle(&context.staging, filed_under, Some(filed_under))
            .context("could not tidy the save folder")?;
    }
    let summary = ScanSummary {
        matched: true,
        captured,
        title: filed_under.to_string(),
    };
    tracing::info!(
        game_id = context.game_id,
        title,
        ?summary,
        "save backup scan finished"
    );
    Ok(summary)
}

/// What to say when only part of a save could be read, which must not replace a whole one.
fn partial_backup(scan: &ApiOutput<ScanGame>) -> Option<String> {
    let failures: Vec<_> = scan.games.values().flat_map(ScanGame::failures).collect();
    let (name, reason) = failures.first()?;
    let more = match failures.len() - 1 {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let reason = if reason.is_empty() {
        String::new()
    } else {
        format!(" ({reason})")
    };
    Some(format!(
        "The save was not uploaded, because part of it could not be read: {name}{reason}{more}. \
         Close the game if it is still running, then back up again."
    ))
}

/// Restores the version just fetched, or previews that, whatever title it was made under.
async fn restore_staged(
    state: &AppState,
    context: &GameContext,
    ludusavi: &Ludusavi,
    title: &str,
    version: &SaveVersion,
    preview: bool,
) -> CommandResult<ApiOutput<ScanGame>> {
    let run = |title: String| async move {
        if preview {
            ludusavi.restore_preview(&title, &context.staging).await
        } else {
            ludusavi.restore(&title, &context.staging).await
        }
    };
    let made_under = version.ludusavi_title.as_deref();
    if !retitle(&context.staging, title, made_under).context("could not prepare the save")? {
        return Err(CommandError::msg("That save version holds no backup."));
    }
    let restored = run(title.to_string())
        .await
        .context("restoring the save failed")?;
    if !restored.games.is_empty() {
        return Ok(restored);
    }

    // Ludusavi looks an alias up under the current name, where nothing is staged.
    let current = ludusavi
        .primary_title(title)
        .await
        .context("could not identify this game")?;
    let Some(current) = current.filter(|current| current != title) else {
        return Ok(restored);
    };
    tracing::info!(title, current, "the save database renamed this game");
    remember_title(state, context.game_id, &current).await;
    retitle(&context.staging, &current, None).context("could not prepare the save")?;
    run(current).await.context("restoring the save failed")
}

async fn record_sync(
    state: &AppState,
    game_id: i64,
    save_id: Option<String>,
    hash: Option<String>,
    platform: SavePlatform,
) {
    let now = crate::ipc::now_iso8601();
    state
        .library()
        .update_record(game_id, move |record| {
            if save_id.is_some() {
                record.saves.last_synced_save_id = save_id;
            }
            if hash.is_some() {
                record.saves.last_backup_hash = hash;
                record.saves.last_backup_at = Some(now);
            }
            record.saves.platform = Some(platform);
            record.saves.unpublished = false;
            record.saves.upload_pending = false;
        })
        .await;
}

async fn staged_hash(context: &GameContext) -> Option<String> {
    save_sync::staged_hash(&context.saves_root, context.game_id)
        .await
        .unwrap_or(None)
}

/// What a store that cannot keep saves at all is shown as; the UI advises differently for each.
fn unavailable(error: &ApiError) -> Option<SaveSyncState> {
    match error {
        ApiError::SaveSyncDisabled => Some(SaveSyncState::Disabled),
        ApiError::SaveSyncUnsupported { .. } => Some(SaveSyncState::Unsupported),
        _ => None,
    }
}

/// A game's standing as far as it can be told without knowing what this PC changed.
enum Standing {
    Settled(SaveSyncState),
    Open {
        context: Box<GameContext>,
        title: String,
        /// Every stored version, newest first.
        versions: Vec<SaveVersion>,
    },
}

async fn standing(app: &AppHandle, state: &AppState, game_id: i64) -> CommandResult<Standing> {
    let settings = state.settings();
    if !settings.save_sync_enabled {
        return Ok(Standing::Settled(SaveSyncState::Off));
    }
    let context = context(state, game_id).await?;
    // Asked before the search by title, which costs seconds for a game that is only looked at.
    if context.untouched() && holds_nothing(state, &context, &settings).await {
        return Ok(Standing::Settled(SaveSyncState::NeverSynced));
    }
    let title = match resolve_saves(app, state, &context).await?.require_title() {
        Ok(title) => title,
        Err(unmatched) => return Ok(Standing::Settled(unmatched)),
    };

    let sync = sync_for(state, &context, &settings).await?;
    let versions = match sync.versions(game_id).await {
        Ok(versions) => versions,
        Err(e) => {
            return unavailable(&e)
                .map(Standing::Settled)
                .ok_or_else(|| e.into())
        }
    };
    Ok(Standing::Open {
        context: Box::new(context),
        title,
        versions,
    })
}

/// Whether the store has no version of a game. False when it could not be asked.
async fn holds_nothing(state: &AppState, context: &GameContext, settings: &Settings) -> bool {
    let Ok(sync) = sync_for(state, context, settings).await else {
        return false;
    };
    matches!(sync.versions(context.game_id).await, Ok(versions) if versions.is_empty())
}

/// Local change by the record of the last backup: cheap, and wrong once the record is.
async fn recorded_change(context: &GameContext) -> bool {
    let staged = staged_hash(context).await;
    staged.is_some() && staged != context.record_saves.last_backup_hash
}

pub async fn state_of(
    app: &AppHandle,
    state: &AppState,
    game_id: i64,
) -> CommandResult<SaveSyncState> {
    let (context, versions) = match standing(app, state, game_id).await? {
        Standing::Settled(settled) => return Ok(settled),
        Standing::Open {
            context, versions, ..
        } => (context, versions),
    };
    let local_changed = recorded_change(&context).await;
    let settings = state.settings();
    Ok(save_sync::decide(
        &context.record_saves,
        &versions,
        local_changed,
        &context.here(&settings),
    ))
}

/// This PC's own save files for a game, from a scan rather than from a record.
#[derive(Debug, Clone, Default)]
struct LocalFiles {
    present: bool,
    /// Whether they differ from what the last sync left in staging.
    changed: bool,
    newest_at: Option<String>,
    /// When the oldest of them was written, which tells a save born after an install.
    oldest_at: Option<time::OffsetDateTime>,
    files: u32,
    bytes: u64,
    in_registry: bool,
}

async fn scan_local(
    app: &AppHandle,
    state: &AppState,
    context: &GameContext,
    title: &str,
) -> CommandResult<LocalFiles> {
    let ludusavi = ludusavi_for(app, state, context).await?;
    let mut scan = ludusavi
        .preview(title, &context.staging)
        .await
        .context("could not look at this PC's saves")?;
    let current = answered_title(&scan, title).to_string();
    if current != title {
        // Compared with nothing: the last backup is still staged under the old name.
        tracing::info!(title, current, "the save database renamed this game");
        remember_title(state, context.game_id, &current).await;
        retitle(&context.staging, &current, None).context("could not prepare the save folder")?;
        scan = ludusavi
            .preview(&current, &context.staging)
            .await
            .context("could not look at this PC's saves")?;
    }
    drop(ludusavi);

    let found: Vec<_> = scan.games.values().flat_map(ScanGame::live_files).collect();
    let written: Vec<_> = found
        .iter()
        .filter_map(|(path, _)| std::fs::metadata(path).and_then(|m| m.modified()).ok())
        .map(time::OffsetDateTime::from)
        .collect();
    let newest_at = written.iter().max().and_then(|at| at.format(&Rfc3339).ok());
    Ok(LocalFiles {
        present: scan.games.values().any(ScanGame::present),
        changed: scan.games.values().any(ScanGame::changed),
        newest_at,
        oldest_at: written.iter().min().copied(),
        files: u32::try_from(found.len()).unwrap_or(u32::MAX),
        in_registry: keeps_registry(&scan),
        bytes: found.iter().map(|(_, file)| file.bytes).sum(),
    })
}

/// What a launch goes on: the state by the files on disk, and the newest version for here.
struct LaunchView {
    state: SaveSyncState,
    local: Option<LocalFiles>,
    newest: Option<SaveVersion>,
    first_start: Option<save_sync::FirstStart>,
}

async fn state_at_launch(
    app: &AppHandle,
    state: &AppState,
    game_id: i64,
) -> CommandResult<LaunchView> {
    let (mut context, title, versions) = match standing(app, state, game_id).await? {
        Standing::Settled(settled) => {
            return Ok(LaunchView {
                state: settled,
                local: None,
                newest: None,
                first_start: None,
            })
        }
        Standing::Open {
            context,
            title,
            versions,
        } => (context, title, versions),
    };
    let settings = state.settings();
    let here = context.here(&settings);
    let newest = save_sync::newest_usable(&versions, &here).cloned();

    // The files, not the record of the last backup, which can be wrong.
    let local = match scan_local(app, state, &context, &title).await {
        Ok(local) => Some(local),
        Err(e) => {
            tracing::warn!(game_id, error = %e, "could not scan this PC's saves; using the record");
            None
        }
    };
    let oldest = local.as_ref().and_then(|local| local.oldest_at);
    if save_sync::synced_before_install(&context.record_saves, context.install_began(), oldest) {
        tracing::info!(
            game_id,
            "every save file here is newer than this install; treating it as a first start"
        );
        context.record_saves.forget_sync();
        state
            .library()
            .update_record(game_id, |r| r.saves.forget_sync())
            .await;
    }
    let local_changed = match &local {
        Some(local) => local.changed,
        None => recorded_change(&context).await,
    };
    let mut judged = save_sync::decide(&context.record_saves, &versions, local_changed, &here);
    if let Some(local) = &local {
        judged = save_sync::missing_here(judged, newest.as_ref(), local.present);
        // When the files last changed, which the record of the last backup is not.
        if let (SaveSyncState::Conflict { local_at, .. }, Some(at)) =
            (&mut judged, &local.newest_at)
        {
            *local_at = Some(at.clone());
        }
    }

    // A PC that never synced has no base, so a first start settles which save to use.
    let first_start = newest
        .as_ref()
        .filter(|_| save_sync::never_synced(&context.record_saves))
        .map(|newest| save_sync::first_start(&context.record_saves, &newest.id));
    Ok(LaunchView {
        state: judged,
        local,
        newest,
        first_start,
    })
}

/// Which side of a play session a sync belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum SyncMoment {
    Launch,
    Exit,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum SaveSyncPhase {
    /// Asking the store what it holds, which is the moment skipping is free.
    Checking,
    Downloading,
    /// Files are being written into the game's folders; stopping here would leave half a save.
    Restoring,
    Scanning,
    Uploading,
    Done {
        state: SaveSyncState,
    },
    Skipped,
    /// The store could not be reached. Nothing waits on the user: an upload is retried later.
    Offline,
    /// The user chose this PC's save over the newest stored version, so nothing was restored.
    KeptLocal,
    /// A prompt about which save to use took over, so this window has nothing more to say.
    Asking,
    /// The stored save was put back. Where it went is said, so the user can find it.
    Restored {
        files: u32,
        folders: Vec<String>,
        saved_at: Option<String>,
        device: Option<String>,
    },
    Failed {
        message: String,
    },
}

/// What the window around a launch or an exit is told.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveSyncProgress {
    pub game_id: i64,
    pub title: String,
    pub moment: SyncMoment,
    pub phase: SaveSyncPhase,
    /// False once stopping would leave the save half written, so the button can say so.
    pub skippable: bool,
    /// A failure that keeps the game from starting until the user chooses what to do.
    pub blocking: bool,
}

/// Reports an automatic sync's progress. A skip is read between steps, never mid-write.
pub struct SyncWatch {
    app: AppHandle,
    game_id: i64,
    title: String,
    moment: SyncMoment,
    skips: Arc<std::sync::Mutex<HashSet<i64>>>,
}

impl SyncWatch {
    pub fn new(
        app: &AppHandle,
        state: &AppState,
        game_id: i64,
        title: String,
        moment: SyncMoment,
    ) -> Self {
        let skips = state.save_skips();
        // A Skip pressed too late for the last sync must not stop this one.
        crate::state::lock(&skips).remove(&game_id);
        Self {
            app: app.clone(),
            game_id,
            title,
            moment,
            skips,
        }
    }

    fn say(&self, phase: SaveSyncPhase, skippable: bool, blocking: bool) {
        // The window shows these too, but a game that just closed may have left it hidden.
        let (app, game_id, title) = (self.app.clone(), self.game_id, self.title.clone());
        match &phase {
            SaveSyncPhase::Failed { message } => {
                let message = message.clone();
                tauri::async_runtime::spawn(async move {
                    crate::notify::save_sync_failed(&app, game_id, &title, &message).await
                });
            }
            SaveSyncPhase::Asking => {
                tauri::async_runtime::spawn(async move {
                    crate::notify::save_choice_needed(&app, game_id, &title, None).await
                });
            }
            _ => {}
        }
        let _ = self.app.emit(
            "save-sync-progress",
            SaveSyncProgress {
                game_id: self.game_id,
                title: self.title.clone(),
                moment: self.moment,
                phase,
                skippable,
                blocking,
            },
        );
    }

    /// A step that can still be abandoned without consequence.
    fn step(&self, phase: SaveSyncPhase) {
        self.say(phase, true, false);
    }

    /// A step that has to finish now it has started.
    fn committed(&self, phase: SaveSyncPhase) {
        self.say(phase, false, false);
    }

    fn finish(&self, phase: SaveSyncPhase) {
        self.say(phase, false, false);
    }

    fn fail(&self, message: impl ToString) {
        let message = message.to_string();
        self.finish(SaveSyncPhase::Failed { message });
    }

    /// Stops the launch on a failure the user has to answer before the game starts.
    fn hold(&self, message: String) {
        self.say(SaveSyncPhase::Failed { message }, false, true);
    }

    fn skipped(&self) -> bool {
        crate::state::lock(&self.skips).contains(&self.game_id)
    }

    /// Resolves once the user presses Skip, so a step that is free to drop can race it.
    async fn skip_pressed(&self) {
        while !self.skipped() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Stops the sync a game is waiting on, if it has not reached the point of no return.
#[tauri::command]
pub async fn skip_save_sync(state: State<'_, AppState>, game_id: i64) -> CommandResult<()> {
    crate::state::lock(&state.save_skips()).insert(game_id);
    Ok(())
}

/// Which games the Saves tab is asking about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum SaveScope {
    /// Games installed on this PC, which is the only place a backup can be made.
    Installed,
    /// Installed games, and uninstalled ones with stored saves, so a save left behind shows.
    WithSaves,
    All,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveOverviewRow {
    pub game_id: i64,
    pub title: String,
    pub installed: bool,
    pub state: SaveSyncState,
    pub versions: u32,
    pub newest_at: Option<String>,
    pub newest_device: Option<String>,
    /// The newest version's size, which is what the user recognises a save by.
    pub size_bytes: u64,
    pub remote_platform: Option<SavePlatform>,
    /// Whether anything has ever identified this game, so a row can offer to look.
    pub identified: bool,
    /// The server removed the game and refuses its saves, so backups stay on this PC.
    pub local_only: bool,
}

/// How many games are asked about at once, to spare the store a hundred connections.
const OVERVIEW_CONCURRENCY: usize = 8;

/// A game the Saves list shows, before its stored versions are known.
struct Listed {
    id: i64,
    title: String,
    installed: bool,
    /// Removed from the server, which then refuses its saves.
    refused: bool,
}

impl Listed {
    /// A row for a game whose stored versions are not known.
    fn unread(self, state: SaveSyncState) -> SaveOverviewRow {
        SaveOverviewRow {
            game_id: self.id,
            title: self.title,
            installed: self.installed,
            state,
            versions: 0,
            newest_at: None,
            newest_device: None,
            size_bytes: 0,
            remote_platform: None,
            identified: false,
            local_only: self.refused,
        }
    }
}

/// Every game's save status in one pass. Never runs the helper, so it stays cheap.
#[tauri::command]
pub async fn save_overview(
    state: State<'_, AppState>,
    scope: SaveScope,
) -> CommandResult<Vec<SaveOverviewRow>> {
    overview(&state, scope).await
}

async fn overview(state: &AppState, scope: SaveScope) -> CommandResult<Vec<SaveOverviewRow>> {
    let settings = state.settings();
    let library = state.library();

    // Without a list, the games on this PC still show, as they do in the library.
    let (mut games, catalog) = match state.games().await {
        Ok(games) => {
            let ids: HashSet<i64> = games.iter().map(|g| g.id).collect();
            (games.to_vec(), Some(ids))
        }
        Err(e) => {
            tracing::warn!("could not list the library, showing the saves of local games: {e}");
            (Vec::new(), None)
        }
    };
    games.extend(library.local_games(&catalog.clone().unwrap_or_default()));
    let wanted: Vec<Listed> = games
        .into_iter()
        .map(|game| Listed {
            id: game.id,
            title: game.title,
            installed: library.record(game.id).is_installed(),
            refused: settings.save_backend == SaveBackend::Server
                && catalog.as_ref().is_some_and(|ids| !ids.contains(&game.id)),
        })
        .filter(|game| scope != SaveScope::Installed || game.installed)
        .collect();

    if !settings.save_sync_enabled {
        return Ok(wanted
            .into_iter()
            // Nothing is listed with sync off, so no uninstalled game is known to have saves.
            .filter(|game| scope != SaveScope::WithSaves || game.installed)
            .map(|game| game.unread(SaveSyncState::Off))
            .collect());
    }

    let unread = |e: &ApiError| format!("Could not check the stored saves: {e}");
    let store: Arc<dyn SaveStore> = Arc::from(store_for(state, &settings).await?);
    // One listing says which games have saves. Empty or failed means ask about all.
    let mut unanswered = None;
    let held: Option<HashSet<i64>> = match store.games().await {
        Ok(games) if !games.is_empty() => Some(games.into_iter().collect()),
        Ok(_) => None,
        Err(e) => {
            // Asking about every game in turn would only wait for the same answer again.
            if e.is_unreachable() || e.is_auth() {
                unanswered = Some(unread(&e));
            }
            None
        }
    };

    let mut listings: HashMap<i64, Result<Vec<SaveVersion>, String>> = HashMap::new();
    let mut no_store: Option<SaveSyncState> = None;
    let semaphore = Arc::new(tokio::sync::Semaphore::new(OVERVIEW_CONCURRENCY));
    let mut tasks = tokio::task::JoinSet::new();
    for game in &wanted {
        let game_id = game.id;
        if game.refused || held.as_ref().is_some_and(|held| !held.contains(&game_id)) {
            continue;
        }
        if let Some(message) = &unanswered {
            listings.insert(game_id, Err(message.clone()));
            continue;
        }
        let (store, semaphore) = (store.clone(), semaphore.clone());
        tasks.spawn(async move {
            let _permit = semaphore.acquire_owned().await;
            (game_id, store.list(game_id).await)
        });
    }
    while let Some(finished) = tasks.join_next().await {
        let Ok((game_id, listed)) = finished else {
            continue;
        };
        match listed {
            Ok(versions) => {
                listings.insert(game_id, Ok(versions));
            }
            Err(e) => {
                if let Some(state) = unavailable(&e) {
                    // The whole store cannot answer, so the rest of the sweep is pointless.
                    no_store = Some(state);
                    tasks.abort_all();
                    continue;
                }
                tracing::warn!(game_id, error = %e, "could not list saves");
                listings.insert(game_id, Err(unread(&e)));
            }
        }
    }

    let mut rows = Vec::new();
    for game in wanted {
        let listed = listings.remove(&game.id).unwrap_or_else(|| Ok(Vec::new()));
        let has_saves = match &listed {
            Ok(versions) => !versions.is_empty(),
            Err(_) => held.is_some(),
        };
        if scope == SaveScope::WithSaves && !game.installed && !has_saves {
            continue;
        }
        if let (Some(state), false) = (&no_store, game.refused) {
            rows.push(game.unread(state.clone()));
            continue;
        }
        let versions = match listed {
            Ok(versions) => versions,
            // Said as it is: shown as "not backed up", it would invite a needless upload.
            Err(message) => {
                rows.push(game.unread(SaveSyncState::Failed { message }));
                continue;
            }
        };
        let newest = versions.first();
        let context = context(state, game.id).await?;
        let saves = &context.record_saves;
        let staged = staged_hash(&context).await;
        let local_changed = staged.is_some() && staged != saves.last_backup_hash;
        let sync_state = if game.refused && staged.is_some() {
            // Never uploaded, so the backup on this PC is as far as it gets.
            SaveSyncState::LocalNewer {
                local_at: saves.last_backup_at.clone(),
            }
        } else {
            save_sync::decide(saves, &versions, local_changed, &context.here(&settings))
        };
        rows.push(SaveOverviewRow {
            state: sync_state,
            versions: versions.len() as u32,
            newest_at: newest.and_then(|v| v.created_at.clone()),
            newest_device: newest.and_then(|v| v.device_name.clone()),
            size_bytes: newest.map_or(0, |v| v.size_bytes),
            remote_platform: newest.map(platform_of),
            identified: saves.ludusavi_title.is_some() || !saves.custom_paths.is_empty(),
            game_id: game.id,
            title: game.title,
            installed: game.installed,
            local_only: game.refused,
        });
    }
    Ok(rows)
}

#[tauri::command]
pub async fn save_state(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<SaveSyncState> {
    state_of(&app, &state, game_id).await
}

#[tauri::command]
pub async fn list_save_versions(
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<Vec<OfferedSave>> {
    offered_saves(&state, game_id).await
}

async fn offered_saves(state: &AppState, game_id: i64) -> CommandResult<Vec<OfferedSave>> {
    let settings = state.settings();
    let context = context(state, game_id).await?;
    let here = context.here(&settings);
    let versions = store_for(state, &settings).await?.list(game_id).await?;
    Ok(versions
        .into_iter()
        .map(|version| OfferedSave {
            restorable: save_sync::restorable_here(&version, &here),
            version,
        })
        .collect())
}

/// Deletes stored versions for good, as the server's own saves page does.
#[tauri::command]
pub async fn delete_save_versions(
    state: State<'_, AppState>,
    game_id: i64,
    save_ids: Vec<String>,
) -> CommandResult<()> {
    let store = store_for(&state, &state.settings()).await?;
    for id in &save_ids {
        store.delete(game_id, id).await?;
    }
    let newest_left = store.list(game_id).await?.into_iter().next().map(|v| v.id);
    tracing::info!(game_id, deleted = ?save_ids, "deleted save versions");
    state
        .library()
        .update_record(game_id, move |record| {
            save_sync::forget_versions(&mut record.saves, &save_ids, newest_left)
        })
        .await;
    Ok(())
}

/// Keeps a version safe from the store pruning old versions, or lets it be pruned again.
#[tauri::command]
pub async fn set_save_locked(
    state: State<'_, AppState>,
    game_id: i64,
    save_id: String,
    locked: bool,
) -> CommandResult<()> {
    let store = store_for(&state, &state.settings()).await?;
    Ok(store.set_locked(game_id, &save_id, locked).await?)
}

/// Deletes every stored save, for every game, as the server's saves page can.
#[tauri::command]
pub async fn delete_all_saves(state: State<'_, AppState>) -> CommandResult<u32> {
    let store = store_for(&state, &state.settings()).await?;
    let deleted = store.delete_all().await?;
    let mut by_game: HashMap<i64, Vec<String>> = HashMap::new();
    for version in &deleted {
        by_game
            .entry(version.game_id)
            .or_default()
            .push(version.id.clone());
    }
    tracing::info!(
        games = by_game.len(),
        versions = deleted.len(),
        "deleted every stored save"
    );
    for (game_id, ids) in by_game {
        state
            .library()
            .update_record(game_id, move |record| {
                save_sync::forget_versions(&mut record.saves, &ids, None)
            })
            .await;
    }
    Ok(u32::try_from(deleted.len()).unwrap_or(u32::MAX))
}

/// Backs up and uploads. The result includes a conflict, which the UI then resolves.
#[tauri::command]
pub async fn backup_saves(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    force: bool,
) -> CommandResult<SaveSyncState> {
    do_backup(&app, &state, game_id, force, None)
        .await
        .inspect_err(|e| tracing::error!(game_id, error = %e, "backing up saves failed"))
}

async fn do_backup(
    app: &AppHandle,
    state: &AppState,
    game_id: i64,
    force: bool,
    watch: Option<&SyncWatch>,
) -> CommandResult<SaveSyncState> {
    let _profile = state.account.read().await;
    let _files = state.file_moves.read().await;
    ensure_installation_id(state).await?;
    let settings = state.settings();
    let context = context(state, game_id).await?;
    let title = match resolve_saves(app, state, &context).await?.require_title() {
        Ok(title) => title,
        Err(unmatched) => return Ok(unmatched),
    };

    if let Some(watch) = watch {
        watch.step(SaveSyncPhase::Scanning);
    }
    let scan = back_up(app, state, &context, &title).await?;
    let title = scan.title.clone();
    if scan.captured == 0 {
        // Not an error, but the user pressed a button and deserves to hear it found nothing.
        tracing::warn!(
            game_id,
            title,
            matched = scan.matched,
            "no saves were captured"
        );
        let next = SaveSyncState::NothingToBackUp {
            title,
            known: scan.matched,
        };
        emit_state(app, game_id, &next);
        return Ok(next);
    }

    // The preview now compares against this backup, including when its upload fails.
    state
        .library()
        .update_record(game_id, |r| r.saves.unpublished = true)
        .await;
    // Gameyfin refuses saves for a game it no longer has; a folder or WebDAV takes them.
    let refused = context.unlisted && settings.save_backend == SaveBackend::Server;
    if refused || watch.is_some_and(SyncWatch::skipped) {
        tracing::info!(
            game_id,
            refused,
            "not uploading; the backup stays on this PC"
        );
        if refused {
            state
                .library()
                .update_record(game_id, |r| r.saves.upload_pending = false)
                .await;
        }
        return Ok(SaveSyncState::LocalNewer {
            local_at: context.record_saves.last_backup_at.clone(),
        });
    }
    if let Some(watch) = watch {
        watch.committed(SaveSyncPhase::Uploading);
    }
    write_carried(&context).await;
    let sync = sync_for(state, &context, &settings).await?;
    let here = context.here(&settings);
    let versions = sync.versions(game_id).await?;
    let base = context.record_saves.last_synced_save_id.clone();
    // Saves from a system that does not restore here are that system's line, not a conflict.
    let force = force || save_sync::passes_other_systems(&versions, base.as_deref(), &here);
    let outcome = sync
        .upload(game_id, base, context.platform(), Some(title), force)
        .await?;
    // The store answered, so nothing is left to retry, whatever it said.
    if context.record_saves.upload_pending {
        state
            .library()
            .update_record(game_id, |r| r.saves.upload_pending = false)
            .await;
    }
    let hash = staged_hash(&context).await;

    let next = match outcome {
        UploadOutcome::Stored(version) => {
            record_sync(state, game_id, Some(version.id), hash, context.platform()).await;
            SaveSyncState::InSync {
                last_synced_at: version.created_at,
            }
        }
        UploadOutcome::Unchanged => {
            record_sync(state, game_id, None, hash, context.platform()).await;
            SaveSyncState::InSync {
                last_synced_at: context.record_saves.last_backup_at.clone(),
            }
        }
        // Judged against what restores here, so "keep the other save" never offers one that cannot.
        UploadOutcome::Conflict { remote, .. } => {
            let platform = platform_of(&remote);
            let usable = if save_sync::restorable_here(&remote, &here) {
                Some(remote)
            } else {
                let newest = save_sync::newest_usable(&versions, &here);
                newest.cloned().map(Box::new)
            };
            match usable {
                Some(remote) => SaveSyncState::Conflict {
                    local_at: Some(crate::ipc::now_iso8601()),
                    remote,
                },
                None => SaveSyncState::PlatformMismatch {
                    local: context.platform(),
                    remote: platform,
                },
            }
        }
    };
    emit_state(app, game_id, &next);
    Ok(next)
}

fn platform_of(version: &SaveVersion) -> SavePlatform {
    version.platform.parse().unwrap_or(SavePlatform::Unknown)
}

const NOT_FROM_HERE: &str = "That save was made on another system and does not restore onto this \
     PC by itself. Use Set folders to map its folders on each PC, then turn on Use saves from \
     other systems.";

#[cfg(windows)]
const NOTHING_RESTORED: &str = "The save could not be put back: it holds nothing this PC can use.";
#[cfg(not(windows))]
const NOTHING_RESTORED: &str = "The save could not be put back: it holds nothing this PC can use. \
     A save kept in the Windows registry only restores on Windows.";

/// What a restore did: "in sync" alone does not say the save was just put back, or where.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RestoreReport {
    pub state: SaveSyncState,
    pub files: u32,
    /// Where the files went, leaving out folders nested in another.
    pub folders: Vec<String>,
    /// When the restored version was saved, and on which device.
    pub saved_at: Option<String>,
    pub device: Option<String>,
}

impl RestoreReport {
    /// A restore that wrote nothing, with the state saying why.
    fn untouched(state: SaveSyncState) -> Self {
        Self {
            state,
            files: 0,
            folders: Vec::new(),
            saved_at: None,
            device: None,
        }
    }
}

#[tauri::command]
pub async fn restore_saves(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    save_id: Option<String>,
) -> CommandResult<RestoreReport> {
    do_restore(&app, &state, game_id, save_id, None)
        .await
        .inspect_err(|e| tracing::error!(game_id, error = %e, "restoring saves failed"))
}

async fn do_restore(
    app: &AppHandle,
    state: &AppState,
    game_id: i64,
    save_id: Option<String>,
    watch: Option<&SyncWatch>,
) -> CommandResult<RestoreReport> {
    let _profile = state.account.read().await;
    let _files = state.file_moves.read().await;
    let settings = state.settings();
    let context = context(state, game_id).await?;
    let title = match resolve_saves(app, state, &context).await?.require_title() {
        Ok(title) => title,
        Err(unmatched) => return Ok(RestoreReport::untouched(unmatched)),
    };
    let sync = sync_for(state, &context, &settings).await?;

    let versions = sync.versions(game_id).await?;
    let here = context.here(&settings);
    // Based on the newest, or the next launch would restore that right over it.
    let newest_id = save_sync::newest_usable(&versions, &here).map(|v| v.id.clone());
    let version = match save_id {
        Some(id) => versions
            .into_iter()
            .find(|v| v.id == id)
            .ok_or_else(|| CommandError::msg("That save version is gone."))?,
        None => match save_sync::newest_usable(&versions, &here) {
            Some(version) => version.clone(),
            None if versions.is_empty() => {
                return Err(CommandError::msg("There is no stored save yet."))
            }
            None => return Err(CommandError::msg(NOT_FROM_HERE)),
        },
    };
    // Its files would land where this game does not look, and the restore would call it a success.
    if !save_sync::restorable_here(&version, &here) {
        return Err(CommandError::msg(NOT_FROM_HERE));
    }
    if let Some(watch) = watch {
        watch.step(SaveSyncPhase::Downloading);
    }
    sync.fetch(game_id, &version.id).await?;
    adopt_carried(state, &context).await;

    // The last moment a stop costs nothing: no file of the game's was touched yet.
    if watch.is_some_and(SyncWatch::skipped) {
        tracing::info!(game_id, "the restore was skipped before it started");
        return Ok(RestoreReport::untouched(SaveSyncState::RemoteNewer {
            remote_at: version.created_at,
            device: version.device_name,
        }));
    }
    if let Some(watch) = watch {
        watch.committed(SaveSyncPhase::Restoring);
    }
    let unplaced = unplaced_dir(&context);
    let _ = tokio::fs::remove_dir_all(&unplaced).await;
    let ludusavi = ludusavi_for(app, state, &context).await?;
    let restored = restore_staged(state, &context, &ludusavi, &title, &version, false).await?;
    drop(ludusavi);

    // Ludusavi calls these handled, but in a Flatpak they land in scratch space.
    let misplaced: Vec<&str> = restored
        .games
        .values()
        .flat_map(|game| game.misplaced(gameyfin_saves::config::SYNTHETIC_ROOT))
        .map(|(path, _)| path)
        .collect();
    if !misplaced.is_empty() {
        tracing::warn!(
            game_id,
            ?misplaced,
            "the restore could not place every file"
        );
        return Err(CommandError::msg(format!(
            "The save could not be put back: {} of its files have nowhere to go on this PC. \
             Set its folders under Saves, then restore it again.",
            misplaced.len()
        )));
    }

    let registry_failures = restored
        .games
        .values()
        .flat_map(|game| game.registry.values())
        .filter(|entry| entry.failed)
        .count();
    if registry_failures > 0 {
        return Err(CommandError::msg(format!(
            "The save could not be put back: {registry_failures} of its registry entries could \
             not be written."
        )));
    }

    let (set_aside, placed): (Vec<&str>, Vec<&str>) = restored
        .games
        .values()
        .flat_map(|game| game.placed())
        .partition(|path| Path::new(path).starts_with(&unplaced));
    if !set_aside.is_empty() {
        tracing::info!(
            game_id,
            files = set_aside.len(),
            folder = %unplaced.display(),
            "set aside files kept in another PC's Linux home"
        );
        if placed.is_empty() {
            return Err(CommandError::msg(
                "The save could not be put back: all of its files were kept in another PC's \
                 Linux home, which this game does not use here. Set its folders under Saves, \
                 then restore it again.",
            ));
        }
    }
    let in_registry = keeps_registry(&restored);
    // Ludusavi calls this a success, and recording it as one would bury the stored save.
    if placed.is_empty() && !in_registry {
        return Err(CommandError::msg(NOTHING_RESTORED));
    }
    let report = RestoreReport {
        state: SaveSyncState::InSync {
            last_synced_at: version.created_at.clone(),
        },
        files: u32::try_from(placed.len()).unwrap_or(u32::MAX),
        folders: gameyfin_saves::api::folders_of(placed),
        saved_at: version.created_at,
        device: version.device_name,
    };
    tracing::info!(
        game_id,
        files = report.files,
        folders = ?report.folders,
        "save restored"
    );

    let hash = staged_hash(&context).await;
    let base = newest_id.or(Some(version.id));
    record_sync(state, game_id, base, hash, context.platform()).await;
    emit_state(app, game_id, &report.state);
    Ok(report)
}

#[tauri::command]
pub async fn resolve_save_conflict(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    choice: ConflictChoice,
) -> CommandResult<SaveSyncState> {
    match choice {
        ConflictChoice::KeepLocal => do_backup(&app, &state, game_id, true, None).await,
        // The other save is locked first, so cleaning up old versions can never take it.
        ConflictChoice::KeepBoth => {
            lock_newest_usable(&state, game_id).await?;
            do_backup(&app, &state, game_id, true, None).await
        }
        ConflictChoice::KeepRemote => do_restore(&app, &state, game_id, None, None)
            .await
            .map(|report| report.state),
    }
}

async fn lock_newest_usable(state: &AppState, game_id: i64) -> CommandResult<()> {
    let settings = state.settings();
    let context = context(state, game_id).await?;
    let store = store_for(state, &settings).await?;
    let versions = store.list(game_id).await?;
    if let Some(other) = save_sync::newest_usable(&versions, &context.here(&settings)) {
        store.set_locked(game_id, &other.id, true).await?;
    }
    Ok(())
}

/// Searches the manifest, for a game listed under a name nobody would predict.
#[tauri::command]
pub async fn search_save_titles(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    query: String,
) -> CommandResult<Vec<String>> {
    let query = query.trim().to_string();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let context = context(&state, game_id).await?;
    let ludusavi = ludusavi_for(&app, &state, &context).await?;
    let found = ludusavi
        .find(&gameyfin_saves::GameQuery::Title {
            title: query,
            normalized: false,
            fuzzy: true,
        })
        .await
        .context("could not search for that game")?;

    // Best score first, so the likeliest answer is under the cursor.
    let mut matches: Vec<(String, f64)> = found
        .games
        .into_iter()
        .map(|(title, game)| (title, game.score.unwrap_or(0.0)))
        .collect();
    matches.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(matches.into_iter().map(|(title, _)| title).collect())
}

/// Records the title a user picked for a game Ludusavi could not identify.
#[tauri::command]
pub async fn set_save_title(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    title: Option<String>,
) -> CommandResult<SaveSyncState> {
    state
        .library()
        .update_record(game_id, move |record| {
            // Clearing the title asks for another look; setting one makes near misses moot.
            record.saves.match_attempted = title.is_some();
            record.saves.ludusavi_title = title;
            record.saves.match_candidates = Vec::new();
        })
        .await;
    state_of(&app, &state, game_id).await
}

#[tauri::command]
pub async fn set_save_mapping(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    cross_os: bool,
    redirects: Vec<(String, String)>,
    custom_paths: Vec<String>,
) -> CommandResult<SaveSyncState> {
    let paths: Vec<String> = custom_paths
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let named = !paths.is_empty();
    state
        .library()
        .update_record(game_id, move |record| {
            record.save_restore_strategy = cross_os.into();
            record.save_redirects = redirects;
            record.saves.custom_paths = paths;
            // Naming a folder answers the identification question, so try again.
            if named {
                record.saves.match_attempted = false;
                record.saves.match_candidates.clear();
            }
        })
        .await;
    state_of(&app, &state, game_id).await
}

/// This game's hand-set paths, so the dialog opens on what is configured.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavePathSettings {
    custom_paths: Vec<String>,
    redirects: Vec<(String, String)>,
    cross_os: bool,
}

#[tauri::command]
pub async fn save_paths(
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<SavePathSettings> {
    let record = state.library().record(game_id);
    Ok(SavePathSettings {
        custom_paths: record.saves.custom_paths,
        redirects: record.save_redirects,
        cross_os: record.save_restore_strategy == SaveRestoreStrategy::CrossOs,
    })
}

/// Folders worth offering to open or to browse for one game's saves.
#[derive(Debug, Default, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveLocations {
    /// Holds every game's staging directory and the packed archives beside them.
    pub saves_root: Option<String>,
    /// What the helper backs this game up into.
    pub staging: Option<String>,
    /// The Windows-side home inside the prefix, where a Proton game keeps its saves.
    pub prefix_home: Option<String>,
    /// The prefix's drive C, for a game that keeps saves beside itself instead.
    pub prefix_drive_c: Option<String>,
    pub install_dir: Option<String>,
    pub home: Option<String>,
    /// Whether this game writes saves inside its prefix, so browsing should start there.
    pub saves_in_prefix: bool,
    /// Where the helper actually found files. Only filled when asked for: it runs a scan.
    pub detected: Vec<String>,
    /// Folders named like the game in the usual save places. Filled with `detected`.
    pub suggested: Vec<String>,
}

/// Where games keep saves by convention, with how deep the game's own folder can sit.
fn save_roots(context: &GameContext) -> Vec<(PathBuf, usize)> {
    let windows_home = if context.saves_in_prefix() {
        prefix::prefix_home(&context.prefix_dir)
    } else if cfg!(windows) {
        home()
    } else {
        None
    };
    if let Some(profile) = windows_home {
        // `Documents/My Games/Studio/Game` is the deepest common layout.
        return [
            ("Documents", 3),
            ("Saved Games", 2),
            ("AppData/Roaming", 2),
            ("AppData/Local", 2),
            ("AppData/LocalLow", 2),
        ]
        .into_iter()
        .map(|(sub, depth)| (profile.join(sub), depth))
        .collect();
    }
    home()
        .map(|home| {
            if cfg!(target_os = "macos") {
                return vec![
                    (home.join("Library/Application Support"), 2),
                    (home.join("Library/Containers"), 1),
                    (home.join("Documents"), 3),
                    (home, 1),
                ];
            }
            vec![
                (home.join(".local/share"), 2),
                (home.join(".config"), 2),
                (home, 1),
            ]
        })
        .unwrap_or_default()
}

/// Containers whose names say nothing about the game, but may hide it one level down.
const GENERIC_FOLDERS: &[&str] = &[
    "mygames",
    "microsoft",
    "temp",
    "packages",
    "programs",
    "cache",
    "crashdumps",
    "unity",
    "google",
    "nvidia",
];

/// Whether a folder name is close enough to the title to offer. Both [`comparable`].
fn named_like(title: &str, folder: &str) -> bool {
    const SHORTEST: usize = 5;
    if GENERIC_FOLDERS.contains(&folder) {
        return false;
    }
    folder == title
        || (folder.len() >= SHORTEST && title.contains(folder))
        || (title.len() >= SHORTEST && folder.contains(title))
}

/// Folders under `roots` named like `title`, shallowest first. Bounded, as AppData is huge.
fn folders_named_like(title: &str, roots: &[(PathBuf, usize)]) -> Vec<String> {
    const MOST_VISITED: usize = 5000;
    const MOST_FOUND: usize = 5;
    let wanted = comparable(title);
    if wanted.len() < 3 {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut visited = 0;
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> = roots.iter().cloned().collect();
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MOST_VISITED || found.len() >= MOST_FOUND {
                return found;
            }
            // Not following links: a prefix links its folders back into the host home.
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = entry.path();
            if named_like(&wanted, &comparable(&entry.file_name().to_string_lossy())) {
                found.push(path.to_string_lossy().into_owned());
            } else if depth > 1 {
                queue.push_back((path, depth - 1));
            }
        }
    }
    found
}

/// Only folders that exist, since opening others is refused.
fn existing(path: impl AsRef<Path>) -> Option<String> {
    let path = path.as_ref();
    path.is_dir().then(|| path.to_string_lossy().into_owned())
}

/// Where a game's saves are. `probe` scans, which takes the lock, so only the dialog asks.
#[tauri::command]
pub async fn save_locations(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    probe: bool,
) -> CommandResult<SaveLocations> {
    let context = context(&state, game_id).await?;
    let mut locations = SaveLocations {
        saves_root: existing(&context.saves_root),
        staging: existing(&context.staging),
        prefix_home: prefix::prefix_home(&context.prefix_dir).and_then(existing),
        prefix_drive_c: existing(prefix::drive_c(&context.prefix_dir)),
        install_dir: existing(&context.install_dir),
        home: home().and_then(existing),
        saves_in_prefix: context.saves_in_prefix(),
        detected: Vec::new(),
        suggested: Vec::new(),
    };
    if !probe {
        return Ok(locations);
    }

    // Before identifying: an unknown game is the one that most needs a suggestion.
    let (title, roots) = (context.title.clone(), save_roots(&context));
    locations.suggested = tokio::task::spawn_blocking(move || folders_named_like(&title, &roots))
        .await
        .unwrap_or_default();

    let Ok(title) = resolve_saves(&app, &state, &context).await?.require_title() else {
        return Ok(locations);
    };
    let ludusavi = ludusavi_for(&app, &state, &context).await?;
    match ludusavi.preview(&title, &context.staging).await {
        Ok(scan) => {
            let mut folders: Vec<String> = Vec::new();
            for file in scan.games.values().flat_map(|game| game.files.keys()) {
                // The folder, not the file: it is what a file manager can be pointed at.
                let folder = Path::new(file).parent().and_then(existing);
                if let Some(folder) = folder.filter(|folder| !folders.contains(folder)) {
                    folders.push(folder);
                }
            }
            locations.detected = folders;
        }
        Err(e) => tracing::debug!(game_id, error = %e, "could not scan for save folders"),
    }
    Ok(locations)
}

/// How a find was matched to a game in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum SaveFindMatch {
    /// This game was already backed up under that title.
    Recorded,
    /// The titles are the same, give or take capitals and punctuation.
    Title,
    /// Nothing in the library answers to it.
    None,
}

/// Saves the helper found on this PC for one game.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveFind {
    /// The title the save database knows it by, which is what a backup is filed under.
    pub ludusavi_title: String,
    pub files: u32,
    pub bytes: u64,
    /// Where the files are, so the user can look before deciding.
    pub folder: Option<String>,
    pub game_id: Option<i64>,
    pub game_title: Option<String>,
    pub matched: SaveFindMatch,
    /// Whether the store already holds something for the game this was matched to.
    pub already_backed_up: bool,
}

/// A scan of the whole machine can take minutes, where one game takes seconds.
const SCAN_TIMEOUT: Duration = Duration::from_secs(3600);

/// Compares titles the way a person would: case, spacing and punctuation are not the point.
fn comparable(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Every known save on this PC. Its own config and lock, so no launch waits for it.
#[tauri::command]
pub async fn scan_this_pc(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<Vec<SaveFind>> {
    let app_config = state.config_dir();
    let binary = ludusavi_binary(&app, &app_config)?;
    let settings = state.settings();
    let _guard = state.save_scan_lock().lock_owned().await;

    let scan_config = app_config.join("ludusavi-scan");
    let staging = scan_config.join("preview");
    let mut builder = ConfigBuilder::new(&staging);
    // No redirects: a rewritten path would name a folder that is not here.
    if let Some(steam) = home().and_then(|home| gameyfin_core::steam::root(&home)) {
        builder = builder.root(
            gameyfin_saves::config::RootStore::Steam,
            steam.to_string_lossy(),
        );
    }
    // Every prefix Gameyfin has made, which is where a Windows game's saves are.
    for root in settings.library_roots() {
        let prefixes = InstallLayout::new(PathBuf::from(root)).prefixes_root();
        let Ok(entries) = std::fs::read_dir(&prefixes) else {
            continue;
        };
        for made in entries.flatten().map(|e| e.path()) {
            if prefix::drive_c(&made).is_dir() {
                builder = builder.wine_prefix(&made);
            }
        }
    }
    // The manifest is 17 MB and already downloaded; copying beats fetching it twice.
    tokio::fs::create_dir_all(&scan_config)
        .await
        .context("could not prepare the scan")?;
    let manifest = ludusavi_config_dir(&app_config).join("manifest.yaml");
    if manifest.is_file() && !scan_config.join("manifest.yaml").is_file() {
        let _ = tokio::fs::copy(&manifest, scan_config.join("manifest.yaml")).await;
    }
    builder
        .write(&scan_config)
        .await
        .context("could not configure the scan")?;

    let ludusavi = Ludusavi::with_runner(
        binary,
        &scan_config,
        Box::new(gameyfin_saves::ProcessRunner::with_timeout(SCAN_TIMEOUT)),
    )
    .auto_update_manifest(settings.save_manifest_auto_update);

    tracing::info!("scanning this PC for saves");
    let scan = ludusavi
        .preview_all(&staging)
        .await
        .context("could not scan for saves")?;

    // What the library can be matched against, without asking the helper again.
    let games = state.games().await.unwrap_or_default();
    let library = state.library();
    let mut by_recorded_title: HashMap<String, i64> = HashMap::new();
    let mut by_title: HashMap<String, i64> = HashMap::new();
    for game in games.iter() {
        if let Some(title) = library.record(game.id).saves.ludusavi_title {
            by_recorded_title.insert(title, game.id);
        }
        by_title.entry(comparable(&game.title)).or_insert(game.id);
    }

    let mut finds: Vec<SaveFind> = Vec::new();
    for (title, found) in scan.games {
        if !found.produced_data() {
            continue;
        }
        let (game_id, matched) = match by_recorded_title.get(&title) {
            Some(id) => (Some(*id), SaveFindMatch::Recorded),
            None => match by_title.get(&comparable(&title)) {
                Some(id) => (Some(*id), SaveFindMatch::Title),
                None => (None, SaveFindMatch::None),
            },
        };
        let folder = found
            .files
            .keys()
            .next()
            .and_then(|file| Path::new(file).parent())
            .map(|folder| folder.to_string_lossy().into_owned());
        finds.push(SaveFind {
            game_title: game_id
                .and_then(|id| games.iter().find(|g| g.id == id))
                .map(|game| game.title.clone()),
            already_backed_up: game_id
                .is_some_and(|id| library.record(id).saves.last_backup_hash.is_some()),
            files: found.files.len() as u32,
            bytes: found.bytes(),
            folder,
            game_id,
            matched,
            ludusavi_title: title,
        });
    }
    // The ones that can be acted on first, then alphabetically.
    finds.sort_by(|a, b| {
        (a.game_id.is_none(), comparable(&a.ludusavi_title))
            .cmp(&(b.game_id.is_none(), comparable(&b.ludusavi_title)))
    });
    tracing::info!(found = finds.len(), "scan finished");
    Ok(finds)
}

/// The name this machine would use, for the field's placeholder.
#[tauri::command]
pub async fn detected_device_name() -> CommandResult<Option<String>> {
    Ok(hostname())
}

/// Checks the configured store answers, so a wrong path is caught at setup.
#[tauri::command]
pub async fn test_save_store(state: State<'_, AppState>) -> CommandResult<String> {
    let settings = state.settings();
    let store = store_for(&state, &settings).await?;
    let description = store.describe();
    if settings.save_backend == SaveBackend::Server {
        return test_server_saves(&state, store.as_ref(), &description).await;
    }
    match store.games().await {
        Ok(games) => Ok(format!(
            "{description} is reachable, holding saves for {} game(s).",
            games.len()
        )),
        Err(e) if e.is_auth() => Err(CommandError::msg("Those credentials were refused.")),
        Err(e) => Err(CommandError::msg(format!("Could not reach it: {e}"))),
    }
}

/// Listing a real game's saves is the probe: only then does a 404 mean no save sync.
async fn test_server_saves(
    state: &AppState,
    store: &dyn SaveStore,
    description: &str,
) -> CommandResult<String> {
    let games = state.games().await?;
    let Some(game) = games.first() else {
        return Err(CommandError::msg(format!(
            "{description} is signed in, but checking needs a game to ask about. Add one and test again."
        )));
    };
    match store.list(game.id).await {
        Ok(_) => Ok(format!("{description} supports save sync.")),
        Err(ApiError::SaveSyncUnsupported { endpoint, status }) => {
            Err(CommandError::msg(format!(
                "{description} does not support save sync: {endpoint} returned HTTP {status}. Either the \
                 server predates the feature, or something in front of it answered instead of Gameyfin."
            )))
        }
        Err(ApiError::SaveSyncDisabled) => Err(CommandError::msg(format!(
            "{description} has save sync turned off. An administrator can enable it."
        ))),
        Err(e) if e.is_auth() => Err(CommandError::msg(format!(
            "{description} refused the session. Sign in again from Settings."
        ))),
        Err(e) => Err(CommandError::msg(format!("Could not reach it: {e}"))),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MigrationProgress {
    done: usize,
    total: usize,
}

/// Copies saves from another store. Skips what is there, so a failed run can be repeated.
#[tauri::command]
pub async fn migrate_saves(
    app: AppHandle,
    state: State<'_, AppState>,
    from: SaveBackend,
    all_versions: bool,
) -> CommandResult<gameyfin_core::save_migration::MigrationSummary> {
    let settings = state.settings();
    let to = settings.save_backend;
    if from == to {
        return Err(CommandError::msg(
            "Saves are kept there already. Pick another place to copy from.",
        ));
    }
    let source = store_of(&state, &settings, from).await?;
    let destination = store_of(&state, &settings, to).await?;
    let scratch = state.config_dir().join("migration");
    tracing::info!(
        from = source.describe(),
        to = destination.describe(),
        all_versions,
        "migrating saves"
    );

    let mut throttle = crate::progress::Throttle::new(200);
    let summary = gameyfin_core::save_migration::migrate(
        source.as_ref(),
        destination.as_ref(),
        &scratch,
        &state.config_dir().join("copied-saves.json"),
        all_versions,
        |done, total| {
            if throttle.ready() || done == total {
                let _ = app.emit("save-migration-progress", MigrationProgress { done, total });
            }
        },
    )
    .await
    .context("Migration failed")?;
    tracing::info!(?summary, "migration finished");
    Ok(summary)
}

/// The version bundled with this build, read from the sidecar rather than assumed.
async fn bundled_version(app: &AppHandle) -> Option<String> {
    let binary = crate::sidecar::bundled(app, "ludusavi")?;
    let mut command = tokio::process::Command::new(&binary);
    command.arg("--version").stdin(std::process::Stdio::null());
    // Without this the settings screen flashes a console window every time it opens.
    #[cfg(windows)]
    {
        command.creation_flags(gameyfin_core::process::CREATE_NO_WINDOW);
    }
    let output = command.output().await.ok()?;
    // "ludusavi 0.31.0", against releases tagged with a leading v.
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text.split_whitespace().nth(1)?;
    Some(format!("v{}", version.trim_start_matches('v')))
}

/// How many past versions of the save helper are offered.
const SAVE_TOOL_CHOICES: usize = 10;

#[tauri::command]
pub async fn save_tool_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<save_tool::SaveToolStatus> {
    let config_dir = state.config_dir();
    // An unreachable feed must not stop the screen showing what is installed.
    let releases = save_tool::releases(&state.http(), SAVE_TOOL_CHOICES)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not check for a save helper update");
            Vec::new()
        });
    Ok(save_tool::SaveToolStatus {
        manifest: save_tool::manifest_info(&ludusavi_config_dir(&config_dir)),
        installed: save_tool::installed(&config_dir),
        bundled: bundled_version(&app).await,
        available: releases.iter().map(|r| r.version.clone()).collect(),
        latest: releases.into_iter().next(),
    })
}

/// Fetches the game database if there is none yet, so the first backup does not wait on 17 MB.
pub async fn ensure_manifest(app: AppHandle) {
    let state = app.state::<AppState>();
    let app_config = state.config_dir();
    let config_dir = ludusavi_config_dir(&app_config);
    if save_tool::manifest_info(&config_dir).is_some() {
        return;
    }
    let Ok(binary) = ludusavi_binary(&app, &app_config) else {
        return;
    };
    if tokio::fs::create_dir_all(&config_dir).await.is_err() {
        return;
    }
    let _guard = state.ludusavi_lock().lock_owned().await;
    tracing::info!("downloading the save database for the first time");
    // Unforced: this is the first copy, so there is nothing too recent to replace.
    match Ludusavi::new(binary, &config_dir)
        .update_manifest(false)
        .await
    {
        Ok(()) => {
            let _ = app.emit("save-tool-changed", ());
        }
        // Not fatal: Ludusavi fetches it on first use anyway, just less conveniently.
        Err(e) => tracing::warn!(error = %e, "could not download the save database"),
    }
}

/// The database changes far more often than the helper, so it has its own button.
#[tauri::command]
pub async fn update_save_manifest(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<save_tool::ManifestInfo> {
    let app_config = state.config_dir();
    let config_dir = ludusavi_config_dir(&app_config);
    tokio::fs::create_dir_all(&config_dir)
        .await
        .context("could not prepare the helper")?;
    // Serialised with every other run: two helpers on one config directory deadlock.
    let _guard = state.ludusavi_lock().lock_owned().await;
    // Forced, because Ludusavi otherwise skips any check made in the last 24 hours.
    Ludusavi::new(ludusavi_binary(&app, &app_config)?, &config_dir)
        .update_manifest(true)
        .await
        .context("Could not update the game database")?;

    let info = save_tool::manifest_info(&config_dir)
        .ok_or_else(|| CommandError::msg("The game database is still missing after the update."))?;
    let _ = app.emit("save-tool-changed", ());
    Ok(info)
}

/// Installs a version of the helper, or the newest when none is named.
#[tauri::command]
pub async fn install_save_tool(
    app: AppHandle,
    state: State<'_, AppState>,
    version: Option<String>,
) -> CommandResult<save_tool::InstalledSaveTool> {
    let releases = save_tool::releases(&state.http(), SAVE_TOOL_CHOICES)
        .await
        .context("could not look up the save helper")?;
    let release = match &version {
        Some(wanted) => releases.into_iter().find(|r| &r.version == wanted),
        None => releases.into_iter().next(),
    }
    .ok_or_else(|| CommandError::msg("That save helper version was not found."))?;

    tracing::info!(version = %release.version, "installing the save helper");
    let downloader = gameyfin_core::Downloader::new(state.transfer_http());
    let installed = save_tool::install(
        &state.config_dir(),
        &release,
        &downloader,
        crate::progress::emitter(&app, "save-tool-progress", None),
    )
    .await
    .context("could not install it")?;
    let _ = app.emit("save-tool-changed", ());
    Ok(installed)
}

/// Drops a user-installed helper, falling back to the bundled one.
#[tauri::command]
pub async fn remove_save_tool(app: AppHandle, state: State<'_, AppState>) -> CommandResult<()> {
    save_tool::remove(&state.config_dir())
        .await
        .context("could not remove it")?;
    let _ = app.emit("save-tool-changed", ());
    Ok(())
}

/// A stored version offered on a first start, and whether it restores on this PC.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OfferedSave {
    pub version: SaveVersion,
    pub restorable: bool,
}

/// The stored saves offered on the first start of a game on this PC, newest first.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavePullOffer {
    pub game_id: i64,
    pub title: String,
    pub versions: Vec<OfferedSave>,
    /// Whether this PC already has save files for the game, which a restore replaces.
    pub local_saves: bool,
    /// When those files last changed, shown beside the stored saves' dates.
    pub local_at: Option<String>,
    /// How many files and bytes, so a fresh default save stands out against a real one.
    pub local_files: u32,
    #[ts(type = "number")]
    pub local_bytes: u64,
    /// Whether some of it is in the Windows registry, which has no files to count.
    pub local_registry: bool,
}

/// Every stored version to offer, or None when not one of them restores on this PC.
async fn pull_offer(
    state: &AppState,
    game_id: i64,
    title: &str,
    local: Option<&LocalFiles>,
) -> CommandResult<Option<SavePullOffer>> {
    let versions = offered_saves(state, game_id).await?;
    if !versions.iter().any(|offered| offered.restorable) {
        return Ok(None);
    }
    Ok(Some(SavePullOffer {
        game_id,
        title: title.to_string(),
        versions,
        // An unreadable scan counts as saves present, so the prompt warns before replacing.
        local_saves: local.is_none_or(|local| local.present),
        local_at: local.and_then(|local| local.newest_at.clone()),
        local_files: local.map_or(0, |local| local.files),
        local_bytes: local.map_or(0, |local| local.bytes),
        local_registry: local.is_some_and(|local| local.in_registry),
    }))
}

/// Both PCs moved since the last sync, so the user is asked. The dialog then starts the game.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveConflictPrompt {
    pub game_id: i64,
    pub title: String,
    pub moment: SyncMoment,
    pub local_at: Option<String>,
    pub remote: SaveVersion,
}

/// Hands a conflict to the dialog, closing the progress window first: two at once is one too many.
fn ask_about_conflict(app: &AppHandle, watch: &SyncWatch, state: &SaveSyncState) -> bool {
    let SaveSyncState::Conflict { local_at, remote } = state else {
        return false;
    };
    watch.finish(SaveSyncPhase::Asking);
    let _ = app.emit(
        "save-conflict",
        SaveConflictPrompt {
            game_id: watch.game_id,
            title: watch.title.clone(),
            moment: watch.moment,
            local_at: local_at.clone(),
            remote: (**remote).clone(),
        },
    );
    true
}

/// How long a launch waits on the save check. Dropping the check stops its Ludusavi run too.
const LAUNCH_CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// What [`before_launch`] decided the launch should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchGate {
    Proceed,
    /// The dialog starts the game once answered, so launching here would race the restore.
    AwaitingSaveDecision,
}

/// Restores a newer save before the start. Only a failed restore holds the game.
pub async fn before_launch(app: &AppHandle, state: &AppState, game_id: i64) -> LaunchGate {
    // Left by a start that failed or ended at once, it would keep this session from uploading.
    crate::state::lock(&state.unsynced_sessions()).remove(&game_id);
    let settings = state.settings();
    if !settings.save_sync_enabled || !settings.sync_saves_on_launch {
        return LaunchGate::Proceed;
    }
    // Answered in the first-start prompt a moment ago, which settled the save already.
    let answered = crate::state::lock(&state.answered_offers()).remove(&game_id);
    if answered.is_some_and(|at| at.elapsed() < Duration::from_secs(120)) {
        return LaunchGate::Proceed;
    }
    let title = state.title(game_id).await;
    // On the row, so a check too quick for the window still shows the launch is under way.
    state.library().set_activity(
        game_id,
        crate::library_state::Activity::preparing("Checking saves"),
    );
    crate::ipc::notify_state(app, game_id);
    let watch = SyncWatch::new(app, state, game_id, title.clone(), SyncMoment::Launch);
    watch.step(SaveSyncPhase::Checking);

    // The check only reads, so a Skip drops it right away instead of waiting for it to finish.
    let checked = tokio::select! {
        checked = tokio::time::timeout(LAUNCH_CHECK_TIMEOUT, state_at_launch(app, state, game_id)) => checked,
        () = watch.skip_pressed() => {
            tracing::info!(game_id, "the save check was skipped; starting with this PC's");
            watch.finish(SaveSyncPhase::Skipped);
            return LaunchGate::Proceed;
        }
    };
    let view = match checked {
        Ok(Ok(view)) => view,
        Ok(Err(e)) if unreachable(&e) => {
            tracing::info!(game_id, error = %e, "saves are out of reach; playing with this PC's");
            watch.finish(SaveSyncPhase::Offline);
            return LaunchGate::Proceed;
        }
        Ok(Err(e)) => {
            tracing::warn!(game_id, error = %e, "could not check saves before launch");
            watch.fail(e);
            return LaunchGate::Proceed;
        }
        Err(_) => {
            tracing::warn!(
                game_id,
                seconds = LAUNCH_CHECK_TIMEOUT.as_secs(),
                "checking saves took too long; starting with this PC's"
            );
            watch.fail("Checking saves took too long, so the game started with this PC's saves.");
            return LaunchGate::Proceed;
        }
    };

    // A first start with no save files here has nothing to lose, so it restores unasked.
    let empty_here = matches!(view.state, SaveSyncState::RemoteNewer { .. })
        && view.local.as_ref().is_some_and(|local| !local.present);
    match (view.first_start, view.newest.as_ref()) {
        (Some(save_sync::FirstStart::Ask), Some(_)) if empty_here => {}
        (Some(save_sync::FirstStart::KeepLocal), _) => {
            tracing::info!(
                game_id,
                "keeping this PC's save, as chosen for this version"
            );
            watch.finish(SaveSyncPhase::KeptLocal);
            return LaunchGate::Proceed;
        }
        (Some(save_sync::FirstStart::Ask), Some(newest)) => {
            match adopt_if_identical(app, state, game_id, newest).await {
                Ok(true) => {
                    tracing::info!(
                        game_id,
                        "this PC already has the stored save; nothing to ask"
                    );
                    watch.finish(SaveSyncPhase::Done {
                        state: SaveSyncState::InSync {
                            last_synced_at: newest.created_at.clone(),
                        },
                    });
                    return LaunchGate::Proceed;
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(game_id, error = %e, "could not compare this PC's save with the stored one")
                }
            }
            match pull_offer(state, game_id, &title, view.local.as_ref()).await {
                Ok(Some(offer)) => {
                    tracing::info!(
                        game_id,
                        versions = offer.versions.len(),
                        "first start here; asking which save to use"
                    );
                    // Closes this window first, so there are not two dialogs about one save.
                    watch.finish(SaveSyncPhase::Asking);
                    let _ = app.emit("save-pull-offer", offer);
                    return LaunchGate::AwaitingSaveDecision;
                }
                // None of them restores on this platform, and the state says why.
                Ok(None) => {
                    watch.finish(SaveSyncPhase::Done {
                        state: view.state.clone(),
                    });
                    return LaunchGate::Proceed;
                }
                Err(e) => {
                    tracing::warn!(game_id, error = %e, "could not list the saves to offer");
                    watch.fail(e);
                    return LaunchGate::Proceed;
                }
            }
        }
        _ => match &view.state {
            SaveSyncState::RemoteNewer { .. } => {}
            // Playing on would only move this PC further from the other, so it is settled first.
            conflict @ SaveSyncState::Conflict { .. } => {
                tracing::info!(game_id, "both PCs played since the last sync; asking first");
                emit_state(app, game_id, conflict);
                ask_about_conflict(app, &watch, conflict);
                return LaunchGate::AwaitingSaveDecision;
            }
            other => {
                if save_sync::needs_attention(other) {
                    tracing::info!(game_id, "save needs a decision before it can be restored");
                    emit_state(app, game_id, other);
                }
                watch.finish(SaveSyncPhase::Done {
                    state: other.clone(),
                });
                return LaunchGate::Proceed;
            }
        },
    }

    if watch.skipped() {
        crate::state::lock(&state.unsynced_sessions()).insert(game_id);
        watch.finish(SaveSyncPhase::Skipped);
        return LaunchGate::Proceed;
    }
    match do_restore(app, state, game_id, None, Some(&watch)).await {
        // Skipped after the download: the game starts without the newer save.
        Ok(RestoreReport {
            state: SaveSyncState::RemoteNewer { .. },
            ..
        }) => {
            crate::state::lock(&state.unsynced_sessions()).insert(game_id);
            watch.finish(SaveSyncPhase::Skipped);
        }
        Ok(RestoreReport {
            state: SaveSyncState::InSync { .. },
            files,
            folders,
            saved_at,
            device,
        }) => watch.finish(SaveSyncPhase::Restored {
            files,
            folders,
            saved_at,
            device,
        }),
        // Nothing was written, and the state says why.
        Ok(report) => watch.finish(SaveSyncPhase::Done {
            state: report.state,
        }),
        Err(e) => {
            tracing::warn!(game_id, error = %e, "could not restore the save before launch");
            // Playing on would upload the older save over the newer, so ask first.
            watch.hold(e.to_string());
            return LaunchGate::AwaitingSaveDecision;
        }
    }
    LaunchGate::Proceed
}

/// Takes the stored version as synced when Ludusavi finds this PC's files equal to it.
async fn adopt_if_identical(
    app: &AppHandle,
    state: &AppState,
    game_id: i64,
    version: &SaveVersion,
) -> CommandResult<bool> {
    let settings = state.settings();
    let context = context(state, game_id).await?;
    let Ok(title) = resolve_saves(app, state, &context).await?.require_title() else {
        return Ok(false);
    };
    sync_for(state, &context, &settings)
        .await?
        .fetch(game_id, &version.id)
        .await?;
    let ludusavi = ludusavi_for(app, state, &context).await?;
    let preview = restore_staged(state, &context, &ludusavi, &title, version, true).await?;
    drop(ludusavi);
    let same = !preview.games.is_empty() && preview.games.values().all(|g| g.already_restored());
    if same {
        let hash = staged_hash(&context).await;
        record_sync(
            state,
            game_id,
            Some(version.id.clone()),
            hash,
            context.platform(),
        )
        .await;
        emit_state(
            app,
            game_id,
            &SaveSyncState::InSync {
                last_synced_at: version.created_at.clone(),
            },
        );
    }
    Ok(same)
}

/// Records the first-start answer. Keeping this PC's save builds on the newest, so no conflict.
#[tauri::command]
pub async fn answer_save_pull_offer(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    save_id: Option<String>,
) -> CommandResult<()> {
    if let Some(save_id) = save_id {
        let report = do_restore(&app, &state, game_id, Some(save_id), None).await?;
        let SaveSyncState::InSync { .. } = report.state else {
            return Err(CommandError::msg(
                "Gameyfin does not know where this game keeps its saves yet. Choose the game \
                 under Saves, then restore it from there.",
            ));
        };
        state
            .library()
            .update_record(game_id, |r| r.saves.pull_offer_declined = None)
            .await;
        crate::state::lock(&state.answered_offers()).insert(game_id, Instant::now());
        // In the window a launch restore uses, so where the save went is said the same way.
        SyncWatch::new(
            &app,
            &state,
            game_id,
            state.title(game_id).await,
            SyncMoment::Launch,
        )
        .finish(SaveSyncPhase::Restored {
            files: report.files,
            folders: report.folders,
            saved_at: report.saved_at,
            device: report.device,
        });
        return Ok(());
    }
    let settings = state.settings();
    let context = context(&state, game_id).await?;
    let versions = store_for(&state, &settings).await?.list(game_id).await?;
    let newest =
        save_sync::newest_usable(&versions, &context.here(&settings)).map(|v| v.id.clone());
    state
        .library()
        .update_record(game_id, move |r| {
            r.saves.last_synced_save_id = newest.clone();
            r.saves.pull_offer_declined = newest;
        })
        .await;
    // Stored before anything is played on it. If it fails, the next upload tries again.
    if let Err(e) = do_backup(&app, &state, game_id, false, None).await {
        tracing::warn!(game_id, error = %e, "could not back up the save kept on this PC");
    }
    crate::state::lock(&state.answered_offers()).insert(game_id, Instant::now());
    Ok(())
}

pub async fn after_exit(app: &AppHandle, state: &AppState, game_id: i64) {
    let settings = state.settings();
    if !settings.save_sync_enabled || !settings.sync_saves_on_exit {
        return;
    }
    let watch = SyncWatch::new(
        app,
        state,
        game_id,
        state.title(game_id).await,
        SyncMoment::Exit,
    );
    watch.step(SaveSyncPhase::Checking);

    // Uploading now would bury the newer save under what was played without it.
    if crate::state::lock(&state.unsynced_sessions()).remove(&game_id) {
        tracing::info!(
            game_id,
            "not uploading a session that started without the newer save"
        );
        watch.finish(SaveSyncPhase::Skipped);
        return;
    }

    // Many servers predate save sync, so one request spares a pointless backup.
    if settings.save_backend == SaveBackend::Server {
        if let Ok(store) = store_for(state, &settings).await {
            let listed = store.list(game_id).await;
            if let Some(state) = listed.err().as_ref().and_then(unavailable) {
                return watch.finish(SaveSyncPhase::Done { state });
            }
        }
    }
    match do_backup(app, state, game_id, false, Some(&watch)).await {
        Ok(next) => {
            if save_sync::needs_attention(&next) {
                tracing::info!(game_id, "save upload needs a decision");
            }
            if !ask_about_conflict(app, &watch, &next) {
                watch.finish(SaveSyncPhase::Done { state: next });
            }
        }
        Err(e) if unreachable(&e) => {
            tracing::info!(game_id, error = %e, "saves are out of reach; the upload waits");
            state
                .library()
                .update_record(game_id, |r| r.saves.upload_pending = true)
                .await;
            watch.finish(SaveSyncPhase::Offline);
        }
        Err(e) => {
            tracing::warn!(game_id, error = %e, "could not back up the save after playing");
            watch.fail(e);
        }
    }
}

/// Whether nobody answered, which a retry fixes, as opposed to an answer the user has to read.
fn unreachable(error: &CommandError) -> bool {
    match error {
        CommandError::NotConnected => true,
        CommandError::Api(e) => e.is_unreachable(),
        CommandError::Message(_) => false,
    }
}

/// How long after starting the first retry waits, so it does not crowd the window opening.
const RETRY_FIRST: Duration = Duration::from_secs(60);
const RETRY_EVERY: Duration = Duration::from_secs(10 * 60);

/// Uploads what offline play left. Unforced, so another PC's save still means a conflict.
pub async fn retry_pending_uploads(app: AppHandle) {
    tokio::time::sleep(RETRY_FIRST).await;
    loop {
        let state = app.state::<AppState>();
        let account = state.account.read().await;
        let settings = state.settings();
        // Known to be out of reach: scanning now would only keep the game from starting.
        let out_of_reach = settings.save_backend == SaveBackend::Server && state.is_unreachable();
        if settings.has_session()
            && settings.save_sync_enabled
            && settings.sync_saves_on_exit
            && !out_of_reach
        {
            for game_id in state.library().pending_uploads() {
                // Mid-session saves are not finished; the exit uploads them anyway.
                let Some(claim) = state.library().claim_in_background(
                    game_id,
                    crate::library_state::Activity::preparing("Retrying save upload"),
                ) else {
                    continue;
                };
                if !state.library().record(game_id).saves.upload_pending {
                    continue;
                }
                // Told both ways, or Play would look ready and do nothing.
                crate::ipc::notify_state(&app, game_id);
                let retried = do_backup(&app, &state, game_id, false, None).await;
                drop(claim);
                crate::ipc::notify(&app);
                match retried {
                    Ok(next) => {
                        tracing::info!(game_id, ?next, "uploaded a save left from playing offline");
                        if save_sync::needs_attention(&next) {
                            let title = state.title(game_id).await;
                            let route = Some("/saves".to_string());
                            crate::notify::save_choice_needed(&app, game_id, &title, route).await;
                        }
                    }
                    // Still out of reach: the rest would only fail the same way.
                    Err(e) if unreachable(&e) => break,
                    Err(e) => {
                        tracing::warn!(game_id, error = %e, "a waiting upload failed; not retrying it");
                        let title = state.title(game_id).await;
                        crate::notify::save_sync_failed(&app, game_id, &title, &e.to_string())
                            .await;
                        state
                            .library()
                            .update_record(game_id, |r| {
                                r.saves.unpublished = true;
                                r.saves.upload_pending = false;
                            })
                            .await;
                        emit_state(
                            &app,
                            game_id,
                            &SaveSyncState::Failed {
                                message: e.to_string(),
                            },
                        );
                    }
                }
            }
        }
        drop(account);
        tokio::time::sleep(RETRY_EVERY).await;
    }
}

/// Generates this installation's id on first use, so the store can name the device.
pub async fn ensure_installation_id(state: &AppState) -> CommandResult<()> {
    if state.settings().installation_id.is_some() {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    state.set_settings(|s| s.installation_id = Some(id)).await
}

/// Not on Windows: these are about telling Proton games from native ones.
#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gameyfin-saves-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn scan(json: &str) -> ApiOutput<ScanGame> {
        serde_json::from_str(json).unwrap()
    }

    /// Two installed games, the save folder as the store, and no catalogue: a start offline.
    async fn offline_with_a_save_folder(name: &str) -> (PathBuf, PathBuf, AppState) {
        let base = scratch(name);
        let store = base.join("store");
        std::fs::create_dir_all(&store).unwrap();
        let state = AppState::default();
        state.set_config_dir(base.join("config"));
        crate::state::write_settings_for_test(&state, |s| {
            s.set_library_roots(vec![base.display().to_string()]);
            s.save_sync_enabled = true;
            s.save_backend = SaveBackend::Folder;
            s.save_folder = Some(store.display().to_string());
        });
        for (id, title) in [(1, "Celeste"), (2, "Hades")] {
            let dir = InstallLayout::new(&base).install_dir(id, title);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("game.exe"), b"data").unwrap();
            let install = |r: &mut GameRecord| r.install_dir = Some(dir);
            state.library().update_record(id, install).await;
        }
        (base, store, state)
    }

    #[tokio::test]
    async fn installed_games_can_be_backed_up_without_any_catalogue() {
        let (base, _, state) = offline_with_a_save_folder("offline-overview").await;
        let game = context(&state, 1).await.unwrap();
        assert_eq!((game.title.as_str(), game.unlisted), ("Celeste", false));

        let mut rows = overview(&state, SaveScope::Installed).await.unwrap();
        rows.sort_by_key(|row| row.game_id);
        let shown: Vec<_> = rows
            .iter()
            .map(|r| (r.title.as_str(), r.installed, r.local_only))
            .collect();
        assert_eq!(shown, [("Celeste", true, false), ("Hades", true, false)]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn an_installed_game_the_server_removed_stays_in_the_list() {
        let (base, _, state) = offline_with_a_save_folder("removed-overview").await;
        state.list_for_test(vec![gameyfin_api::Game {
            id: 1,
            title: "Celeste".into(),
            ..Default::default()
        }]);
        assert!(context(&state, 2).await.unwrap().unlisted);
        let rows = overview(&state, SaveScope::Installed).await.unwrap();
        let removed = rows.iter().find(|row| row.game_id == 2).unwrap();
        assert!(removed.installed && removed.title == "Hades");
        assert!(!removed.local_only, "a folder takes its saves");
        assert_eq!(rows.len(), 2);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn only_an_untouched_game_with_an_empty_store_skips_the_title_search() {
        let (base, store, state) = offline_with_a_save_folder("untouched").await;
        state.list_for_test(vec![gameyfin_api::Game {
            id: 3,
            title: "Tunic".into(),
            ..Default::default()
        }]);
        assert!(!context(&state, 1).await.unwrap().untouched(), "installed");
        let game = context(&state, 3).await.unwrap();
        assert!(game.untouched());
        assert!(holds_nothing(&state, &game, &state.settings()).await);

        // A store that cannot be read says nothing about what it holds.
        std::fs::write(store.join("3"), b"damaged").unwrap();
        assert!(!holds_nothing(&state, &game, &state.settings()).await);

        let matched = |r: &mut GameRecord| r.saves.match_attempted = true;
        state.library().update_record(3, matched).await;
        assert!(
            !context(&state, 3).await.unwrap().untouched(),
            "searched before"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn a_failed_lookup_is_not_shown_as_a_missing_backup() {
        let (base, store, state) = offline_with_a_save_folder("failed-lookup").await;
        // Listed by the store, but not a folder that can be read.
        std::fs::write(store.join("1"), b"damaged").unwrap();
        let rows = overview(&state, SaveScope::Installed).await.unwrap();
        let of = |id| rows.iter().find(|row| row.game_id == id).unwrap();
        assert!(matches!(&of(1).state, SaveSyncState::Failed { message }
            if message.starts_with("Could not check the stored saves")));
        assert_eq!(of(2).state, SaveSyncState::NeverSynced);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_backup_missing_a_file_is_refused_with_the_reason() {
        let whole = scan(r#"{"games":{"G":{"files":{"/s/a.sav":{"change":"New"}}}}}"#);
        assert_eq!(partial_backup(&whole), None);

        let partial = scan(
            r#"{"errors":{"someGamesFailed":true},"games":{"G":{"files":{
            "/s/a.sav":{"change":"New"},
            "/s/b.sav":{"failed":true,"error":{"message":"in use"}},
            "/s/c.sav":{"failed":true}}}}}"#,
        );
        let message = partial_backup(&partial).unwrap();
        assert!(
            message.contains("/s/b.sav (in use) and 1 more."),
            "{message}"
        );
    }

    #[test]
    fn a_renamed_game_is_read_under_the_name_ludusavi_answered_with() {
        let renamed = scan(r#"{"games":{"Klaus":{}}}"#);
        assert_eq!(answered_title(&renamed, "-KLAUS-"), "Klaus");
        assert_eq!(answered_title(&renamed, "Klaus"), "Klaus");
        assert_eq!(answered_title(&scan(r#"{"games":{}}"#), "Klaus"), "Klaus");
    }

    #[test]
    fn folders_named_like_the_game_are_offered_within_their_depth() {
        let root = scratch("named-like");
        for dir in [
            "Documents/My Games/The Witcher 3",
            "Documents/A/B/C/The Witcher 3",
            "AppData/Local/Microsoft/Windows",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let roots = [(root.join("Documents"), 3), (root.join("AppData/Local"), 2)];

        let found = folders_named_like("The Witcher 3: Wild Hunt", &roots);
        let expected = root.join("Documents/My Games/The Witcher 3");
        assert_eq!(found, vec![expected.to_string_lossy().into_owned()]);
        assert!(
            folders_named_like("Microsoft Flight Simulator", &roots).is_empty(),
            "a generic container is not the game"
        );
    }

    #[test]
    fn a_windows_game_is_recognised_by_the_file_it_launches() {
        // Stored relative to the install folder; as-is, every game would read as native.
        let dir = scratch("exe");
        let install = dir.join("install");
        std::fs::create_dir_all(install.join("bin")).unwrap();
        std::fs::write(install.join("bin/game.exe"), b"MZ").unwrap();

        let record = GameRecord {
            executable: Some("bin/game.exe".into()),
            ..Default::default()
        };
        assert_eq!(
            Some(true),
            runs_as_windows(Host::Linux, &record, &install, &dir.join("prefix"))
        );

        let native = GameRecord {
            executable: Some("bin/game".into()),
            ..Default::default()
        };
        std::fs::write(install.join("bin/game"), b"\x7fELF").unwrap();
        assert_eq!(
            Some(false),
            runs_as_windows(Host::Linux, &native, &install, &dir.join("prefix"))
        );
        // Whatever a folder holds, a Mac only ever starts Mac games.
        for (host, windows) in [(Host::Mac, false), (Host::Windows, true)] {
            let found = runs_as_windows(host, &record, &install, &dir.join("prefix"));
            assert_eq!(Some(windows), found);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_executable_falls_back_to_its_name_then_to_the_prefix() {
        let dir = scratch("fallback");
        let install = dir.join("install");
        let prefix = dir.join("prefix");

        let deleted = GameRecord {
            executable: Some("Game.exe".into()),
            ..Default::default()
        };
        assert_eq!(
            Some(true),
            runs_as_windows(Host::Linux, &deleted, &install, &prefix)
        );

        // Nothing recorded, but a booted prefix means a Windows game.
        std::fs::create_dir_all(prefix.join("pfx/drive_c")).unwrap();
        assert_eq!(
            Some(true),
            runs_as_windows(Host::Linux, &GameRecord::default(), &install, &prefix)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_game_with_nothing_on_disk_is_not_guessed_at() {
        let dir = scratch("unknown");
        let unknown = runs_as_windows(
            Host::Linux,
            &GameRecord::default(),
            &dir.join("install"),
            &dir.join("p"),
        );
        assert_eq!(None, unknown);

        // An unknown platform matches everything, so it never reports a mismatch.
        let context_platform = match unknown {
            Some(windows) => SavePlatform::for_game(windows),
            None => SavePlatform::Unknown,
        };
        assert!(context_platform.interchangeable_with(SavePlatform::Windows));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_previous_sync_settles_it_when_the_files_are_gone() {
        let dir = scratch("remembered");
        let mut record = GameRecord::default();
        record.saves.platform = Some(SavePlatform::Proton);
        assert_eq!(
            Some(true),
            runs_as_windows(Host::Linux, &record, &dir.join("install"), &dir.join("p"))
        );

        record.saves.platform = Some(SavePlatform::Linux);
        assert_eq!(
            Some(false),
            runs_as_windows(Host::Linux, &record, &dir.join("install"), &dir.join("p"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_wine_prefix_folder_linked_into_the_linux_home_is_found() {
        let dir = scratch("linked");
        let prefix_home = dir.join("pfx/drive_c/users/alice");
        std::fs::create_dir_all(&prefix_home).unwrap();
        std::fs::create_dir_all(dir.join("home/Documents")).unwrap();
        std::fs::create_dir_all(prefix_home.join("AppData")).unwrap();
        std::os::unix::fs::symlink(dir.join("home/Documents"), prefix_home.join("Documents"))
            .unwrap();

        let linked = linked_folders(&prefix_home);
        assert_eq!(
            vec![("Documents".to_string(), real(&dir.join("home/Documents")))],
            linked,
            "a real folder is not a link"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hand_set_folder_travels_under_its_synthetic_root() {
        let roots = || {
            [
                ("/games/Celeste".to_string(), "/gameyfin/install"),
                ("/pfx/drive_c/users/steamuser".to_string(), "/gameyfin/home"),
                ("/home/alice".to_string(), "/gameyfin/host-home"),
            ]
        };
        assert_eq!(
            Some("/gameyfin/home/Documents/My Games/Celeste".to_string()),
            rebase(
                "/pfx/drive_c/users/steamuser/Documents/My Games/Celeste",
                roots()
            )
        );
        assert_eq!(
            Some("/gameyfin/install/saves".to_string()),
            rebase("/games/Celeste/saves", roots())
        );
        // A neighbour that merely starts with the same letters is not inside the root.
        assert_eq!(None, rebase("/home/alicia/saves", roots()));

        // And back onto another PC's folders.
        let deck = [(
            "/gameyfin/home".to_string(),
            "/deck/pfx/drive_c/users/steamuser",
        )];
        assert_eq!(
            Some("/deck/pfx/drive_c/users/steamuser/Documents/My Games/Celeste".to_string()),
            rebase("/gameyfin/home/Documents/My Games/Celeste", deck)
        );
    }

    #[test]
    fn a_symlinked_path_is_written_as_the_path_it_resolves_to() {
        // On ostree `/home` is `/var/home`, so a redirect written through the link never matches.
        let dir = scratch("real");
        std::fs::create_dir_all(dir.join("var/home/u")).unwrap();
        std::os::unix::fs::symlink(dir.join("var/home"), dir.join("home")).unwrap();

        assert!(real(&dir.join("home/u")) == real(&dir.join("var/home/u")));
        // Not there yet: kept as written rather than dropped.
        assert!(real(&dir.join("nowhere")) == dir.join("nowhere"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
