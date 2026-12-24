//! Tauri commands. Thin on purpose: logic that can be tested without a GUI lives in the crates.

pub mod collections;
pub mod install;
pub mod launch;
pub mod library;
pub mod queue;
pub mod session;
pub mod storage;
pub mod untracked;

use std::path::{Path, PathBuf};

use gameyfin_core::{Host, InstallLayout};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{off_thread, CommandError, CommandResult, Context};
use crate::library_state::{Activity, Claim, GameRecord};
use crate::state::AppState;

/// Asks the UI for a full refresh. For structural changes, not progress.
pub fn notify(app: &AppHandle) {
    let _ = app.emit("library-changed", ());
    crate::taskbar::refresh(app);
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct GameStateEvent {
    game_id: i64,
    state: crate::library_state::GameState,
}

/// Pushes one game's state, cheaper than a full `list_entries` refresh.
pub fn notify_state(app: &AppHandle, game_id: i64) {
    let state = app.state::<AppState>().library().state_of(game_id);
    let _ = app.emit("game-state", GameStateEvent { game_id, state });
    crate::taskbar::refresh(app);
}

/// The games folder a game lives in, from its recorded paths, else the default.
pub fn root_for_game(state: &AppState, game_id: i64) -> CommandResult<String> {
    let record = state.library().record(game_id);
    let settings = state.settings();
    let known = settings.library_roots();
    record
        .install_dir
        .iter()
        .chain(record.extracted_dir.iter())
        .chain(record.archive_path.iter())
        .find_map(|path| {
            known
                .iter()
                .filter(|root| path.starts_with(root))
                .max_by_key(|root| root.len())
                .cloned()
        })
        .map_or_else(|| settings.require_root(None), Ok)
        .map_err(Into::into)
}

pub fn layout_for(state: &AppState, game_id: i64) -> CommandResult<InstallLayout> {
    Ok(InstallLayout::new(root_for_game(state, game_id)?))
}

/// Where a game installs to by default, named after its title.
pub async fn install_dir_for(state: &AppState, game_id: i64) -> CommandResult<PathBuf> {
    let layout = layout_for(state, game_id)?;
    Ok(layout.install_dir(game_id, &state.title(game_id).await))
}

/// Where a setup installs: the folder the game is in, else the default one.
pub async fn setup_dir_for(state: &AppState, game_id: i64) -> CommandResult<PathBuf> {
    let record = state.library().record(game_id);
    if record.is_installed() {
        if let Some(dir) = record.install_dir {
            return Ok(dir);
        }
    }
    install_dir_for(state, game_id).await
}

pub async fn downloads_dir_for(state: &AppState, game_id: i64) -> CommandResult<PathBuf> {
    let layout = layout_for(state, game_id)?;
    Ok(layout.downloads_dir(game_id, &state.title(game_id).await))
}

/// RFC 3339, which the webview's `Date` parses.
pub fn now_iso8601() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Marks a game busy for a command, or says why it cannot run now.
fn claim(state: &AppState, game_id: i64, activity: Activity) -> CommandResult<Claim> {
    state
        .library()
        .claim(game_id, activity)
        .ok_or_else(|| CommandError::msg("Wait for what this game is doing to finish."))
}

fn ensure_can_elevate() -> CommandResult<()> {
    if cfg!(windows) {
        return Ok(());
    }
    Err(CommandError::msg(
        "Running as administrator only applies on Windows.",
    ))
}

fn downloaded(record: &GameRecord) -> CommandResult<PathBuf> {
    record
        .existing_archive()
        .ok_or_else(|| CommandError::msg("This game has not been downloaded yet."))
}

async fn create_folder(dir: &Path) -> CommandResult<()> {
    tokio::fs::create_dir_all(dir)
        .await
        .context(format!("could not create {}", dir.display()))
}

/// Forgets a game's unpacked files, and removes the download folder if that emptied it.
async fn forget_staging(state: &AppState, game_id: i64, staging: Option<&Path>) {
    if let Some(folder) = staging.and_then(Path::parent) {
        // Only succeeds when empty, which is the point.
        let _ = tokio::fs::remove_dir(folder).await;
    }
    state
        .library()
        .update_record(game_id, |r| {
            r.extracted_dir = None;
            r.staging_setups.clear();
        })
        .await;
}

pub fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Resolves `relative` under `base`, refusing anything that escapes it, symlinks included.
pub fn contained(base: &Path, relative: &str) -> CommandResult<PathBuf> {
    let refused = || CommandError::msg(format!("{relative} is not inside this game's folder."));
    let candidate = Path::new(relative);
    if candidate.is_absolute() || relative.is_empty() {
        return Err(refused());
    }
    let joined = base.join(candidate);
    match (joined.canonicalize(), base.canonicalize()) {
        (Ok(resolved), Ok(root)) if resolved.starts_with(&root) => Ok(joined),
        (Err(_), _) => Err(CommandError::msg(format!("{relative} could not be found."))),
        _ => Err(refused()),
    }
}

/// How GOG starts this program, when the game came from there.
pub(super) async fn gog_task(
    install_dir: &Path,
    executable: &Path,
) -> Option<gameyfin_core::gog::PlayTask> {
    let (root, program) = (install_dir.to_path_buf(), executable.to_path_buf());
    off_thread(move || gameyfin_core::gog::task_for(&root, &program)).await
}

/// Whether a folder may be adopted as, or deleted as, a game's install folder.
pub fn safe_game_folder(state: &AppState, dir: &Path) -> CommandResult<()> {
    let refused = || {
        CommandError::msg(format!(
            "{} cannot be used as a game's folder.",
            dir.display()
        ))
    };
    let resolved = dir.canonicalize().map_err(|_| refused())?;
    if resolved.parent().is_none() {
        return Err(refused());
    }
    let resolve = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());

    let mut protected: Vec<PathBuf> = [crate::integrations::home().ok(), Some(state.config_dir())]
        .into_iter()
        .flatten()
        .map(|p| resolve(&p))
        .collect();
    // Where every other app lives, for someone pointing at a game they installed there.
    if cfg!(target_os = "macos") {
        protected.push("/Applications".into());
        protected
            .extend(crate::integrations::home().map(|home| resolve(&home.join("Applications"))));
    }
    for root in state.settings().library_roots() {
        let layout = InstallLayout::new(&root);
        protected.extend(
            [root.into(), layout.installs_root(), layout.downloads_root()]
                .map(|p: PathBuf| resolve(&p)),
        );
    }
    // Neither a protected folder nor anything containing one.
    if protected.iter().any(|p| p.starts_with(&resolved)) {
        return Err(refused());
    }
    Ok(())
}

