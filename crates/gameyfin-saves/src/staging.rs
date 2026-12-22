//! The backup folder Ludusavi reads and writes. It finds a game there by the name in its
//! `mapping.yaml`, so a save filed under another PC's title has to be relabelled to be found.

use std::path::{Path, PathBuf};

use serde_yaml_ng::Value;

use crate::error::{SaveError, SaveResult};

struct Staged {
    dir: PathBuf,
    mapping: Value,
    name: String,
}

/// Leaves one backup in `staging`, named `title`: the one filed under `made_under`, else under
/// `title`, else the only one. False when there is none to pick.
pub fn retitle(staging: &Path, title: &str, made_under: Option<&str>) -> SaveResult<bool> {
    let mut staged = list(staging)?;
    let position = |wanted: &str| staged.iter().position(|game| game.name == wanted);
    let Some(index) = made_under
        .and_then(position)
        .or_else(|| position(title))
        .or_else(|| (staged.len() == 1).then_some(0))
    else {
        return Ok(false);
    };
    let mut kept = staged.swap_remove(index);

    // Left from an earlier title: uploaded along, and able to shadow the real one.
    for stale in staged {
        tracing::info!(
            title = stale.name,
            "dropping a staged backup under an old title"
        );
        std::fs::remove_dir_all(&stale.dir)?;
    }
    if kept.name != title {
        tracing::info!(
            from = kept.name,
            to = title,
            "relabelling the staged backup"
        );
        kept.mapping["name"] = Value::String(title.to_string());
        let text = serde_yaml_ng::to_string(&kept.mapping).map_err(unwritable)?;
        std::fs::write(kept.dir.join("mapping.yaml"), text)?;
    }
    Ok(true)
}

fn unwritable(error: serde_yaml_ng::Error) -> SaveError {
    SaveError::Other(format!("could not relabel the backup: {error}"))
}

fn list(staging: &Path) -> SaveResult<Vec<Staged>> {
    let entries = match std::fs::read_dir(staging) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut staged = Vec::new();
    for entry in entries {
        let dir = entry?.path();
        let Ok(text) = std::fs::read_to_string(dir.join("mapping.yaml")) else {
            continue;
        };
        let Ok(mapping) = serde_yaml_ng::from_str::<Value>(&text) else {
            continue;
        };
        let Some(name) = mapping.get("name").and_then(Value::as_str) else {
            continue;
        };
        let name = name.to_string();
        staged.push(Staged { dir, mapping, name });
    }
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("gameyfin-retitle-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn with(self, titles: &[&str]) -> Self {
            for title in titles {
                let dir = self.0.join(title);
                std::fs::create_dir_all(&dir).unwrap();
                let text =
                    format!("---\nname: {title}\nbackups:\n  - name: \".\"\n    made: {title}\n");
                std::fs::write(dir.join("mapping.yaml"), text).unwrap();
            }
            self
        }

        /// Each staged backup as (name, title it was made under).
        fn staged(&self) -> Vec<(String, String)> {
            list(&self.0)
                .unwrap()
                .into_iter()
                .map(|game| {
                    let made = game.mapping["backups"][0]["made"].as_str().unwrap();
                    (game.name, made.to_string())
                })
                .collect()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pair(name: &str, made: &str) -> Vec<(String, String)> {
        vec![(name.to_string(), made.to_string())]
    }

    #[test]
    fn the_only_backup_takes_this_pcs_title_and_keeps_the_rest() {
        let scratch = Scratch::new("only").with(&["Theirs"]);
        assert!(retitle(&scratch.0, "Ours", None).unwrap());
        assert_eq!(scratch.staged(), pair("Ours", "Theirs"));
    }

    #[test]
    fn the_title_it_was_made_under_beats_a_stale_one_under_ours() {
        let scratch = Scratch::new("stale").with(&["Ours", "Theirs"]);
        assert!(retitle(&scratch.0, "Ours", Some("Theirs")).unwrap());
        assert_eq!(scratch.staged(), pair("Ours", "Theirs"));
    }

    #[test]
    fn nothing_is_guessed_or_removed_when_several_fit_nothing() {
        let scratch = Scratch::new("several").with(&["A", "B"]);
        assert!(!retitle(&scratch.0, "Ours", Some("Theirs")).unwrap());
        assert_eq!(scratch.staged().len(), 2);
    }

    #[test]
    fn an_empty_or_missing_folder_has_none() {
        let scratch = Scratch::new("empty");
        assert!(!retitle(&scratch.0, "Ours", None).unwrap());
        assert!(!retitle(&scratch.0.join("gone"), "Ours", None).unwrap());
    }
}
