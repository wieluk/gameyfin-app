//! Where saves are kept: a server, a folder or a WebDAV share.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use gameyfin_api::saves::{SaveVersion, UploadMetadata, UploadOutcome};
use gameyfin_api::{ApiError, GameyfinClient};
use reqwest::{Method, Response, StatusCode};

/// Failures are [`ApiError`], so the whole save path has one error type.
pub type StoreResult<T> = Result<T, ApiError>;

#[async_trait]
pub trait SaveStore: Send + Sync {
    /// Versions of a game's saves, newest first.
    async fn list(&self, game_id: i64) -> StoreResult<Vec<SaveVersion>>;

    async fn upload(
        &self,
        game_id: i64,
        archive: &Path,
        metadata: &UploadMetadata,
    ) -> StoreResult<UploadOutcome>;

    /// Copy one version's archive to `destination`.
    async fn fetch(&self, game_id: i64, version_id: &str, destination: &Path) -> StoreResult<()>;

    async fn delete(&self, game_id: i64, version_id: &str) -> StoreResult<()>;

    /// Marks a version exempt from retention pruning.
    async fn set_locked(&self, game_id: i64, version_id: &str, locked: bool) -> StoreResult<()>;

    /// Which games this store holds anything for. Used by migration.
    async fn games(&self) -> StoreResult<Vec<i64>>;

    /// Deletes every version the store holds, for every game, and returns what went.
    async fn delete_all(&self) -> StoreResult<Vec<SaveVersion>> {
        let mut deleted = Vec::new();
        for game_id in self.games().await? {
            for version in self.list(game_id).await? {
                self.delete(game_id, &version.id).await?;
                deleted.push(version);
            }
        }
        Ok(deleted)
    }

    /// How many versions stay, for a store that can take one into its past with [`Self::insert`].
    fn keeps(&self) -> Option<usize> {
        None
    }

    /// Adds a copied version under its own id, wherever that sorts. Removes nothing.
    async fn insert(
        &self,
        _game_id: i64,
        _archive: &Path,
        _version: &SaveVersion,
    ) -> StoreResult<()> {
        Err(ApiError::Other("this store only takes new saves".into()))
    }

    /// Shown in the UI, so the user can tell which target they are looking at.
    fn describe(&self) -> String;
}

/// A URL without credentials, since `describe()` reaches logs people attach to reports.
fn redacted(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    match rest.split_once('@') {
        // Userinfo cannot contain a slash, so an `@` later in the path is not one.
        Some((userinfo, host)) if !userinfo.contains('/') => format!("{scheme}://{host}"),
        _ => url.to_string(),
    }
}

/// A version id as a safe filename: one from a store must not steer a local write.
pub fn safe_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    match cleaned.trim_matches('.') {
        "" => "unnamed".to_string(),
        trimmed => trimmed.to_string(),
    }
}

/// Padded epoch millis, so ids sort by time.
pub(crate) fn version_id(millis: u64, installation: Option<&str>) -> String {
    format!("{millis:013}_{}", installation.unwrap_or("unknown"))
}

/// The time a folder or WebDAV id leads with. `None` for a server's number.
pub(crate) fn id_millis(id: &str) -> Option<u64> {
    let (digits, _) = id.split_once('_')?;
    let plain = digits.len() == 13 && digits.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| digits.parse().ok()).flatten()
}

/// An id above every other: a clock behind another PC's must not file a new save as an old one.
fn next_version_id(existing: &[SaveVersion], installation: Option<&str>) -> StoreResult<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(other)?
        .as_millis() as u64;
    let after_newest = existing
        .iter()
        .filter_map(|v| id_millis(&v.id))
        .max()
        .map_or(0, |newest| newest + 1);
    Ok(version_id(now.max(after_newest), installation))
}

pub struct ServerStore {
    client: GameyfinClient,
}

