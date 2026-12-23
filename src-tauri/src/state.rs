//! Shared state. Locks are std and never held across an await, so callbacks can use them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use gameyfin_api::{
    ApiError, ApiKeyAuth, CookieSessionAuth, DeviceTokenAuth, Game, GameyfinClient, Library,
};
use gameyfin_core::umu::GameFix;
use serde::{Deserialize, Serialize};

use crate::error::{CommandError, CommandResult};
use crate::settings::Settings;

pub const CATALOG_FILE: &str = "catalog.json";
const SETTINGS_FILE: &str = "settings.json";
const USER_AGENT: &str = concat!("Gameyfin-App/", env!("CARGO_PKG_VERSION"));

/// The last catalogue the server returned, so the library renders offline.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CachedCatalog {
    pub games: Arc<Vec<Game>>,
    pub libraries: Vec<Library>,
    /// Where the next delta sync starts, on a server that has one.
    pub games_synced_at: Option<String>,
    /// [`CATALOG_FORMAT`] when written. Older games lack fields a delta would never fill in.
    pub format: u32,
}

/// Raised when [`Game`] gains a field, so cached games are read again once. 1: series.
pub const CATALOG_FORMAT: u32 = 1;

/// A one-way flag that tasks can wait on, for "startup has read the settings file".
#[derive(Debug, Default)]
struct ReadyFlag(tokio::sync::watch::Sender<bool>);

impl ReadyFlag {
    fn set(&self) {
        self.0.send_replace(true);
    }

    fn get(&self) -> bool {
        *self.0.borrow()
    }

    async fn wait(&self) {
        let _ = self.0.subscribe().wait_for(|ready| *ready).await;
    }
}

/// Per-game handles for work that can be stopped: download cancels, process stoppers.
pub struct Registry<T>(Arc<Mutex<HashMap<i64, T>>>);

impl<T> Clone for Registry<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Default for Registry<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<T: Clone + Default> Registry<T> {
    pub fn active(&self) -> Vec<T> {
        lock(&self.0).values().cloned().collect()
    }

    pub fn register(&self, game_id: i64) -> T {
        let handle = T::default();
        lock(&self.0).insert(game_id, handle.clone());
        handle
    }

    pub fn finish(&self, game_id: i64) {
        lock(&self.0).remove(&game_id);
    }

    pub fn get(&self, game_id: i64) -> Option<T> {
        lock(&self.0).get(&game_id).cloned()
    }
}

/// A poisoned lock only means a panic elsewhere; the data is still the best we have.
pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|e| e.into_inner())
}

pub fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
pub struct AppState {
    client: RwLock<Option<GameyfinClient>>,
    /// Bumped whenever `client` changes, so a remembered session check never outlives it.
    client_generation: AtomicU64,
    /// The last session check, shared by callers arriving together (startup and the window).
    session_check: tokio::sync::Mutex<Option<(Instant, u64, SessionAnswer)>>,
    settings: RwLock<Settings>,
    /// Serialises read-modify-write of settings, so concurrent changes are not lost.
    settings_writer: tokio::sync::Mutex<()>,
    /// Set once the settings are read. Until then the defaults would read as "signed out".
    restored: ReadyFlag,
    config_dir: OnceLock<PathBuf>,
    http: OnceLock<reqwest::Client>,
    transfer_http: OnceLock<reqwest::Client>,
    library: RwLock<crate::library_state::SharedLibraryState>,
    pub account: tokio::sync::RwLock<()>,
    /// Every Ludusavi run shares one config dir (the manifest is 17 MB), so runs are serial.
    ludusavi_lock: Arc<tokio::sync::Mutex<()>>,
    /// A whole-machine scan has its own lock, so no launch waits minutes for it.
    save_scan_lock: Arc<tokio::sync::Mutex<()>>,
    /// Games whose sync should stop. Read between steps, so a save is never half written.
    save_skips: Arc<Mutex<HashSet<i64>>>,
    /// Games started without a newer save. Their exit upload would bury it, so it waits.
    unsynced_sessions: Arc<Mutex<HashSet<i64>>>,
    /// When a first-start prompt was answered, so its launch does not ask again.
    answered_offers: Arc<Mutex<HashMap<i64, Instant>>>,
    /// Stops two launches downloading the same runtime into the same directory.
    runtime_lock: tokio::sync::Mutex<()>,
    /// Freshness cache: `list_entries` runs several times a second during a transfer.
    catalog: RwLock<Option<(Instant, Arc<Vec<Game>>)>>,
    /// No expiry on purpose: stale titles beat an empty library when the server is down.
    offline_catalog: RwLock<CachedCatalog>,
    /// Held while `catalog.json` is written. True once a sync point of this run is in it.
    catalog_writer: tokio::sync::Mutex<bool>,
    /// Held while the catalogue is fetched, so callers arriving together share one request.
    catalog_fetch: tokio::sync::Mutex<()>,
    unreachable: AtomicBool,
    image_cache: RwLock<Option<Arc<crate::image_cache::ImageCache>>>,
    umu: RwLock<gameyfin_core::umu::Database>,
    gamepad: OnceLock<crate::gamepad::Handle>,
    /// Shared with every transfer so a change applies mid-download.
    download_limit: gameyfin_core::download::RateLimit,
    pub file_moves: tokio::sync::RwLock<()>,
    pub queue_wake: tokio::sync::Notify,
    pub downloads: Registry<gameyfin_core::download::Cancel>,
    pub processes: Registry<gameyfin_core::Stopper>,
    /// The Proton build each game last started on, which counts while the game is busy.
    proton_builds: Mutex<HashMap<i64, PathBuf>>,
}

/// What the server said about the session: signed in or not, or nothing at all.
#[derive(Debug, Clone, Copy)]
enum SessionAnswer {
    Answered(bool),
    Unreachable,
}

impl SessionAnswer {
    /// `(authenticated, offline)`; unreachable keeps whatever session is stored.
    fn as_pair(self, has_session: bool) -> (bool, bool) {
        match self {
            Self::Answered(signed_in) => (signed_in, false),
            Self::Unreachable => (has_session, true),
        }
    }
}

