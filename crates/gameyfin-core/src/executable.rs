//! Scores candidates for the executable to launch, asking rather than being wrongly sure.

use std::path::{Path, PathBuf};

use crate::host::Host;

/// Directories that never contain the game itself.
const EXCLUDED_DIRS: &[&str] = &[
    "_commonredist",
    "commonredist",
    "_redist",
    "redist",
    "redistributable",
    "redistributables",
    "_redistributables",
    "directx",
    "_directx",
    "dotnet",
    "vcredist",
    "$plugins",
    "__installer",
    "dxsetup",
    "prerequisites",
    "_prerequisites",
];

/// Filename stems that are support tooling rather than the game.
const EXCLUDED_STEMS: &[&str] = &[
    "unins000",
    "uninstall",
    "uninstaller",
    "setup",
    "install",
    "installer",
    "vcredist_x86",
    "vcredist_x64",
    "dxsetup",
    "dotnetfx",
    "oalinst",
    "crashreporter",
    "crashhandler",
    "crashpad_handler",
    "unitycrashhandler32",
    "unitycrashhandler64",
    "ue4prereqsetup_x64",
    "ueprereqsetup_x64",
    "notification_helper",
];

/// Subfolder levels searched: engines nest `Binaries/Win64` deep, past that it is assets.
const LAUNCH_DEPTH: usize = 8;
const SETUP_DEPTH: usize = 6;
/// Uninstallers sit at the top, or in a folder of their own just below it.
const UNINSTALLER_DEPTH: usize = 1;

/// Words that name an update program, as releases ship beside the game's setup.
const PATCH_WORDS: &[&str] = &["patch", "update", "hotfix"];

/// Filename stems that identify a setup program rather than the game.
const INSTALLER_STEMS: &[&str] = &["setup", "install", "installer", "autorun"];

/// Whether a filename names a runtime redistributable rather than a game.
fn is_redistributable(stem: &str) -> bool {
    const MARKERS: &[&str] = &[
        "vcredist",
        "vc_redist",
        "directx",
        "dxweb",
        "dxsetup",
        "dotnet",
        "ndp4",
        "oalinst",
        "openal",
        "physx",
        "xnafx",
        "ue4prereq",
        "ueprereq",
    ];
    MARKERS.iter().any(|marker| stem.contains(marker))
}

/// The file stem in lower case, empty without one.
fn lower_stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

pub(crate) fn has_extension(path: &Path, wanted: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(wanted))
}

/// Whether Windows can start it: a program, or an installer package.
pub(crate) fn is_windows_runnable(path: &Path) -> bool {
    has_extension(path, "exe") || has_extension(path, "msi")
}

/// Whether a filename looks like a setup program *for the game* (redistributables excluded).
pub fn looks_like_installer(path: &Path) -> bool {
    let stem = lower_stem(path);
    // "uninstall" ends in "install".
    if is_redistributable(&stem) || stem.starts_with("unins") {
        return false;
    }
    has_extension(path, "msi")
        || has_extension(path, "exe")
            && INSTALLER_STEMS
                .iter()
                .any(|marker| stem.starts_with(&format!("{marker}_")) || stem.ends_with(marker))
}

/// Whether a program looks like an update for the game. Whole words, so not `Updater.exe`.
pub fn looks_like_patch(path: &Path) -> bool {
    let lower = lower_stem(path);
    is_windows_runnable(path)
        && !is_redistributable(&lower)
        && !lower.starts_with("unins")
        // The original case, since a capital also starts a word.
        && crate::setups::words(&path.file_stem().unwrap_or_default().to_string_lossy())
            .iter()
            .any(|w| PATCH_WORDS.contains(&w.as_str()))
}

pub fn looks_like_uninstaller(path: &Path) -> bool {
    let stem = lower_stem(path);
    has_extension(path, "exe")
        && (stem.starts_with("unins") || stem == "uninstall" || stem == "uninstaller")
}

/// Finds an uninstaller, which cleans up registry entries and shortcuts.
pub fn find_uninstaller(root: &Path) -> Option<PathBuf> {
    find_programs(root, UNINSTALLER_DEPTH, true, looks_like_uninstaller)
        .ok()?
        .into_iter()
        .next()
}

