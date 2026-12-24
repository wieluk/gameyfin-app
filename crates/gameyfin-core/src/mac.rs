//! Mac games: app bundles, and the disk images and installer packages they arrive in.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{CoreError, CoreResult};
use crate::executable::has_extension;
use crate::extract::ArchiveKind;
use crate::host::Host;

/// How deep bundles and packages are looked for. Past this it is a game's own data.
const SEARCH_DEPTH: usize = 6;

/// How many images and packages can sit inside each other, such as a package in an image.
const MAX_LAYERS: usize = 4;

pub const NOTHING_TO_START: &str = "This download holds no app that Gameyfin can start. Open it \
     yourself, then choose Installed it yourself.";

const NO_APP: &str = "This installer package holds no app that Gameyfin can put in your games \
     folder. Open the package yourself, then choose Installed it yourself.";

#[derive(Default, Deserialize)]
struct Info {
    #[serde(rename = "CFBundleExecutable")]
    executable: Option<String>,
    #[serde(rename = "CFBundleName")]
    name: Option<String>,
}

fn info(bundle: &Path) -> Info {
    let file = bundle.join("Contents/Info.plist");
    plist::from_file(&file)
        .inspect_err(|e| tracing::debug!(?file, error = %e, "unreadable bundle description"))
        .unwrap_or_default()
}

pub(crate) fn is_bundle(dir: &Path) -> bool {
    dir.join("Contents/Info.plist").is_file() && dir.join("Contents/MacOS").is_dir()
}

/// Named as an app and built like one, though perhaps incomplete. Any folder can end in `.app`.
pub(crate) fn is_app_folder(dir: &Path) -> bool {
    has_extension(dir, "app") && dir.join("Contents").is_dir()
}

/// The program inside a bundle. Started directly, so it can be waited for and stopped.
pub fn bundle_program(bundle: &Path) -> Option<PathBuf> {
    let programs = bundle.join("Contents/MacOS");
    let named = info(bundle)
        .executable
        .and_then(|name| Some(programs.join(Path::new(&name).file_name()?)))
        .filter(|program| program.is_file());
    named.or_else(|| {
        // Without a readable description, a single file there can only be the program.
        let mut files = std::fs::read_dir(&programs)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file());
        let only = files.next()?;
        files.next().is_none().then_some(only)
    })
}

/// The outermost bundle below `root` that `program` is in, which is what the user sees.
pub(crate) fn bundle_around<'a>(root: &Path, program: &'a Path) -> Option<&'a Path> {
    program
        .ancestors()
        .skip(1)
        .take_while(|dir| *dir != root && dir.starts_with(root))
        .filter(|dir| is_app_folder(dir))
        .last()
}

/// Whether these first bytes are a Mac program, for one processor or several.
pub(crate) fn is_mach_o(head: &[u8]) -> bool {
    match head.first_chunk::<4>() {
        Some([0xCF | 0xCE, 0xFA, 0xED, 0xFE] | [0xFE, 0xED, 0xFA, 0xCE | 0xCF]) => true,
        // Java classes start the same, with a version of at least 45 where this has a count.
        Some([0xCA, 0xFE, 0xBA, 0xBE | 0xBF]) => head
            .get(4..8)
            .is_some_and(|count| count[..3] == [0, 0, 0] && (1..45).contains(&count[3])),
        _ => false,
    }
}

/// Whether a file is a disk image or an installer package. An image is told by its last bytes.
pub(crate) fn container(file: &mut File) -> std::io::Result<Option<ArchiveKind>> {
    const TRAILER: u64 = 512;
    let mut mark = [0u8; 4];
    let length = file.metadata()?.len();
    if length < TRAILER {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut mark)?;
    if &mark == b"xar!" {
        return Ok(Some(ArchiveKind::MacPackage));
    }
    file.seek(SeekFrom::Start(length - TRAILER))?;
    file.read_exact(&mut mark)?;
    Ok((&mark == b"koly").then_some(ArchiveKind::MacDiskImage))
}

/// Everything below `dir` that `wanted` accepts, shallower first. Accepted folders are not entered.
fn find(dir: &Path, wanted: &impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, levels: usize, wanted: &impl Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_symlink() {
                continue;
            }
            if wanted(&path) {
                out.push(path);
            } else if levels > 0 && path.is_dir() {
                walk(&path, levels - 1, wanted, out);
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, SEARCH_DEPTH, wanted, &mut found);
    found.sort_by_cached_key(|path| (path.components().count(), path.as_os_str().len()));
    found
}