/// A client on the web session, which Hilla and token management need.
pub(crate) async fn cookie_client(
    base_url: &str,
    cookies: HashMap<String, String>,
) -> gameyfin_api::ApiResult<GameyfinClient> {
    let http = api_http()?;
    let auth = Arc::new(CookieSessionAuth::new(base_url, http.clone()));
    auth.set_cookies(cookies).await;
    GameyfinClient::with_http(base_url, auth, http)
}

/// For API calls. A connect timeout keeps an offline start from hanging on the splash.
fn api_http() -> reqwest::Result<reqwest::Client> {
    gameyfin_api::http_client()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(30))
        .build()
}

impl AppState {
    pub async fn connect_with_cookies(
        &self,
        base_url: &str,
        cookies: HashMap<String, String>,
    ) -> gameyfin_api::ApiResult<()> {
        *write(&self.client) = Some(cookie_client(base_url, cookies).await?);
        self.client_generation.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// The cookies come along for a reverse proxy, which knows no device tokens.
    pub fn connect_with_token(
        &self,
        base_url: &str,
        token: String,
        cookies: HashMap<String, String>,
    ) -> gameyfin_api::ApiResult<()> {
        let auth: Arc<dyn gameyfin_api::AuthStrategy> = if gameyfin_api::is_api_key(&token) {
            Arc::new(ApiKeyAuth::with_cookies(token, cookies))
        } else {
            Arc::new(DeviceTokenAuth::with_cookies(token, cookies))
        };
        *write(&self.client) = Some(GameyfinClient::with_http(base_url, auth, api_http()?)?);
        self.client_generation.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Swaps the session for a device token or a 2.6 API key, where the server has them.
    pub async fn adopt_device_token(&self, base_url: &str) {
        let Some(client) = self.client() else {
            return;
        };
        let name = self
            .settings()
            .device_name
            .or_else(crate::saves::hostname)
            .unwrap_or_else(|| "Gameyfin app".to_string());
        // The session was just accepted, so a refusal means the endpoint does not exist.
        let lacks = |e: &ApiError| e.is_auth() || matches!(e, ApiError::Status { status: 404, .. });
        // A device token keeps Hilla, so the fork's saves and resumable downloads, and wins.
        let mut issued = client.create_device_token(&name).await;
        if issued.as_ref().is_err_and(lacks) {
            issued = client.create_api_token(&name).await;
        }
        let token = match issued {
            Ok(token) => token,
            Err(e) if lacks(&e) => return tracing::debug!("the server issues no tokens"),
            Err(e) => {
                return tracing::info!("could not get a token, staying on the session: {e}");
            }
        };
        let kind = if gameyfin_api::is_api_key(&token) {
            "an API key"
        } else {
            "a device token"
        };
        // Stored before use, or a restart loses it. A reverse proxy still needs the cookies.
        let stored = self
            .set_settings(|s| s.device_token = Some(token.clone()))
            .await;
        if let Err(e) = stored {
            tracing::warn!("could not store {kind}: {e}");
            return;
        }
        if let Err(e) = self.connect_with_token(base_url, token, self.settings().cookies) {
            tracing::warn!("could not switch to {kind}: {e}");
            return;
        }
        tracing::info!("signed in with {kind}");
    }

    /// Best effort, and bounded so signing out offline is not held up by the server.
    pub async fn revoke_device_token(&self) {
        let settings = self.settings();
        let (Some(client), Some(token)) = (self.client(), settings.device_token) else {
            return;
        };
        let revoke = async {
            if gameyfin_api::is_api_key(&token) {
                // Only a web session may revoke an API key, and it has often expired by now.
                cookie_client(client.base_url(), settings.cookies)
                    .await?
                    .delete_api_token(&token)
                    .await
            } else {
                client.revoke_device_token().await
            }
        };
        match tokio::time::timeout(Duration::from_secs(5), revoke).await {
            Ok(Ok(())) => tracing::info!("revoked the sign-in token"),
            Ok(Err(e)) => tracing::info!("could not revoke the sign-in token: {e}"),
            Err(_) => tracing::info!("the server did not answer the token revocation"),
        }
    }

    pub fn disconnect(&self) {
        *write(&self.client) = None;
        self.client_generation.fetch_add(1, Ordering::Relaxed);
    }

    pub fn client(&self) -> Option<GameyfinClient> {
        read(&self.client).clone()
    }

    pub fn require_client(&self) -> CommandResult<GameyfinClient> {
        self.client().ok_or(CommandError::NotConnected)
    }

    /// Short requests. Its whole-request timeout would abort a long download.
    pub fn http(&self) -> reqwest::Client {
        self.http
            .get_or_init(|| {
                gameyfin_api::http_client()
                    .user_agent(USER_AGENT)
                    .timeout(Duration::from_secs(20))
                    .build()
                    .unwrap_or_default()
            })
            .clone()
    }

    /// Long transfers: no overall timeout, but a stalled connection still fails.
    pub fn transfer_http(&self) -> reqwest::Client {
        self.transfer_http
            .get_or_init(|| {
                gameyfin_api::http_client()
                    .user_agent(USER_AGENT)
                    .connect_timeout(Duration::from_secs(30))
                    .read_timeout(Duration::from_secs(120))
                    // Byte offsets must be the file's own, or a resume would splice at the wrong place.
                    .no_gzip()
                    .build()
                    .unwrap_or_default()
            })
            .clone()
    }

    /// Fresh cache, else the server, else the offline mirror when the server is unreachable.
    pub async fn games(&self) -> gameyfin_api::ApiResult<Arc<Vec<Game>>> {
        if let Some(games) = self.fresh_games() {
            return Ok(games);
        }

        let _fetching = self.catalog_fetch.lock().await;
        let Some(client) = self.client() else {
            return self
                .cached_games()
                .ok_or_else(|| gameyfin_api::ApiError::Other("not connected".into()));
        };

        // Whoever held the lock may just have fetched it.
        if let Some(games) = self.fresh_games() {
            return Ok(games);
        }

        // A delta needs the games it applies to, so an empty mirror starts over.
        let previous = {
            let cached = read(&self.offline_catalog);
            (!cached.games.is_empty()).then(|| gameyfin_api::GameCatalog {
                games: cached.games.clone(),
                synced_at: cached.games_synced_at.clone(),
            })
        };
        match client.game_catalog(previous.as_ref()).await {
            Ok(catalog) => {
                self.set_reachable(true);
                // An unchanged list keeps its allocation, so nothing holds the library twice.
                let games = previous
                    .map(|p| p.games)
                    .filter(|known| *known == catalog.games)
                    .unwrap_or(catalog.games);
                *write(&self.catalog) = Some((Instant::now(), games.clone()));
                self.remember(|cached| {
                    cached.games = games.clone();
                    cached.games_synced_at = catalog.synced_at;
                })
                .await;
                Ok(games)
            }
            Err(e) if e.is_unreachable() => {
                self.set_reachable(false);
                self.stale_games().ok_or(e)
            }
            // A server that cannot list must not hide the installed games.
            Err(e) => {
                tracing::warn!("could not list the library, showing the cached one: {e}");
                let stale = self.stale_games().ok_or(e)?;
                // Held like a fresh list, so a transfer's refreshes do not retry a failing server.
                *write(&self.catalog) = Some((Instant::now(), stale.clone()));
                Ok(stale)
            }
        }
    }

    fn fresh_games(&self) -> Option<Arc<Vec<Game>>> {
        const TTL: Duration = Duration::from_secs(30);
        read(&self.catalog)
            .as_ref()
            .filter(|(fetched, _)| fetched.elapsed() < TTL)
            .map(|(_, games)| games.clone())
    }

    fn stale_games(&self) -> Option<Arc<Vec<Game>>> {
        read(&self.catalog)
            .as_ref()
            .map(|(_, games)| games.clone())
            .or_else(|| self.cached_games())
    }

    pub async fn libraries(&self) -> gameyfin_api::ApiResult<Vec<Library>> {
        let _fetching = self.catalog_fetch.lock().await;
        let Some(client) = self.client() else {
            return Ok(read(&self.offline_catalog).libraries.clone());
        };
        match client.libraries().await {
            Ok(libraries) => {
                self.set_reachable(true);
                self.remember(|cached| cached.libraries = libraries.clone())
                    .await;
                Ok(libraries)
            }
            Err(e) => {
                if e.is_unreachable() {
                    self.set_reachable(false);
                } else {
                    tracing::warn!("could not list the libraries, showing the cached ones: {e}");
                }
                Ok(read(&self.offline_catalog).libraries.clone())
            }
        }
    }

    pub async fn game(&self, game_id: i64) -> CommandResult<Game> {
        self.games()
            .await?
            .iter()
            .find(|g| g.id == game_id)
            .cloned()
            .ok_or_else(|| CommandError::msg("That game is no longer in the library."))
    }

    /// The server's entry, else what this PC recorded, with `true` once the server dropped it.
    pub async fn game_or_local(&self, game_id: i64) -> CommandResult<(Game, bool)> {
        let missing = match self.games().await {
            Ok(games) => match games.iter().find(|g| g.id == game_id) {
                Some(game) => return Ok((game.clone(), false)),
                None => None,
            },
            Err(e) => Some(e),
        };
        match (self.library().record(game_id).local_game(game_id), missing) {
            (Some(game), missing) => Ok((game, missing.is_none())),
            (None, Some(e)) => Err(e.into()),
            (None, None) => Err(CommandError::msg("That game is no longer in the library.")),
        }
    }

    /// A game's title for messages, never failing.
    pub async fn title(&self, game_id: i64) -> String {
        if let Ok(game) = self.game(game_id).await {
            return game.title;
        }
        let record = self.library().record(game_id);
        let recorded = record.title.clone();
        recorded
            .or_else(|| record.local_game(game_id).map(|game| game.title))
            .unwrap_or_else(|| format!("Game {game_id}"))
    }

    fn cached_games(&self) -> Option<Arc<Vec<Game>>> {
        let games = read(&self.offline_catalog).games.clone();
        (!games.is_empty()).then_some(games)
    }

    /// Compiled exactly where its only users are, the tests in `saves.rs`.
    #[cfg(all(test, not(windows)))]
    pub fn list_for_test(&self, games: Vec<Game>) {
        let games = Arc::new(games);
        *write(&self.catalog) = Some((Instant::now(), games.clone()));
        write(&self.offline_catalog).games = games;
    }

    #[cfg(test)]
    pub fn has_cached_catalog(&self) -> bool {
        !read(&self.offline_catalog).games.is_empty()
    }

    /// Updates the offline mirror, writing it out only when something changed.
    async fn remember(&self, change: impl FnOnce(&mut CachedCatalog)) {
        let mut sync_point_written = self.catalog_writer.lock().await;
        let new_sync_point;
        let snapshot = {
            let mut cached = write(&self.offline_catalog);
            let mut before = cached.clone();
            change(&mut cached);
            new_sync_point = before.games_synced_at != cached.games_synced_at;
            // A later one alone is not worth the write: the one on disk starts a complete delta.
            if *sync_point_written {
                before.games_synced_at.clone_from(&cached.games_synced_at);
            }
            (before != *cached).then(|| cached.clone())
        };
        let (Some(snapshot), Some(dir)) = (snapshot, self.config_dir.get()) else {
            return;
        };
        match crate::persist::write_json(&dir.join(CATALOG_FILE), &snapshot, false).await {
            Ok(()) => *sync_point_written |= new_sync_point,
            Err(e) => tracing::warn!("could not cache the catalogue: {e}"),
        }
    }

    /// Drops the catalogue in memory and on disk, so one account's titles never outlive it.
    pub async fn forget_catalog(&self) {
        let _fetching = self.catalog_fetch.lock().await;
        let mut sync_point_written = self.catalog_writer.lock().await;
        *sync_point_written = false;
        *write(&self.catalog) = None;
        // Current, or the next start would fetch the whole library again.
        *write(&self.offline_catalog) = CachedCatalog {
            format: CATALOG_FORMAT,
            ..CachedCatalog::default()
        };
        let Some(dir) = self.config_dir.get() else {
            return;
        };
        match tokio::fs::remove_file(dir.join(CATALOG_FILE)).await {
            Ok(()) => tracing::info!("cleared the cached catalogue"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("could not clear the cached catalogue: {e}"),
        }
    }

    /// Only the freshness cache: the offline mirror must survive a failed refetch.
    pub fn invalidate_catalog(&self) {
        *write(&self.catalog) = None;
    }

    pub fn set_reachable(&self, reachable: bool) {
        if self.unreachable.swap(!reachable, Ordering::Relaxed) == reachable {
            tracing::info!(reachable, "the server's reachability changed");
        }
    }

    pub fn is_unreachable(&self) -> bool {
        self.unreachable.load(Ordering::Relaxed)
    }

    /// Asks the server about the session. An unreachable server keeps a stored session.
    pub async fn check_session(&self, has_session: bool) -> (bool, bool) {
        let Some(client) = self.client() else {
            // No client yet with a stored session means startup is still connecting.
            return (has_session, has_session);
        };
        // Long enough to cover a burst of callers, short enough that a change still shows promptly.
        const REUSE: Duration = Duration::from_secs(5);
        let generation = self.client_generation.load(Ordering::Relaxed);
        let mut last = self.session_check.lock().await;
        if let Some((at, seen, answer)) = *last {
            if seen == generation && at.elapsed() < REUSE {
                return answer.as_pair(has_session);
            }
        }
        let answer = match client.user_info().await {
            Ok(user) => {
                self.set_reachable(true);
                SessionAnswer::Answered(user.is_some())
            }
            Err(e) if e.is_auth() => {
                self.set_reachable(true);
                SessionAnswer::Answered(false)
            }
            Err(e) => {
                tracing::debug!("could not reach the server: {e}");
                self.set_reachable(false);
                SessionAnswer::Unreachable
            }
        };
        *last = Some((Instant::now(), generation, answer));
        answer.as_pair(has_session)
    }

    pub fn umu_entry_count(&self) -> usize {
        read(&self.umu).len()
    }

    /// Stale is fine: an early launch gets yesterday's fixes rather than none.
    pub fn load_umu_database(&self, config_dir: &Path) {
        if let Some(cached) = gameyfin_core::umu::load_cache(config_dir) {
            tracing::info!(
                entries = cached.database.len(),
                stale = cached.stale,
                "loaded the cached umu database"
            );
            *write(&self.umu) = cached.database;
        }
    }

    pub async fn refresh_umu_database(&self) -> gameyfin_core::CoreResult<usize> {
        let database =
            gameyfin_core::umu::fetch(&self.http(), gameyfin_core::umu::DEFAULT_API_URL).await?;
        let count = database.len();
        if let Some(dir) = self.config_dir.get().cloned() {
            let to_save = database.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = gameyfin_core::umu::save_cache(&dir, &to_save) {
                    tracing::warn!("could not cache the umu database: {e}");
                }
            });
        }
        *write(&self.umu) = database;
        Ok(count)
    }

    /// The umu fix for a game, if fixes are on. `proton` settles which store to name.
    pub async fn automatic_fix(&self, game_id: i64, proton: Option<&Path>) -> GameFix {
        if !self.settings().umu_fixes {
            return GameFix::default();
        }
        let Ok(game) = self.game(game_id).await else {
            return GameFix::default();
        };
        read(&self.umu).resolve(&game.title, game.steam_app_id(), |fix| {
            proton.is_some_and(|build| fix.shipped_in(build))
        })
    }

    /// The fix a game launches with: its own where one was chosen by hand.
    pub async fn game_fix(&self, game_id: i64, proton: Option<&Path>) -> GameFix {
        match self.library().record(game_id).game_fix {
            Some(chosen) => chosen,
            None => self.automatic_fix(game_id, proton).await,
        }
    }

    /// Database rows matching a title or an id, as `(title, fix)`.
    pub fn search_fixes(&self, query: &str, limit: usize) -> Vec<(String, GameFix)> {
        read(&self.umu)
            .search(query, limit)
            .into_iter()
            .map(|entry| (entry.title.clone(), entry.fix()))
            .collect()
    }

    pub fn set_gamepad(&self, handle: crate::gamepad::Handle) {
        let _ = self.gamepad.set(handle);
    }

    pub fn gamepad(&self) -> Option<crate::gamepad::Handle> {
        self.gamepad.get().cloned()
    }

    /// Whether a controller is attached and the app is set to read one.
    pub fn gamepad_connected(&self) -> bool {
        self.gamepad.get().is_some_and(|handle| handle.connected())
    }

    pub fn gamepad_connection(&self) -> crate::gamepad::ConnectionEvent {
        self.gamepad
            .get()
            .map(|handle| handle.connection())
            .unwrap_or_default()
    }

    pub fn apply_gamepad_settings(&self) {
        let settings = self.settings();
        if let Some(handle) = self.gamepad.get() {
            handle.set_enabled(settings.gamepad_enabled);
            handle.set_deadzone(settings.gamepad_deadzone);
        }
    }

    /// `None` until startup has restored, so nothing is cached relative to the working dir.
    pub fn image_cache(&self) -> Option<Arc<crate::image_cache::ImageCache>> {
        read(&self.image_cache).clone()
    }

    pub fn ludusavi_lock(&self) -> Arc<tokio::sync::Mutex<()>> {
        self.ludusavi_lock.clone()
    }

    pub fn save_scan_lock(&self) -> Arc<tokio::sync::Mutex<()>> {
        self.save_scan_lock.clone()
    }

    pub fn save_skips(&self) -> Arc<Mutex<HashSet<i64>>> {
        self.save_skips.clone()
    }

    pub fn runs_on_proton(&self, game_id: i64, build: &Path) {
        lock(&self.proton_builds).insert(game_id, build.to_path_buf());
    }

    /// Builds that running games and installers load their files from.
    pub fn proton_in_use(&self) -> Vec<PathBuf> {
        lock(&self.proton_builds)
            .iter()
            .filter(|(game_id, _)| self.library().is_busy(**game_id))
            .map(|(_, build)| build.clone())
            .collect()
    }

    /// Marks the saves of games still being played for the retry on the next start.
    pub async fn leave_uploads_for_later(&self, played: Vec<i64>) {
        let settings = self.settings();
        if !settings.save_sync_enabled || !settings.sync_saves_on_exit {
            return;
        }
        for game_id in played {
            // Started without the newer save, which an upload would bury.
            if lock(&self.unsynced_sessions).contains(&game_id) {
                continue;
            }
            self.library()
                .update_record(game_id, |r| r.saves.upload_pending = true)
                .await;
        }
    }

    pub fn unsynced_sessions(&self) -> Arc<Mutex<HashSet<i64>>> {
        self.unsynced_sessions.clone()
    }

    pub fn answered_offers(&self) -> Arc<Mutex<HashMap<i64, Instant>>> {
        self.answered_offers.clone()
    }

    pub async fn runtime_lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.runtime_lock.lock().await
    }

