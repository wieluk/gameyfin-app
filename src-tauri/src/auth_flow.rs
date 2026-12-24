//! Sign-in through a real webview, whose session cookies are read back. SSO just works.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

/// Label of the sign-in window, so it can be found and closed again.
pub const LOGIN_WINDOW: &str = "gameyfin-login";

#[derive(Debug, Clone, PartialEq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServerProbe {
    /// The normalised URL the client will use.
    pub url: String,
    /// Whether the server answered as a Gameyfin instance.
    pub reachable: bool,
    /// Present when the server is reachable but not usable.
    pub message: Option<String>,
}

/// Reduces a bare host, a full URL or a pasted link to a base origin.
pub fn normalize_url(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // On the raw input: a stripped "https://" would read as a hostname.
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        // Default to HTTPS; http:// still works if typed explicitly.
        format!("https://{trimmed}")
    };

    let parsed = url::Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }

    // Rebuild from parsed parts to drop any path, query or trailing slash.
    let host = parsed.host_str().filter(|h| !h.is_empty())?;
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{}://{}{}", parsed.scheme(), host, port))
}

/// Asks a URL whether it is a Gameyfin server.
pub async fn probe(http: &reqwest::Client, url: &str) -> ServerProbe {
    let Some(normalized) = normalize_url(url) else {
        return ServerProbe {
            url: url.to_string(),
            reachable: false,
            message: Some("That does not look like a valid address.".into()),
        };
    };

    let response = http
        .post(format!("{normalized}/connect/UserEndpoint/getUserInfo"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ACCEPT, "application/json")
        .body("{}")
        .send()
        .await;
    let message = match response {
        Ok(resp) if resp.status().is_success() => None,
        // Refusing an anonymous caller still proves this is Gameyfin, and signing in fixes it.
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => None,
        Ok(resp) => {
            let status = resp.status();
            Some(format!(
                "The server answered with HTTP {status}. Is this a Gameyfin instance?"
            ))
        }
        // A server at home often has no https, which reads as if it were down.
        Err(e) if !url.contains("://") => Some(format!(
            "{} If it has no https, type http:// in front of the address.",
            friendly_transport_error(&e)
        )),
        Err(e) => Some(friendly_transport_error(&e)),
    };
    ServerProbe {
        url: normalized,
        reachable: message.is_none(),
        message,
    }
}

/// Turn a transport failure into something a person can act on.
fn friendly_transport_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "The server did not respond in time.".into()
    } else if e.is_connect() {
        "Could not connect. Check the address, and that the server is running.".into()
    } else if e.is_request() {
        "That address could not be requested.".into()
    } else {
        format!("Could not reach the server: {e}")
    }
}

/// A mainstream browser user agent: Google and others refuse embedded webviews.
#[cfg(target_os = "linux")]
const LOGIN_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";
#[cfg(target_os = "windows")]
const LOGIN_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
const LOGIN_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:128.0) Gecko/20100101 Firefox/128.0";

/// Progress of the sign-in window, forwarded to the wizard so it can show what is happening.
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LoginProgress {
    pub host: String,
}

/// Opens the sign-in window, with no navigation restriction: an SSO login crosses origins.
pub fn open_login_window(app: &AppHandle, base_url: &str, direct: bool) -> Result<(), String> {
    // Re-opening should focus the existing window rather than stacking another.
    if let Some(existing) = app.get_webview_window(LOGIN_WINDOW) {
        let _ = existing.set_focus();
        return Ok(());
    }

    // `?direct=1` forces the password form, for a local account on an SSO server.
    let path = if direct {
        "/loginredirect?direct=1"
    } else {
        "/loginredirect"
    };

    let url = url::Url::parse(&format!("{base_url}{path}"))
        .map_err(|e| format!("could not build the sign-in URL: {e}"))?;

    let mut builder = WebviewWindowBuilder::new(app, LOGIN_WINDOW, WebviewUrl::External(url))
        .title("Sign in to Gameyfin")
        .inner_size(980.0, 800.0)
        .center()
        .focused(true)
        .user_agent(LOGIN_USER_AGENT);

    // A Mac has one store for the whole app, which clearing the sign-in could not empty.
    #[cfg(target_os = "macos")]
    {
        builder = builder.incognito(true);
    }
    // Kept apart from the main app's store, so "remember this device" can be honoured.
    #[cfg(not(target_os = "macos"))]
    if let Ok(root) = app.path().app_data_dir() {
        builder = builder.data_directory(profile_dir(&root));
    }

    let handle = app.clone();
    builder = builder.on_navigation(move |url| {
        let host = url.host_str().unwrap_or_default().to_string();
        // Host and path only: the query carries the authorization code and session tokens.
        tracing::info!(%host, path = url.path(), "sign-in window navigating");
        let _ = handle.emit("login-progress", LoginProgress { host });
        // Never block: any origin may legitimately appear in an SSO chain.
        true
    });

    builder
        .build()
        .map_err(|e| format!("could not open the sign-in window: {e}"))?;

    Ok(())
}

/// Read the cookies the sign-in window holds for the Gameyfin origin.
pub fn harvest_cookies(app: &AppHandle, base_url: &str) -> HashMap<String, String> {
    let Some(window) = app.get_webview_window(LOGIN_WINDOW) else {
        return HashMap::new();
    };
    let Ok(url) = url::Url::parse(base_url) else {
        return HashMap::new();
    };

    match window.cookies_for_url(url) {
        Ok(cookies) => {
            let harvested: HashMap<String, String> = cookies
                .into_iter()
                .map(|c| (c.name().to_string(), c.value().to_string()))
                .collect();
            // Names only; the values are session secrets.
            tracing::debug!(
                names = ?harvested.keys().collect::<Vec<_>>(),
                "harvested cookies from the sign-in window"
            );
            harvested
        }
        Err(e) => {
            tracing::debug!("could not read cookies from the sign-in window: {e}");
            HashMap::new()
        }
    }
}