fn depth_below(root: &Path, path: &Path) -> usize {
    path.strip_prefix(root)
        .map(|r| r.components().count())
        .unwrap_or(0)
}

/// Finds setup programs, for archives that hold an installer rather than a game.
pub fn find_installers(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    find_programs(root, SETUP_DEPTH, true, looks_like_installer)
}

/// Setup and update programs in a download. An installed game's `update.exe` is its own.
pub fn find_download_setups(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    find_programs(root, SETUP_DEPTH, true, |path| {
        looks_like_installer(path) || looks_like_patch(path)
    })
}

/// Every program in a download, redistributables included, for picking by hand.
pub fn find_download_programs(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    find_programs(root, SETUP_DEPTH, false, |path| {
        is_windows_runnable(path) && !looks_like_uninstaller(path)
    })
}

/// Matching files, shallower first: the top-level setup.exe is the one to run.
fn find_programs(
    root: &Path,
    max_depth: usize,
    skip_excluded: bool,
    wanted: impl Fn(&Path) -> bool,
) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    walk(
        Host::current(),
        root,
        max_depth,
        skip_excluded,
        &mut |path| {
            if wanted(&path) {
                found.push(path);
            }
        },
    )?;
    found.sort_by_cached_key(|p| (depth_below(root, p), p.clone()));
    Ok(found)
}

/// Walks a game folder. Only the top must be readable, so one locked subfolder hides nothing.
/// On a Mac an app is its program, as the rest of what is inside starts nothing.
fn walk(
    host: Host,
    dir: &Path,
    levels: usize,
    skip_excluded: bool,
    visit: &mut impl FnMut(PathBuf),
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if levels == 0 || (skip_excluded && EXCLUDED_DIRS.contains(&name.as_str())) {
                continue;
            }
            if host == Host::Mac && crate::mac::is_app_folder(&path) {
                // A broken app starts nothing, and none of its files can stand in for it.
                if let Some(program) = crate::mac::bundle_program(&path) {
                    visit(program);
                }
                continue;
            }
            if let Err(e) = walk(host, &path, levels - 1, skip_excluded, visit) {
                tracing::debug!(?path, error = %e, "skipping a folder that cannot be read");
            }
        } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
            // A linked file is followed; a linked folder is not, since it can loop.
            visit(path);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub path: PathBuf,
    pub score: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Detection {
    /// One candidate stands clearly apart; safe to launch without asking.
    Confident(PathBuf),
    /// Several plausible candidates, best first, ask the user.
    Ambiguous(Vec<Candidate>),
    None,
}

impl Detection {
    pub fn confident(&self) -> Option<&Path> {
        match self {
            Detection::Confident(p) => Some(p),
            _ => None,
        }
    }
}

/// How much better the top candidate must be before it is chosen unattended.
const DECISIVE_MARGIN: i32 = 15;

/// Every launch candidate under `root`, best first, so a picker can offer the runner-up.
pub fn candidates(root: &Path, title: &str) -> std::io::Result<Vec<Candidate>> {
    candidates_on(Host::current(), root, title)
}

fn candidates_on(host: Host, root: &Path, title: &str) -> std::io::Result<Vec<Candidate>> {
    // An app chosen by hand is the root itself, and a helper inside it is never the game.
    if host == Host::Mac && crate::mac::is_bundle(root) {
        let program = crate::mac::bundle_program(root);
        return Ok(program
            .map(|path| Candidate { path, score: 0 })
            .into_iter()
            .collect());
    }
    let mut candidates = Vec::new();
    walk(host, root, LAUNCH_DEPTH, true, &mut |path| {
        if let Some(score) = score_file(host, root, &path, title) {
            candidates.push(Candidate { path, score });
        }
    })?;

    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            // Stable, predictable ordering for equal scores.
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(candidates)
}

/// The one candidate worth launching unattended. `title` rewards a binary resembling it.
pub fn detect(root: &Path, title: &str) -> std::io::Result<Detection> {
    detect_on(Host::current(), root, title)
}