impl ServerStore {
    pub fn new(client: GameyfinClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl SaveStore for ServerStore {
    async fn list(&self, game_id: i64) -> StoreResult<Vec<SaveVersion>> {
        self.client.list_saves(game_id).await
    }

    async fn upload(
        &self,
        game_id: i64,
        archive: &Path,
        metadata: &UploadMetadata,
    ) -> StoreResult<UploadOutcome> {
        self.client.upload_save(game_id, archive, metadata).await
    }

    async fn fetch(&self, game_id: i64, version_id: &str, destination: &Path) -> StoreResult<()> {
        self.client
            .download_save(game_id, version_id, destination)
            .await?;
        Ok(())
    }

    async fn delete(&self, game_id: i64, version_id: &str) -> StoreResult<()> {
        self.client.delete_save(game_id, version_id).await
    }

    async fn set_locked(&self, _game_id: i64, version_id: &str, locked: bool) -> StoreResult<()> {
        self.client.set_save_locked(version_id, locked).await
    }

    async fn delete_all(&self) -> StoreResult<Vec<SaveVersion>> {
        // The user's whole list, so games no longer in the library go too.
        let saves = self.client.my_saves().await?;
        let ids: Vec<&str> = saves.iter().map(|save| save.id.as_str()).collect();
        if !ids.is_empty() {
            self.client.delete_saves(&ids).await?;
        }
        Ok(saves)
    }

    async fn games(&self) -> StoreResult<Vec<i64>> {
        // From the user's own save list: without it a move off the server found nothing.
        let mut games: Vec<i64> = self
            .client
            .my_saves()
            .await?
            .into_iter()
            .map(|save| save.game_id)
            .collect();
        games.sort_unstable();
        games.dedup();
        Ok(games)
    }

    fn describe(&self) -> String {
        format!("Gameyfin server at {}", self.client.base_url())
    }
}

/// `<root>/<gameId>/<epochMillis>_<installationId>.zip` plus `.json`, one writer per path.
pub struct FolderStore {
    root: PathBuf,
    max_versions: usize,
}

impl FolderStore {
    pub fn new(root: impl Into<PathBuf>, max_versions: usize) -> Self {
        Self {
            root: root.into(),
            max_versions: max_versions.max(1),
        }
    }

    fn game_dir(&self, game_id: i64) -> PathBuf {
        self.root.join(game_id.to_string())
    }

    /// One of a version's files. The marker is its own, as an edited sidecar could be duplicated.
    fn file(&self, game_id: i64, version_id: &str, extension: &str) -> PathBuf {
        self.game_dir(game_id)
            .join(format!("{}.{extension}", safe_id(version_id)))
    }
}

/// What an upload comes to: nothing new, or a clash. The second writer is only told.
fn settled(existing: &[SaveVersion], metadata: &UploadMetadata) -> Option<UploadOutcome> {
    let newest = existing.first()?;
    if newest
        .content_hash
        .eq_ignore_ascii_case(&metadata.content_hash)
    {
        return Some(UploadOutcome::Unchanged);
    }
    if metadata.force || Some(&newest.id) == metadata.base_save_id.as_ref() {
        return None;
    }
    Some(UploadOutcome::Conflict {
        remote: Box::new(newest.clone()),
        base_save_id: metadata.base_save_id.clone(),
    })
}

/// The record an upload writes, which is also its sidecar.
fn new_version(
    game_id: i64,
    existing: &[SaveVersion],
    size_bytes: u64,
    metadata: &UploadMetadata,
) -> StoreResult<SaveVersion> {
    Ok(SaveVersion {
        id: next_version_id(existing, metadata.installation_id.as_deref())?,
        game_id,
        game_title: None,
        size_bytes,
        content_hash: metadata.content_hash.clone(),
        platform: metadata.platform.clone(),
        installation_id: metadata.installation_id.clone(),
        device_name: metadata.device_name.clone(),
        ludusavi_title: metadata.ludusavi_title.clone(),
        locked: false,
        created_at: Some(iso8601_now()),
        // Empty for a first save, which unlike no record at all shows two PCs both made one.
        base_save_id: Some(existing.first().map(|v| v.id.clone()).unwrap_or_default()),
    })
}

/// Removes the oldest unlocked versions past the limit. Failures are only logged.
///
/// Only ones in `seen`, the listing from before the upload: a save another PC stored since was
/// built on without this one, and two PCs cleaning up at once would delete each other's.
async fn prune(store: &dyn SaveStore, game_id: i64, keep: usize, seen: &[SaveVersion]) {
    // Listed again, since one may have been protected or deleted meanwhile.
    let versions = match store.list(game_id).await {
        Ok(versions) => versions,
        Err(e) => return tracing::warn!(game_id, error = %e, "old saves stay for now"),
    };
    let old = versions
        .iter()
        .filter(|v| !v.locked && seen.iter().any(|s| s.id == v.id));
    // The save just stored is the first of those kept.
    for stale in old.skip(keep - 1) {
        if let Err(e) = store.delete(game_id, &stale.id).await {
            tracing::warn!(game_id, version = %stale.id, error = %e, "an old save stays");
        }
    }
}

/// The lock is a marker file of its own. In the sidecar too, it could never be undone.
fn sidecar_of(version: &SaveVersion) -> SaveVersion {
    SaveVersion {
        locked: false,
        ..version.clone()
    }
}

fn other(error: impl std::fmt::Display) -> ApiError {
    ApiError::Other(error.to_string())
}

#[async_trait]
impl SaveStore for FolderStore {
    async fn list(&self, game_id: i64) -> StoreResult<Vec<SaveVersion>> {
        let dir = self.game_dir(game_id);
        if !dir.exists() {
            return Ok(Vec::new());
        }

        let mut entries = tokio::fs::read_dir(&dir).await.map_err(other)?;
        let mut versions = Vec::new();
        let mut locked = HashSet::new();

        while let Some(entry) = entries.next_entry().await.map_err(other)? {
            let path = entry.path();
            match path.extension().and_then(|e| e.to_str()) {
                Some("locked") => {
                    if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
                        locked.insert(id.to_string());
                    }
                }
                Some("json") => {
                    // One half-written by another machine's sync must not fail the listing.
                    let text = tokio::fs::read(&path).await.unwrap_or_default();
                    versions.extend(serde_json::from_slice::<SaveVersion>(&text));
                }
                _ => {}
            }
        }

        Ok(finish_listing(versions, &locked))
    }

    async fn upload(
        &self,
        game_id: i64,
        archive: &Path,
        metadata: &UploadMetadata,
    ) -> StoreResult<UploadOutcome> {
        let existing = self.list(game_id).await?;
        if let Some(outcome) = settled(&existing, metadata) {
            return Ok(outcome);
        }

        let size = tokio::fs::metadata(archive).await.map_err(other)?.len();
        let version = new_version(game_id, &existing, size, metadata)?;
        self.insert(game_id, archive, &version).await?;

        prune(self, game_id, self.max_versions, &existing).await;
        Ok(UploadOutcome::Stored(Box::new(version)))
    }

    fn keeps(&self) -> Option<usize> {
        Some(self.max_versions)
    }

    async fn insert(&self, game_id: i64, archive: &Path, version: &SaveVersion) -> StoreResult<()> {
        tokio::fs::create_dir_all(self.game_dir(game_id))
            .await
            .map_err(other)?;
        tokio::fs::copy(archive, self.file(game_id, &version.id, "zip"))
            .await
            .map_err(other)?;
        if version.locked {
            self.set_locked(game_id, &version.id, true).await?;
        }
        // The sidecar lands last, so a listing skips a half-finished upload.
        let sidecar = serde_json::to_vec_pretty(&sidecar_of(version)).map_err(other)?;
        tokio::fs::write(self.file(game_id, &version.id, "json"), sidecar)
            .await
            .map_err(other)
    }

    async fn fetch(&self, game_id: i64, version_id: &str, destination: &Path) -> StoreResult<()> {
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(other)?;
        }
        tokio::fs::copy(self.file(game_id, version_id, "zip"), destination)
            .await
            .map_err(other)?;
        Ok(())
    }