    pub fn library(&self) -> crate::library_state::SharedLibraryState {
        read(&self.library).clone()
    }

    pub async fn load_profile(&self, settings: &Settings) {
        let next = crate::library_state::SharedLibraryState::default();
        let dir = settings.profile_dir(&self.config_dir());
        next.load(dir.clone()).await;
        *write(&self.image_cache) = Some(Arc::new(crate::image_cache::ImageCache::new(
            dir.join("image-cache"),
        )));
        *write(&self.library) = next;
        lock(&self.unsynced_sessions).clear();
        lock(&self.save_skips).clear();
        lock(&self.answered_offers).clear();
        lock(&self.proton_builds).clear();
    }

    pub fn changing_account(&self) -> CommandResult<tokio::sync::RwLockWriteGuard<'_, ()>> {
        let busy = || {
            CommandError::msg("Wait for active games, transfers and save operations to finish before changing accounts.")
        };
        let guard = self.account.try_write().map_err(|_| busy())?;
        if self.library().any_busy() {
            return Err(busy());
        }
        Ok(guard)
    }

    pub fn download_limit(&self) -> gameyfin_core::download::RateLimit {
        self.download_limit.clone()
    }

    /// Empty until startup has restored; nothing is written anywhere before that.
    pub fn config_dir(&self) -> PathBuf {
        self.config_dir.get().cloned().unwrap_or_default()
    }

    pub fn settings(&self) -> Settings {
        read(&self.settings).clone()
    }

    /// Applies a change under the writer lock and persists it; memory changes only on success.
    pub async fn update_settings<R>(
        &self,
        change: impl FnOnce(&mut Settings) -> Result<R, String>,
    ) -> CommandResult<R> {
        let _writer = self.settings_writer.lock().await;
        // Writing before the read would replace the file with defaults and sign out.
        let dir = self
            .config_dir
            .get()
            .filter(|_| self.restored.get())
            .ok_or_else(|| CommandError::msg("Gameyfin is still starting. Try again."))?;
        let mut next = self.settings();
        let result = change(&mut next)?;
        crate::persist::write_json(&dir.join(SETTINGS_FILE), &next, true)
            .await
            .map_err(|e| CommandError::msg(format!("could not save settings: {e}")))?;
        *write(&self.settings) = next;
        Ok(result)
    }

    pub async fn set_settings(&self, change: impl FnOnce(&mut Settings)) -> CommandResult<()> {
        self.update_settings(|s| {
            change(s);
            Ok(())
        })
        .await
    }

    #[cfg(test)]
    pub fn is_restored(&self) -> bool {
        self.restored.get()
    }

    /// Waits for the settings to be read. Bounded, so the window never hangs forever.
    pub async fn wait_until_restored(&self) -> bool {
        const GIVE_UP_AFTER: Duration = Duration::from_secs(20);
        if self.restored.get() {
            return true;
        }
        tokio::time::timeout(GIVE_UP_AFTER, self.restored.wait())
            .await
            .is_ok()
    }

    /// Loads everything from disk and reconnects a stored session. True when it authenticated.
    pub async fn restore(&self, config_dir: PathBuf) -> bool {
        let _ = self.config_dir.set(config_dir.clone());

        let mut catalog: CachedCatalog =
            crate::persist::read_json_or_default(&config_dir.join(CATALOG_FILE)).await;
        if catalog.format < CATALOG_FORMAT {
            // Kept for the offline view; dropping the sync point makes the next refresh read all.
            catalog.games_synced_at = None;
            catalog.format = CATALOG_FORMAT;
        }
        *write(&self.offline_catalog) = catalog;

        let settings =
            match crate::persist::read_json::<Settings>(&config_dir.join(SETTINGS_FILE)).await {
                Ok(settings) => settings.unwrap_or_default(),
                Err(e) => {
                    // Kept aside so the next save cannot silently destroy what could be recovered.
                    tracing::error!("unreadable settings, starting fresh: {e}");
                    let path = config_dir.join(SETTINGS_FILE);
                    if let Err(e) = crate::persist::set_aside(&path).await {
                        tracing::error!("could not keep the unreadable settings: {e}");
                    }
                    Settings::default()
                }
            };
        self.load_profile(&settings).await;
        *write(&self.settings) = settings.clone();

        let (Some(url), true) = (settings.server_url.clone(), settings.has_session()) else {
            self.restored.set();
            return false;
        };
        let connected = match settings.device_token.clone() {
            Some(token) => self
                .connect_with_token(&url, token, settings.cookies.clone())
                .is_ok(),
            None => self
                .connect_with_cookies(&url, settings.cookies.clone())
                .await
                .is_ok(),
        };
        // Before the session check: callers wait for the file, not for the network.
        self.restored.set();
        let authenticated = connected && self.check_session(true).await.0;
        // Sessions from before the server issued device tokens are upgraded while they still work.
        if authenticated && settings.device_token.is_none() {
            self.adopt_device_token(&url).await;
        }
        authenticated
    }

    #[cfg(test)]
    pub fn set_config_dir(&self, dir: PathBuf) {
        let _ = self.config_dir.set(dir);
        self.restored.set();
    }
}

