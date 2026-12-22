//! Storage totals and moves between managed games folders.
use crate::{
    error::{blocking, CommandError, CommandResult, Context},
    library_state::Activity,
    state::AppState,
};
use gameyfin_core::{download, InstallLayout};
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, State};

#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DiskItem {
    root: String,
    category: String,
    game_id: Option<i64>,
    path: String,
    /// None when it could not be read.
    bytes: Option<u64>,
}

/// One unreadable folder is reported as such, so the rest still shows.
fn usage(roots: Vec<String>) -> Vec<DiskItem> {
    let mut items = vec![];
    for root in roots {
        let layout = InstallLayout::new(&root);
        for (category, dir) in [
            ("Games", layout.installs_root()),
            ("Downloads", layout.downloads_root()),
            ("Prefixes", layout.prefixes_root()),
            ("Saves", layout.saves_root()),
        ] {
            if dir.is_symlink() {
                continue;
            }
            let mut add = |path: &Path, game_id, measured: io::Result<u64>| {
                let bytes = match measured {
                    Ok(bytes) => Some(bytes),
                    // Moved or finished while it was being measured.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return,
                    Err(e) => {
                        tracing::warn!(?path, "could not measure: {e}");
                        None
                    }
                };
                items.push(DiskItem {
                    root: root.clone(),
                    category: category.into(),
                    game_id,
                    path: path.display().to_string(),
                    bytes,
                });
            };
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) => {
                    add(&dir, None, Err(e));
                    continue;
                }
            };
            for path in entries.flatten().map(|entry| entry.path()) {
                if path.is_symlink() {
                    continue;
                }
                let measured = if path.is_dir() {
                    gameyfin_core::extract::directory_size(&path)
                } else {
                    fs::metadata(&path).map(|meta| meta.len())
                };
                let game_id = InstallLayout::game_id_from_dir(&path)
                    .or_else(|| path.file_stem()?.to_str()?.parse().ok());
                add(&path, game_id, measured);
            }
        }
    }
    items.sort_by_key(|i| std::cmp::Reverse(i.bytes));
    items
}

#[tauri::command]
pub async fn disk_usage(state: State<'_, AppState>) -> CommandResult<Vec<DiskItem>> {
    let roots = state.settings().library_roots();
    blocking("Could not measure the games folders", move || {
        Ok::<_, std::convert::Infallible>(usage(roots))
    })
    .await
}

type Paths = Vec<(PathBuf, PathBuf)>;

fn plan(state: &AppState, id: i64, root: String) -> CommandResult<Paths> {
    let dest = state
        .settings()
        .require_root(Some(root))
        .map_err(CommandError::Message)?;
    if !Path::new(&dest).is_dir() {
        return Err(CommandError::msg("Connect the destination drive first."));
    }
    let old = super::layout_for(state, id)?;
    let new = InstallLayout::new(&dest);
    let source = state
        .library()
        .record(id)
        .install_dir
        .ok_or_else(|| CommandError::msg("This game is not installed."))?;
    super::safe_game_folder(state, &source)?;
    if source.parent() != Some(&old.installs_root())
        || InstallLayout::game_id_from_dir(&source) != Some(id)
    {
        return Err(CommandError::msg(
            "Only installations inside a managed games folder can be moved.",
        ));
    }
    let target = new.installs_root().join(super::file_label(&source));
    let mut paths = vec![(source, target)];
    for (from, to) in [
        (old.prefix_dir(id), new.prefix_dir(id)),
        (old.saves_dir(id), new.saves_dir(id)),
        (
            gameyfin_core::save_sync::archive_path(&old.saves_root(), id),
            gameyfin_core::save_sync::archive_path(&new.saves_root(), id),
        ),
    ] {
        if to.exists() {
            return Err(CommandError::msg(format!(
                "{} already exists. Nothing was moved.",
                to.display()
            )));
        }
        if from
            .try_exists()
            .context("Could not check the game's files")?
        {
            paths.push((from, to));
        }
    }
    Ok(paths)
}