pub fn login_window_open(app: &AppHandle) -> bool {
    app.get_webview_window(LOGIN_WINDOW).is_some()
}

/// Directory names for the sign-in webview's own browser profile, the first unnumbered.
const PROFILE_PREFIX: &str = "login-profile";
/// Holds the number of the profile in use, absent meaning the first.
const GENERATION_FILE: &str = "login-profile.generation";

fn profile_name(generation: u32) -> String {
    match generation {
        0 => PROFILE_PREFIX.to_string(),
        n => format!("{PROFILE_PREFIX}-{n}"),
    }
}

fn generation(root: &Path) -> u32 {
    std::fs::read_to_string(root.join(GENERATION_FILE))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// The profile the next sign-in window will use.
fn profile_dir(root: &Path) -> PathBuf {
    root.join(profile_name(generation(root)))
}

/// Deletes every profile but the one in use. Again at startup, as Windows holds files open.
pub async fn sweep_stale_profiles(app: &AppHandle) {
    let Ok(root) = app.path().app_data_dir() else {
        return;
    };
    let keep = profile_dir(&root);
    let Ok(mut entries) = tokio::fs::read_dir(&root).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let named_like_a_profile = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(PROFILE_PREFIX));
        let is_dir = entry.file_type().await.is_ok_and(|kind| kind.is_dir());
        if named_like_a_profile && is_dir && path != keep {
            if let Err(e) = tokio::fs::remove_dir_all(&path).await {
                tracing::debug!("a stale sign-in profile is still in use: {e}");
            }
        }
    }
}

/// Clears saved sign-in data. What Windows keeps locked stays, and a fresh profile is used.
pub async fn reset_login_profile(app: &AppHandle) -> Result<(), String> {
    let root = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("could not locate the app data directory: {e}"))?;

    destroy_login_window(app).await;

    let current = generation(&root);
    if !delete_with_retries(&root.join(profile_name(current))).await {
        // The next number is never in use, so the next sign-in has nothing saved either way.
        let next = current.wrapping_add(1);
        tracing::info!(next, "the sign-in profile is locked; moving to a fresh one");
        tokio::fs::write(root.join(GENERATION_FILE), next.to_string())
            .await
            .map_err(|e| format!("could not clear the saved sign-in data: {e}"))?;
    }
    sweep_stale_profiles(app).await;
    Ok(())
}

/// True once the folder is gone. Retried, as the webview lets go a moment later.
async fn delete_with_retries(dir: &Path) -> bool {
    const ATTEMPTS: u32 = 10;
    for attempt in 0..ATTEMPTS {
        match tokio::fs::remove_dir_all(dir).await {
            Ok(()) => return true,
            // Nothing to clear is a success.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(e) if attempt + 1 == ATTEMPTS => {
                tracing::warn!("could not delete the sign-in profile {dir:?}: {e}");
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
    false
}

/// Closes the sign-in window and waits, so its profile can be deleted.
async fn destroy_login_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LOGIN_WINDOW) {
        let _ = window.destroy();
    }
    for _ in 0..20 {
        if !login_window_open(app) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tracing::warn!("the sign-in window did not close");
}

pub fn close_login_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LOGIN_WINDOW) {
        let _ = window.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_profile_is_replaced_rather_than_reused() {
        let root = std::env::temp_dir().join(format!("gameyfin-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        assert_eq!(profile_dir(&root), root.join("login-profile"));
        // What a reset writes when the old directory could not be deleted.
        std::fs::write(root.join(GENERATION_FILE), "2").unwrap();
        assert_eq!(profile_dir(&root), root.join("login-profile-2"));

        // An unreadable number must not lead into a folder already in use.
        std::fs::write(root.join(GENERATION_FILE), "later").unwrap();
        assert_eq!(profile_dir(&root), root.join("login-profile"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_profile_reports_a_missing_one_as_cleared() {
        let root = std::env::temp_dir().join(format!("gameyfin-delete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("login-profile");
        std::fs::create_dir_all(dir.join("Default")).unwrap();
        std::fs::write(dir.join("Default").join("Cookies"), b"session").unwrap();

        assert!(delete_with_retries(&dir).await);
        assert!(!dir.exists());
        // Nothing left to delete is still success, not an error the user has to read.
        assert!(delete_with_retries(&dir).await);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn an_assumed_https_is_named_when_nothing_answers() {
        let http = gameyfin_api::http_client().build().unwrap();
        // Port 1 refuses at once.
        let assumed = probe(&http, "127.0.0.1:1").await.message.unwrap();
        assert!(assumed.contains("type http://"), "{assumed}");
        let typed = probe(&http, "http://127.0.0.1:1").await.message.unwrap();
        assert!(!typed.contains("type http://"), "{typed}");
    }

    #[test]
    fn normalize_url_reduces_an_address_to_scheme_and_host() {
        for (input, expected) in [
            ("games.example.com", Some("https://games.example.com")),
            // An explicit scheme and port are kept as typed.
            ("http://192.168.1.10:8080", Some("http://192.168.1.10:8080")),
            (
                "https://games.example.com/game/12",
                Some("https://games.example.com"),
            ),
            (
                "https://games.example.com/",
                Some("https://games.example.com"),
            ),
            (
                "  https://games.example.com  ",
                Some("https://games.example.com"),
            ),
            ("", None),
            ("   ", None),
            ("ftp://games.example.com", None),
            // A scheme with no host is not an address.
            ("https://", None),
            ("http://", None),
            ("https:///", None),
        ] {
            assert_eq!(normalize_url(input).as_deref(), expected, "{input:?}");
        }
    }
}