fn detect_on(host: Host, root: &Path, title: &str) -> std::io::Result<Detection> {
    // GOG names the program itself, which for a DOS game is an emulator no score would pick.
    if let Some(program) = crate::gog::main_program(root).filter(|path| is_executable(host, path)) {
        return Ok(Detection::Confident(program));
    }
    let mut candidates = candidates_on(host, root, title)?;

    let decisive = match candidates.as_slice() {
        [] => return Ok(Detection::None),
        [_] => true,
        [first, second, ..] => first.score - second.score >= DECISIVE_MARGIN,
    };
    if decisive {
        return Ok(Detection::Confident(candidates.swap_remove(0).path));
    }
    if let Some(path) = named_after_title(host, root, &candidates, title) {
        return Ok(Detection::Confident(path));
    }

    Ok(Detection::Ambiguous(candidates))
}

/// A program named exactly after the game, the shallowest one. A tie is left to the user.
fn named_after_title(
    host: Host,
    root: &Path,
    candidates: &[Candidate],
    title: &str,
) -> Option<PathBuf> {
    let title = normalize(title);
    if title.is_empty() {
        return None;
    }
    let mut matches: Vec<&Path> = candidates
        .iter()
        .map(|c| c.path.as_path())
        .filter(|p| {
            shown(host, root, p)
                .file_stem()
                .is_some_and(|s| normalize(&s.to_string_lossy()) == title)
        })
        .collect();
    matches.sort_by_key(|p| depth_below(root, p));
    match matches.as_slice() {
        [only] => Some(only.to_path_buf()),
        [first, second, ..] if depth_below(root, first) < depth_below(root, second) => {
            Some(first.to_path_buf())
        }
        _ => None,
    }
}

/// What a program is judged by: on a Mac the app it is in, whose name and place are the game's.
fn shown<'a>(host: Host, root: &Path, program: &'a Path) -> &'a Path {
    match host {
        Host::Mac => crate::mac::bundle_around(root, program).unwrap_or(program),
        _ => program,
    }
}

/// Whether a folder holds a game for Windows and nothing this system can start.
pub fn is_only_for_windows(root: &Path) -> bool {
    is_only_for_windows_on(Host::current(), root)
}

fn is_only_for_windows_on(host: Host, root: &Path) -> bool {
    if host.runs_windows_programs() {
        return false;
    }
    let mut windows = false;
    let walked = walk(host, root, LAUNCH_DEPTH, false, &mut |path| {
        windows |= is_windows_runnable(&path);
    });
    walked.is_ok() && windows && candidates_on(host, root, "").is_ok_and(|found| found.is_empty())
}

/// Whether a folder holds an app that a Mac can start, uninstallers and the like aside.
pub(crate) fn has_mac_app(root: &Path) -> bool {
    let is_in_app = |path: &Path| {
        crate::mac::is_bundle(root) || crate::mac::bundle_around(root, path).is_some()
    };
    candidates_on(Host::Mac, root, "")
        .is_ok_and(|found| found.iter().any(|candidate| is_in_app(&candidate.path)))
}

/// Whether a Mac can start nothing in a folder. Elsewhere the user is left to pick a program.
pub fn has_nothing_for_a_mac(root: &Path) -> bool {
    has_nothing_for_a_mac_on(Host::current(), root)
}

fn has_nothing_for_a_mac_on(host: Host, root: &Path) -> bool {
    host == Host::Mac && candidates_on(host, root, "").is_ok_and(|found| found.is_empty())
}

