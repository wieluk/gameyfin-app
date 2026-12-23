//! Persisted client settings. Session cookies, device tokens and passwords live here too, in an
//! owner-only file; moving them to the OS keyring is the intended next step.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gameyfin_core::InstallerKind;
use serde::{Deserialize, Serialize};

/// A partial update: a field that was not sent keeps its value. For text fields an empty
/// string clears the value.
#[derive(Debug, Default, Clone, Deserialize, ts_rs::TS)]
// Refused rather than ignored, so a misspelled field fails loudly instead of changing nothing.
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[ts(export, optional_fields)]
pub struct SettingsPatch {
    pub notify_enabled: Option<bool>,
    pub notify_transfers: Option<bool>,
    pub notify_failures: Option<bool>,
    pub notify_updates: Option<bool>,
    pub notify_proton: Option<bool>,
    pub notify_sign_in: Option<bool>,
    pub notify_connection: Option<bool>,
    pub notify_saves: Option<bool>,
    pub notify_new_games: Option<bool>,
    pub notify_game_updates: Option<bool>,
    pub close_to_tray: Option<bool>,
    pub autostart_hidden: Option<bool>,
    pub autostart: Option<bool>,
    pub focus_after_game: Option<bool>,
    pub auto_install: Option<bool>,
    pub auto_extract: Option<bool>,
    pub mute_installers: Option<bool>,
    pub gamepad_enabled: Option<bool>,
    pub gamepad_deadzone: Option<f64>,
    pub couch_mode_auto: Option<bool>,
    pub umu_fixes: Option<bool>,
    pub umu_auto_update: Option<bool>,
    pub check_for_updates: Option<bool>,
    pub installer_memory_limit: Option<InstallerMemoryLimit>,
    pub download_limit_kib: Option<u32>,
    pub delete_archive_after_extract: Option<bool>,
    pub delete_download_after_install: Option<bool>,
    pub inno_setup_arguments: Option<String>,
    pub nsis_arguments: Option<String>,
    pub theme: Option<Theme>,
    pub log_level: Option<LogLevel>,
    pub library_root: Option<String>,
    pub extraction_password: Option<String>,
    pub ignored_executables: Option<Vec<String>>,
    pub save_manifest_auto_update: Option<bool>,
    pub device_name: Option<String>,
    pub save_sync_enabled: Option<bool>,
    pub sync_saves_on_launch: Option<bool>,
    pub sync_saves_on_exit: Option<bool>,
    pub save_backend: Option<SaveBackend>,
    pub save_folder: Option<String>,
    pub webdav_url: Option<String>,
    pub webdav_username: Option<String>,
    pub webdav_password: Option<String>,
    pub save_max_versions: Option<u32>,
}

impl SettingsPatch {
    /// Whether the controller's live handle needs refreshing.
    pub fn touches_gamepad(&self) -> bool {
        self.gamepad_enabled.is_some() || self.gamepad_deadzone.is_some()
    }

    pub fn apply(&self, s: &mut Settings) {
        macro_rules! set {
            ($($field:ident),+ $(,)?) => {$(
                if let Some(value) = self.$field.clone() { s.$field = value; }
            )+};
        }
        macro_rules! set_text {
            ($($field:ident),+ $(,)?) => {$(
                if let Some(value) = &self.$field { s.$field = non_blank(value); }
            )+};
        }
        set!(
            notify_enabled,
            notify_transfers,
            notify_failures,
            notify_updates,
            notify_proton,
            notify_sign_in,
            notify_connection,
            notify_saves,
            notify_new_games,
            notify_game_updates,
            close_to_tray,
            autostart_hidden,
            autostart,
            focus_after_game,
            auto_install,
            auto_extract,
            mute_installers,
            gamepad_enabled,
            gamepad_deadzone,
            couch_mode_auto,
            umu_fixes,
            umu_auto_update,
            check_for_updates,
            installer_memory_limit,
            download_limit_kib,
            delete_archive_after_extract,
            delete_download_after_install,
            theme,
            log_level,
            save_manifest_auto_update,
            save_sync_enabled,
            sync_saves_on_launch,
            sync_saves_on_exit,
            save_backend,
        );
        if let Some(root) = &self.library_root {
            let roots = non_blank(root)
                .into_iter()
                .chain(s.extra_library_roots.clone())
                .collect();
            s.set_library_roots(roots);
        }
        set_text!(device_name, save_folder, webdav_url, webdav_username,);
        // Passwords are not trimmed: spaces can be part of one.
        if let Some(password) = &self.extraction_password {
            s.extraction_password = Some(password.clone()).filter(|p| !p.is_empty());
        }
        if let Some(password) = &self.webdav_password {
            s.webdav_password = Some(password.clone()).filter(|p| !p.is_empty());
        }
        // Blank restores the default.
        let switches = |value: &String, kind: InstallerKind| {
            non_blank(value).unwrap_or_else(|| kind.default_unattended_args().to_string())
        };
        if let Some(value) = &self.inno_setup_arguments {
            s.inno_setup_arguments = switches(value, InstallerKind::InnoSetup);
        }
        if let Some(value) = &self.nsis_arguments {
            s.nsis_arguments = switches(value, InstallerKind::Nsis);
        }
        if let Some(versions) = self.save_max_versions {
            s.save_max_versions = versions.max(1);
        }
        if let Some(entries) = &self.ignored_executables {
            // A blank entry would match every executable.
            s.ignored_executables = entries.iter().filter_map(|e| non_blank(e)).collect();
        }
    }
}