fn copy(from: &Path, to: &Path, paths: &Paths) -> io::Result<()> {
    #[cfg(windows)]
    let _ = paths;
    let meta = from.symlink_metadata()?;
    if meta.is_symlink() {
        #[cfg(unix)]
        {
            let mut link = fs::read_link(from)?;
            for (old, new) in paths {
                if let Ok(tail) = link.strip_prefix(old) {
                    link = if tail.as_os_str().is_empty() {
                        new.clone()
                    } else {
                        new.join(tail)
                    };
                    break;
                }
            }
            return std::os::unix::fs::symlink(link, to);
        }
        #[cfg(windows)]
        return Err(io::Error::other(
            "This game contains a Windows link. Its original files were kept.",
        ));
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()), paths)?;
        }
    } else if !meta.is_file() || fs::copy(from, to)? != meta.len() {
        return Err(io::Error::other(format!(
            "Could not copy {}",
            from.display()
        )));
    } else {
        #[cfg(unix)]
        fs::File::open(to)?.set_modified(meta.modified()?)?;
    }
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Until the new record is durable, only new copies may be cleaned up on error.
#[derive(Default)]
struct Copies(Vec<PathBuf>);
impl Drop for Copies {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = remove(path);
        }
    }
}

fn prepare(paths: &Paths, stage: &Path) -> io::Result<Copies> {
    for (from, to) in paths {
        if from.is_symlink() || to.is_symlink() || to.try_exists()? || to.starts_with(from) {
            return Err(io::Error::other(format!(
                "Cannot move {} to {}. Check for an existing copy or a link.",
                from.display(),
                to.display()
            )));
        }
    }
    fs::create_dir_all(stage.parent().unwrap())?;
    let parent = stage.parent().unwrap().canonicalize()?;
    for (from, _) in paths {
        if parent.starts_with(from.canonicalize()?) {
            return Err(io::Error::other(
                "Choose a destination outside the original game folders.",
            ));
        }
    }
    fs::create_dir(stage)?;
    let _temp = Copies(vec![stage.to_owned()]);
    for (index, (from, _)) in paths.iter().enumerate() {
        copy(from, &stage.join(index.to_string()), paths)?;
    }
    let mut installed = Copies::default();
    for (index, (_, to)) in paths.iter().enumerate() {
        fs::create_dir_all(to.parent().unwrap())?;
        if to.is_symlink() || to.try_exists()? {
            return Err(io::Error::other("A destination appeared while moving."));
        }
        fs::rename(stage.join(index.to_string()), to)?;
        installed.0.push(to.clone());
    }
    Ok(installed)
}

async fn relocate(app: &AppHandle, state: &AppState, id: i64, root: String) -> CommandResult<()> {
    let _files = state
        .file_moves
        .try_write()
        .map_err(|_| CommandError::msg("Wait for the current move or save operation to finish."))?;
    let paths = plan(state, id, root.clone())?;
    let stage = Path::new(&root)
        .join("Gameyfin")
        .join(format!(".move-{}", uuid::Uuid::new_v4()));
    let sources = paths.clone();
    let total = blocking("Could not measure the game", move || {
        sources
            .iter()
            .try_fold(0u64, |sum, (from, _)| -> io::Result<u64> {
                Ok(sum
                    + if from.is_dir() {
                        gameyfin_core::extract::directory_size(from)?
                    } else {
                        from.metadata()?.len()
                    })
            })
    })
    .await?;
    download::check_space(Path::new(&root), total).context("Not enough free space")?;
    let watcher = super::install::watch_written(app, id, vec![stage.clone()], 0, total);
    let moves = paths.clone();
    let result = blocking("Could not move the game", move || prepare(&moves, &stage)).await;
    watcher.abort();
    let mut copies = result?;
    state
        .library()
        .commit_move(id, &paths)
        .await
        .context("Could not save the new location")?;
    copies.0.clear();
    blocking(
        "Moved successfully, but could not remove every original",
        move || {
            for (old, _) in paths {
                remove(&old)?;
            }
            Ok::<_, io::Error>(())
        },
    )
    .await
}