pub fn ensure_windows_program(program: &Path, what: &str) -> CommandResult<()> {
    if gameyfin_core::needs_proton(program) && !Host::current().runs_windows_programs() {
        return Err(CommandError::msg(gameyfin_core::runtime::NO_WINDOWS_ON_MAC));
    }
    if gameyfin_core::needs_proton(program) && !gameyfin_core::looks_like_windows_program(program) {
        tracing::error!(?program, "not a Windows program");
        return Err(CommandError::msg(format!(
            "{} is not a Windows program. The {what} may be incomplete or corrupt.",
            file_label(program)
        )));
    }
    Ok(())
}

/// The game's compatibility prefix, which a first run creates.
pub fn existing_prefix(state: &AppState, game_id: i64) -> CommandResult<PathBuf> {
    let prefix = layout_for(state, game_id)?.prefix_dir(game_id);
    if prefix.is_dir() {
        return Ok(prefix);
    }
    Err(CommandError::msg(
        "This game has no compatibility prefix yet. Run it once first.",
    ))
}

/// Which of a games folder's two subfolders.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum LibraryFolder {
    Downloads,
    Installations,
}

impl LibraryFolder {
    pub fn dir(self, layout: &InstallLayout) -> PathBuf {
        match self {
            LibraryFolder::Downloads => layout.downloads_root(),
            LibraryFolder::Installations => layout.installs_root(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contained_refuses_escapes() {
        let base = std::env::temp_dir().join(format!("gameyfin-contained-{}", std::process::id()));
        std::fs::create_dir_all(base.join("bin")).unwrap();
        std::fs::write(base.join("bin/game.exe"), b"x").unwrap();

        assert!(contained(&base, "bin/game.exe").is_ok());
        assert!(contained(&base, "../").is_err());
        assert!(contained(&base, "bin/../../etc").is_err());
        assert!(contained(&base, "/etc/passwd").is_err());
        assert!(contained(&base, "").is_err());
        assert!(contained(&base, "missing.exe").is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[tokio::test]
    async fn an_extracted_game_keeps_its_drive_without_an_archive() {
        let state = AppState::default();
        crate::state::write_settings_for_test(&state, |s| {
            s.set_library_roots(vec!["games".into(), "games/ssd".into()]);
        });
        state
            .library()
            .update_record(42, |r| {
                r.extracted_dir = Some("games/ssd/Gameyfin/Downloads/(42) Test/extracted".into());
            })
            .await;
        assert_eq!(root_for_game(&state, 42).unwrap(), "games/ssd");
        assert_eq!(root_for_game(&state, 7).unwrap(), "games");
    }

    #[test]
    fn protected_folders_cannot_be_adopted() {
        let state = AppState::default();
        let root = std::env::temp_dir().join(format!("gameyfin-safe-{}", std::process::id()));
        let game = InstallLayout::new(&root).install_dir(1, "Game");
        std::fs::create_dir_all(&game).unwrap();
        state.set_config_dir(root.join("config"));
        crate::state::write_settings_for_test(&state, |s| {
            s.library_root = Some(root.display().to_string())
        });

        assert!(safe_game_folder(&state, &game).is_ok());
        assert!(safe_game_folder(&state, &root).is_err());
        assert!(safe_game_folder(&state, &InstallLayout::new(&root).installs_root()).is_err());
        assert!(safe_game_folder(&state, root.parent().unwrap()).is_err());
        assert!(safe_game_folder(&state, Path::new("/")).is_err());
        if let Ok(home) = crate::integrations::home() {
            assert!(safe_game_folder(&state, &home).is_err());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
