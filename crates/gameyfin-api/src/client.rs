//! The Gameyfin HTTP client: Hilla RPC and plain REST for files, or `/v1` with an API key.

use std::sync::Arc;

use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::auth::AuthStrategy;
use crate::catalog::Listing;
use crate::error::{ApiError, ApiResult};
use crate::models::{DownloadProvider, Game, UserInfo};

/// Every HTTP client starts here: reqwest panics without a TLS crypto provider installed.
pub fn http_client() -> reqwest::ClientBuilder {
    static PROVIDER: std::sync::Once = std::sync::Once::new();
    PROVIDER.call_once(|| {
        // An error means one is installed already. The non-deprecated one adds a C library.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    reqwest::Client::builder()
}

#[derive(Debug, Clone)]
pub struct GameyfinClient {
    base_url: String,
    http: reqwest::Client,
    auth: Arc<dyn AuthStrategy>,
    /// Shared by clones, so the server's kind is learned once.
    listing: Arc<Listing>,
}

impl GameyfinClient {
    pub fn new(base_url: impl Into<String>, auth: Arc<dyn AuthStrategy>) -> ApiResult<Self> {
        let http = http_client()
            .user_agent(concat!("Gameyfin-App/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Self::with_http(base_url, auth, http)
    }

    /// Build a client over an existing HTTP client, so callers can share a connection pool.
    pub fn with_http(
        base_url: impl Into<String>,
        auth: Arc<dyn AuthStrategy>,
        http: reqwest::Client,
    ) -> ApiResult<Self> {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return Err(ApiError::NoServerUrl);
        }
        // Validate eagerly so a typo surfaces at construction rather than at first call.
        let _ = url::Url::parse(&base_url)?;
        Ok(Self {
            base_url,
            http,
            auth,
            listing: Arc::default(),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Shared connection pool, so sibling modules issue REST calls without a second client.
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn auth(&self) -> &Arc<dyn AuthStrategy> {
        &self.auth
    }

    pub(crate) fn listing(&self) -> &Listing {
        &self.listing
    }

    /// Absolute URL for a REST path such as `/images/cover/7`.
    pub fn url_for(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    pub fn download_url(&self, game: &Game, provider_key: &str) -> String {
        self.url_for(&if self.rest_only() {
            game.v1_download_path(provider_key)
        } else {
            game.download_path(provider_key)
        })
    }

    /// How long a game's single file is on the server now. `None` for a folder, zipped on the fly.
    /// Before Gameyfin 2.6.1 the server counts this as a download.
    pub async fn file_length(&self, game: &Game, provider_key: &str) -> ApiResult<Option<u64>> {
        let req = self
            .http()
            .head(self.download_url(game, provider_key))
            .header(reqwest::header::ACCEPT_ENCODING, "identity");
        let resp = self.auth().apply(req).await?.send().await?;
        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            return Err(ApiError::Status {
                endpoint: "HEAD download".into(),
                status,
                body: String::new(),
            });
        }
        let header = |name| resp.headers().get(name).and_then(|v| v.to_str().ok());
        let is_file = header(reqwest::header::ACCEPT_RANGES) == Some("bytes")
            && header(reqwest::header::ETAG).is_some_and(|tag| !tag.starts_with("W/"));
        // Read by hand: reqwest reports the length of the empty body.
        let length = header(reqwest::header::CONTENT_LENGTH).and_then(|v| v.parse().ok());
        Ok(length.filter(|_| is_file))
    }

    /// Signed in with an API key, which Hilla does not accept.
    pub fn rest_only(&self) -> bool {
        self.auth.rest_only()
    }

    /// Invokes a Hilla method, retried once when the strategy refreshed something (stale CSRF).
    pub async fn call<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        method: &str,
        params: Value,
    ) -> ApiResult<T> {
        let label = format!("{endpoint}.{method}");
        // Answered as a server without the method would, since its 401 would read as signed out.
        if self.rest_only() {
            return Err(ApiError::Status {
                endpoint: label,
                status: 404,
                body: "not offered through the REST API".into(),
            });
        }
        let url = self.url_for(&format!("/connect/{endpoint}/{method}"));

        let mut retried = false;
        loop {
            let req = self
                .http
                .post(&url)
                .header(ACCEPT, "application/json")
                .json(&params);

            let req = self.auth.apply(req).await?;
            let resp = req.send().await?;
            let status = resp.status();
            if let Some(host) = answered_by_a_portal(&resp, &self.base_url) {
                return Err(ApiError::ProxyAuthRequired { host });
            }
            // Not `unwrap_or_default`: a body cut off would decode as `null`, so as signed out.
            let body = resp.text().await?;

            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                && !retried
                && self.auth.on_rejected().await?
            {
                retried = true;
                tracing::debug!("{label} rejected with {status}; refreshed auth, retrying");
                continue;
            }

            return interpret(&label, status.as_u16(), &body);
        }
    }

    /// A Hilla method called for its effect, whatever it answers.
    pub(crate) async fn call_void(
        &self,
        endpoint: &str,
        method: &str,
        params: Value,
    ) -> ApiResult<()> {
        self.call::<serde::de::IgnoredAny>(endpoint, method, params)
            .await
            .map(drop)
    }

    /// Download providers, highest priority first.
    pub async fn download_providers(&self) -> ApiResult<Vec<DownloadProvider>> {
        if self.rest_only() {
            return self.v1_download_providers().await;
        }
        let mut providers: Vec<DownloadProvider> = self
            .call("DownloadProviderEndpoint", "getProviders", json!({}))
            .await?;
        providers.sort_by_key(|p| std::cmp::Reverse(p.priority));
        Ok(providers)
    }

    pub async fn set_user_preference(&self, key: &str, value: &str) -> ApiResult<()> {
        self.call_void(
            "UserPreferencesEndpoint",
            "set",
            json!({ "key": key, "value": value }),
        )
        .await
    }

    /// The current user, `None` when anonymous. Open to anyone, so it doubles as the session probe.
    pub async fn user_info(&self) -> ApiResult<Option<UserInfo>> {
        if self.rest_only() {
            return self.v1_user_info().await;
        }
        self.call("UserEndpoint", "getUserInfo", json!({})).await
    }

    /// What the server runs. Null without build info, 403 where it is not reported.
    pub async fn server_version(&self) -> ApiResult<Option<String>> {
        if self.rest_only() {
            return self.v1_server_version().await;
        }
        self.call("VersionEndpoint", "getVersion", json!({})).await
    }

    /// A login that outlives the web session. Needs cookies; servers without it answer 403.
    pub async fn create_device_token(&self, name: &str) -> ApiResult<String> {
        self.call("DeviceTokenEndpoint", "create", json!({ "name": name }))
            .await
    }

    /// Signs this device out on the server. Only a call made with the token itself can.
    pub async fn revoke_device_token(&self) -> ApiResult<()> {
        self.call_void("DeviceTokenEndpoint", "revokeCurrent", json!({}))
            .await
    }
}

/// The host of a reverse proxy that answered with its own sign-in instead of Gameyfin's JSON.
fn answered_by_a_portal(response: &reqwest::Response, base_url: &str) -> Option<String> {
    let answered = response.url();
    let expected = url::Url::parse(base_url).ok()?;
    if answered.origin() != expected.origin() {
        return Some(answered.host_str().unwrap_or("another host").to_string());
    }

    let html = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    // Only on success: an error page is the server's own, and its status says more than this.
    (html && response.status().is_success())
        .then(|| answered.host_str().unwrap_or("the server").to_string())
}

pub(crate) fn interpret<T: DeserializeOwned>(label: &str, status: u16, body: &str) -> ApiResult<T> {
    if status == 401 || status == 403 {
        return Err(ApiError::Unauthenticated(format!(
            "{label} rejected with HTTP {status}"
        )));
    }
    if status >= 400 {
        return Err(ApiError::Status {
            endpoint: label.to_string(),
            status,
            body: body.chars().take(200).collect(),
        });
    }

    // A void Hilla method answers 200 with an empty body; `Option`/`()` targets accept null.
    let text = match body.trim() {
        "" => "null",
        text => text,
    };
    serde_json::from_str(text).map_err(|source| {
        // HTML is almost always the login page, served once the session has expired.
        let start: String = text.chars().take(9).collect();
        let start = start.to_ascii_lowercase();
        if start == "<!doctype" || start.starts_with("<html") {
            ApiError::Unauthenticated(format!("{label} returned a login page"))
        } else {
            ApiError::Decode {
                endpoint: label.to_string(),
                source,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Game;

    #[test]
    fn a_base_url_must_exist_and_loses_its_trailing_slash() {
        let auth = Arc::new(crate::auth::DeviceTokenAuth::new("t"));
        assert!(matches!(
            GameyfinClient::new("", auth.clone()),
            Err(ApiError::NoServerUrl)
        ));

        let c = GameyfinClient::new("http://host:8080/", auth).unwrap();
        assert_eq!(c.base_url(), "http://host:8080");
        assert_eq!(
            c.url_for("/images/cover/1"),
            "http://host:8080/images/cover/1"
        );
    }

    #[test]
    fn interpret_classifies_each_failure_status() {
        // A gateway 5xx must read as unreachable, or a restart would sign the user out.
        for (status, auth, unreachable) in [
            (401, true, false),
            (403, true, false),
            (500, false, false),
            (502, false, true),
            (503, false, true),
            (504, false, true),
        ] {
            let err = interpret::<Value>("X.y", status, "boom").unwrap_err();
            assert_eq!(err.is_auth(), auth, "{status} is_auth");
            assert_eq!(err.is_unreachable(), unreachable, "{status} is_unreachable");
        }

        let err = interpret::<Value>("X.y", 500, "boom").unwrap_err();
        assert!(matches!(err, ApiError::Status { status: 500, .. }));
    }

    #[test]
    fn interpret_maps_login_page_to_auth_error() {
        let err =
            interpret::<Vec<Game>>("X.y", 200, "<!DOCTYPE html><html>login</html>").unwrap_err();
        assert!(err.is_auth(), "got {err:?}");
    }

    #[test]
    fn interpret_accepts_empty_body_for_void_methods() {
        let out: Option<Value> = interpret("X.y", 200, "").unwrap();
        assert!(out.is_none());
    }

    #[test]
    fn interpret_decodes_games() {
        let body = r#"[{"id":1,"title":"Celeste"}]"#;
        let games: Vec<Game> = interpret("GameEndpoint.getAll", 200, body).unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "Celeste");
    }
}
