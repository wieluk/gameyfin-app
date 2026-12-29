//! A downloaded save helper in the config folder, which wins over the bundled, read-only one.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::github;

const RELEASES_API: &str = "https://api.github.com/repos/mtkennerly/ludusavi/releases";

/// Marker recording what was installed, so the version shows without running anything.
const MARKER: &str = ".gameyfin-ludusavi.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveToolRelease {
    pub version: String,
    pub asset: String,
    pub url: String,
    pub size_bytes: u64,
    /// From GitHub's asset digest: catches a corrupted transfer, not a malicious publisher.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstalledSaveTool {
    pub version: String,
    pub binary: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveToolStatus {
    /// None until the helper has run once and downloaded it.
    pub manifest: Option<ManifestInfo>,
    /// A user-installed copy, if there is one. Absent means the bundled build is in use.
    pub installed: Option<InstalledSaveTool>,
    /// The version shipped with the app, which is the fallback.
    pub bundled: Option<String>,
    pub latest: Option<SaveToolRelease>,
    /// Recent versions, newest first, for choosing a specific one.
    pub available: Vec<String>,
}

impl SaveToolStatus {
    /// Whether a newer version exists. Unknown when unreachable, which is not up to date.
    pub fn update_available(&self) -> bool {
        let latest = self.latest.as_ref();
        latest.is_some_and(|latest| self.in_use() != Some(&latest.version))
    }

    /// The version actually being run: an installed copy wins over the bundled one.
    pub fn in_use(&self) -> Option<&str> {
        self.installed
            .as_ref()
            .map(|i| i.version.as_str())
            .or(self.bundled.as_deref())
    }
}

pub fn save_tool_root(config_dir: &Path) -> PathBuf {
    config_dir.join("ludusavi-bin")
}

fn binary_name() -> &'static str {
    if cfg!(windows) {
        "ludusavi.exe"
    } else {
        "ludusavi"
    }
}

/// The database of save locations. Updated apart from the helper, since it changes more often.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ManifestInfo {
    /// When it was last written, RFC 3339.
    pub updated_at: Option<String>,
    pub bytes: u64,
}

/// What the helper knows, read from the file so a failed update does not look fresh.
pub fn manifest_info(ludusavi_config_dir: &Path) -> Option<ManifestInfo> {
    let metadata = std::fs::metadata(ludusavi_config_dir.join("manifest.yaml")).ok()?;
    Some(ManifestInfo {
        updated_at: metadata.modified().ok().and_then(|time| {
            time::OffsetDateTime::from(time)
                .format(&time::format_description::well_known::Rfc3339)
                .ok()
        }),
        bytes: metadata.len(),
    })
}

/// The user-installed helper, or None when only the bundled one is present.
pub fn installed(config_dir: &Path) -> Option<InstalledSaveTool> {
    let marker = save_tool_root(config_dir).join(MARKER);
    let text = std::fs::read_to_string(marker).ok()?;
    let record: InstalledSaveTool = serde_json::from_str(&text).ok()?;
    // A half-finished install should report as absent rather than as a broken version.
    record.binary.is_file().then_some(record)
}

fn asset_for(version: &str) -> CoreResult<String> {
    let suffix = if cfg!(windows) {
        "win64.zip"
    } else if cfg!(target_os = "macos") {
        "mac.tar.gz"
    } else if cfg!(target_arch = "x86_64") {
        "linux.tar.gz"
    } else {
        return Err(CoreError::Other(
            "the save helper does not publish a build for this architecture".into(),
        ));
    };
    Ok(format!("ludusavi-{version}-{suffix}"))
}

pub async fn releases(http: &reqwest::Client, limit: usize) -> CoreResult<Vec<SaveToolRelease>> {
    let mut found = Vec::new();
    for entry in github::releases(http, RELEASES_API, limit).await? {
        let Some(asset) = entry.asset(&asset_for(&entry.tag_name)?) else {
            continue;
        };
        // Releases from before GitHub kept digests cannot be checked.
        let Some(sha256) = asset.sha256() else {
            continue;
        };
        // Pre-releases are opt-in upstream and not something to offer by default.
        if !entry.prerelease {
            found.push(SaveToolRelease {
                asset: asset.name.clone(),
                url: asset.url.clone(),
                size_bytes: asset.size,
                sha256,
                version: entry.tag_name.clone(),
            });
        }
    }
    if found.is_empty() {
        return Err(CoreError::Other(
            "no save helper build was published for this system".into(),
        ));
    }
    Ok(found)
}

/// Downloads and installs one release, replacing whatever was installed before.
pub async fn install<F>(
    config_dir: &Path,
    release: &SaveToolRelease,
    downloader: &crate::download::Downloader,
    on_progress: F,
) -> CoreResult<InstalledSaveTool>
where
    F: FnMut(crate::download::Progress) + Send,
{
    let root = save_tool_root(config_dir);
    let package = github::Package {
        root: &root,
        url: &release.url,
        asset: &release.asset,
        label: "save helper",
        checksum: github::Checksum::Sha256(release.sha256.clone()),
    };
    let unpack = |archive: &Path, into: &Path| {
        crate::extract::extract(archive, into, |_| {})?;
        find_binary(into)
    };
    let place = |_: &Path| root.join(binary_name());
    let target = package
        .install(downloader, on_progress, unpack, place)
        .await?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let runnable = std::fs::Permissions::from_mode(0o755);
        tokio::fs::set_permissions(&target, runnable).await?;
    }

    let record = InstalledSaveTool {
        version: release.version.clone(),
        binary: target,
    };
    tokio::fs::write(
        root.join(MARKER),
        serde_json::to_vec_pretty(&record)
            .map_err(|e| CoreError::Other(format!("could not record the version: {e}")))?,
    )
    .await?;

    Ok(record)
}

