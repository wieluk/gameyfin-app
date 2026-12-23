//! Ways to sign requests: session cookies with Hilla's CSRF, or a token that outlives the session.

use std::collections::HashMap;

use async_trait::async_trait;
use regex::Regex;
use reqwest::header::COOKIE;
use reqwest::RequestBuilder;
use tokio::sync::RwLock;

use crate::error::{ApiError, ApiResult};

#[async_trait]
pub trait AuthStrategy: Send + Sync + std::fmt::Debug {
    async fn apply(&self, req: RequestBuilder) -> ApiResult<RequestBuilder>;

    /// Called after a 401 or 403. `true` when something was refreshed and one retry is worth it.
    async fn on_rejected(&self) -> ApiResult<bool> {
        Ok(false)
    }

    fn describe(&self) -> &'static str;

    /// True when only the `/v1` REST API accepts this, not Hilla.
    fn rest_only(&self) -> bool {
        false
    }
}

/// Bearer-token auth against the device-token endpoints.
#[derive(Debug, Clone)]
pub struct DeviceTokenAuth {
    token: String,
    /// Cookies of a reverse proxy such as Authelia, which signs in separately from the token.
    cookies: HashMap<String, String>,
}

impl DeviceTokenAuth {
    pub fn new(token: impl Into<String>) -> Self {
        Self::with_cookies(token, HashMap::new())
    }

    pub fn with_cookies(token: impl Into<String>, cookies: HashMap<String, String>) -> Self {
        Self {
            token: token.into(),
            cookies,
        }
    }
}

#[async_trait]
impl AuthStrategy for DeviceTokenAuth {
    async fn apply(&self, req: RequestBuilder) -> ApiResult<RequestBuilder> {
        Ok(with_proxy_cookies(
            req.bearer_auth(&self.token),
            &self.cookies,
        ))
    }

    fn describe(&self) -> &'static str {
        "device-token"
    }
}

/// A Gameyfin 2.6 personal access token, which the server accepts only on `/v1`.
#[derive(Debug, Clone)]
pub struct ApiKeyAuth {
    key: String,
    /// For a reverse proxy in front of Gameyfin, as with [`DeviceTokenAuth`].
    cookies: HashMap<String, String>,
}

impl ApiKeyAuth {
    pub fn new(key: impl Into<String>) -> Self {
        Self::with_cookies(key, HashMap::new())
    }

    pub fn with_cookies(key: impl Into<String>, cookies: HashMap<String, String>) -> Self {
        Self {
            key: key.into(),
            cookies,
        }
    }
}

#[async_trait]
impl AuthStrategy for ApiKeyAuth {
    async fn apply(&self, req: RequestBuilder) -> ApiResult<RequestBuilder> {
        Ok(with_proxy_cookies(
            req.header(API_KEY_HEADER, &self.key),
            &self.cookies,
        ))
    }

    fn describe(&self) -> &'static str {
        "api-key"
    }

    fn rest_only(&self) -> bool {
        true
    }
}

fn with_proxy_cookies(req: RequestBuilder, cookies: &HashMap<String, String>) -> RequestBuilder {
    if cookies.is_empty() {
        return req;
    }
    req.header(COOKIE, cookie_header(cookies))
}

pub const API_KEY_HEADER: &str = "X-API-Key";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsrfToken {
    pub header: String,
    pub value: String,
}

const SPRING_CSRF_COOKIE: &str = "XSRF-TOKEN";
const SPRING_CSRF_HEADER: &str = "X-XSRF-TOKEN";
/// Vaadin's names, used when Spring's are absent.
const VAADIN_CSRF_COOKIE: &str = "csrfToken";
const VAADIN_CSRF_HEADER: &str = "X-CSRF-Token";

/// CSRF details from the served page. Spring puts the token in two places, so each is looked up.
#[derive(Debug, Default, Clone)]
struct PageCsrf {
    spring_header: Option<String>,
    spring_token: Option<String>,
    vaadin_token: Option<String>,
}

/// Session-cookie auth, mirroring what a logged-in browser sends.
#[derive(Debug)]
pub struct CookieSessionAuth {
    base_url: String,
    http: reqwest::Client,
    cookies: RwLock<HashMap<String, String>>,
    /// Cached page scrape. `Some(_)` even when empty, so the page is fetched once per reset.
    page_csrf: RwLock<Option<PageCsrf>>,
}

