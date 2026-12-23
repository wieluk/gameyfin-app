//! GOG's own record of how a game starts. Its DOSBox and ScummVM releases need it: the program
//! is the emulator, and the arguments name the game.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// One way to start the game, from a `goggame-<id>.info` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayTask {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub primary: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    game_id: Option<String>,
    root_game_id: Option<String>,
    #[serde(default)]
    play_tasks: Vec<RawTask>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTask {
    #[serde(default)]
    is_primary: bool,
    /// Absent on a link to a web page.
    path: Option<String>,
    #[serde(default)]
    arguments: String,
    #[serde(default)]
    working_dir: String,
}

/// The program GOG starts the game with, when `root` or a folder directly in it is a GOG install.
pub fn main_program(root: &Path) -> Option<PathBuf> {
    let primary = |dir: &Path| {
        play_tasks(dir)
            .into_iter()
            .find(|task| task.primary)
            .map(|task| task.program)
    };
    primary(root).or_else(|| {
        let mut folders: Vec<PathBuf> = std::fs::read_dir(root)
            .ok()?
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        folders.sort();
        folders.iter().find_map(|dir| primary(dir))
    })
}

/// How GOG starts `program`, looking from its folder up to the game's `root`.
pub fn task_for(root: &Path, program: &Path) -> Option<PlayTask> {
    program
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .find_map(|dir| {
            let mut tasks = play_tasks(dir);
            tasks.retain(|task| task.program == program);
            // One emulator can serve several tasks, such as the game and its settings.
            let chosen = tasks.iter().position(|task| task.primary).unwrap_or(0);
            (chosen < tasks.len()).then(|| tasks.swap_remove(chosen))
        })
}

/// Every task in `dir` whose program is there, the base game's before its DLC's.
fn play_tasks(dir: &Path) -> Vec<PlayTask> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with("goggame-") && name.ends_with(".info")
        })
        .map(|entry| entry.path())
        .collect();
    files.sort();
    let mut infos: Vec<Info> = files.iter().filter_map(|file| read(file)).collect();
    infos.sort_by_key(|info| info.root_game_id.is_some() && info.root_game_id != info.game_id);

    infos
        .into_iter()
        .flat_map(|info| info.play_tasks)
        .filter_map(|task| {
            Some(PlayTask {
                program: resolve(dir, &task.path?).filter(|path| path.is_file())?,
                arguments: crate::arguments::split_windows(&task.arguments),
                working_dir: Some(task.working_dir)
                    .filter(|path| !path.is_empty())
                    .and_then(|path| resolve(dir, &path))
                    .filter(|path| path.is_dir()),
                primary: task.is_primary,
            })
        })
        .collect()
}

fn read(file: &Path) -> Option<Info> {
    let bytes = std::fs::read(file).ok()?;
    let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    serde_json::from_slice(json)
        .inspect_err(|e| tracing::debug!(?file, error = %e, "unreadable GOG game file"))
        .ok()
}

/// A Windows path below `dir`, under the names on disk: the file's case need not match them.
/// `None` when it is missing or leads out of `dir`.
fn resolve(dir: &Path, windows_path: &str) -> Option<PathBuf> {
    let mut resolved = dir.to_path_buf();
    for part in windows_path.split(['\\', '/']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        let names: Vec<_> = std::fs::read_dir(&resolved)
            .ok()?
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        let name = names.iter().find(|name| *name == part).or_else(|| {
            names
                .iter()
                .find(|name| name.to_string_lossy().to_lowercase() == part.to_lowercase())
        })?;
        resolved.push(name);
    }
    Some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let root =
                std::env::temp_dir().join(format!("gameyfin-gog-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for (path, content) in files {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, content).unwrap();
            }
            Self(root)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const DOSBOX: &str = r#"{
        "gameId": "1207658930", "rootGameId": "1207658930", "name": "Old Game",
        "playTasks": [
            { "type": "URLTask", "name": "Support", "link": "https://example.com" },
            { "type": "FileTask", "name": "Settings", "path": "dosbox\\dosbox.exe",
              "arguments": "-c setup", "workingDir": "dosbox" },
            { "type": "FileTask", "isPrimary": true, "name": "Old Game",
              "path": "dosbox\\dosbox.exe", "workingDir": "dosbox",
              "arguments": "-conf \"..\\old game.conf\" -conf ..\\single.conf -noconsole" }
        ]
    }"#;

    #[test]
    fn a_dosbox_game_starts_with_the_arguments_gog_recorded() {
        let tree = Tree::new(
            "dosbox",
            &[
                ("goggame-1207658930.info", DOSBOX),
                ("DOSBOX/DOSBox.exe", ""),
            ],
        );
        let program = tree.0.join("DOSBOX/DOSBox.exe");
        assert_eq!(main_program(&tree.0), Some(program.clone()));

        let task = task_for(&tree.0, &program).unwrap();
        assert_eq!(
            task.arguments,
            [
                "-conf",
                r"..\old game.conf",
                "-conf",
                r"..\single.conf",
                "-noconsole"
            ]
        );
        assert_eq!(task.working_dir, Some(tree.0.join("DOSBOX")));
    }

    #[test]
    fn a_game_one_folder_down_is_found() {
        let tree = Tree::new(
            "nested",
            &[
                ("Old Game/goggame-1207658930.info", DOSBOX),
                ("Old Game/DOSBOX/DOSBox.exe", ""),
            ],
        );
        let program = main_program(&tree.0).unwrap();
        assert_eq!(program, tree.0.join("Old Game/DOSBOX/DOSBox.exe"));
        assert!(task_for(&tree.0, &program).unwrap().primary);
    }

    #[test]
    fn the_base_game_comes_before_its_dlc() {
        let task = |id: &str, program: &str| {
            format!(
                r#"{{ "gameId": "{id}", "rootGameId": "2",
                    "playTasks": [{{ "isPrimary": true, "path": "{program}" }}] }}"#
            )
        };
        let tree = Tree::new(
            "dlc",
            &[
                ("goggame-1.info", &task("1", "dlc.exe")),
                (
                    "goggame-2.info",
                    &format!("\u{feff}{}", task("2", "game.exe")),
                ),
                ("dlc.exe", ""),
                ("game.exe", ""),
            ],
        );
        assert_eq!(main_program(&tree.0), Some(tree.0.join("game.exe")));
    }

    #[test]
    fn nothing_is_taken_from_a_missing_program_or_one_outside_the_game() {
        let tree = Tree::new(
            "outside",
            &[
                (
                    "game/goggame-1.info",
                    r#"{ "playTasks": [
                        { "isPrimary": true, "path": "..\\other.exe" },
                        { "isPrimary": true, "path": "gone.exe" }
                    ] }"#,
                ),
                ("game/goggame-2.info", "not json"),
                ("game/game.exe", ""),
                ("other.exe", ""),
            ],
        );
        let root = tree.0.join("game");
        assert_eq!(main_program(&root), None);
        assert_eq!(task_for(&root, &root.join("game.exe")), None);
        assert_eq!(task_for(&root, &tree.0.join("other.exe")), None);
    }
}