#[cfg(test)]
pub fn write_settings_for_test(state: &AppState, change: impl FnOnce(&mut Settings)) {
    change(&mut write(&state.settings));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gameyfin-state-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    const USER: &str = r#"{"id":1,"username":"alice"}"#;

    async fn stored_cookie_session(name: &str, url: &str) -> PathBuf {
        let dir = scratch(name);
        let stored = AppState::default();
        stored.set_config_dir(dir.clone());
        stored
            .set_settings(|s| {
                s.server_url = Some(url.to_string());
                s.cookies = HashMap::from([("JSESSIONID".to_string(), "abc".to_string())]);
            })
            .await
            .unwrap();
        dir
    }

    #[tokio::test]
    async fn a_working_cookie_session_is_swapped_for_a_device_token() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/connect/UserEndpoint/getUserInfo")
            .match_header("cookie", "JSESSIONID=abc")
            .with_body(USER)
            .create_async()
            .await;
        server
            .mock("POST", "/connect/DeviceTokenEndpoint/create")
            .match_header("cookie", "JSESSIONID=abc")
            .with_body(r#""gyf_new""#)
            .create_async()
            .await;
        let with_token = server
            .mock("POST", "/connect/UserEndpoint/getUserInfo")
            .match_header("authorization", "Bearer gyf_new")
            .with_body(USER)
            .expect(1)
            .create_async()
            .await;
        let dir = stored_cookie_session("device-token-adopt", &server.url()).await;

        let state = AppState::default();
        assert!(state.restore(dir.clone()).await);

        let settings = state.settings();
        assert_eq!(settings.device_token.as_deref(), Some("gyf_new"));
        assert_eq!(
            settings.cookies.get("JSESSIONID").map(String::as_str),
            Some("abc"),
            "a proxy in front of Gameyfin still checks its own cookies"
        );
        assert!(state.check_session(true).await.0);
        with_token.assert_async().await;

        let on_disk: Settings = crate::persist::read_json(&dir.join(SETTINGS_FILE))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(on_disk.device_token.as_deref(), Some("gyf_new"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_server_without_device_tokens_keeps_the_cookie_session() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/connect/UserEndpoint/getUserInfo")
            .with_body(USER)
            .create_async()
            .await;
        for endpoint in ["DeviceTokenEndpoint", "CredentialEndpoint"] {
            server
                .mock("POST", format!("/connect/{endpoint}/create").as_str())
                .with_status(403)
                .create_async()
                .await;
        }
        let dir = stored_cookie_session("device-token-unsupported", &server.url()).await;

        let state = AppState::default();
        assert!(state.restore(dir.clone()).await);

        let settings = state.settings();
        assert_eq!(settings.device_token, None);
        assert_eq!(
            settings.cookies.get("JSESSIONID").map(String::as_str),
            Some("abc")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn gameyfin_2_6_without_device_tokens_signs_in_with_an_api_key() {
        const KEY: &str = "gf_pat_k1.secret";
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/connect/UserEndpoint/getUserInfo")
            .match_header("cookie", "JSESSIONID=abc")
            .with_body(USER)
            .create_async()
            .await;
        server
            .mock("POST", "/connect/DeviceTokenEndpoint/create")
            .with_status(403)
            .create_async()
            .await;
        server
            .mock("POST", "/connect/CredentialEndpoint/create")
            .match_header("cookie", "JSESSIONID=abc")
            .match_body(mockito::Matcher::PartialJsonString(
                r#"{"service":false}"#.into(),
            ))
            .with_body(format!(
                r#"{{"credential":{{"id":"k1"}},"secret":"{KEY}"}}"#
            ))
            .create_async()
            .await;
        let me = server
            .mock("GET", "/v1/me")
            .match_header("x-api-key", KEY)
            .with_body(r#"{"id":"1","username":"alice","permissions":[]}"#)
            .expect(1)
            .create_async()
            .await;
        let dir = stored_cookie_session("api-key-adopt", &server.url()).await;

        let state = AppState::default();
        assert!(state.restore(dir.clone()).await);

        assert_eq!(state.settings().device_token.as_deref(), Some(KEY));
        assert!(state.client().unwrap().rest_only());
        assert!(state.check_session(true).await.0);
        me.assert_async().await;

        // Revoking a key takes the web session, which the stored cookies may still hold.
        let mut revoked = Vec::new();
        for method in ["revoke", "delete"] {
            revoked.push(
                server
                    .mock(
                        "POST",
                        format!("/connect/CredentialEndpoint/{method}").as_str(),
                    )
                    .match_header("cookie", "JSESSIONID=abc")
                    .match_body(mockito::Matcher::PartialJsonString(
                        r#"{"id":"k1","service":false}"#.into(),
                    ))
                    .create_async()
                    .await,
            );
        }
        state.revoke_device_token().await;
        for mock in revoked {
            mock.assert_async().await;
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_revoked_device_token_reads_as_signed_out() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/connect/UserEndpoint/getUserInfo")
            .match_header("authorization", "Bearer gyf_old")
            .with_status(401)
            .create_async()
            .await;
        let dir = scratch("device-token-revoked");
        let stored = AppState::default();
        stored.set_config_dir(dir.clone());
        stored
            .set_settings(|s| {
                s.server_url = Some(server.url());
                s.device_token = Some("gyf_old".into());
            })
            .await
            .unwrap();

        let state = AppState::default();
        assert!(!state.restore(dir.clone()).await);
        let (authenticated, offline) = state.check_session(true).await;
        assert!(!authenticated && !offline);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn a_game(id: i64, title: &str) -> Game {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "title": title,
            "libraryId": 1,
            "platforms": [],
            "genres": [],
            "developers": [],
            "publishers": [],
            "metadata": { "fileSize": 0 },
        }))
        .expect("the fixture matches the model")
    }

    fn shelf(id: i64, name: &str) -> Library {
        Library {
            id,
            name: name.into(),
            game_ids: vec![1],
        }
    }

    #[tokio::test]
    async fn with_no_client_the_catalogue_comes_from_the_cache() {
        let state = AppState::default();
        assert!(!state.has_cached_catalog());
        assert!(state.games().await.is_err());

        state
            .remember(|c| c.games = vec![a_game(1, "Celeste")].into())
            .await;

        assert!(state.has_cached_catalog());
        assert_eq!(state.games().await.unwrap()[0].title, "Celeste");
        assert_eq!(state.title(1).await, "Celeste");
        assert_eq!(state.title(2).await, "Game 2");
    }

    #[tokio::test]
    async fn switching_profiles_isolates_pending_uploads_and_local_only_installs() {
        let state = AppState::default();
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        state.set_config_dir(base.clone());
        let mut settings = Settings::default();
        settings.select_profile("one", "user");
        state.load_profile(&settings).await;
        let dir = gameyfin_core::InstallLayout::new(&base).install_dir(42, "Test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("game.exe"), b"data").unwrap();
        state
            .library()
            .update_record(42, |r| {
                r.install_dir = Some(dir);
                r.saves.upload_pending = true;
            })
            .await;
        state
            .image_cache()
            .unwrap()
            .put("images/42", b"picture", "image/jpeg")
            .await;
        assert!(settings.select_profile("two", "user"));
        state.load_profile(&settings).await;
        assert!(state.image_cache().unwrap().file_for("images/42").is_none());
        assert!(state.library().pending_uploads().is_empty());
        assert!(!state.library().record(42).is_installed());
        state
            .library()
            .update_record(42, |r| r.minutes_played = 17)
            .await;
        assert!(settings.select_profile("one", "user"));
        state.load_profile(&settings).await;
        assert!(state.image_cache().unwrap().file_for("images/42").is_some());
        assert_eq!(state.library().pending_uploads(), vec![42]);
        assert_eq!(state.library().record(42).minutes_played, 0);
        let local = state.library().local_games(&Default::default());
        assert_eq!(local[0].title, "Test");
        assert!(state.library().local_games(&[42].into()).is_empty());
        assert!(settings.select_profile("two", "user"));
        state.load_profile(&settings).await;
        assert_eq!(state.library().record(42).minutes_played, 17);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn a_game_the_server_dropped_is_still_known_here() {
        let state = AppState::default();
        let listed = |id, title: &str| Game {
            id,
            title: title.into(),
            ..Default::default()
        };
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = gameyfin_core::InstallLayout::new(&base).install_dir(2, "Gone");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("game.exe"), b"data").unwrap();
        *write(&state.catalog) = Some((Instant::now(), vec![listed(1, "Here")].into()));
        let record = |r: &mut crate::library_state::GameRecord| r.install_dir = Some(dir);
        state.library().update_record(2, record).await;

        let (here, unlisted) = state.game_or_local(1).await.unwrap();
        assert_eq!((here.title.as_str(), unlisted), ("Here", false));
        let (gone, unlisted) = state.game_or_local(2).await.unwrap();
        assert_eq!((gone.title.as_str(), unlisted), ("Gone", true));
        assert_eq!(state.title(2).await, "Gone");
        assert!(state.game_or_local(3).await.is_err());

        // Started offline with nothing cached: an install is still known, and not called removed.
        *write(&state.catalog) = None;
        assert!(state.games().await.is_err());
        let (offline, unlisted) = state.game_or_local(2).await.unwrap();
        assert_eq!((offline.title.as_str(), unlisted), ("Gone", false));
        assert!(state.game_or_local(3).await.is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn callers_arriving_together_share_one_catalogue_fetch() {
        let mut server = mockito::Server::new_async().await;
        // A server before 2.5.1 refuses the unknown method, as it does an unknown endpoint.
        server
            .mock("POST", "/connect/GameEndpoint/sync")
            .with_status(403)
            .expect(1)
            .create_async()
            .await;
        let list = server
            .mock("POST", "/connect/GameEndpoint/getAll")
            .with_body(
                serde_json::json!([{
                    "id": 1,
                    "title": "Celeste",
                    "libraryId": 1,
                    "platforms": [],
                    "genres": [],
                    "developers": [],
                    "publishers": [],
                    "metadata": { "fileSize": 0 },
                }])
                .to_string(),
            )
            .expect(1)
            .create_async()
            .await;
        let state = AppState::default();
        state
            .connect_with_token(&server.url(), "gyf_t".into(), HashMap::new())
            .unwrap();

        let (a, b, c) = tokio::join!(state.games(), state.games(), state.games());
        for games in [a, b, c] {
            assert_eq!(games.unwrap()[0].title, "Celeste");
        }
        list.assert_async().await;
    }

    #[tokio::test]
    async fn a_session_check_is_shared_until_the_client_changes() {
        let mut server = mockito::Server::new_async().await;
        let info = server
            .mock("POST", "/connect/UserEndpoint/getUserInfo")
            .with_body(USER)
            .expect(2)
            .create_async()
            .await;
        let state = AppState::default();
        state
            .connect_with_token(&server.url(), "gyf_a".into(), HashMap::new())
            .unwrap();

        let (a, b) = tokio::join!(state.check_session(true), state.check_session(true));
        assert_eq!((a, b), ((true, false), (true, false)));

        // Another sign-in must be asked about afresh.
        state
            .connect_with_token(&server.url(), "gyf_b".into(), HashMap::new())
            .unwrap();
        assert_eq!(state.check_session(true).await, (true, false));
        info.assert_async().await;
    }

    #[tokio::test]
    async fn a_server_that_answers_with_an_error_still_shows_the_cached_library() {
        let mut server = mockito::Server::new_async().await;
        let sync = server
            .mock("POST", "/connect/GameEndpoint/sync")
            .with_status(500)
            .expect(2)
            .create_async()
            .await;
        let state = AppState::default();
        state
            .connect_with_token(&server.url(), "gyf_t".into(), HashMap::new())
            .unwrap();
        assert!(state.games().await.is_err());

        state
            .remember(|c| c.games = vec![a_game(1, "Celeste")].into())
            .await;
        assert_eq!(state.games().await.unwrap()[0].title, "Celeste");
        // The server answered, so it is not offline, and the failure is not retried at once.
        assert!(!state.is_unreachable());
        assert_eq!(state.games().await.unwrap()[0].title, "Celeste");
        sync.assert_async().await;
    }

    #[tokio::test]
    async fn libraries_fall_back_to_the_cache_too() {
        let state = AppState::default();
        assert!(state.libraries().await.unwrap().is_empty());
        state
            .remember(|c| c.libraries = vec![shelf(3, "Shelf")])
            .await;
        assert_eq!(state.libraries().await.unwrap()[0].name, "Shelf");
    }

    #[tokio::test]
    async fn a_refresh_on_a_syncing_server_sends_where_the_last_sync_ended() {
        let mut server = mockito::Server::new_async().await;
        let first = server
            .mock("POST", "/connect/GameEndpoint/sync")
            .match_body(mockito::Matcher::Json(serde_json::json!({ "since": null })))
            .with_body(r#"{"serverTime":"T1","full":true,"games":[{"id":1}],"allIds":[]}"#)
            .create_async()
            .await;
        let delta = server
            .mock("POST", "/connect/GameEndpoint/sync")
            .match_body(mockito::Matcher::Json(serde_json::json!({ "since": "T1" })))
            .with_body(r#"{"serverTime":"T2","full":false,"games":[],"allIds":[1]}"#)
            .create_async()
            .await;
        server
            .mock("POST", "/connect/GameEndpoint/getByIds")
            .with_body(r#"[{"id":1,"title":"Celeste","summary":"Climb"}]"#)
            .create_async()
            .await;
        let state = AppState::default();
        state
            .connect_with_token(&server.url(), "gyf_t".into(), HashMap::new())
            .unwrap();

        assert_eq!(state.games().await.unwrap()[0].title, "Celeste");
        first.assert_async().await;
        state.invalidate_catalog();
        // Nothing changed, so the delta keeps the full game it already had.
        let games = state.games().await.unwrap();
        assert_eq!(games[0].summary.as_deref(), Some("Climb"));
        delta.assert_async().await;
        assert_eq!(
            read(&state.offline_catalog).games_synced_at.as_deref(),
            Some("T2")
        );
    }

    #[tokio::test]
    async fn the_catalogue_survives_a_restart() {
        let dir = scratch("catalog");
        let state = AppState::default();
        state.set_config_dir(dir.clone());
        state
            .remember(|c| c.games = vec![a_game(4, "Hades")].into())
            .await;
        state
            .remember(|c| c.libraries = vec![shelf(1, "Main")])
            .await;

        let reloaded = AppState::default();
        reloaded.restore(dir.clone()).await;
        assert_eq!(reloaded.games().await.unwrap()[0].title, "Hades");
        assert_eq!(reloaded.libraries().await.unwrap()[0].name, "Main");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn only_the_first_sync_point_of_a_run_is_written_on_its_own() {
        let dir = scratch("catalog-sync-point");
        let state = AppState::default();
        state.set_config_dir(dir.clone());
        let file = dir.join(CATALOG_FILE);
        let on_disk = || std::fs::read_to_string(&file).unwrap();

        state
            .remember(|c| c.games = vec![a_game(4, "Hades")].into())
            .await;
        state
            .remember(|c| c.games_synced_at = Some("T1".into()))
            .await;
        assert!(
            on_disk().contains("T1"),
            "spares the next start a long delta"
        );
        state
            .remember(|c| c.games_synced_at = Some("T2".into()))
            .await;
        assert!(on_disk().contains("T1"));
        assert_eq!(
            read(&state.offline_catalog).games_synced_at.as_deref(),
            Some("T2")
        );

        state.remember(|c| c.games = Default::default()).await;
        assert!(
            on_disk().contains("T2"),
            "written along with the next change"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_catalogue_cached_before_a_new_field_is_read_whole_once() {
        let dir = scratch("catalog-format");
        std::fs::create_dir_all(&dir).unwrap();
        let old = serde_json::json!({ "games": [a_game(4, "Hades")], "gamesSyncedAt": "2026-11-01T10:00:00Z" });
        std::fs::write(dir.join(CATALOG_FILE), old.to_string()).unwrap();

        let state = AppState::default();
        state.restore(dir.clone()).await;
        let cached = read(&state.offline_catalog).clone();
        assert_eq!(
            cached.games[0].title, "Hades",
            "still there for the offline view"
        );
        assert_eq!(cached.games_synced_at, None);
        assert_eq!(cached.format, CATALOG_FORMAT);

        let current = serde_json::json!({ "games": [a_game(4, "Hades")], "gamesSyncedAt": "2026-11-01T10:00:00Z", "format": CATALOG_FORMAT });
        std::fs::write(dir.join(CATALOG_FILE), current.to_string()).unwrap();
        let state = AppState::default();
        state.restore(dir.clone()).await;
        assert_eq!(
            read(&state.offline_catalog).games_synced_at.as_deref(),
            Some("2026-11-01T10:00:00Z")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn signing_out_takes_the_cached_catalogue_with_it() {
        let dir = scratch("forget");
        let state = AppState::default();
        state.set_config_dir(dir.clone());
        state
            .remember(|c| c.games = vec![a_game(2, "Tunic")].into())
            .await;
        assert!(dir.join(CATALOG_FILE).exists());

        state.forget_catalog().await;

        assert!(!state.has_cached_catalog());
        assert!(!dir.join(CATALOG_FILE).exists());
        assert!(state.games().await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn settings_changes_before_startup_are_refused_not_written_elsewhere() {
        let state = AppState::default();
        assert!(state
            .update_settings(|s| {
                s.auto_install = true;
                Ok(())
            })
            .await
            .is_err());
        assert!(!state.settings().auto_install);
    }

    #[tokio::test]
    async fn a_write_racing_startup_cannot_persist_defaults_over_the_stored_session() {
        let dir = scratch("settings-startup-race");
        let stored = AppState::default();
        stored.set_config_dir(dir.clone());
        stored
            .set_settings(|s| {
                s.server_url = Some("https://games.example".into());
                s.cookies = HashMap::from([("JSESSIONID".to_string(), "abc".to_string())]);
            })
            .await
            .unwrap();

        // The window is up and firing commands while startup is still reading the file.
        let state = AppState::default();
        assert!(!state.is_restored());
        assert!(state
            .update_settings(|s| {
                s.auto_install = true;
                Ok(())
            })
            .await
            .is_err());

        state.restore(dir.clone()).await;
        assert!(state.settings().has_session());
        assert!(state.is_restored());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn concurrent_settings_changes_are_all_kept() {
        let dir = scratch("settings-race");
        let state = Arc::new(AppState::default());
        state.set_config_dir(dir.clone());

        let a = {
            let state = state.clone();
            tokio::spawn(async move {
                state
                    .update_settings(|s| {
                        s.auto_install = true;
                        Ok(())
                    })
                    .await
            })
        };
        let b = {
            let state = state.clone();
            tokio::spawn(async move {
                state
                    .update_settings(|s| {
                        s.close_to_tray = true;
                        Ok(())
                    })
                    .await
            })
        };
        a.await.unwrap().unwrap();
        b.await.unwrap().unwrap();

        let reloaded = AppState::default();
        reloaded.restore(dir.clone()).await;
        assert!(reloaded.settings().auto_install && reloaded.settings().close_to_tray);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn corrupt_settings_are_set_aside_rather_than_overwritten() {
        let dir = scratch("settings-corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SETTINGS_FILE), b"{ not json").unwrap();

        let state = AppState::default();
        state.restore(dir.clone()).await;
        assert_eq!(state.settings(), Settings::default());
        assert!(dir.join("settings.json.broken").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reachability_starts_optimistic_and_tracks_the_last_answer() {
        let state = AppState::default();
        assert!(!state.is_unreachable());
        state.set_reachable(false);
        assert!(state.is_unreachable());
        state.set_reachable(true);
        assert!(!state.is_unreachable());
    }
}