impl CookieSessionAuth {
    pub fn new(base_url: impl Into<String>, http: reqwest::Client) -> Self {
        // Never follows redirects, so the CSRF probe cannot start an authentication flow.
        let http = crate::http_client()
            .user_agent(concat!("Gameyfin-App/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or(http);

        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http,
            cookies: RwLock::new(HashMap::new()),
            page_csrf: RwLock::new(None),
        }
    }

    /// Replace the cookie jar with cookies harvested from the login webview.
    pub async fn set_cookies(&self, cookies: HashMap<String, String>) {
        *self.cookies.write().await = cookies;
        // Cookies changed, so any cached page token is likely stale too.
        *self.page_csrf.write().await = None;
    }

    pub async fn cookies(&self) -> HashMap<String, String> {
        self.cookies.read().await.clone()
    }

    /// Forget the cached CSRF scrape. Call after a rejected request or a URL change.
    pub async fn reset_csrf(&self) {
        *self.page_csrf.write().await = None;
    }

    async fn page_csrf(&self) -> PageCsrf {
        if let Some(cached) = self.page_csrf.read().await.clone() {
            return cached;
        }

        let cookies = cookie_header(&*self.cookies.read().await);
        // `/login`, not `/`: on an SSO server a GET to `/` restarts a sign-in under way.
        let request = self
            .http
            .get(format!("{}/login", self.base_url))
            .header(COOKIE, cookies);
        let page = async { request.send().await?.text().await };
        let info = match page.await {
            Ok(body) => parse_page_csrf(&body),
            Err(e) => {
                tracing::debug!("could not read the login page for CSRF: {e}");
                PageCsrf::default()
            }
        };

        *self.page_csrf.write().await = Some(info.clone());
        info
    }

    /// Follows Hilla's resolution order: a Spring token wins over Vaadin's.
    pub async fn csrf_token(&self) -> Option<CsrfToken> {
        let cookies = self.cookies().await;
        let page = self.page_csrf().await;
        let cookie = |name: &str| cookies.get(name).cloned();

        if let Some(value) = cookie(SPRING_CSRF_COOKIE).or(page.spring_token) {
            let header = page.spring_header;
            return Some(CsrfToken {
                header: header.unwrap_or_else(|| SPRING_CSRF_HEADER.to_string()),
                value,
            });
        }
        let value = cookie(VAADIN_CSRF_COOKIE).or(page.vaadin_token)?;
        Some(CsrfToken {
            header: VAADIN_CSRF_HEADER.to_string(),
            value,
        })
    }
}

pub fn cookie_header(cookies: &HashMap<String, String>) -> String {
    cookies
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

#[async_trait]
impl AuthStrategy for CookieSessionAuth {
    async fn apply(&self, req: RequestBuilder) -> ApiResult<RequestBuilder> {
        let cookies = self.cookies().await;
        if cookies.is_empty() {
            return Err(ApiError::Unauthenticated(
                "no session cookies; log in first".into(),
            ));
        }

        let mut req = req.header(COOKIE, cookie_header(&cookies));
        if let Some(csrf) = self.csrf_token().await {
            req = req.header(csrf.header, csrf.value);
        }
        Ok(req)
    }

    async fn on_rejected(&self) -> ApiResult<bool> {
        // Usually a stale CSRF token, so re-read it once before calling the session dead.
        self.reset_csrf().await;
        Ok(true)
    }

    fn describe(&self) -> &'static str {
        "cookie-session"
    }
}

fn parse_page_csrf(body: &str) -> PageCsrf {
    // Compiled per call rather than cached: this runs at most once per session reset.
    let first_group = |pattern: &str| {
        let found = Regex::new(pattern).ok()?.captures(body)?;
        Some(found.get(1)?.as_str().to_string())
    };
    let meta = |name: &str| {
        first_group(&format!(
            r#"(?i)<meta\s+name=["']{name}["']\s+content=["']([^"']+)["']"#
        ))
    };

    PageCsrf {
        spring_header: meta("_csrf_header"),
        spring_token: meta("_csrf"),
        vaadin_token: first_group(r#"["']csrfToken["']\s*:\s*["']([^"']+)["']"#),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spring_meta_tags() {
        let body = r#"<html><head>
            <meta name="_csrf_header" content="X-Custom-Csrf"/>
            <meta name="_csrf" content="tok-123"/>
        </head></html>"#;
        let csrf = parse_page_csrf(body);
        assert_eq!(csrf.spring_header.as_deref(), Some("X-Custom-Csrf"));
        assert_eq!(csrf.spring_token.as_deref(), Some("tok-123"));
        assert_eq!(csrf.vaadin_token, None);
    }

    #[test]
    fn parses_vaadin_inline_token() {
        let body = r#"<script>window.Vaadin = {TypeScript: {"csrfToken":"vaadin-abc"}};</script>"#;
        let csrf = parse_page_csrf(body);
        assert_eq!(csrf.vaadin_token.as_deref(), Some("vaadin-abc"));
        assert_eq!(csrf.spring_token, None);
    }

    #[test]
    fn empty_page_yields_nothing() {
        let csrf = parse_page_csrf("<html></html>");
        assert!(csrf.spring_header.is_none());
        assert!(csrf.spring_token.is_none());
        assert!(csrf.vaadin_token.is_none());
    }

    #[tokio::test]
    async fn spring_cookie_beats_vaadin_cookie() {
        let auth = CookieSessionAuth::new(
            "http://localhost:8080",
            crate::http_client().build().unwrap(),
        );
        auth.set_cookies(HashMap::from([
            ("XSRF-TOKEN".to_string(), "spring-tok".to_string()),
            ("csrfToken".to_string(), "vaadin-tok".to_string()),
            ("JSESSIONID".to_string(), "sess".to_string()),
        ]))
        .await;
        // Index page is unreachable here, so resolution falls back to cookies alone.
        let csrf = auth.csrf_token().await.expect("a token");
        assert_eq!(csrf.header, "X-XSRF-TOKEN");
        assert_eq!(csrf.value, "spring-tok");
    }

    #[tokio::test]
    async fn falls_back_to_vaadin_cookie() {
        let auth = CookieSessionAuth::new(
            "http://localhost:8080",
            crate::http_client().build().unwrap(),
        );
        auth.set_cookies(HashMap::from([(
            "csrfToken".to_string(),
            "vaadin-tok".to_string(),
        )]))
        .await;
        let csrf = auth.csrf_token().await.expect("a token");
        assert_eq!(csrf.header, "X-CSRF-Token");
        assert_eq!(csrf.value, "vaadin-tok");
    }

    #[tokio::test]
    async fn refuses_to_sign_without_cookies() {
        let auth = CookieSessionAuth::new(
            "http://localhost:8080",
            crate::http_client().build().unwrap(),
        );
        let req = crate::http_client()
            .build()
            .unwrap()
            .get("http://localhost:8080/connect/X/y");
        let err = auth.apply(req).await.unwrap_err();
        assert!(err.is_auth(), "expected an auth error, got {err:?}");
    }
}