impl Settings {
    pub fn unattended_args(&self, kind: InstallerKind) -> Vec<String> {
        let typed = match kind {
            InstallerKind::InnoSetup => &self.inno_setup_arguments,
            InstallerKind::Nsis => &self.nsis_arguments,
            InstallerKind::InstallShield | InstallerKind::Unknown => return Vec::new(),
        };
        gameyfin_core::arguments::split(typed)
    }
}

fn non_blank(value: &str) -> Option<String> {
    Some(value.trim().to_string()).filter(|v| !v.is_empty())
}

/// Each login owns its paths and save destination. Credentials stay in private settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Profile {
    server: String,
    /// Other addresses of the same server.
    #[serde(default)]
    aliases: Vec<String>,
    username: String,
    roots: Vec<String>,
    #[serde(default)]
    reserved: Vec<String>,
    backend: SaveBackend,
    folder: Option<String>,
    webdav: Option<String>,
    user: Option<String>,
    password: Option<String>,
    provider: Option<String>,
    sync: bool,
    #[serde(default)]
    queue: Vec<crate::ipc::queue::Job>,
    #[serde(default)]
    paused: bool,
}

impl Profile {
    fn owned_by(&self, server: &str, username: &str) -> bool {
        self.username == username
            && (self.server == server || self.aliases.iter().any(|alias| alias == server))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    #[ts(skip)]
    pub profiles: Vec<Profile>,
    #[ts(skip)]
    pub active_profile: usize,
    #[ts(skip)]
    pub queue: Vec<crate::ipc::queue::Job>,
    pub queue_paused: bool,
    pub parallel_downloads: usize,
    /// Without a trailing slash.
    pub server_url: Option<String>,
    /// The default games folder, first of [`Self::library_roots`].
    pub library_root: Option<String>,
    pub extra_library_roots: Vec<String>,
    #[ts(skip)]
    pub cookies: HashMap<String, String>,
    /// A login that outlives the web session, from servers that issue one. Wins over the cookies.
    /// A fork device token (`gyf_`) or a Gameyfin 2.6 API key (`gf_pat_`), told apart by prefix.
    #[ts(skip)]
    pub device_token: Option<String>,
    pub username: Option<String>,
    pub log_level: LogLevel,
    /// Zero is unlimited. Client-side, since Gameyfin has no server throttle.
    pub download_limit_kib: u32,
    /// Repack installers size buffers from all the RAM they find, so they are capped.
    pub installer_memory_limit: InstallerMemoryLimit,
    /// `None` is the server's highest-priority provider.
    pub download_provider: Option<String>,
    /// Over every kind below: off keeps the list behind the bell but shows no popups.
    pub notify_enabled: bool,
    pub notify_transfers: bool,
    /// Separate so failures stay audible with the routine chatter off.
    pub notify_failures: bool,
    pub notify_updates: bool,
    /// New builds of a Proton family that is installed.
    pub notify_proton: bool,
    pub notify_sign_in: bool,
    /// Losing the server and getting it back.
    pub notify_connection: bool,
    /// Save sync failures, and the questions it waits on.
    pub notify_saves: bool,
    pub notify_new_games: bool,
    /// An installed game whose files changed on the server.
    pub notify_game_updates: bool,
    pub close_to_tray: bool,
    /// Hides the window on a login start only. Starting Gameyfin by hand always shows it.
    pub autostart_hidden: bool,
    /// Raises the window when a game quits.
    pub focus_after_game: bool,
    pub auto_install: bool,
    /// Unpacks archives, while downloading where the format allows. Auto install implies it.
    pub auto_extract: bool,
    /// Runs Windows installers without sound on Linux, where repacks often play music.
    pub mute_installers: bool,
    pub delete_archive_after_extract: bool,
    pub delete_download_after_install: bool,
    pub inno_setup_arguments: String,
    pub nsis_arguments: String,
    pub umu_fixes: bool,
    pub umu_auto_update: bool,
    pub gamepad_enabled: bool,
    /// 0.0 to 1.0; a worn stick rests off-centre.
    pub gamepad_deadzone: f64,
    pub couch_mode_auto: bool,
    pub check_for_updates: bool,
    #[ts(skip)]
    pub extraction_password: Option<String>,
    /// Case-insensitive substrings of file names never offered as the game.
    pub ignored_executables: Vec<String>,
    pub theme: Theme,
    pub autostart: bool,
    /// Lets the server name the device a save came from.
    pub installation_id: Option<String>,
    pub save_manifest_auto_update: bool,
    /// Falls back to the host name.
    pub device_name: Option<String>,
    pub save_sync_enabled: bool,
    pub sync_saves_on_launch: bool,
    pub sync_saves_on_exit: bool,
    pub save_backend: SaveBackend,
    pub save_folder: Option<String>,
    pub webdav_url: Option<String>,
    pub webdav_username: Option<String>,
    #[ts(skip)]
    pub webdav_password: Option<String>,
    /// Folder and WebDAV retention; a Gameyfin server keeps its own.
    pub save_max_versions: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            profiles: Vec::new(),
            active_profile: 0,
            queue: Vec::new(),
            queue_paused: false,
            parallel_downloads: 1,
            server_url: None,
            library_root: None,
            extra_library_roots: Vec::new(),
            cookies: HashMap::new(),
            device_token: None,
            username: None,
            log_level: LogLevel::default(),
            download_limit_kib: 0,
            installer_memory_limit: InstallerMemoryLimit::default(),
            download_provider: None,
            notify_enabled: true,
            notify_transfers: true,
            notify_failures: true,
            notify_updates: true,
            notify_proton: true,
            notify_sign_in: true,
            notify_connection: true,
            notify_saves: true,
            notify_new_games: true,
            notify_game_updates: true,
            close_to_tray: false,
            autostart_hidden: true,
            focus_after_game: true,
            auto_install: false,
            auto_extract: true,
            mute_installers: false,
            delete_archive_after_extract: true,
            delete_download_after_install: false,
            inno_setup_arguments: InstallerKind::InnoSetup.default_unattended_args().into(),
            nsis_arguments: InstallerKind::Nsis.default_unattended_args().into(),
            umu_fixes: true,
            umu_auto_update: true,
            gamepad_enabled: true,
            gamepad_deadzone: 0.25,
            couch_mode_auto: true,
            check_for_updates: true,
            extraction_password: None,
            ignored_executables: [
                "unitycrashhandler",
                "unrealcefsubprocess",
                "crashreport",
                "crashpad",
                "vcredist",
                "vc_redist",
                "dxsetup",
                "directx",
                "dotnetfx",
                "oalinst",
                "uninstall",
                "unins000",
                "notification_helper",
                "quickswitch",
                "cefprocess",
            ]
            .map(String::from)
            .to_vec(),
            theme: Theme::default(),
            autostart: false,
            installation_id: None,
            save_manifest_auto_update: true,
            device_name: None,
            save_sync_enabled: true,
            sync_saves_on_launch: true,
            sync_saves_on_exit: true,
            save_backend: SaveBackend::default(),
            save_folder: None,
            webdav_url: None,
            webdav_username: None,
            webdav_password: None,
            save_max_versions: 10,
        }
    }
}