/// Removes a user-installed helper, falling back to the bundled one.
pub async fn remove(config_dir: &Path) -> CoreResult<()> {
    let root = save_tool_root(config_dir);
    if root.exists() {
        tokio::fs::remove_dir_all(&root).await?;
    }
    Ok(())
}

/// The helper in the unpacked tree. Searched, since the layout is upstream's to change:
/// from 0.32 the Mac build is `Ludusavi.app/Contents/MacOS/Ludusavi`.
fn find_binary(root: &Path) -> CoreResult<PathBuf> {
    let wanted = binary_name();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let (path, entry_name) = (entry.path(), entry.file_name());
            if path.is_dir() {
                stack.push(path);
            } else if entry_name.eq_ignore_ascii_case(wanted) {
                return Ok(path);
            }
        }
    }
    Err(CoreError::Other(
        "the download did not contain the save helper".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str) -> SaveToolRelease {
        SaveToolRelease {
            version: version.into(),
            asset: "x".into(),
            url: "https://example.invalid/x".into(),
            size_bytes: 1,
            sha256: String::new(),
        }
    }

    fn status(
        installed: Option<&str>,
        bundled: Option<&str>,
        latest: Option<&str>,
    ) -> SaveToolStatus {
        SaveToolStatus {
            manifest: None,
            installed: installed.map(|v| InstalledSaveTool {
                version: v.into(),
                binary: PathBuf::from("/tmp/ludusavi"),
            }),
            bundled: bundled.map(str::to_string),
            latest: latest.map(release),
            available: Vec::new(),
        }
    }

    #[test]
    fn the_installed_copy_runs_when_there_is_one() {
        assert_eq!(
            Some("v0.31.0"),
            status(Some("v0.31.0"), Some("v0.30.0"), None).in_use()
        );
        assert_eq!(
            Some("v0.30.0"),
            status(None, Some("v0.30.0"), None).in_use()
        );
    }

    #[test]
    fn an_update_is_offered_only_when_a_newer_release_is_known() {
        for (installed, bundled, latest, expected, why) in [
            (
                None,
                Some("v0.30.0"),
                Some("v0.31.0"),
                true,
                "bundled is behind",
            ),
            (
                Some("v0.30.0"),
                Some("v0.30.0"),
                Some("v0.31.0"),
                true,
                "installed is behind",
            ),
            (
                Some("v0.31.0"),
                Some("v0.30.0"),
                Some("v0.31.0"),
                false,
                "already running the newest",
            ),
            (
                None,
                Some("v0.31.0"),
                Some("v0.31.0"),
                false,
                "bundled is newest",
            ),
            // Offline is not the same as current; claiming otherwise hides an update.
            (
                Some("v0.30.0"),
                None,
                None,
                false,
                "no feed to compare against",
            ),
        ] {
            assert_eq!(
                status(installed, bundled, latest).update_available(),
                expected,
                "{why}"
            );
        }
    }

    #[test]
    fn the_asset_name_matches_what_upstream_publishes() {
        let name = asset_for("v0.31.0").unwrap();
        assert!(name.starts_with("ludusavi-v0.31.0-"), "{name}");
        if cfg!(windows) {
            assert!(name.ends_with("win64.zip"), "{name}");
        } else if cfg!(target_os = "macos") {
            assert!(name.ends_with("mac.tar.gz"), "{name}");
        } else {
            assert!(name.ends_with("linux.tar.gz"), "{name}");
        }
    }

    #[test]
    fn the_helper_is_found_inside_an_app_and_in_any_case() {
        let dir = std::env::temp_dir().join(format!("gameyfin-tool-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let inside = dir.join("Ludusavi.app/Contents/MacOS");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(dir.join("Ludusavi.app/Contents/Info.plist"), "").unwrap();
        assert!(find_binary(&dir).is_err());

        let helper = inside.join(binary_name().replace("ludusavi", "Ludusavi"));
        std::fs::write(&helper, "").unwrap();
        assert_eq!(find_binary(&dir).unwrap(), helper);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_half_finished_install_reports_as_absent() {
        let dir = std::env::temp_dir().join(format!("gameyfin-tool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(save_tool_root(&dir)).unwrap();
        // A marker naming a binary that was never unpacked.
        std::fs::write(
            save_tool_root(&dir).join(MARKER),
            serde_json::to_string(&InstalledSaveTool {
                version: "v0.31.0".into(),
                binary: dir.join("nothing-here"),
            })
            .unwrap(),
        )
        .unwrap();

        assert!(installed(&dir).is_none());
    }
}