/// Score a file, or `None` if it is not a launch candidate at all.
fn score_file(host: Host, root: &Path, path: &Path, title: &str) -> Option<i32> {
    let app = shown(host, root, path);
    if app == path && !is_executable(host, path) {
        return None;
    }
    let path = app;

    let stem = path.file_stem()?.to_string_lossy().to_ascii_lowercase();

    if EXCLUDED_STEMS.contains(&stem.as_str()) {
        return None;
    }

    let mut score = 0;

    // Shallower is better: the launcher usually sits at the top of the game folder.
    score += match depth_below(root, path) {
        1 => 30,
        2 => 18,
        3 => 8,
        _ => 0,
    };

    // Resemblance to the game's title is the strongest positive signal.
    let normalized_title = normalize(title);
    let normalized_stem = normalize(&stem);
    if !normalized_title.is_empty() {
        if normalized_stem == normalized_title {
            score += 40;
        } else if normalized_stem.contains(&normalized_title)
            || normalized_title.contains(&normalized_stem)
        {
            score += 22;
        }
    }

    // Common conventions for the real entry point.
    if matches!(stem.as_str(), "start" | "launch" | "launcher" | "play") {
        score += 10;
    }

    // Editors and dedicated servers ship alongside the game but are not it.
    if stem.ends_with("-server") || stem.ends_with("_server") || stem.contains("dedicated") {
        score -= 25;
    }
    if stem.contains("editor") || stem.contains("config") || stem.contains("settings") {
        score -= 15;
    }

    Some(score)
}

/// Whether a file looks launchable. Linux runs Windows programs too, through Proton.
fn is_executable(host: Host, path: &Path) -> bool {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match extension {
        #[cfg(unix)]
        None if host == Host::Mac => {
            crate::runtime::is_executable_file(path) && crate::extract::is_native_program(path)
        }
        Some(ext) if host == Host::Mac => matches!(ext.as_str(), "sh" | "command"),
        Some(ext) => matches!(ext.as_str(), "exe" | "x86_64" | "x86" | "sh" | "appimage"),
        // Extensionless: only interesting if the OS marks it executable.
        None => cfg!(unix) && crate::runtime::is_executable_file(path),
    }
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// What every compound file starts with, Windows Installer packages among them.
const COMPOUND_FILE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Whether a file is a Windows Installer package by its name and its first bytes.
pub fn is_msi_package(path: &Path) -> bool {
    crate::launch::is_msi(path) && starts_with(path, &COMPOUND_FILE)
}

/// Whether Windows can start a file, checked early for a better message than Wine's.
pub fn looks_like_windows_program(path: &Path) -> bool {
    is_msi_package(path) || starts_with(path, b"MZ")
}

fn starts_with<const N: usize>(path: &Path, signature: &[u8; N]) -> bool {
    use std::io::Read;

    let mut start = [0u8; N];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut start))
        .is_ok()
        && start == *signature
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsArch {
    X86,
    X86_64,
    Arm64,
    Other,
}

/// The machine field of a PE header. `None` when the file is not a PE at all.
pub fn windows_arch(path: &Path) -> Option<WindowsArch> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let mut mz = [0u8; 2];
    file.read_exact(&mut mz).ok()?;
    if &mz != b"MZ" {
        return None;
    }

    file.seek(SeekFrom::Start(0x3c)).ok()?;
    let mut offset = [0u8; 4];
    file.read_exact(&mut offset).ok()?;
    file.seek(SeekFrom::Start(u32::from_le_bytes(offset) as u64))
        .ok()?;

    let mut header = [0u8; 6];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"PE\0\0" {
        return None;
    }

    Some(match u16::from_le_bytes([header[4], header[5]]) {
        0x014c => WindowsArch::X86,
        0x8664 => WindowsArch::X86_64,
        0xaa64 => WindowsArch::Arm64,
        _ => WindowsArch::Other,
    })
}