/// What the webview may see: no cookies, and passwords reduced to whether one is set.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PublicSettings {
    #[serde(flatten)]
    pub settings: Settings,
    pub has_extraction_password: bool,
    pub has_webdav_password: bool,
}

impl From<Settings> for PublicSettings {
    fn from(mut settings: Settings) -> Self {
        settings.profiles.clear();
        settings.queue.clear();
        settings.cookies.clear();
        settings.device_token = None;
        let has_extraction_password = settings.extraction_password.take().is_some();
        let has_webdav_password = settings.webdav_password.take().is_some();
        Self {
            settings,
            has_extraction_password,
            has_webdav_password,
        }
    }
}

/// How a request proves who sent it. Both can apply at once: the token is Gameyfin's, the
/// cookies may be what a reverse proxy in front of it wants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub token: Option<String>,
    pub cookies: Option<String>,
}

impl Credentials {
    pub fn apply(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let request = match &self.token {
            Some(key) if gameyfin_api::is_api_key(key) => {
                request.header(gameyfin_api::API_KEY_HEADER, key)
            }
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        match &self.cookies {
            Some(header) => request.header(reqwest::header::COOKIE, header),
            None => request,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum Theme {
    System,
    Light,
    #[default]
    Dark,
}

/// A small fixed set, so a user can turn detail up for a bug report without tracing syntax.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// Third-party crates stay at `warn`: their debug output buries ours.
    pub fn filter(self) -> String {
        let app = match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        };
        format!(
            "warn,gameyfin_app={app},gameyfin_api={app},gameyfin_core={app},gameyfin_saves={app}"
        )
    }
}

/// Stored as `"auto"`, `"off"` or a number of MiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ts_rs::TS)]
#[ts(export, type = "\"auto\" | \"off\" | number")]
pub enum InstallerMemoryLimit {
    /// Half the machine's RAM, never below [`InstallerMemoryLimit::FLOOR_MIB`].
    #[default]
    Auto,
    Off,
    Mib(u32),
}

impl InstallerMemoryLimit {
    /// The cap counts address space, and a 32-bit Wine process reserves nearly 4 GB at start.
    pub const FLOOR_MIB: u64 = 4096;

    pub fn resolve(self, total_ram_bytes: Option<u64>) -> Option<u64> {
        match self {
            Self::Off | Self::Mib(0) => None,
            Self::Mib(mib) => Some(u64::from(mib)),
            // No RAM figure means no guess: guessing low breaks installs.
            Self::Auto => {
                total_ram_bytes.map(|bytes| (bytes / 2 / (1024 * 1024)).max(Self::FLOOR_MIB))
            }
        }
    }
}

impl Serialize for InstallerMemoryLimit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Off => serializer.serialize_str("off"),
            Self::Mib(mib) => serializer.serialize_u32(*mib),
        }
    }
}