    async fn delete(&self, game_id: i64, version_id: &str) -> StoreResult<()> {
        // The sidecar first: without it the rest is invisible, so only its failure matters.
        match tokio::fs::remove_file(self.file(game_id, version_id, "json")).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(other(e)),
            _ => {}
        }
        for extension in ["zip", "locked"] {
            let _ = tokio::fs::remove_file(self.file(game_id, version_id, extension)).await;
        }
        Ok(())
    }

    async fn set_locked(&self, game_id: i64, version_id: &str, locked: bool) -> StoreResult<()> {
        let marker = self.file(game_id, version_id, "locked");
        if locked {
            tokio::fs::create_dir_all(self.game_dir(game_id))
                .await
                .map_err(other)?;
            tokio::fs::write(&marker, b"").await.map_err(other)?;
        } else {
            let _ = tokio::fs::remove_file(&marker).await;
        }
        Ok(())
    }

    async fn games(&self) -> StoreResult<Vec<i64>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut entries = tokio::fs::read_dir(&self.root).await.map_err(other)?;
        let mut games = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(other)? {
            if let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<i64>().ok())
            {
                games.push(id);
            }
        }
        games.sort_unstable();
        Ok(games)
    }

    fn describe(&self) -> String {
        format!("Folder at {}", self.root.display())
    }
}

/// Applies lock markers, drops duplicate ids and orders newest first.
fn finish_listing(mut versions: Vec<SaveVersion>, locked: &HashSet<String>) -> Vec<SaveVersion> {
    for version in &mut versions {
        version.locked = version.locked || locked.contains(&version.id);
    }
    // Ids lead with fixed-width epoch millis, so this is newest first.
    versions.sort_by(|a, b| b.id.cmp(&a.id));
    versions.dedup_by(|a, b| a.id == b.id);
    versions
}

fn iso8601_now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// [`FolderStore`]'s layout over WebDAV, which a Flatpak reaches without a mount.
pub struct WebDavStore {
    base_url: String,
    username: Option<String>,
    password: Option<String>,
    http: reqwest::Client,
    max_versions: usize,
}