/// Whether a program is 32-bit, which is what decides if it needs 32-bit libraries.
pub fn is_32bit_windows_program(path: &Path) -> bool {
    windows_arch(path) == Some(WindowsArch::X86)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These games are for Windows and Linux, whatever the tests run on.
    fn detect(root: &Path, title: &str) -> std::io::Result<Detection> {
        detect_on(Host::Linux, root, title)
    }

    /// A file with just enough of a PE header to read its machine field.
    fn fake_pe(dir: &std::path::Path, name: &str, machine: u16) -> PathBuf {
        let mut bytes = vec![0u8; 0x100];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        bytes[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn the_pe_machine_field_tells_32_bit_from_64_bit() {
        let dir = std::env::temp_dir().join(format!("gameyfin-pe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let setup = fake_pe(&dir, "setup.exe", 0x014c);
        let game = fake_pe(&dir, "game.exe", 0x8664);
        assert_eq!(windows_arch(&setup), Some(WindowsArch::X86));
        assert_eq!(windows_arch(&game), Some(WindowsArch::X86_64));
        assert!(is_32bit_windows_program(&setup));
        assert!(!is_32bit_windows_program(&game));

        // Not a PE at all, and a file too short to hold a header.
        let text = dir.join("readme.txt");
        std::fs::write(&text, b"not a program").unwrap();
        assert_eq!(windows_arch(&text), None);
        let stub = dir.join("stub.exe");
        std::fs::write(&stub, b"MZ").unwrap();
        assert_eq!(windows_arch(&stub), None);
        assert!(!is_32bit_windows_program(&stub));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("gameyfin-exe-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, rel: &str) -> &Self {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
            self
        }

        /// A Mac app whose description names `program`.
        fn app(&self, rel: &str, program: &str) -> &Self {
            let plist = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleExecutable</key><string>{program}</string></dict></plist>"
            );
            self.file(&format!("{rel}/Contents/MacOS/{program}"));
            std::fs::write(self.0.join(rel).join("Contents/Info.plist"), plist).unwrap();
            self
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_the_games_own_setup_looks_like_an_installer() {
        // The false cases are what FTL ships in `_Redist`.
        for (path, expected) in [
            ("/g/setup.exe", true),
            ("/g/Setup.EXE", true),
            ("/g/install.exe", true),
            ("/g/setup_game_1.2.exe", true),
            ("/g/GameSetup.exe", true),
            ("/g/thing.msi", true),
            ("/g/Uninstall.exe", false),
            ("/g/unins000.exe", false),
            ("/g/_Redist/dxwebsetup.exe", false),
            ("/g/_Redist/vcredist_x86.exe", false),
            ("/g/_Redist/oalinst.exe", false),
            ("/g/UE4PrereqSetup_x64.exe", false),
            ("/g/Celeste.exe", false),
            ("/g/game.x86_64", false),
            ("/g/readme.txt", false),
        ] {
            assert_eq!(looks_like_installer(Path::new(path)), expected, "{path}");
        }
    }

    #[test]
    fn update_programs_are_named_by_whole_words() {
        for (path, expected) in [
            ("/g/PATCH.exe", true),
            ("/g/Escape.From.Duckov.Update.v2.3.30-TENOKE.exe", true),
            ("/g/GamePatch.exe", true),
            ("/g/hotfix_2.msi", true),
            ("/g/Updater.exe", false),
            ("/g/Patch.bin", false),
            ("/g/dxwebupdate.exe", false),
            ("/g/Celeste.exe", false),
        ] {
            assert_eq!(looks_like_patch(Path::new(path)), expected, "{path}");
        }
    }

    #[test]
    fn a_download_offers_its_patches_but_an_install_does_not() {
        let t = Tree::new("duckov");
        t.file("setup.exe")
            .file("fg-01.bin")
            .file("MD5/QuickSFV.exe")
            .file("patches/Escape.From.Duckov.Update.v1.0.33-TENOKE/Update/PATCH.exe")
            .file("patches/Escape.From.Duckov.Update.v1.0.33-TENOKE/Update/Patch.bin")
            .file("patches/Escape.From.Duckov.Update.v2.3.30-TENOKE/Update/PATCH.exe");

        let download = find_download_setups(t.path()).unwrap();
        assert_eq!(download.len(), 3);
        assert_eq!(download[0], t.path().join("setup.exe"));
        assert_eq!(find_installers(t.path()).unwrap().len(), 1);
    }

    #[test]
    fn every_program_in_a_download_can_be_offered() {
        let t = Tree::new("all-programs");
        t.file("setup.exe")
            .file("fg-01.bin")
            .file("MD5/QuickSFV.exe")
            .file("_CommonRedist/vcredist_x64.exe")
            .file("tools/thing.msi")
            .file("unins000.exe");
        let names: Vec<String> = find_download_programs(t.path())
            .unwrap()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            ["setup.exe", "QuickSFV.exe", "vcredist_x64.exe", "thing.msi"]
        );
    }

    #[test]
    fn a_redistributable_folder_is_skipped_entirely() {
        let t = Tree::new("ftl-redist");
        t.file("FTLGame.exe")
            .file("_Redist/dxwebsetup.exe")
            .file("_Redist/vcredist_x86.exe");

        // Nothing here is the game's own setup, so nothing should be offered.
        assert!(find_installers(t.path()).unwrap().is_empty());
    }

    #[test]
    fn recognises_uninstallers() {
        // GOG ships Inno Setup's uninstaller.
        assert!(looks_like_uninstaller(Path::new("/g/unins000.exe")));
        assert!(looks_like_uninstaller(Path::new("/g/Uninstall.exe")));
        assert!(!looks_like_uninstaller(Path::new("/g/unins000.dat")));
        assert!(!looks_like_uninstaller(Path::new("/g/WallWorld.exe")));
    }

    #[test]
    fn finds_the_uninstaller_in_an_install() {
        let t = Tree::new("uninstaller");
        t.file("WallWorld.exe")
            .file("unins000.exe")
            .file("unins000.dat");

        let found = find_uninstaller(t.path()).unwrap();
        assert_eq!(found.file_name().unwrap(), "unins000.exe");
    }

    #[test]
    fn an_uninstaller_one_folder_down_is_found() {
        let t = Tree::new("uninstaller-nested");
        t.file("Game.exe").file("Uninstall/uninstall.exe");
        let found = find_uninstaller(t.path()).unwrap();
        assert_eq!(found, t.path().join("Uninstall").join("uninstall.exe"));
    }

    #[test]
    fn a_deeply_nested_game_is_still_found() {
        let t = Tree::new("deep");
        t.file("Release/Game v1.0/Game/Binaries/Win64/Shipping/Game.exe");
        let d = detect(t.path(), "Game").unwrap();
        assert_eq!(d.confident().unwrap().file_name().unwrap(), "Game.exe");
    }

    #[test]
    fn setups_inside_release_folders_are_found() {
        let t = Tree::new("deep-setups");
        t.file("Release/GOG/Game/Installer/setup.exe");
        assert_eq!(find_installers(t.path()).unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_locked_folder_does_not_hide_the_rest() {
        use std::os::unix::fs::PermissionsExt;

        let t = Tree::new("locked");
        t.file("Celeste.exe").file("locked/secret.exe");
        let locked = t.path().join("locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let found = candidates_on(Host::Linux, t.path(), "Celeste");
        // Restored first, so the tree can be cleaned up whatever the assertion says.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(found
            .unwrap()
            .iter()
            .any(|c| c.path.ends_with("Celeste.exe")));
    }

    #[test]
    fn no_uninstaller_is_not_an_error() {
        let t = Tree::new("no-uninstaller");
        t.file("Celeste.exe");
        assert!(find_uninstaller(t.path()).is_none());
    }

    #[test]
    fn finds_installers_shallowest_first() {
        let t = Tree::new("installers");
        t.file("setup.exe")
            .file("bin/install.exe")
            .file("Celeste.exe");

        let found = find_installers(t.path()).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].file_name().unwrap(), "setup.exe");
    }

    #[test]
    fn installers_in_redistributable_folders_are_ignored() {
        // vcredist's own setup must never be offered as the game's installer.
        let t = Tree::new("redist-installers");
        t.file("_CommonRedist/setup.exe").file("setup.exe");

        let found = find_installers(t.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], t.path().join("setup.exe"));
    }

    #[test]
    fn a_mac_app_is_judged_by_its_own_name_and_place() {
        let t = Tree::new("mac-app");
        t.app("Hollow Knight.app", "hk_bin")
            .file("Hollow Knight.app/Contents/MacOS/crash_reporter")
            .file("Hollow Knight.app/Contents/Resources/tool.sh")
            .app("Extras/Uninstaller.app", "un")
            .file("Hollow Knight.exe");
        let found = candidates_on(Host::Mac, t.path(), "Hollow Knight").unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].path,
            t.path().join("Hollow Knight.app/Contents/MacOS/hk_bin")
        );
        assert_eq!(found[0].score, 70, "top of the folder, and named like it");
    }

    #[test]
    fn of_two_mac_apps_the_one_named_after_the_game_wins() {
        let t = Tree::new("mac-two");
        t.app("Config Tool.app", "main").app("Hades.app", "main");
        let d = detect_on(Host::Mac, t.path(), "Hades").unwrap();
        assert!(d
            .confident()
            .unwrap()
            .starts_with(t.path().join("Hades.app")));
    }

    #[cfg(unix)]
    #[test]
    fn a_loose_mac_program_is_found_but_a_linux_one_is_not() {
        use std::os::unix::fs::PermissionsExt;

        let t = Tree::new("mac-loose");
        t.file("Game.x86_64").file("data");
        assert_eq!(
            candidates_on(Host::Mac, t.path(), "Game").unwrap(),
            Vec::new()
        );
        let script = t.path().join("game");
        std::fs::write(&script, b"#!/bin/sh").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            detect_on(Host::Mac, t.path(), "Game").unwrap(),
            Detection::Confident(script)
        );
    }

    #[test]
    fn a_windows_only_game_is_recognised_on_a_mac() {
        let t = Tree::new("mac-windows-only");
        t.file("setup.exe").file("data.bin");
        assert!(is_only_for_windows_on(Host::Mac, t.path()));
        assert!(!is_only_for_windows_on(Host::Linux, t.path()));
        // With a Mac app beside it, the game can be played.
        t.app("Game.app", "game");
        assert!(!is_only_for_windows_on(Host::Mac, t.path()));

        let data = Tree::new("mac-data-only");
        data.file("readme.txt");
        assert!(!is_only_for_windows_on(Host::Mac, data.path()));
    }

    #[test]
    fn a_lone_executable_is_confident() {
        let t = Tree::new("lone");
        t.file("Celeste.exe");
        let d = detect(t.path(), "Celeste").unwrap();
        assert_eq!(d.confident().unwrap().file_name().unwrap(), "Celeste.exe");
    }

    #[test]
    fn title_match_beats_redistributables() {
        let t = Tree::new("redist");
        t.file("Celeste.exe")
            .file("_CommonRedist/vcredist_x64.exe")
            .file("DirectX/DXSETUP.exe");
        // Excluded directories are not even scanned.
        let d = detect(t.path(), "Celeste").unwrap();
        assert_eq!(d.confident().unwrap().file_name().unwrap(), "Celeste.exe");
    }

    #[test]
    fn uninstallers_are_never_candidates() {
        let t = Tree::new("uninst");
        t.file("Celeste.exe").file("unins000.exe").file("setup.exe");
        let d = detect(t.path(), "Celeste").unwrap();
        assert_eq!(d.confident().unwrap().file_name().unwrap(), "Celeste.exe");
    }

    #[test]
    fn shallower_wins_when_names_are_equal() {
        let t = Tree::new("depth");
        t.file("Game.exe").file("bin/x64/Game.exe");
        let d = detect(t.path(), "Some Other Title").unwrap();
        assert_eq!(d.confident().unwrap(), t.path().join("Game.exe"));
    }

    #[test]
    fn dedicated_server_is_demoted() {
        let t = Tree::new("server");
        t.file("Valheim.exe").file("valheim_server.exe");
        let d = detect(t.path(), "Valheim").unwrap();
        assert_eq!(d.confident().unwrap().file_name().unwrap(), "Valheim.exe");
    }

    #[test]
    fn two_indistinguishable_games_are_ambiguous() {
        let t = Tree::new("ambiguous");
        // Neither resembles the title and both sit at the root.
        t.file("AlphaLauncher.exe").file("BetaTool.exe");
        match detect(t.path(), "Completely Different").unwrap() {
            Detection::Ambiguous(c) => assert_eq!(c.len(), 2),
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn an_app_chosen_by_hand_starts_its_own_program_and_not_a_helper() {
        let t = Tree::new("root-app");
        t.app("Hades.app", "Launch")
            .app("Hades.app/Contents/Frameworks/Hades.app", "Hades")
            .file("Hades.app/Contents/Resources/start.sh");
        let app = t.path().join("Hades.app");
        let program = app.join("Contents/MacOS/Launch");
        assert_eq!(
            detect_on(Host::Mac, &app, "Hades").unwrap(),
            Detection::Confident(program.clone())
        );
        let offered = candidates_on(Host::Mac, &app, "Hades").unwrap();
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].path, program);
        assert!(!is_only_for_windows_on(Host::Mac, &app));
    }

    #[test]
    fn a_broken_app_never_offers_one_of_its_files() {
        let t = Tree::new("broken-app");
        t.file("Hades.app/Contents/Info.plist")
            .file("Hades.app/Contents/Resources/start.sh")
            .file("Hades.app/Contents/MacOS/one")
            .file("Hades.app/Contents/MacOS/two");
        // Seen from the folder it is in, and chosen by hand.
        for root in [t.path().to_path_buf(), t.path().join("Hades.app")] {
            let found = detect_on(Host::Mac, &root, "Hades").unwrap();
            assert_eq!(found, Detection::None);
            assert!(has_nothing_for_a_mac_on(Host::Mac, &root));
        }
        assert!(!has_mac_app(t.path()));

        // A folder that only has the name is searched like any other.
        t.app("Tools.app/Hades.app", "main");
        assert!(has_mac_app(t.path()));
        assert!(!has_nothing_for_a_mac_on(Host::Mac, t.path()));
    }

    #[test]
    fn empty_directory_detects_nothing() {
        let t = Tree::new("empty");
        assert_eq!(detect(t.path(), "Anything").unwrap(), Detection::None);
    }

    #[test]
    fn non_executables_are_ignored() {
        let t = Tree::new("data");
        t.file("readme.txt").file("data.pak").file("art.png");
        assert_eq!(detect(t.path(), "Game").unwrap(), Detection::None);
    }

    #[test]
    fn punctuation_and_case_do_not_defeat_title_matching() {
        let t = Tree::new("punct");
        t.file("ReturnOfTheObraDinn.exe")
            .file("crashpad_handler.exe");
        let d = detect(t.path(), "Return of the Obra Dinn!").unwrap();
        assert_eq!(
            d.confident().unwrap().file_name().unwrap(),
            "ReturnOfTheObraDinn.exe"
        );
    }

    #[test]
    fn the_shallowest_program_named_after_the_game_wins() {
        let t = Tree::new("title-copies");
        t.file("Emberward/game/Emberward.exe")
            .file("Emberward/game/DevTest0.4.0/Emberward.exe")
            .file("Emberward/game/新增資料夾/Emberward.exe");
        let d = detect(t.path(), "Emberward").unwrap();
        assert_eq!(
            d.confident().unwrap(),
            t.path().join("Emberward/game/Emberward.exe")
        );
    }

    #[test]
    fn a_deep_program_named_after_the_game_beats_a_launcher() {
        let t = Tree::new("title-deep");
        t.file("Launcher.exe")
            .file("Game/Binaries/Win64/Emberward.exe");
        let d = detect(t.path(), "Emberward").unwrap();
        assert!(d.confident().unwrap().ends_with("Emberward.exe"));
    }

    #[test]
    fn copies_named_after_the_game_at_the_same_depth_are_ambiguous() {
        let t = Tree::new("title-tie");
        t.file("x64/Emberward.exe").file("x86/Emberward.exe");
        assert!(matches!(
            detect(t.path(), "Emberward").unwrap(),
            Detection::Ambiguous(_)
        ));
    }

    #[test]
    fn ambiguous_candidates_are_ranked_best_first() {
        let t = Tree::new("ranked");
        t.file("ZzzTool.exe").file("bin/Hades.exe");
        match detect(t.path(), "Hades").unwrap() {
            Detection::Ambiguous(c) => assert!(c[0].path.ends_with("Hades.exe")),
            // A decisive margin is also an acceptable outcome here.
            Detection::Confident(p) => assert!(p.ends_with("Hades.exe")),
            other => panic!("unexpected {other:?}"),
        }
    }
}