impl<'de> Deserialize<'de> for InstallerMemoryLimit {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Mib(u32),
            Word(String),
        }
        match Wire::deserialize(deserializer)? {
            Wire::Mib(mib) => Ok(Self::Mib(mib)),
            Wire::Word(word) => match word.as_str() {
                "auto" => Ok(Self::Auto),
                "off" => Ok(Self::Off),
                _ => Err(serde::de::Error::custom(format!(
                    "{word} is not an installer memory limit"
                ))),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum SaveBackend {
    #[default]
    Server,
    /// Any directory: an rclone or Syncthing folder, a mount.
    Folder,
    WebDav,
}

impl Settings {
    pub fn is_configured(&self) -> bool {
        self.server_url.as_ref().is_some_and(|u| !u.is_empty())
    }

    pub fn has_session(&self) -> bool {
        self.is_configured() && (self.device_token.is_some() || !self.cookies.is_empty())
    }

    pub fn profile_dir(&self, base: &std::path::Path) -> std::path::PathBuf {
        if self.active_profile == 0 {
            base.to_owned()
        } else {
            base.join(format!("profile-{}", self.active_profile))
        }
    }

    pub fn remember_owner(&mut self) {
        if self.profiles.is_empty() {
            if let (Some(server), Some(username)) = (&self.server_url, &self.username) {
                self.profiles.push(Profile {
                    server: server.clone(),
                    username: username.clone(),
                    ..Default::default()
                });
            }
        }
    }

    pub fn select_profile(&mut self, server: &str, username: &str) -> bool {
        self.remember_owner();
        if self.profiles.is_empty() {
            self.profiles.push(Profile {
                server: server.to_owned(),
                username: username.to_owned(),
                ..Default::default()
            });
            return false;
        }
        let owned = |p: &Profile| p.owned_by(server, username);
        if owned(&self.profiles[self.active_profile]) {
            return false;
        }
        let index = self.profiles.iter().position(owned).unwrap_or_else(|| {
            self.profiles.push(Profile {
                server: server.to_owned(),
                username: username.to_owned(),
                sync: true,
                ..Default::default()
            });
            self.profiles.len() - 1
        });
        self.switch_to(index);
        true
    }

    fn switch_to(&mut self, index: usize) {
        let roots = self.library_roots();
        let old = &mut self.profiles[self.active_profile];
        old.roots = roots;
        old.backend = self.save_backend;
        old.folder = self.save_folder.take();
        old.webdav = self.webdav_url.take();
        old.user = self.webdav_username.take();
        old.password = self.webdav_password.take();
        old.provider = self.download_provider.take();
        old.sync = self.save_sync_enabled;
        old.queue = std::mem::take(&mut self.queue);
        old.paused = self.queue_paused;
        self.active_profile = index;
        let next = self.profiles[index].clone();
        self.library_root = None;
        self.extra_library_roots.clear();
        self.set_library_roots(next.roots);
        self.save_backend = next.backend;
        self.save_folder = next.folder;
        self.webdav_url = next.webdav;
        self.webdav_username = next.user;
        self.webdav_password = next.password;
        self.download_provider = next.provider;
        self.save_sync_enabled = next.sync;
        self.queue = next.queue;
        self.queue_paused = next.paused;
    }

    /// Addresses this username signed in at before, offered while the new one has no library.
    pub fn previous_servers(&self) -> Vec<String> {
        if !self.library_roots().is_empty() {
            return Vec::new();
        }
        self.profiles
            .iter()
            .enumerate()
            .filter(|(i, p)| *i != self.active_profile && !p.server.is_empty())
            .filter(|(_, p)| Some(&p.username) == self.username.as_ref())
            // A setup left before choosing a folder has no library to keep.
            .filter(|(_, p)| !p.roots.is_empty())
            .map(|(_, p)| p.server.clone())
            .collect()
    }

    /// The server moved, or has a second address: both then open the library of `server`.
    pub fn keep_library(&mut self, server: &str) -> Result<(), String> {
        let unknown = "That library is no longer available.";
        if !self.previous_servers().iter().any(|s| s == server) {
            return Err(unknown.into());
        }
        let (Some(address), Some(username)) = (self.server_url.clone(), self.username.clone())
        else {
            return Err(unknown.into());
        };
        let index = self
            .profiles
            .iter()
            .position(|p| p.server == server && p.username == username)
            .ok_or(unknown)?;
        let emptied = self.active_profile;
        self.switch_to(index);
        // Blanked, not removed: the position names a profile's folder and its shortcuts.
        self.profiles[emptied] = Profile::default();
        self.profiles[index].aliases.push(address);
        Ok(())
    }

    pub fn check_root_owner(&self, root: &str) -> Result<(), String> {
        let resolve = |s: &str| {
            std::path::Path::new(s)
                .canonicalize()
                .unwrap_or_else(|_| s.into())
        };
        let target = resolve(root);
        if self.profiles.iter().enumerate().any(|(i, p)| {
            i != self.active_profile
                && p.roots
                    .iter()
                    .chain(&p.reserved)
                    .any(|s| resolve(s) == target)
        }) {
            return Err(
                "That folder belongs to a different Gameyfin account. Choose a separate folder."
                    .into(),
            );
        }
        Ok(())
    }

    pub fn clear_session(&mut self) {
        self.remember_owner();
        self.cookies.clear();
        self.device_token = None;
        self.username = None;
    }

    /// Every preference back to its default. The server, session, games folders and save
    /// location stay: losing those strands installed games and stored saves.
    pub fn reset_preferences(&mut self) {
        let kept = std::mem::take(self);
        *self = Settings {
            queue: kept.queue,
            queue_paused: kept.queue_paused,
            profiles: kept.profiles,
            active_profile: kept.active_profile,
            server_url: kept.server_url,
            library_root: kept.library_root,
            extra_library_roots: kept.extra_library_roots,
            cookies: kept.cookies,
            device_token: kept.device_token,
            username: kept.username,
            installation_id: kept.installation_id,
            save_backend: kept.save_backend,
            save_folder: kept.save_folder,
            webdav_url: kept.webdav_url,
            webdav_username: kept.webdav_username,
            webdav_password: kept.webdav_password,
            ..Settings::default()
        };
    }

    /// For requests sent outside the API client, such as downloads and images.
    pub fn credentials(&self) -> Credentials {
        Credentials {
            token: self.device_token.clone(),
            // Kept even with a token: a reverse proxy in front of Gameyfin has its own session.
            cookies: Some(gameyfin_api::cookie_header(&self.cookies)).filter(|c| !c.is_empty()),
        }
    }

    /// Which store saves go to. Version ids from one store mean nothing to another.
    pub fn save_store_identity(&self) -> (SaveBackend, Option<String>) {
        let location = match self.save_backend {
            SaveBackend::Server => &self.server_url,
            SaveBackend::Folder => &self.save_folder,
            SaveBackend::WebDav => &self.webdav_url,
        };
        let location = location
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string);
        (self.save_backend, location)
    }

    pub fn default_library_root(home: &Path) -> PathBuf {
        home.join("Games")
    }

    /// Every games folder, the default first, without blanks or duplicates.
    pub fn library_roots(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.library_root
            .iter()
            .chain(&self.extra_library_roots)
            .filter(|root| !root.trim().is_empty() && seen.insert(root.as_str()))
            .cloned()
            .collect()
    }

    pub fn set_library_roots(&mut self, roots: Vec<String>) {
        let prior = self.library_roots();
        if let Some(p) = self.profiles.get_mut(self.active_profile) {
            for root in prior {
                if !p.reserved.contains(&root) {
                    p.reserved.push(root);
                }
            }
        }
        let mut roots = roots.into_iter();
        self.library_root = roots.next();
        self.extra_library_roots = roots.collect();
    }

    pub fn is_library_root(&self, candidate: &str) -> bool {
        self.library_roots().iter().any(|root| root == candidate)
    }

    /// A requested folder, which must be configured, or the default one.
    pub fn require_root(&self, requested: Option<String>) -> Result<String, String> {
        match requested {
            Some(root) if self.is_library_root(&root) => Ok(root),
            Some(root) => Err(format!("{root} is not one of your games folders.")),
            None => self
                .library_root
                .clone()
                .ok_or_else(|| "No games folder configured yet. Set one in Settings.".into()),
        }
    }

    pub fn is_ignored_executable(&self, path: &str) -> bool {
        let name = path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(path)
            .to_lowercase();
        self.ignored_executables
            .iter()
            .map(|pattern| pattern.trim().to_lowercase())
            .any(|pattern| !pattern.is_empty() && name.contains(&pattern))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_id_on_different_logins_has_separate_paths_and_stores() {
        let mut s = Settings {
            server_url: Some("a".into()),
            username: Some("sam".into()),
            library_root: Some("/one".into()),
            webdav_password: Some("old".into()),
            ..Settings::default()
        };
        s.queue.push(crate::ipc::queue::Job {
            id: 5,
            title: "Test".into(),
            root: Some("/one".into()),
        });
        s.queue_paused = true;
        s.clear_session();
        assert!(s.select_profile("b", "sam"));
        assert!(s.queue.is_empty() && !s.queue_paused);
        let public = serde_json::to_string(&PublicSettings::from(s.clone())).unwrap();
        assert!(!public.contains("\"old\""));
        let mut s: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(s.webdav_password, None);
        assert!(s.library_roots().is_empty());
        assert!(s.check_root_owner("/one").is_err());
        let b = s.active_profile;
        assert!(s.select_profile("b", "alex"));
        assert_ne!(b, s.active_profile);
        assert!(s.select_profile("a", "sam"));
        assert_eq!(s.active_profile, 0);
        assert_eq!(s.library_root.as_deref(), Some("/one"));
        assert_eq!(s.webdav_password.as_deref(), Some("old"));
        assert!(s.queue_paused);
        assert_eq!(s.queue[0].root.as_deref(), Some("/one"));
    }

    #[test]
    fn a_server_that_moved_keeps_its_library_at_both_addresses() {
        let mut s = Settings {
            server_url: Some("http://lan".into()),
            username: Some("sam".into()),
            library_root: Some("/games".into()),
            webdav_password: Some("secret".into()),
            ..Settings::default()
        };
        assert!(s.previous_servers().is_empty());
        let sign_in = |s: &mut Settings, server: &str, username: &str| {
            s.clear_session();
            s.server_url = Some(server.into());
            let changed = s.select_profile(server, username);
            s.username = Some(username.into());
            changed
        };
        assert!(sign_in(&mut s, "https://domain", "alex"));
        assert!(s.previous_servers().is_empty());
        assert!(sign_in(&mut s, "https://domain", "sam"));
        assert_eq!(s.previous_servers(), ["http://lan"]);
        // Left again before a games folder was chosen, so there is nothing at that address.
        assert!(sign_in(&mut s, "https://other", "sam"));
        assert_eq!(s.previous_servers(), ["http://lan"]);
        assert!(s.keep_library("https://domain").is_err());
        assert!(sign_in(&mut s, "https://domain", "sam"));
        assert!(s.keep_library("http://other").is_err());

        s.keep_library("http://lan").unwrap();
        assert_eq!(s.active_profile, 0);
        assert_eq!(s.library_root.as_deref(), Some("/games"));
        assert_eq!(s.webdav_password.as_deref(), Some("secret"));
        assert!(s.check_root_owner("/games").is_ok());
        assert!(!sign_in(&mut s, "http://lan", "sam"));
        assert!(!sign_in(&mut s, "https://domain", "sam"));
        assert!(sign_in(&mut s, "https://domain", "alex"));
        assert!(sign_in(&mut s, "https://domain", "sam"));
        assert_eq!(s.library_root.as_deref(), Some("/games"));
    }

    use super::*;

    #[test]
    fn a_session_needs_a_non_blank_server_and_cookies() {
        let mut s = Settings::default();
        assert!(!s.is_configured());
        s.server_url = Some(String::new());
        assert!(!s.is_configured());
        s.server_url = Some("https://games.example".into());
        assert!(s.is_configured() && !s.has_session());
        s.cookies.insert("JSESSIONID".into(), "abc".into());
        assert!(s.has_session());
    }

    #[test]
    fn a_device_token_is_a_session_and_wins_over_cookies() {
        let mut s = Settings {
            server_url: Some("https://games.example".into()),
            device_token: Some("gyf_abc".into()),
            ..Default::default()
        };
        assert!(s.has_session());
        s.cookies.insert("JSESSIONID".into(), "abc".into());
        // Both: a reverse proxy in front of Gameyfin is authenticated by the cookies alone.
        let credentials = s.credentials();
        assert_eq!(credentials.token.as_deref(), Some("gyf_abc"));
        assert_eq!(credentials.cookies.as_deref(), Some("JSESSIONID=abc"));

        s.clear_session();
        assert!(!s.has_session());
        assert_eq!(s.credentials(), Credentials::default());
    }

    #[test]
    fn each_kind_of_token_goes_in_its_own_header() {
        let headers = |token: &str| {
            let credentials = Credentials {
                token: Some(token.into()),
                cookies: None,
            };
            let http = gameyfin_api::http_client().build().unwrap();
            let request = credentials.apply(http.get("http://host/"));
            request.build().unwrap().headers().clone()
        };
        let device = headers("gyf_abc");
        assert_eq!(device["authorization"], "Bearer gyf_abc");
        assert!(!device.contains_key("x-api-key"));
        let key = headers("gf_pat_id.secret");
        assert_eq!(key["x-api-key"], "gf_pat_id.secret");
        assert!(!key.contains_key("authorization"));
    }

    #[test]
    fn the_webview_never_sees_the_device_token() {
        let settings = Settings {
            device_token: Some("gyf_abc".into()),
            ..Default::default()
        };
        let public = PublicSettings::from(settings);
        assert_eq!(public.settings.device_token, None);
        assert!(!serde_json::to_string(&public).unwrap().contains("gyf_abc"));
    }

    #[test]
    fn the_save_store_changes_with_the_backend_or_its_location_only() {
        let mut s = Settings {
            server_url: Some("https://games.example".into()),
            ..Default::default()
        };
        let server = s.save_store_identity();

        s.save_folder = Some("/saves".into());
        s.webdav_url = Some("https://dav.example".into());
        assert_eq!(
            server,
            s.save_store_identity(),
            "an inactive location is not the store"
        );

        s.save_backend = SaveBackend::Folder;
        let folder = s.save_store_identity();
        assert_ne!(server, folder);

        s.save_folder = Some(" /saves ".into());
        assert_eq!(folder, s.save_store_identity());
        s.save_folder = Some("/elsewhere".into());
        assert_ne!(folder, s.save_store_identity());
    }

    #[test]
    fn a_reset_restores_preferences_and_keeps_setup() {
        let mut settings = Settings {
            server_url: Some("https://games.example".into()),
            library_root: Some("/games".into()),
            username: Some("alice".into()),
            save_backend: SaveBackend::WebDav,
            webdav_password: Some("pw".into()),
            theme: Theme::Light,
            auto_install: true,
            download_limit_kib: 512,
            device_name: Some("Desk".into()),
            ..Default::default()
        };
        settings.cookies.insert("JSESSIONID".into(), "abc".into());
        settings.reset_preferences();

        assert!(settings.has_session());
        assert_eq!(settings.library_root.as_deref(), Some("/games"));
        assert_eq!(settings.save_backend, SaveBackend::WebDav);
        assert_eq!(settings.webdav_password.as_deref(), Some("pw"));
        assert_eq!(settings.theme, Theme::Dark);
        assert!(!settings.auto_install);
        assert_eq!(settings.download_limit_kib, 0);
        assert_eq!(settings.device_name, None);
    }

    #[test]
    fn the_filter_keeps_third_party_crates_quiet() {
        let filter = LogLevel::Debug.filter();
        assert!(filter.starts_with("warn,"), "got {filter}");
        assert!(filter.contains("gameyfin_app=debug"));
    }

    /// The names `src/lib/backend.ts` sends; a drifted name would change nothing silently.
    const CLIENT_FIELDS: &[(&str, &str)] = &[
        ("notifyEnabled", "false"),
        ("notifyTransfers", "false"),
        ("notifyFailures", "false"),
        ("notifyUpdates", "false"),
        ("notifyProton", "false"),
        ("notifySignIn", "false"),
        ("notifyConnection", "false"),
        ("notifySaves", "false"),
        ("notifyNewGames", "false"),
        ("notifyGameUpdates", "false"),
        ("closeToTray", "true"),
        ("autostartHidden", "false"),
        ("autostart", "true"),
        ("autoInstall", "true"),
        ("autoExtract", "false"),
        ("muteInstallers", "true"),
        ("gamepadEnabled", "false"),
        ("gamepadDeadzone", "0.4"),
        ("couchModeAuto", "false"),
        ("umuFixes", "false"),
        ("umuAutoUpdate", "false"),
        ("checkForUpdates", "false"),
        ("installerMemoryLimit", "2048"),
        ("downloadLimitKib", "512"),
        ("deleteArchiveAfterExtract", "false"),
        ("deleteDownloadAfterInstall", "true"),
        ("innoSetupArguments", "\"/SILENT\""),
        ("nsisArguments", "\"/S /NCRC\""),
        ("theme", "\"light\""),
        ("logLevel", "\"debug\""),
        ("libraryRoot", "\"/games\""),
        ("extractionPassword", "\"hunter2\""),
        ("ignoredExecutables", "[\"x.exe\"]"),
        ("saveManifestAutoUpdate", "false"),
        ("deviceName", "\"Desk\""),
        ("saveSyncEnabled", "false"),
        ("syncSavesOnLaunch", "false"),
        ("syncSavesOnExit", "false"),
        ("saveBackend", "\"webdav\""),
        ("saveFolder", "\"/saves\""),
        ("webdavUrl", "\"https://dav\""),
        ("webdavUsername", "\"me\""),
        ("webdavPassword", "\"pw\""),
        ("saveMaxVersions", "3"),
    ];

    #[test]
    fn every_field_the_client_sends_is_understood() {
        for (name, value) in CLIENT_FIELDS {
            let patch: SettingsPatch = serde_json::from_str(&format!("{{\"{name}\": {value}}}"))
                .unwrap_or_else(|e| panic!("{name} is not a field of SettingsPatch: {e}"));
            let mut settings = Settings::default();
            patch.apply(&mut settings);
            assert_ne!(settings, Settings::default(), "{name} changed nothing");
        }
    }

    #[test]
    fn unknown_fields_and_values_are_refused() {
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"autoinstall": true}"#).is_err());
        let error = serde_json::from_str::<SettingsPatch>(r#"{"theme": "neon"}"#).unwrap_err();
        assert!(error.to_string().contains("neon"), "got {error}");
    }

    #[test]
    fn a_patch_changes_only_what_it_sets_and_blanks_clear_text() {
        let mut settings = Settings {
            close_to_tray: true,
            device_name: Some("Desk".into()),
            inno_setup_arguments: "/SILENT".into(),
            ..Default::default()
        };
        let patch = SettingsPatch {
            inno_setup_arguments: Some("  ".into()),
            notify_failures: Some(false),
            device_name: Some("   ".into()),
            extraction_password: Some("  ".into()),
            ignored_executables: Some(vec![" vcredist.exe ".into(), "  ".into()]),
            save_max_versions: Some(0),
            ..Default::default()
        };
        patch.apply(&mut settings);

        assert!(!settings.notify_failures && settings.close_to_tray);
        assert_eq!(settings.device_name, None);
        assert_eq!(settings.extraction_password.as_deref(), Some("  "));
        assert_eq!(settings.ignored_executables, vec!["vcredist.exe"]);
        assert_eq!(settings.save_max_versions, 1);
        assert_eq!(
            settings.unattended_args(InstallerKind::InnoSetup),
            vec!["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"],
            "a blank field falls back to the default"
        );
        assert!(settings.unattended_args(InstallerKind::Unknown).is_empty());
    }

    #[test]
    fn the_webview_never_sees_cookies_or_passwords() {
        let mut settings = Settings {
            webdav_password: Some("secret".into()),
            ..Default::default()
        };
        settings.cookies.insert("JSESSIONID".into(), "abc".into());
        let json = serde_json::to_string(&PublicSettings::from(settings)).unwrap();
        assert!(!json.contains("secret") && !json.contains("abc"), "{json}");
        assert!(json.contains("\"hasWebdavPassword\":true"));
        assert!(json.contains("\"hasExtractionPassword\":false"));
    }

    #[test]
    fn defaults_are_what_we_intend_and_match_deserialization() {
        let settings = Settings::default();
        assert!(
            !settings.auto_install
                && settings.auto_extract
                && settings.delete_archive_after_extract
        );
        assert_eq!(settings.theme, Theme::Dark);
        assert_eq!(settings.installer_memory_limit, InstallerMemoryLimit::Auto);
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(), settings);
    }

    #[test]
    fn the_automatic_memory_limit_is_half_the_ram_with_a_floor() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let auto = InstallerMemoryLimit::Auto;
        assert_eq!(auto.resolve(Some(32 * GIB)), Some(16 * 1024));
        assert_eq!(auto.resolve(Some(4 * GIB)), Some(4096));
        assert_eq!(auto.resolve(None), None);
        assert_eq!(InstallerMemoryLimit::Mib(3072).resolve(None), Some(3072));
        assert_eq!(InstallerMemoryLimit::Off.resolve(Some(GIB)), None);
        assert_eq!(InstallerMemoryLimit::Mib(0).resolve(Some(GIB)), None);
    }

    #[test]
    fn memory_limits_round_trip_through_their_stored_form() {
        for (limit, wire) in [
            (InstallerMemoryLimit::Auto, r#""auto""#),
            (InstallerMemoryLimit::Off, r#""off""#),
            (InstallerMemoryLimit::Mib(4096), "4096"),
        ] {
            assert_eq!(serde_json::to_string(&limit).unwrap(), wire);
            assert_eq!(
                serde_json::from_str::<InstallerMemoryLimit>(wire).unwrap(),
                limit
            );
        }
        assert!(serde_json::from_str::<InstallerMemoryLimit>(r#""lots""#).is_err());
    }

    #[test]
    fn roots_start_with_the_default_and_only_configured_ones_are_accepted() {
        let mut settings = Settings {
            library_root: Some("/games".into()),
            extra_library_roots: vec!["/mnt/big".into(), "/games".into(), "  ".into()],
            ..Default::default()
        };
        assert_eq!(settings.library_roots(), vec!["/games", "/mnt/big"]);
        assert_eq!(settings.require_root(None).unwrap(), "/games");
        assert!(settings.require_root(Some("/etc".into())).is_err());

        settings.set_library_roots(vec!["/mnt/big".into(), "/games".into()]);
        assert_eq!(settings.library_root.as_deref(), Some("/mnt/big"));
        assert!(Settings::default().library_roots().is_empty());
    }

    #[test]
    fn the_ignore_list_matches_the_file_name_not_the_path() {
        let settings = Settings::default();
        assert!(settings.is_ignored_executable("UnityCrashHandler64.exe"));
        assert!(settings.is_ignored_executable(r"bin\UnrealCEFSubProcess.exe"));
        assert!(!settings.is_ignored_executable("vcredist/Game.exe"));

        let blank = Settings {
            ignored_executables: vec![String::new(), "  ".into()],
            ..Default::default()
        };
        assert!(!blank.is_ignored_executable("Celeste.exe"));
    }
}
