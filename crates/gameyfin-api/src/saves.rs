//! Save sync against the server's `/saves` routes. Archives are binary, so REST, not Hilla.

use std::path::Path;

use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE};
use reqwest::{Body, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

use crate::client::GameyfinClient;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveVersion {
    /// Opaque store-issued id: a database id on the server, a filename in a folder or WebDAV store.
    #[serde(deserialize_with = "lenient_id")]
    pub id: String,
    pub game_id: i64,
    #[serde(default)]
    pub game_title: Option<String>,
    pub size_bytes: u64,
    pub content_hash: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub installation_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub ludusavi_title: Option<String>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub created_at: Option<String>,
    /// The newest version when this was written, so a store without locking can spot a clash.
    /// Empty for a first save, absent where nobody recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_save_id: Option<String>,
}

/// What the client claims about an upload. Mirrors the `X-` headers the server reads.
#[derive(Debug, Clone, Default)]
pub struct UploadMetadata {
    pub content_hash: String,
    pub platform: String,
    pub installation_id: Option<String>,
    pub device_name: Option<String>,
    pub ludusavi_title: Option<String>,
    /// The version this upload was based on. A mismatch is what the server calls a conflict.
    pub base_save_id: Option<String>,
    /// Upload anyway, keeping the version that would otherwise have won.
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UploadOutcome {
    Stored(Box<SaveVersion>),
    /// The server already holds these exact bytes.
    Unchanged,
    Conflict {
        remote: Box<SaveVersion>,
        base_save_id: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConflictBody {
    remote: SaveVersion,
    #[serde(default, deserialize_with = "lenient_optional_id")]
    base_save_id: Option<String>,
}

/// An id written as a number (server) or a string (a folder store's filename).
fn lenient_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Value::deserialize(deserializer).map(id_text)
}

fn lenient_optional_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<Value>::deserialize(deserializer)?.map(id_text))
}

fn id_text(id: Value) -> String {
    match id {
        Value::String(text) => text,
        other => other.to_string(),
    }
}

/// The number the server's methods take, refusing an id from a folder or WebDAV store.
fn server_id(save_id: &str) -> ApiResult<i64> {
    save_id
        .parse()
        .map_err(|_| ApiError::Other(format!("not a server save id: {save_id}")))
}

fn decode<T: DeserializeOwned>(endpoint: &str, body: &str) -> ApiResult<T> {
    serde_json::from_str(body).map_err(|source| ApiError::Decode {
        endpoint: endpoint.into(),
        source,
    })
}

/// SHA-256 of a file, hex encoded.
pub async fn hash_file(path: &Path) -> std::io::Result<String> {
    crate::checksum::file_hex::<Sha256>(path).await
}

impl GameyfinClient {
    /// Versions for a game, newest first. An unknown game has none, so a 404 means no save sync.
    pub async fn list_saves(&self, game_id: i64) -> ApiResult<Vec<SaveVersion>> {
        let url = self.url_for(&format!("/saves/game/{game_id}"));
        let req = self.auth().apply(self.http().get(&url)).await?;
        let resp = req.send().await?;
        let status = resp.status();
        let body = resp.text().await?;

        if status == StatusCode::NOT_FOUND {
            return Err(ApiError::SaveSyncUnsupported {
                endpoint: format!("GET {url}"),
                status: status.as_u16(),
            });
        }
        if let Err(e) = check_status("list_saves", status, &body) {
            return Err(self
                .refused_or_unsupported(e, format!("GET {url}"), status.as_u16())
                .await);
        }
        decode("list_saves", &body)
    }

    /// Streams a version to `destination`. Returns the number of bytes written.
    pub async fn download_save(
        &self,
        game_id: i64,
        save_id: &str,
        destination: &Path,
    ) -> ApiResult<u64> {
        use futures_util::StreamExt;

        let url = self.url_for(&format!("/saves/game/{game_id}/{save_id}"));
        let req = self.auth().apply(self.http().get(&url)).await?;
        let resp = req.send().await?;
        let status = resp.status();

        if !status.is_success() {
            let body = resp.text().await?;
            return Err(status_error("download_save", status, &body));
        }

        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
        }

        let mut file = tokio::fs::File::create(destination)
            .await
            .map_err(io_error)?;
        let mut written = 0u64;
        let mut stream = resp.bytes_stream();

        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            file.write_all(&chunk).await.map_err(io_error)?;
            written += chunk.len() as u64;
        }
        file.flush().await.map_err(io_error)?;

        Ok(written)
    }

    pub async fn upload_save(
        &self,
        game_id: i64,
        archive: &Path,
        metadata: &UploadMetadata,
    ) -> ApiResult<UploadOutcome> {
        let url = self.url_for(&format!("/saves/game/{game_id}"));

        let file = tokio::fs::File::open(archive).await.map_err(io_error)?;
        let length = file.metadata().await.map_err(io_error)?.len();

        // The raw zip is the whole body, so the server caps the size while reading it
        let mut req = self
            .http()
            .post(&url)
            .header(CONTENT_TYPE, "application/zip")
            .header(CONTENT_LENGTH, length)
            .header("X-Content-Hash", &metadata.content_hash)
            .body(Body::wrap_stream(ReaderStream::new(file)));

        let platform = Some(&metadata.platform).filter(|platform| !platform.is_empty());
        for (name, value) in [
            ("X-Save-Platform", platform),
            ("X-Installation-Id", metadata.installation_id.as_ref()),
            ("X-Device-Name", metadata.device_name.as_ref()),
            ("X-Ludusavi-Title", metadata.ludusavi_title.as_ref()),
        ] {
            if let Some(value) = value {
                req = req.header(name, value);
            }
        }
        // A folder store's id fails to parse there and comes back as a 403, like a dead session.
        match metadata.base_save_id.as_deref() {
            Some(base) if base.parse::<i64>().is_ok() => req = req.header("X-Base-Save-Id", base),
            Some(base) => tracing::warn!(base, "dropping a base save id the server never issued"),
            None => {}
        }
        if metadata.force {
            req = req.header("X-Force", "true");
        }

        let resp = self.auth().apply(req).await?.send().await?;
        let status = resp.status();
        let body = resp.text().await?;

        match status {
            StatusCode::NO_CONTENT => Ok(UploadOutcome::Unchanged),
            StatusCode::CONFLICT => {
                let conflict: ConflictBody = decode("upload_save", &body)?;
                Ok(UploadOutcome::Conflict {
                    remote: Box::new(conflict.remote),
                    base_save_id: conflict.base_save_id,
                })
            }
            _ => {
                check_status("upload_save", status, &body)?;
                Ok(UploadOutcome::Stored(decode("upload_save", &body)?))
            }
        }
    }

    /// Marks a version exempt from retention pruning. Metadata only, so this one goes over Hilla.
    pub async fn set_save_locked(&self, save_id: &str, locked: bool) -> ApiResult<()> {
        let params = json!({ "saveId": server_id(save_id)?, "locked": locked });
        self.call_void("SaveSyncEndpoint", "setLocked", params)
            .await
    }

    pub async fn my_saves(&self) -> ApiResult<Vec<SaveVersion>> {
        match self.call("SaveSyncEndpoint", "getMySaves", json!({})).await {
            Ok(saves) => Ok(saves),
            Err(e) => Err(self
                .refused_or_unsupported(e, "SaveSyncEndpoint.getMySaves".into(), 403)
                .await),
        }
    }

    /// Tells a dead session from a server without save sync, which also answers 403.
    async fn refused_or_unsupported(
        &self,
        error: ApiError,
        endpoint: String,
        status: u16,
    ) -> ApiError {
        if !error.is_auth() {
            return error;
        }
        match self.user_info().await {
            Ok(Some(_)) => ApiError::SaveSyncUnsupported { endpoint, status },
            _ => error,
        }
    }

    /// Deletes several versions at once. The server refuses the lot if one is not the user's.
    pub async fn delete_saves(&self, save_ids: &[&str]) -> ApiResult<()> {
        let ids = save_ids
            .iter()
            .map(|id| server_id(id))
            .collect::<ApiResult<Vec<i64>>>()?;
        self.call_void("SaveSyncEndpoint", "deleteSaves", json!({ "saveIds": ids }))
            .await
    }

    pub async fn delete_save(&self, game_id: i64, save_id: &str) -> ApiResult<()> {
        let url = self.url_for(&format!("/saves/game/{game_id}/{save_id}"));
        let req = self.auth().apply(self.http().delete(&url)).await?;
        let resp = req.send().await?;
        let status = resp.status();
        let body = resp.text().await?;

        check_status("delete_save", status, &body)
    }
}

fn io_error(source: std::io::Error) -> ApiError {
    ApiError::Other(source.to_string())
}

fn check_status(endpoint: &str, status: StatusCode, body: &str) -> ApiResult<()> {
    if status.is_success() {
        Ok(())
    } else {
        Err(status_error(endpoint, status, body))
    }
}

/// Maps the statuses the save routes add on top of the usual ones.
fn status_error(endpoint: &str, status: StatusCode, body: &str) -> ApiError {
    // Logged, since 401 and 403 both become `Unauthenticated` and hide which it was.
    tracing::warn!(
        endpoint,
        status = status.as_u16(),
        body = body.chars().take(200).collect::<String>(),
        "the server refused a save request"
    );
    match status {
        StatusCode::METHOD_NOT_ALLOWED => ApiError::SaveSyncDisabled,
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::QuotaExceeded,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            ApiError::Unauthenticated(endpoint.to_string())
        }
        s => ApiError::Status {
            endpoint: endpoint.to_string(),
            status: s.as_u16(),
            body: body.chars().take(200).collect(),
        },
    }
}
