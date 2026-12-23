//! What the Flatpak sandbox changes: which folders exist, and how a login starts the app.

use std::path::{Path, PathBuf};

use crate::error::{CommandError, CommandResult};

pub(crate) const INFO: &str = "/.flatpak-info";

/// Refuses a games folder the sandbox does not share. The file picker answers with a private
/// path for one, which the host's Wine and Proton cannot open.
pub fn ensure_shared(dir: &Path) -> CommandResult<()> {
    let Ok(info) = std::fs::read_to_string(INFO) else {
        return Ok(());
    };
    let home = crate::integrations::home()?;
    if shares(&info, &home, dir) || shares(&info, &real(&home), &real(dir)) {
        return Ok(());
    }
    tracing::warn!(?dir, "not shared with the sandbox");
    Err(CommandError::msg(format!(
        "Gameyfin's Flatpak cannot reach that folder. Choose one in your home folder or under \
         /mnt, /media or /run/media. To allow another, run `flatpak override --user \
         --filesystem=/path/to/folder {}` and restart Gameyfin.",
        crate::updater::flatpak_app_id()
    )))
}

/// Resolves links, through the parent for a folder yet to be made.
fn real(dir: &Path) -> PathBuf {
    if let Ok(resolved) = dir.canonicalize() {
        return resolved;
    }
    match (dir.parent().map(Path::canonicalize), dir.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => dir.to_path_buf(),
    }
}

/// Whether the sandbox description lists a writable filesystem holding `dir`.
fn shares(info: &str, home: &Path, dir: &Path) -> bool {
    let Some(shared) = info
        .lines()
        .find_map(|line| line.strip_prefix("filesystems="))
    else {
        return false;
    };
    shared.split(';').any(|entry| {
        let (place, access) = entry.split_once(':').unwrap_or((entry, ""));
        if access == "ro" {
            return false;
        }
        match place {
            "host" => !dir.starts_with("/run"),
            "home" | "~" => dir.starts_with(home),
            _ => match place.strip_prefix("~/") {
                Some(inside) => dir.starts_with(home.join(inside)),
                None => place.starts_with('/') && dir.starts_with(place),
            },
        }
    })
}

/// Turns starting at login on or off. The plugin names the binary, which on the host does not
/// exist for a Flatpak, so its entry is replaced there.
pub fn set_autostart(app: &tauri::AppHandle, enabled: bool) -> CommandResult<()> {
    use crate::error::Context;
    use tauri_plugin_autostart::ManagerExt;

    let manager = app.autolaunch();
    if enabled {
        manager.enable()
    } else {
        manager.disable()
    }
    .context("could not change the startup setting")?;
    if enabled && gameyfin_core::runtime::in_flatpak() {
        std::fs::write(entry_file(app)?, entry(&crate::updater::flatpak_app_id()))
            .context("could not change the startup setting")?;
    }
    Ok(())
}

/// Replaces an entry an older version wrote with the path inside the sandbox.
pub fn repair_autostart(app: &tauri::AppHandle) {
    if !gameyfin_core::runtime::in_flatpak() {
        return;
    }
    let broken = entry_file(app)
        .ok()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .is_some_and(|text| names_the_sandbox(&text));
    if broken {
        match set_autostart(app, true) {
            Ok(()) => tracing::info!("repaired the entry that starts Gameyfin at login"),
            Err(e) => tracing::warn!("could not repair the entry that starts Gameyfin: {e}"),
        }
    }
}

fn names_the_sandbox(entry: &str) -> bool {
    entry.lines().any(|line| line.starts_with("Exec=/app/"))
}

/// Where the plugin puts it, so its own `disable` still finds it.
fn entry_file(app: &tauri::AppHandle) -> CommandResult<PathBuf> {
    Ok(crate::integrations::home()?
        .join(".config/autostart")
        .join(format!("{}.desktop", app.package_info().name)))
}

fn entry(app_id: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Gameyfin\n\
         Exec=/usr/bin/flatpak run {app_id} --hidden\n\
         Icon={app_id}\n\
         StartupNotify=false\n\
         Terminal=false\n\
         X-Flatpak={app_id}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "[Context]\nshared=network;ipc;\n\
        filesystems=xdg-data/umu:create;home;/run/media;/mnt;~/.var/app/x:rw;/opt/games:ro;\n";

    #[test]
    fn only_folders_the_sandbox_shares_can_hold_games() {
        let shared = |dir: &str| shares(INFO, Path::new("/home/ana"), Path::new(dir));
        assert!(shared("/home/ana/Games"));
        assert!(shared("/mnt/big/Games"));
        assert!(shared("/run/media/ana/disk"));
        assert!(!shared("/data/Games"));
        assert!(!shared("/mntother"));
        assert!(!shared("/opt/games"), "read-only");
        // What the file picker answers with for a folder it had to hand over.
        assert!(!shared("/run/user/1000/doc/1a2b3c/Games"));
        assert!(!shares(
            "[Context]\n",
            Path::new("/home/ana"),
            Path::new("/home/ana")
        ));

        let all = "[Context]\nfilesystems=host;\n";
        let doc = Path::new("/run/user/1000/doc/1a2b3c/Games");
        assert!(shares(
            all,
            Path::new("/home/ana"),
            Path::new("/data/Games")
        ));
        assert!(!shares(all, Path::new("/home/ana"), doc));
    }

    #[test]
    fn the_manifest_shares_where_drives_are_mounted() {
        let manifest = include_str!("../../flatpak/org.gameyfin.gameyfin-app.yml");
        for place in ["home", "/run/media", "/mnt", "/media"] {
            let line = format!("- --filesystem={place}");
            assert!(manifest.lines().any(|l| l.trim() == line), "{place}");
        }
    }

    #[test]
    fn a_login_starts_the_flatpak_through_flatpak() {
        let entry = entry("org.gameyfin.gameyfin-app");
        assert!(entry.contains("Exec=/usr/bin/flatpak run org.gameyfin.gameyfin-app --hidden\n"));
        assert!(!names_the_sandbox(&entry));
        assert!(names_the_sandbox(
            "[Desktop Entry]\nExec=/app/bin/gameyfin-app --hidden\n"
        ));
    }
}
