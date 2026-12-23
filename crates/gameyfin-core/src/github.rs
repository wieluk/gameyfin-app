//! GitHub release feeds, and installing the archives they publish.

use std::path::{Path, PathBuf};

use gameyfin_api::checksum::file_hex;
use serde::Deserialize;

use crate::download::{Downloader, Progress};
use crate::error::{CoreError, CoreResult};

/// An unpack in progress. The dot keeps it out of every listing of installed builds.
pub(crate) const UNPACKING: &str = ".unpacking";

#[derive(Debug, Deserialize)]
pub(crate) struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Asset {
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    digest: Option<String>,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

impl Asset {
    /// GitHub's own digest, which catches a corrupted transfer rather than a bad publisher.
    pub fn sha256(&self) -> Option<String> {
        let digest = self.digest.as_deref()?;
        digest.strip_prefix("sha256:").map(str::to_string)
    }
}

/// A project's releases, newest first. `api` is its `/releases` URL.
pub(crate) async fn releases(
    http: &reqwest::Client,
    api: &str,
    count: usize,
) -> CoreResult<Vec<Release>> {
    let url = format!("{api}?per_page={count}");
    let feed: Vec<serde_json::Value> = get(http, &url).await?.json().await?;
    // One odd entry must not hide the rest.
    let read = |entry| serde_json::from_value(entry).ok();
    Ok(feed.into_iter().filter_map(read).collect())
}

/// A checksum file published beside an asset.
pub(crate) async fn text(http: &reqwest::Client, url: &str) -> CoreResult<String> {
    Ok(get(http, url).await?.text().await?)
}

async fn get(http: &reqwest::Client, url: &str) -> CoreResult<reqwest::Response> {
    // GitHub answers 403 without a user agent, which reads as a permissions problem.
    let request = http
        .get(url)
        .header(reqwest::header::USER_AGENT, "Gameyfin-App");
    Ok(request.send().await?.error_for_status()?)
}

pub(crate) enum Checksum {
    Sha256(String),
    Sha512(String),
}

/// An archive to install under `root`.
pub(crate) struct Package<'a> {
    pub root: &'a Path,
    pub url: &'a str,
    pub asset: &'a str,
    /// What it is called when something goes wrong.
    pub label: &'a str,
    pub checksum: Option<Checksum>,
}

impl Package<'_> {
    /// Downloads and checks the archive, then moves what `unpack` finds to `place`.
    pub async fn install<F>(
        self,
        downloader: &Downloader,
        on_progress: F,
        unpack: impl FnOnce(&Path, &Path) -> CoreResult<PathBuf> + Send + 'static,
        place: impl FnOnce(&Path) -> PathBuf,
    ) -> CoreResult<PathBuf>
    where
        F: FnMut(Progress) + Send,
    {
        tokio::fs::create_dir_all(self.root).await?;
        let archive = self.root.join(self.asset);
        downloader
            .download(self.url, &archive, |request| request, on_progress)
            .await?;
        self.verify(&archive).await?;

        let staging = self.root.join(UNPACKING);
        let _ = tokio::fs::remove_dir_all(&staging).await;
        tokio::fs::create_dir_all(&staging).await?;
        let (from, into) = (archive.clone(), staging.clone());
        let payload = tokio::task::spawn_blocking(move || unpack(&from, &into))
            .await
            .map_err(|e| CoreError::Other(format!("unpacking did not finish: {e}")))??;

        let destination = place(&payload);
        if destination.is_dir() {
            tokio::fs::remove_dir_all(&destination).await?;
        } else {
            let _ = tokio::fs::remove_file(&destination).await;
        }
        tokio::fs::rename(&payload, &destination).await?;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let _ = tokio::fs::remove_file(&archive).await;
        Ok(destination)
    }

    async fn verify(&self, archive: &Path) -> CoreResult<()> {
        let (expected, actual) = match &self.checksum {
            Some(Checksum::Sha256(sum)) => (sum, file_hex::<sha2::Sha256>(archive).await?),
            Some(Checksum::Sha512(sum)) => (sum, file_hex::<sha2::Sha512>(archive).await?),
            None => {
                tracing::warn!(asset = self.asset, "no checksum published; not verified");
                return Ok(());
            }
        };
        if actual.eq_ignore_ascii_case(expected) {
            return Ok(());
        }
        // A kept file would be resumed onto by the next attempt.
        let _ = tokio::fs::remove_file(archive).await;
        Err(CoreError::Other(format!(
            "the downloaded {} did not match its checksum, so it was discarded",
            self.label
        )))
    }
}

/// `root` or a folder directly in it, whichever holds the payload: archives differ in nesting.
pub(crate) fn at_top_or_one_down(root: &Path, holds: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if holds(root) {
        return Some(root.to_path_buf());
    }
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| holds(path))
}