/// Moves the apps of an unpacked installer package into `target`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn take_apps(unpacked: &Path, target: &Path) -> CoreResult<()> {
    let apps = find(unpacked, &is_bundle);
    if apps.is_empty() {
        return Err(CoreError::Other(NO_APP.into()));
    }
    for app in apps {
        // GOG's packages hold the inside of the app, which its script names while installing.
        let name = if has_extension(&app, "app") {
            app.file_name().map(PathBuf::from)
        } else {
            let name = info(&app).name.unwrap_or_default();
            Some(format!("{}.app", crate::prefix::windows_safe_name(&name)).into())
        };
        let place = target.join(name.unwrap_or_else(|| PathBuf::from("Game.app")));
        if place.exists() {
            tracing::warn!(
                ?app,
                ?place,
                "a package brought an app that is already there"
            );
            continue;
        }
        std::fs::rename(&app, &place)?;
    }
    Ok(())
}

/// Images and packages in a download that can still be unpacked, by content too, since games
/// also call their own data `.pkg`.
fn containers(dir: &Path) -> Vec<PathBuf> {
    find(dir, &|path| {
        (has_extension(path, "dmg") || has_extension(path, "pkg"))
            && File::open(path)
                .and_then(|mut file| container(&mut file))
                .is_ok_and(|kind| kind.is_some())
    })
}

/// Moves everything in `from` into `to`. Folders are joined, except apps, which are one thing.
fn merge(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let is_folder = |path: &Path| path.is_dir() && !path.is_symlink();
        if is_folder(&target) {
            if is_folder(&entry.path()) && !has_extension(&target, "app") {
                merge(&entry.path(), &target)?;
                continue;
            }
            std::fs::remove_dir_all(&target)?;
        }
        std::fs::rename(entry.path(), &target)?;
    }
    Ok(())
}

/// Unpacks images and packages that came inside an archive or each other, until there is an app.
/// `unpack` puts one into a folder. What brings no app, such as DLC, is left where it is.
fn unpack_nested_with(
    dir: &Path,
    mut unpack: impl FnMut(&Path, &Path) -> CoreResult<()>,
) -> CoreResult<()> {
    let has_app = || crate::executable::has_mac_app(dir);
    // Apart from the rest until complete, so half an app never passes for a whole one.
    let work = dir.join(".unpacking");
    let clear = || match std::fs::remove_dir_all(&work) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    clear()?;
    let mut failed: Vec<PathBuf> = Vec::new();
    let mut failure = None;
    for _ in 0..MAX_LAYERS {
        if has_app() {
            return Ok(());
        }
        let mut waiting = containers(dir);
        waiting.retain(|container| !failed.contains(container));
        if waiting.is_empty() {
            break;
        }
        for container in waiting {
            std::fs::create_dir_all(&work)?;
            match unpack(&container, &work) {
                Ok(()) => {
                    let inside = container.strip_prefix(dir).unwrap_or(&container);
                    let replaced = work.join(inside).exists();
                    merge(&work, dir)?;
                    // A copy that was unpacked would only double the space the game needs.
                    if !replaced {
                        std::fs::remove_file(&container)?;
                    }
                }
                Err(e) => {
                    tracing::warn!(?container, error = %e, "could not unpack it");
                    failure.get_or_insert(e);
                    failed.push(container);
                }
            }
            clear()?;
        }
    }
    if has_app() {
        return Ok(());
    }
    match failure {
        Some(e) => Err(e),
        None if !containers(dir).is_empty() => Err(CoreError::Other(NOTHING_TO_START.into())),
        None => Ok(()),
    }
}

/// As [`unpack_nested_with`], with this system's own tools. Nothing to do on any other.
pub fn unpack_nested(dir: &Path) -> CoreResult<()> {
    if !matches!(Host::current(), Host::Mac) {
        return Ok(());
    }
    unpack_nested_with(dir, |container, dir| {
        crate::extract::extract(container, dir, |_| {}).map(|_| ())
    })
}

#[cfg(target_os = "macos")]
pub(crate) use tools::{extract_image, extract_package};

#[cfg(target_os = "macos")]
mod tools {
    use std::ffi::OsStr;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::error::{CoreError, CoreResult};
    use crate::extract::{
        directory_size, drop_links_leaving, make_writable, with_sampled_progress, ExtractProgress,
    };