impl WebDavStore {
    pub fn new(
        base_url: impl Into<String>,
        username: Option<String>,
        password: Option<String>,
        http: reqwest::Client,
        max_versions: usize,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            username,
            password,
            http,
            max_versions: max_versions.max(1),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> StoreResult<Response> {
        let req = match &self.username {
            Some(user) => req.basic_auth(user, self.password.as_ref()),
            None => req,
        };
        req.send().await.map_err(ApiError::Transport)
    }

    async fn request(&self, method: Method, path: &str) -> StoreResult<Response> {
        self.send(self.http.request(method, self.url(path))).await
    }

    async fn put(&self, path: &str, body: Vec<u8>) -> StoreResult<Response> {
        self.send(self.http.put(self.url(path)).body(body)).await
    }

    /// Names of the immediate children of a collection, or an empty list when it is absent.
    async fn children(&self, path: &str) -> StoreResult<Vec<String>> {
        let method = Method::from_bytes(b"PROPFIND").map_err(other)?;
        let req = self
            .http
            .request(method, self.url(path))
            .header("Depth", "1")
            .header(reqwest::header::CONTENT_TYPE, "application/xml");

        let response = match self.send(req).await? {
            missing if missing.status() == StatusCode::NOT_FOUND => return Ok(Vec::new()),
            refused if refused.status() == StatusCode::UNAUTHORIZED => {
                return Err(ApiError::Unauthenticated("webdav".into()))
            }
            response => accepted(response, "webdav propfind")?,
        };

        let body = response.text().await.map_err(ApiError::Transport)?;
        Ok(hrefs(&body)
            .iter()
            .filter_map(|href| last_segment(href))
            .collect())
    }

    async fn ensure_collection(&self, path: &str) -> StoreResult<()> {
        let method = Method::from_bytes(b"MKCOL").map_err(other)?;
        let response = self.request(method, path).await?;
        // 405 is "it already exists", which is exactly what we wanted.
        if response.status() != StatusCode::METHOD_NOT_ALLOWED {
            accepted(response, "webdav mkcol")?;
        }
        Ok(())
    }
}

/// The response, or an error naming the request the server refused.
fn accepted(response: Response, endpoint: &str) -> StoreResult<Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    Err(ApiError::Status {
        endpoint: endpoint.into(),
        status: response.status().as_u16(),
        body: String::new(),
    })
}

/// Pulls `href` values out of a PROPFIND body. Not a full XML parse.
fn hrefs(xml: &str) -> Vec<String> {
    let mut found = Vec::new();
    let lowered = xml.to_ascii_lowercase();
    let mut cursor = 0;

    while let Some(open) = lowered[cursor..].find("href") {
        let after_name = cursor + open + "href".len();
        // Skip to the end of the opening tag, guarding against "href" inside an attribute.
        let Some(tag_end) = lowered[after_name..].find('>') else {
            break;
        };
        let value_start = after_name + tag_end + 1;
        let Some(value_end) = lowered[value_start..].find('<') else {
            break;
        };
        let value = xml[value_start..value_start + value_end].trim();
        if !value.is_empty() {
            found.push(value.to_string());
        }
        cursor = value_start + value_end;
    }
    found
}

/// The final path component of an href, ignoring any trailing slash on a collection.
fn last_segment(href: &str) -> Option<String> {
    let segment = href.trim_end_matches('/').rsplit('/').next()?;
    (!segment.is_empty()).then(|| segment.to_string())
}

#[async_trait]
impl SaveStore for WebDavStore {
    async fn list(&self, game_id: i64) -> StoreResult<Vec<SaveVersion>> {
        let dir = game_id.to_string();
        let names = self.children(&dir).await?;

        let locked: HashSet<String> = names
            .iter()
            .filter_map(|name| name.strip_suffix(".locked"))
            .map(str::to_string)
            .collect();

        let mut versions = Vec::new();
        let mut unreadable = Vec::new();
        for id in names.iter().filter_map(|name| name.strip_suffix(".json")) {
            let response = self
                .request(Method::GET, &format!("{dir}/{id}.json"))
                .await?;
            // Gone since the listing. Any other failure would hide a save, maybe the newest.
            if response.status() == StatusCode::NOT_FOUND {
                continue;
            }
            let response = accepted(response, "webdav get")?;
            let text = response.text().await.map_err(ApiError::Transport)?;
            match serde_json::from_str::<SaveVersion>(&text) {
                Ok(version) => versions.push(version),
                Err(e) => {
                    tracing::warn!(game_id, id, error = %e, "a save's details cannot be read");
                    unreadable.push(id);
                }
            }
        }

        let versions = finish_listing(versions, &locked);
        // It may be the current save. An older one only misses from the history, which must not
        // stop every backup from then on.
        let newest = versions.first().map_or("", |v| v.id.as_str());
        let hidden = |id: &&str| id_millis(id).is_some() && *id > newest;
        if let Some(id) = unreadable.into_iter().find(hidden) {
            return Err(ApiError::Other(format!(
                "The newest save on the WebDAV share cannot be read. If this keeps happening, \
                 delete {dir}/{id}.json there."
            )));
        }
        Ok(versions)
    }

    async fn upload(
        &self,
        game_id: i64,
        archive: &Path,
        metadata: &UploadMetadata,
    ) -> StoreResult<UploadOutcome> {
        let existing = self.list(game_id).await?;
        if let Some(outcome) = settled(&existing, metadata) {
            return Ok(outcome);
        }

        let size = tokio::fs::metadata(archive).await.map_err(other)?.len();
        let version = new_version(game_id, &existing, size, metadata)?;
        self.insert(game_id, archive, &version).await?;

        prune(self, game_id, self.max_versions, &existing).await;
        Ok(UploadOutcome::Stored(Box::new(version)))
    }