#[tauri::command]
pub async fn move_game(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    root: String,
) -> CommandResult<()> {
    let _account = state.account.read().await;
    let claim = state
        .library()
        .claim(game_id, Activity::preparing("Moving game"))
        .ok_or_else(|| CommandError::msg("Wait for the game to finish."))?;
    super::notify_state(&app, game_id);
    let result = relocate(&app, &state, game_id, root).await;
    drop(claim);
    super::notify(&app);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn plan_includes_local_backups_and_keeps_downloads_on_their_drive() {
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let root = base.join("one");
        let dest = base.join("two");
        let state = AppState::default();
        state.set_config_dir(base.join("config"));
        crate::state::write_settings_for_test(&state, |s| {
            s.set_library_roots(vec![root.display().to_string(), dest.display().to_string()])
        });
        let layout = InstallLayout::new(&root);
        let install = layout.install_dir(1, "Game");
        let downloads = layout.downloads_dir(1, "Game");
        for dir in [
            &install,
            &downloads,
            &dest,
            &layout.saves_dir(1),
            &layout.prefix_dir(1),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let backup = gameyfin_core::save_sync::archive_path(&layout.saves_root(), 1);
        fs::write(&backup, b"save").unwrap();
        state
            .library()
            .update_record(1, |r| {
                r.install_dir = Some(install.clone());
                r.extracted_dir = Some(downloads.join("extracted"));
            })
            .await;
        let paths = plan(&state, 1, dest.display().to_string()).unwrap();
        assert_eq!(paths.len(), 4);
        assert!(paths.iter().any(|(from, _)| from == &backup));
        assert!(paths
            .iter()
            .all(|(from, to)| !from.starts_with(&downloads) && to.starts_with(&dest)));
        assert!(plan(&state, 1, base.display().to_string()).is_err());
        assert!(prepare(&paths, &install.join("stage")).is_err());
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_folder_does_not_hide_the_other_sizes() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let layout = InstallLayout::new(&base);
        let (open, shut) = (layout.install_dir(1, "Open"), layout.install_dir(2, "Shut"));
        fs::create_dir_all(&open).unwrap();
        fs::create_dir_all(&shut).unwrap();
        fs::write(open.join("game"), b"data").unwrap();
        fs::write(layout.downloads_root(), b"not a folder").unwrap();
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway.
        let readable = fs::read_dir(&shut).is_ok();
        let items = usage(vec![base.display().to_string()]);
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o755)).unwrap();
        let bytes = |path: &Path| {
            let path = path.display().to_string();
            items.iter().find(|i| i.path == path).unwrap().bytes
        };
        assert_eq!(bytes(&open), Some(4));
        assert_eq!(bytes(&shut), readable.then_some(0));
        assert_eq!(bytes(&layout.downloads_root()), None);
        fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn moving_preserves_originals_until_commit_and_never_replaces_a_game() {
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let a = InstallLayout::new(base.join("a"));
        let b = InstallLayout::new(base.join("b"));
        let paths = vec![
            (a.install_dir(1, "Test"), b.install_dir(1, "Test")),
            (a.prefix_dir(1), b.prefix_dir(1)),
        ];
        let (old, new) = &paths[0];
        fs::create_dir_all(old).unwrap();
        fs::create_dir_all(a.prefix_dir(1)).unwrap();
        fs::write(old.join("game"), b"data").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(old, a.prefix_dir(1).join("link")).unwrap();
        let stage = base.join(".stage");
        let copies = prepare(&paths, &stage).unwrap();
        assert_eq!(fs::read(new.join("game")).unwrap(), b"data");
        #[cfg(unix)]
        assert_eq!(fs::read_link(b.prefix_dir(1).join("link")).unwrap(), *new);
        assert!(prepare(&paths, &stage).is_err());
        assert!(old.exists());
        drop(copies);
        assert!(!new.exists());
        let mut copies = prepare(&paths, &stage).unwrap();
        let library = crate::library_state::LibraryState::default();
        library.load(base.clone()).await;
        library.commit_move(1, &paths).await.unwrap();
        copies.0.clear();
        let restored = crate::library_state::LibraryState::default();
        restored.load(base.clone()).await;
        assert_eq!(restored.record(1).install_dir.as_ref(), Some(new));
        assert_eq!(
            usage(vec![base.join("b").display().to_string()])
                .iter()
                .find(|i| i.category == "Games")
                .unwrap()
                .bytes,
            Some(4)
        );
        fs::remove_dir_all(base).unwrap();
    }
}