    fn run(program: &str, args: &[&OsStr]) -> CoreResult<()> {
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| CoreError::Other(format!("could not run {program}: {e}")))?;
        if output.status.success() {
            return Ok(());
        }
        Err(CoreError::Other(format!(
            "{program} could not unpack it: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }

    /// One try at opening an image below `dir`.
    fn open(image: &Path, dir: &Path) -> std::io::Result<Output> {
        let mut child = Command::new("/usr/bin/hdiutil")
            .args(["attach", "-readonly", "-nobrowse", "-noautoopen"])
            .arg("-mountrandom")
            .arg(dir)
            .arg(image)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        // Declines a licence shown on opening: agreeing to one is up to the user.
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"qn\n");
        }
        child.wait_with_output()
    }

    /// An attached image, detached on drop.
    struct Mounted {
        dir: PathBuf,
        volumes: Vec<PathBuf>,
    }

    impl Mounted {
        fn attach(image: &Path) -> CoreResult<Self> {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "gameyfin-mount-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir)?;
            let mut mounted = Self {
                dir,
                volumes: Vec::new(),
            };

            let mut output = open(image, &mounted.dir)?;
            for _ in 0..4 {
                // `hdiutil` is at times busy, and then works again.
                let reason = String::from_utf8_lossy(&output.stderr);
                if output.status.success() || !reason.contains("temporarily unavailable") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
                output = open(image, &mounted.dir)?;
            }
            mounted.volumes = std::fs::read_dir(&mounted.dir)?
                .flatten()
                .map(|entry| entry.path())
                .collect();
            if !output.status.success() || mounted.volumes.is_empty() {
                return Err(CoreError::Other(format!(
                    "macOS could not open the disk image. If it shows a licence, open it \
                     yourself, then choose Installed it yourself. {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            Ok(mounted)
        }
    }

    impl Drop for Mounted {
        fn drop(&mut self) {
            for volume in &self.volumes {
                // Detaching one volume takes the image's others with it.
                if volume.exists() {
                    let args = ["detach".as_ref(), "-force".as_ref(), volume.as_os_str()];
                    if let Err(e) = run("/usr/bin/hdiutil", &args) {
                        tracing::warn!(?volume, error = %e, "could not close the disk image");
                    }
                }
            }
            // Never recursive: a volume still attached would be emptied with it.
            let _ = std::fs::remove_dir(&self.dir);
        }
    }

    /// Copies out what a disk image or a disc shows, leaving its link to Applications behind.
    pub fn extract_image<F: FnMut(ExtractProgress)>(
        image: &Path,
        destination: &Path,
        on_progress: &mut F,
    ) -> CoreResult<u64> {
        let mounted = Mounted::attach(image)?;
        let volumes = mounted.volumes.clone();
        let expected = volumes.iter().filter_map(|v| directory_size(v).ok()).sum();
        let target = destination.to_path_buf();
        // Links from an earlier archive go first, so nothing is written through one.
        drop_links_leaving(&target, &target)?;
        let written = with_sampled_progress(destination, expected, on_progress, move || {
            for volume in &volumes {
                for entry in std::fs::read_dir(volume)?.flatten() {
                    let (path, name) = (entry.path(), entry.file_name());
                    if path.is_symlink() || name.to_string_lossy().starts_with('.') {
                        continue;
                    }
                    // Apple's own copy, which keeps what an app's signature is made of.
                    let to = target.join(&name);
                    let args = ["--noqtn".as_ref(), path.as_os_str(), to.as_os_str()];
                    run("/usr/bin/ditto", &args)?;
                }
            }
            drop_links_leaving(&target, &target)
        })?;
        drop(mounted);
        make_writable(destination)?;
        Ok(written)
    }

    /// Takes the app out of an installer package, without running it or needing an administrator.
    pub fn extract_package<F: FnMut(ExtractProgress)>(
        package: &Path,
        destination: &Path,
        on_progress: &mut F,
    ) -> CoreResult<u64> {
        let expected = std::fs::metadata(package)?.len();
        let work = destination.join(".package");
        if work.exists() {
            std::fs::remove_dir_all(&work)?;
        }
        let (package, target) = (package.to_path_buf(), destination.to_path_buf());
        let written = with_sampled_progress(destination, expected, on_progress, move || {
            let args = [
                "--expand-full".as_ref(),
                package.as_os_str(),
                work.as_os_str(),
            ];
            let taken = run("/usr/sbin/pkgutil", &args)
                .and_then(|()| make_writable(&work))
                .and_then(|()| super::take_apps(&work, &target));
            if let Err(e) = std::fs::remove_dir_all(&work) {
                tracing::warn!(?work, error = %e, "could not remove the unpacked package");
            }
            taken?;
            drop_links_leaving(&target, &target)
        })?;
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gameyfin-mac-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, rel: &str, content: &[u8]) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            path
        }

        /// A bundle's inside at `rel`, which need not end in `.app`.
        fn bundle(&self, rel: &str, name: &str) {
            let plist = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleName</key><string>{name}</string>\
                 <key>CFBundleExecutable</key><string>play</string></dict></plist>"
            );
            self.file(&format!("{rel}/Contents/Info.plist"), plist.as_bytes());
            self.file(&format!("{rel}/Contents/MacOS/play"), b"x");
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A file that ends the way a disk image does.
    fn image(start: &[u8]) -> Vec<u8> {
        let mut bytes = start.to_vec();
        bytes.resize(2048, 0);
        bytes[1536..1540].copy_from_slice(b"koly");
        bytes
    }

    #[test]
    fn a_bundle_without_a_readable_description_still_has_its_only_program() {
        let t = Folder::new("program");
        t.bundle("Game.app", "Game");
        t.file("Game.app/Contents/MacOS/helper", b"x");
        let app = t.0.join("Game.app");
        assert_eq!(bundle_program(&app), Some(app.join("Contents/MacOS/play")));

        // Two files and no word on which.
        t.file("Game.app/Contents/Info.plist", b"broken");
        assert_eq!(bundle_program(&app), None);
        std::fs::remove_file(app.join("Contents/MacOS/helper")).unwrap();
        assert_eq!(bundle_program(&app), Some(app.join("Contents/MacOS/play")));
    }

    #[test]
    fn a_description_cannot_name_a_program_outside_the_bundle() {
        let t = Folder::new("escape");
        t.bundle("Game.app", "Game");
        let plist = "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
             <key>CFBundleExecutable</key><string>../../../other</string></dict></plist>";
        t.file("Game.app/Contents/Info.plist", plist.as_bytes());
        t.file("other", b"x");
        let app = t.0.join("Game.app");
        assert_eq!(bundle_program(&app), Some(app.join("Contents/MacOS/play")));
    }

    #[test]
    fn images_and_packages_are_told_by_their_content() {
        let t = Folder::new("content");
        let mut package = b"xar!".to_vec();
        package.resize(2048, 0);
        for (content, expected) in [
            // One packed with bzip2 starts like a tar packed with it.
            (image(b"BZh9"), Some(ArchiveKind::MacDiskImage)),
            (package, Some(ArchiveKind::MacPackage)),
            (vec![0; 2048], None),
            (b"xar!".to_vec(), None),
        ] {
            let path = t.file("Game", &content);
            assert_eq!(container(&mut File::open(path).unwrap()).unwrap(), expected);
        }
    }

    #[test]
    fn the_app_is_taken_out_of_a_package_and_named() {
        let t = Folder::new("package");
        // How GOG packs a game: only its script knows the inside is an app.
        t.bundle("out/package.pkg/Scripts/payload", "Celeste: Farewell");
        t.bundle("out/other.pkg/Payload/Applications/Editor.app", "Editor");
        take_apps(&t.0.join("out"), &t.0).unwrap();
        assert!(t
            .0
            .join("Celeste Farewell.app/Contents/MacOS/play")
            .is_file());
        assert!(t.0.join("Editor.app/Contents/MacOS/play").is_file());

        t.file("dlc/package.pkg/Scripts/payload/level.dat", b"x");
        assert!(take_apps(&t.0.join("dlc"), &t.0).is_err());
    }

    #[test]
    fn an_image_inside_an_archive_is_unpacked_and_dropped() {
        let t = Folder::new("nested");
        let game = t.file("Game/game.dmg", &image(b""));
        let dlc = t.file("Game/game_dlc_1.dmg", &image(b""));
        let data = t.file("Game/data.pkg", &[0; 2048]);
        unpack_nested_with(&t.0, |container, _| {
            if *container == dlc {
                return Err(CoreError::Other(NO_APP.into()));
            }
            assert_eq!(*container, game);
            t.bundle(".unpacking/Game.app", "Game");
            t.file(".unpacking/Game/Manual.txt", b"x");
            Ok(())
        })
        .unwrap();
        assert!(!game.exists() && dlc.exists() && data.exists());
        assert!(t.0.join("Game/Manual.txt").is_file(), "folders are joined");
        assert!(!t.0.join(".unpacking").exists());

        // Now that there is an app, whatever else came along is left alone.
        unpack_nested_with(&t.0, |_, _| panic!("nothing to unpack")).unwrap();
    }

    #[test]
    fn an_image_that_fails_halfway_leaves_no_half_app_and_can_be_tried_again() {
        let t = Folder::new("halfway");
        let game = t.file("game.dmg", &image(b""));
        for _ in 0..2 {
            let result = unpack_nested_with(&t.0, |_, _| {
                t.bundle(".unpacking/Game.app", "Game");
                Err(CoreError::Other("disk full".into()))
            });
            assert!(result.is_err());
            assert!(game.exists() && !t.0.join("Game.app").exists());
            assert!(!t.0.join(".unpacking").exists());
        }
        unpack_nested_with(&t.0, |_, _| {
            t.bundle(".unpacking/Game.app", "Game");
            Ok(())
        })
        .unwrap();
        assert!(!game.exists() && t.0.join("Game.app/Contents/MacOS/play").is_file());
    }

    #[test]
    fn a_package_inside_an_image_is_unpacked_too() {
        let t = Folder::new("layers");
        // Named like the image it is in, which must not make it go with that.
        let outer = t.file("Game.dmg", &image(b"outer"));
        let mut order = Vec::new();
        unpack_nested_with(&t.0, |container, _| {
            order.push(std::fs::read(container).unwrap()[..5].to_vec());
            if order.len() == 1 {
                t.file(".unpacking/Game.dmg", &image(b"inner"));
            } else {
                t.bundle(".unpacking/Game.app", "Game");
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(order, [b"outer", b"inner"]);
        assert!(!outer.exists());
    }

    #[test]
    fn images_that_never_lead_to_an_app_end_in_an_error() {
        let t = Folder::new("endless");
        t.file("game.dmg", &image(b""));
        let mut opened = 0;
        let result = unpack_nested_with(&t.0, |_, _| {
            opened += 1;
            t.file(&format!(".unpacking/next/{opened}.dmg"), &image(b""));
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(opened, MAX_LAYERS);
    }

    /// Runs one of the system's packing tools. `hdiutil` is at times busy, and then works again.
    #[cfg(target_os = "macos")]
    fn pack(program: &str, args: &[&str], paths: &[&Path]) {
        for attempt in 1.. {
            let output = std::process::Command::new(program)
                .args(args)
                .args(paths)
                .output()
                .unwrap();
            if output.status.success() {
                return;
            }
            let reason = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(attempt < 5, "{program}: {reason}");
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }

    #[cfg(target_os = "macos")]
    const NEW_IMAGE: &[&str] = &[
        "create",
        "-format",
        "UDZO",
        "-volname",
        "Game",
        "-srcfolder",
    ];

    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_is_copied_out_of_a_real_image() {
        let t = Folder::new("real-image");
        t.bundle("image/Celeste.app", "Celeste");
        std::os::unix::fs::symlink("/Applications", t.0.join("image/Applications")).unwrap();
        let (image, out) = (t.0.join("game.dmg"), t.0.join("out"));
        pack("/usr/bin/hdiutil", NEW_IMAGE, &[&t.0.join("image"), &image]);

        crate::extract::extract(&image, &out, |_| {}).unwrap();
        assert!(out.join("Celeste.app/Contents/MacOS/play").is_file());
        assert!(!out.join("Applications").is_symlink());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_real_package_as_gog_makes_them_is_unpacked_from_inside_an_image() {
        use std::os::unix::fs::PermissionsExt;
        let t = Folder::new("real-package");
        // The game travels beside the install script, not as the package's own payload.
        t.bundle("scripts/payload", "Celeste");
        let script = t.file("scripts/preinstall", b"#!/bin/sh\nexit 0\n");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let part = t.0.join("package.pkg");
        let scripts = t.0.join("scripts");
        let args = [
            "--nopayload",
            "--identifier",
            "org.gameyfin.test",
            "--scripts",
        ];
        pack("/usr/bin/pkgbuild", &args, &[&scripts, &part]);
        std::fs::create_dir_all(t.0.join("image")).unwrap();
        let whole = t.0.join("image/celeste.pkg");
        pack("/usr/bin/productbuild", &["--package"], &[&part, &whole]);
        std::fs::create_dir_all(t.0.join("out/Game")).unwrap();
        let image = t.0.join("out/Game/celeste.dmg");
        pack("/usr/bin/hdiutil", NEW_IMAGE, &[&t.0.join("image"), &image]);

        let out = t.0.join("out");
        unpack_nested(&out).unwrap();
        assert!(out.join("Celeste.app/Contents/MacOS/play").is_file());
        assert!(!image.exists() && !out.join("celeste.pkg").exists());
        assert!(!out.join(".package").exists());
    }

    #[test]
    fn nested_images_without_an_app_are_reported() {
        let t = Folder::new("nested-none");
        t.file("game.dmg", &image(b""));
        let fails = |_: &Path, _: &Path| Err(CoreError::Other(NO_APP.into()));
        assert!(unpack_nested_with(&t.0, fails).is_err());
    }
}