    fn keeps(&self) -> Option<usize> {
        Some(self.max_versions)
    }

    async fn insert(&self, game_id: i64, archive: &Path, version: &SaveVersion) -> StoreResult<()> {
        self.ensure_collection(&game_id.to_string()).await?;
        let path = |extension| format!("{game_id}/{}.{extension}", version.id);
        let bytes = tokio::fs::read(archive).await.map_err(other)?;
        accepted(self.put(&path("zip"), bytes).await?, "webdav put")?;
        if version.locked {
            self.set_locked(game_id, &version.id, true).await?;
        }
        // The sidecar lands last, so an interrupted upload leaves an archive nothing lists.
        let sidecar = serde_json::to_vec(&sidecar_of(version)).map_err(other)?;
        accepted(self.put(&path("json"), sidecar).await?, "webdav put")?;
        Ok(())
    }

    async fn fetch(&self, game_id: i64, version_id: &str, destination: &Path) -> StoreResult<()> {
        let response = self
            .request(Method::GET, &format!("{game_id}/{version_id}.zip"))
            .await?;
        let response = accepted(response, "webdav get")?;

        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(other)?;
        }
        let bytes = response.bytes().await.map_err(ApiError::Transport)?;
        tokio::fs::write(destination, &bytes).await.map_err(other)
    }

    async fn delete(&self, game_id: i64, version_id: &str) -> StoreResult<()> {
        let path = |extension| format!("{game_id}/{version_id}.{extension}");
        // The sidecar first: without it the rest is invisible, so only its failure matters.
        let response = self.request(Method::DELETE, &path("json")).await?;
        if response.status() != StatusCode::NOT_FOUND {
            accepted(response, "webdav delete")?;
        }
        for extension in ["zip", "locked"] {
            let _ = self.request(Method::DELETE, &path(extension)).await;
        }
        Ok(())
    }

    async fn set_locked(&self, game_id: i64, version_id: &str, locked: bool) -> StoreResult<()> {
        let path = format!("{game_id}/{version_id}.locked");
        if locked {
            accepted(self.put(&path, Vec::new()).await?, "webdav lock")?;
            return Ok(());
        }
        let response = self.request(Method::DELETE, &path).await?;
        // Unlocking something already unlocked is a 404, which is the state we wanted.
        if response.status() != StatusCode::NOT_FOUND {
            accepted(response, "webdav unlock")?;
        }
        Ok(())
    }

    async fn games(&self) -> StoreResult<Vec<i64>> {
        let mut games: Vec<i64> = self
            .children("")
            .await?
            .into_iter()
            .filter_map(|name| name.parse().ok())
            .collect();
        games.sort_unstable();
        Ok(games)
    }

    fn describe(&self) -> String {
        format!("WebDAV share at {}", redacted(&self.base_url))
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn a_store_supplied_id_cannot_steer_a_local_write() {
        // A hostile or broken store answers with whatever it likes.
        assert_eq!(safe_id("../../.bashrc"), "_.._.bashrc");
        assert_eq!(safe_id("0001700000000_abc"), "0001700000000_abc");
        assert_eq!(safe_id("/"), "_");
        assert_eq!(safe_id(".."), "unnamed");
        assert!(!safe_id("a/b\\c").contains(['/', '\\']));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gameyfin-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn archive(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("upload.zip");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn meta(hash: &str, base: Option<&str>, force: bool) -> UploadMetadata {
        UploadMetadata {
            content_hash: hash.into(),
            platform: "WINDOWS".into(),
            installation_id: Some("device-a".into()),
            device_name: Some("desktop".into()),
            ludusavi_title: Some("Celeste".into()),
            base_save_id: base.map(str::to_string),
            force,
        }
    }

    async fn store_with(root: &Path, max: usize) -> FolderStore {
        FolderStore::new(root, max)
    }

    #[test]
    fn a_password_in_the_address_is_kept_out_of_the_description() {
        assert_eq!(
            "https://cloud.example/dav",
            redacted("https://user:secret@cloud.example/dav")
        );
        assert_eq!(
            "https://cloud.example/dav",
            redacted("https://cloud.example/dav")
        );
        // An `@` in the path is not credentials, and must survive.
        assert_eq!(
            "https://cloud.example/dav/me@example.com",
            redacted("https://cloud.example/dav/me@example.com")
        );
        assert_eq!("not a url", redacted("not a url"));
    }

    #[tokio::test]
    async fn an_empty_folder_lists_nothing() {
        let root = scratch("empty");
        let store = store_with(&root, 5).await;
        assert!(store.list(42).await.unwrap().is_empty());
        assert!(store.games().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_first_upload_is_stored_and_listed() {
        let root = scratch("first");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");

        let outcome = store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap();

        let stored = match outcome {
            UploadOutcome::Stored(v) => v,
            other => panic!("expected a stored version, got {other:?}"),
        };
        let listed = store.list(42).await.unwrap();
        assert_eq!(1, listed.len());
        assert_eq!(stored.id, listed[0].id);
        assert_eq!("aaa", listed[0].content_hash);
        assert_eq!(vec![42], store.games().await.unwrap());
    }

    #[tokio::test]
    async fn two_uploads_in_the_same_millisecond_both_survive() {
        let root = scratch("collide");
        let store = store_with(&root, 5).await;

        // No sleep between them: the ids would otherwise collide and one would be lost.
        for (body, hash) in [
            (&b"PK\x03\x04one"[..], "aaa"),
            (&b"PK\x03\x04two"[..], "bbb"),
        ] {
            let file = archive(&root, body);
            store
                .upload(42, &file, &meta(hash, None, true))
                .await
                .unwrap();
        }

        let listed = store.list(42).await.unwrap();
        assert_eq!(2, listed.len());
        // Newest first, so the second upload still sorts ahead of the first.
        assert_eq!("bbb", listed[0].content_hash);
    }

    #[tokio::test]
    async fn identical_content_is_not_stored_again() {
        let root = scratch("same");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        let first = store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap();
        let base = match first {
            UploadOutcome::Stored(v) => v.id,
            other => panic!("got {other:?}"),
        };

        let again = store
            .upload(42, &file, &meta("aaa", Some(&base), false))
            .await
            .unwrap();

        assert_eq!(UploadOutcome::Unchanged, again);
        assert_eq!(1, store.list(42).await.unwrap().len());
    }

    #[tokio::test]
    async fn uploading_against_a_stale_base_is_a_conflict() {
        let root = scratch("conflict");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap();

        // Another machine's turn, still believing the folder was empty.
        let outcome = store
            .upload(42, &file, &meta("bbb", None, false))
            .await
            .unwrap();

        match outcome {
            UploadOutcome::Conflict { remote, .. } => assert_eq!("aaa", remote.content_hash),
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert_eq!(
            1,
            store.list(42).await.unwrap().len(),
            "nothing was written"
        );
    }

    #[tokio::test]
    async fn forcing_past_a_conflict_keeps_both_versions() {
        let root = scratch("force");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap();

        store
            .upload(42, &file, &meta("bbb", None, true))
            .await
            .unwrap();

        let listed = store.list(42).await.unwrap();
        assert_eq!(2, listed.len(), "the losing version is kept, not replaced");
        // Recorded as written on top of what it beat, so another PC sees a newer save, not a fork.
        assert_eq!(Some(listed[1].id.clone()), listed[0].base_save_id);
        assert_eq!(Some(""), listed[1].base_save_id.as_deref());
    }

    #[tokio::test]
    async fn two_devices_never_write_the_same_file() {
        // Two machines writing one path would leave "conflicted copy" files.
        let root = scratch("devices");
        let store = store_with(&root, 10).await;
        let file = archive(&root, b"PK\x03\x04one");

        let mut a = meta("aaa", None, true);
        a.installation_id = Some("device-a".into());
        let mut b = meta("bbb", None, true);
        b.installation_id = Some("device-b".into());

        store.upload(42, &file, &a).await.unwrap();
        store.upload(42, &file, &b).await.unwrap();

        let ids: Vec<_> = store
            .list(42)
            .await
            .unwrap()
            .into_iter()
            .map(|v| v.id)
            .collect();
        assert_eq!(2, ids.len());
        assert!(ids.iter().any(|id| id.ends_with("device-a")));
        assert!(ids.iter().any(|id| id.ends_with("device-b")));
    }

    #[tokio::test]
    async fn retention_skips_a_locked_version() {
        // Locked in the sidecar directly, since upload never locks.
        let root = scratch("locked");
        let store = store_with(&root, 1).await;
        let file = archive(&root, b"PK\x03\x04one");
        std::fs::create_dir_all(root.join("42")).unwrap();

        for (id, hash, locked) in [
            ("0000000000001_device-a", "old-locked", true),
            ("0000000000002_device-a", "middle", false),
        ] {
            let version = SaveVersion {
                id: id.into(),
                game_id: 42,
                game_title: None,
                size_bytes: 4,
                content_hash: hash.into(),
                platform: "WINDOWS".into(),
                installation_id: Some("device-a".into()),
                device_name: None,
                ludusavi_title: None,
                locked,
                created_at: None,
                base_save_id: None,
            };
            std::fs::write(
                root.join(format!("42/{id}.json")),
                serde_json::to_string(&version).unwrap(),
            )
            .unwrap();
            std::fs::write(root.join(format!("42/{id}.zip")), b"PK\x03\x04").unwrap();
        }

        // A limit of one, so retention would drop everything but the newest upload.
        store
            .upload(42, &file, &meta("new", None, true))
            .await
            .unwrap();

        let hashes: Vec<_> = store
            .list(42)
            .await
            .unwrap()
            .into_iter()
            .map(|v| v.content_hash)
            .collect();
        assert!(
            hashes.contains(&"old-locked".to_string()),
            "locked survived: {hashes:?}"
        );
        assert!(
            hashes.contains(&"new".to_string()),
            "newest survived: {hashes:?}"
        );
        assert!(
            !hashes.contains(&"middle".to_string()),
            "unlocked was pruned: {hashes:?}"
        );
    }

    #[tokio::test]
    async fn retention_drops_the_oldest_unlocked_versions() {
        let root = scratch("retention");
        let store = store_with(&root, 2).await;
        let file = archive(&root, b"PK\x03\x04one");

        for hash in ["a", "b", "c", "d"] {
            store
                .upload(42, &file, &meta(hash, None, true))
                .await
                .unwrap();
            // Distinct millis, so ordering is unambiguous.
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        }

        let listed = store.list(42).await.unwrap();
        assert_eq!(2, listed.len());
        assert_eq!("d", listed[0].content_hash, "newest survives");
        assert_eq!("c", listed[1].content_hash);
    }

    /// Puts back a version as another PC, whose clock reads `millis`, would have written it.
    fn written_at(root: &Path, millis: u64, hash: &str) -> String {
        let id = version_id(millis, Some("device-a"));
        let version = serde_json::json!({
            "id": id, "gameId": 42, "sizeBytes": 4, "contentHash": hash,
            "installationId": "device-a", "baseSaveId": "",
        });
        std::fs::create_dir_all(root.join("42")).unwrap();
        std::fs::write(root.join(format!("42/{id}.json")), version.to_string()).unwrap();
        std::fs::write(root.join(format!("42/{id}.zip")), b"PK\x03\x04").unwrap();
        id
    }

    #[tokio::test]
    async fn a_save_on_top_of_one_from_a_faster_clock_is_still_the_newest() {
        let root = scratch("skew");
        let store = store_with(&root, 1).await;
        let file = archive(&root, b"PK\x03\x04one");
        let ahead = id_millis(&next_version_id(&[], None).unwrap()).unwrap() + 3_600_000;
        let base = written_at(&root, ahead, "from-the-fast-clock");

        let mut metadata = meta("played-since", Some(&base), false);
        metadata.installation_id = Some("device-b".into());
        store.upload(42, &file, &metadata).await.unwrap();

        let listed = store.list(42).await.unwrap();
        assert_eq!(1, listed.len(), "a limit of one: {listed:?}");
        assert_eq!("played-since", listed[0].content_hash);
    }

    #[tokio::test]
    async fn cleanup_never_takes_the_save_just_stored() {
        // No id sorts above this one, so only the cleanup itself can protect the upload.
        let root = scratch("unbeatable");
        let store = store_with(&root, 1).await;
        let file = archive(&root, b"PK\x03\x04one");
        written_at(&root, 9_999_999_999_999, "from-a-broken-clock");

        store
            .upload(42, &file, &meta("played-since", None, true))
            .await
            .unwrap();

        let listed = store.list(42).await.unwrap();
        assert_eq!(1, listed.len(), "{listed:?}");
        assert_eq!("played-since", listed[0].content_hash);
    }

    #[tokio::test]
    async fn two_pcs_cleaning_up_at_once_keep_both_new_saves() {
        let root = scratch("cleanuprace");
        let store = store_with(&root, 1).await;
        written_at(&root, 1, "common");
        // Both listed the store before either stored its save.
        let seen = store.list(42).await.unwrap();
        written_at(&root, 2, "ours");
        written_at(&root, 3, "theirs");

        prune(&store, 42, 1, &seen).await;
        prune(&store, 42, 1, &seen).await;

        let hashes = |versions: Vec<SaveVersion>| -> Vec<_> {
            versions.into_iter().map(|v| v.content_hash).collect()
        };
        assert_eq!(
            vec!["theirs", "ours"],
            hashes(store.list(42).await.unwrap())
        );

        // Once a PC has seen both, the limit counts again.
        let file = archive(&root, b"PK\x03\x04one");
        store
            .upload(42, &file, &meta("later", None, true))
            .await
            .unwrap();
        assert_eq!(vec!["later"], hashes(store.list(42).await.unwrap()));
    }

    #[tokio::test]
    async fn a_save_protected_during_an_upload_survives_its_cleanup() {
        let root = scratch("lockrace");
        let store = store_with(&root, 1).await;
        let kept = written_at(&root, 1, "kept");
        let seen = store.list(42).await.unwrap();
        store.set_locked(42, &kept, true).await.unwrap();
        written_at(&root, 2, "ours");

        prune(&store, 42, 1, &seen).await;

        assert_eq!(2, store.list(42).await.unwrap().len());
    }

    #[test]
    fn only_a_folder_id_carries_a_time() {
        assert_eq!(Some(1_700_000_000_000), id_millis("1700000000000_device-a"));
        for id in ["42", "17_device-a", "170000000000x_device-a", ""] {
            assert_eq!(None, id_millis(id), "{id}");
        }
    }

    #[tokio::test]
    async fn an_inserted_lock_can_be_undone() {
        let root = scratch("insertlock");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        let version: SaveVersion = serde_json::from_value(serde_json::json!({
            "id": "0000000000001_device-a", "gameId": 42, "sizeBytes": 4,
            "contentHash": "aaa", "locked": true,
        }))
        .unwrap();

        store.insert(42, &file, &version).await.unwrap();
        assert!(store.list(42).await.unwrap()[0].locked);

        store.set_locked(42, &version.id, false).await.unwrap();
        assert!(!store.list(42).await.unwrap()[0].locked);
    }

    #[tokio::test]
    async fn a_version_round_trips_through_fetch() {
        let root = scratch("roundtrip");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04payload");
        let stored = match store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap()
        {
            UploadOutcome::Stored(v) => v,
            other => panic!("got {other:?}"),
        };

        let destination = root.join("fetched.zip");
        store.fetch(42, &stored.id, &destination).await.unwrap();

        assert_eq!(
            b"PK\x03\x04payload".to_vec(),
            std::fs::read(&destination).unwrap()
        );
    }

    #[tokio::test]
    async fn deleting_removes_both_the_archive_and_its_sidecar() {
        let root = scratch("delete");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        let stored = match store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap()
        {
            UploadOutcome::Stored(v) => v,
            other => panic!("got {other:?}"),
        };

        store.delete(42, &stored.id).await.unwrap();

        assert!(store.list(42).await.unwrap().is_empty());
        let left: Vec<_> = std::fs::read_dir(root.join("42")).unwrap().collect();
        assert!(left.is_empty(), "no stray files behind");
    }

    #[tokio::test]
    async fn an_archive_with_no_sidecar_is_invisible() {
        // A zip without a sidecar is an interrupted upload, which listing must ignore.
        let root = scratch("halfwritten");
        let store = store_with(&root, 5).await;
        std::fs::create_dir_all(root.join("42")).unwrap();
        std::fs::write(root.join("42/0000000000001_device-a.zip"), b"PK\x03\x04").unwrap();

        assert!(store.list(42).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn locking_writes_a_marker_and_survives_pruning() {
        let root = scratch("lockmarker");
        let store = store_with(&root, 1).await;
        let file = archive(&root, b"PK\x03\x04one");

        let first = match store
            .upload(42, &file, &meta("keep-me", None, true))
            .await
            .unwrap()
        {
            UploadOutcome::Stored(v) => v,
            other => panic!("got {other:?}"),
        };
        store.set_locked(42, &first.id, true).await.unwrap();
        assert!(root.join(format!("42/{}.locked", first.id)).exists());

        let listed = store.list(42).await.unwrap();
        assert!(listed[0].locked, "the marker is reflected in the listing");

        // A limit of one, so an unlocked version in its place would have been pruned.
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        store
            .upload(42, &file, &meta("newer", None, true))
            .await
            .unwrap();

        let hashes: Vec<_> = store
            .list(42)
            .await
            .unwrap()
            .into_iter()
            .map(|v| v.content_hash)
            .collect();
        assert!(
            hashes.contains(&"keep-me".to_string()),
            "locked survived: {hashes:?}"
        );
    }

    #[tokio::test]
    async fn unlocking_removes_the_marker() {
        let root = scratch("unlock");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        let stored = match store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap()
        {
            UploadOutcome::Stored(v) => v,
            other => panic!("got {other:?}"),
        };

        store.set_locked(42, &stored.id, true).await.unwrap();
        store.set_locked(42, &stored.id, false).await.unwrap();

        assert!(!root.join(format!("42/{}.locked", stored.id)).exists());
        assert!(!store.list(42).await.unwrap()[0].locked);
    }

    #[tokio::test]
    async fn a_duplicated_sidecar_lists_the_version_once() {
        // A replicating tool's copy: the same id under a second name.
        let root = scratch("dupe");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        let stored = match store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap()
        {
            UploadOutcome::Stored(v) => v,
            other => panic!("got {other:?}"),
        };

        let original = std::fs::read(root.join(format!("42/{}.json", stored.id))).unwrap();
        std::fs::write(root.join("42/0000000000001_conflicted copy.json"), original).unwrap();

        assert_eq!(1, store.list(42).await.unwrap().len());
    }

    #[tokio::test]
    async fn a_corrupt_sidecar_does_not_break_the_listing() {
        let root = scratch("corrupt");
        let store = store_with(&root, 5).await;
        let file = archive(&root, b"PK\x03\x04one");
        store
            .upload(42, &file, &meta("aaa", None, false))
            .await
            .unwrap();
        std::fs::write(root.join("42/9999999999999_device-x.json"), b"{ not json").unwrap();

        let listed = store.list(42).await.unwrap();
        assert_eq!(1, listed.len(), "the readable version still lists");
    }
}
