//! What the Flatpak sandbox changes: which folders exist, and how a login starts the app.

use std::path::{Path, PathBuf};

use gameyfin_core::runtime::FLATPAK_SPAWN;

use crate::error::{CommandError, CommandResult, Context};

const INFO: &str = "/.flatpak-info";

/// Flatpak's description of this sandbox, empty outside one.
pub fn info() -> String {
    std::fs::read_to_string(INFO).unwrap_or_default()
}

/// The value of `key` in [`info`].
pub fn info_value<'a>(info: &'a str, key: &str) -> Option<&'a str> {
    info.lines()
        .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// A command to run on the host, since flatpak does not work inside the sandbox.
pub fn host_command(program: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(FLATPAK_SPAWN);
    command
        .args(["--host", program])
        .stdin(std::process::Stdio::null());
    command
}

/// Runs `flatpak` on the host. Returns trimmed stdout, or what it printed as the error.
pub async fn host_flatpak(args: &[&str]) -> CommandResult<String> {
    let output = host_command("flatpak")
        .args(args)
        .output()
        .await
        .context("could not ask the system to run flatpak")?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    if output.status.success() {
        return Ok(text(&output.stdout));
    }
    Err(printed(text(&output.stderr), text(&output.stdout)))
}

/// What a failed command said, on stdout when stderr is empty.
pub fn printed(stderr: String, stdout: String) -> CommandError {
    CommandError::Message(if stderr.is_empty() { stdout } else { stderr })
}

/// Refuses a games folder the sandbox does not share: Wine cannot open the picker's path.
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
    let Some(shared) = info_value(info, "filesystems") else {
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

/// Starting at login. A Flatpak's binary does not exist on the host, so its entry is replaced.
pub fn set_autostart(app: &tauri::AppHandle, enabled: bool) -> CommandResult<()> {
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
