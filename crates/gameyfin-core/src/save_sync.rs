//! Deciding what a game's saves need, and doing it. The decisions are pure functions over
//! local and remote state, testable without a server or the helper; [`SaveSync`] transfers.

use std::path::{Path, PathBuf};

use gameyfin_api::saves::{SaveVersion, UploadMetadata, UploadOutcome};
use gameyfin_api::ApiError;

use crate::save_store::SaveStore;
use gameyfin_saves::{SavePlatform, SaveResult};
use serde::{Deserialize, Serialize};

/// What this machine knows about a game's saves, as recorded after the last sync.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalSaveState {
    /// Ludusavi title this game resolved to. Absent means it was never matched.
    pub ludusavi_title: Option<String>,
    /// Whether identification has been attempted, so a game the helper does not recognise
    /// stops re-running the whole search on every refresh.
    pub match_attempted: bool,
    /// Near misses from that search, kept so the user can be offered them without
    /// searching again.
    pub match_candidates: Vec<String>,
    /// When the game database that search ran against was written. A newer one searches again,
    /// since it may know the game by now.
    #[serde(default)]
    pub match_manifest: Option<String>,
    /// Save folders the user named by hand, for a game the database does not cover or
    /// covers incompletely. Registered with Ludusavi as a custom game.
    #[serde(default)]
    pub custom_paths: Vec<String>,
    /// The version this machine last restored from or uploaded, as the store names it.
    #[serde(deserialize_with = "gameyfin_api::saves::lenient_optional_id")]
    pub last_synced_save_id: Option<String>,
    /// Content hash of the last backup taken here.
    pub last_backup_hash: Option<String>,
    pub last_backup_at: Option<String>,
    pub platform: Option<SavePlatform>,
    /// The version a first-play offer was declined for. Only that version is kept out: a
    /// newer save arriving later is offered again.
    #[serde(default)]
    pub pull_offer_declined: Option<String>,
    /// A backup after playing that could not reach the store, retried until it does.
    #[serde(default)]
    pub upload_pending: bool,
    /// Staging may be newer than the last successful upload, even after a conflict stops retries.
    #[serde(default)]
    pub unpublished: bool,
}

/// Whether this machine has never synced this game, so save files on disk may predate sync
/// and no backup has captured them. Restoring over them without asking is silent data loss.
pub fn never_synced(local: &LocalSaveState) -> bool {
    local.last_synced_save_id.is_none() && local.last_backup_hash.is_none()
}

impl LocalSaveState {
    /// Forgets what this PC last synced, so its next start is a first start again, while keeping
    /// how the game's saves are found. A pending upload stays: its files may still be there, and
    /// with no base the store stops it at a conflict instead of burying a newer save.
    pub fn forget_sync(&mut self) {
        self.last_synced_save_id = None;
        self.last_backup_hash = None;
        self.last_backup_at = None;
        self.pull_offer_declined = None;
    }
}

/// Whether this PC's record of its last sync is about save files that are gone: the game was
/// installed again since, and every save file here was written after that install began, as
/// when a fresh prefix fills the save folder with defaults. Judged by that record, such a save
/// counts as played on top of the last sync and would be uploaded over the real one.
pub fn synced_before_install(
    local: &LocalSaveState,
    install_began: Option<time::OffsetDateTime>,
    oldest_save_file: Option<time::OffsetDateTime>,
) -> bool {
    if never_synced(local) {
        return false;
    }
    let (Some(began), Some(oldest)) = (install_began, oldest_save_file) else {
        return false;
    };
    let Some(synced) = local.last_backup_at.as_deref().and_then(|at| {
        time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339).ok()
    }) else {
        return false;
    };
    synced < began && oldest >= began
}

/// What a first launch on this PC does with a save already in the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstStart {
    /// Settled at launch: restored unasked with no save files here, taken as synced when they
    /// match the stored save, and otherwise asked, since the game may predate Gameyfin here.
    Ask,
    /// The user already chose this PC's save over this exact version.
    KeepLocal,
}

pub fn first_start(local: &LocalSaveState, newest_remote_id: &str) -> FirstStart {
    if local.pull_offer_declined.as_deref() == Some(newest_remote_id) {
        FirstStart::KeepLocal
    } else {
        FirstStart::Ask
    }
}

/// A PC whose record says in sync but that has no save files left, deleted or never really
/// restored, needs the stored save back rather than being told it is up to date.
pub fn missing_here(
    judged: SaveSyncState,
    newest: Option<&SaveVersion>,
    files_here: bool,
) -> SaveSyncState {
    match (judged, newest) {
        (SaveSyncState::InSync { .. }, Some(remote)) if !files_here => SaveSyncState::RemoteNewer {
            remote_at: remote.created_at.clone(),
            device: remote.device_name.clone(),
        },
        (judged, _) => judged,
    }
}

/// Drops deleted versions from what this PC remembers. One built on a deleted version moves to
/// the newest left, or its next upload names a base the store no longer has.
pub fn forget_versions(
    local: &mut LocalSaveState,
    deleted: &[String],
    newest_left: Option<String>,
) {
    if local
        .last_synced_save_id
        .as_ref()
        .is_some_and(|id| deleted.contains(id))
    {
        local.last_synced_save_id = newest_left;
    }
    if local
        .pull_offer_declined
        .as_ref()
        .is_some_and(|id| deleted.contains(id))
    {
        local.pull_offer_declined = None;
    }
}

#[cfg(test)]
mod missing_and_deleted_tests {
    use super::*;

    fn version(id: &str) -> SaveVersion {
        serde_json::from_value(serde_json::json!({
            "id": id, "gameId": 1, "createdAt": "2026-09-01T10:00:00Z",
            "sizeBytes": 10, "contentHash": "h", "platform": "WINDOWS", "deviceName": "Desk"
        }))
        .unwrap()
    }

    #[test]
    fn in_sync_with_no_files_here_restores() {
        let newest = version("7");
        let judged = SaveSyncState::InSync {
            last_synced_at: None,
        };
        assert!(matches!(
            missing_here(judged.clone(), Some(&newest), false),
            SaveSyncState::RemoteNewer { .. }
        ));
        assert_eq!(missing_here(judged.clone(), Some(&newest), true), judged);
    }

    #[test]
    fn deleting_the_version_this_pc_is_on_moves_it_to_the_newest_left() {
        let mut local = LocalSaveState {
            last_synced_save_id: Some("7".into()),
            pull_offer_declined: Some("7".into()),
            ..Default::default()
        };
        forget_versions(&mut local, &["7".into()], Some("5".into()));
        assert_eq!(local.last_synced_save_id.as_deref(), Some("5"));
        assert_eq!(local.pull_offer_declined, None);

        // Deleting some other version leaves this PC where it was.
        forget_versions(&mut local, &["3".into()], Some("5".into()));
        assert_eq!(local.last_synced_save_id.as_deref(), Some("5"));
    }
}

/// What the UI shows for one game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum SaveSyncState {
    /// Switched off in this app's settings. Separate from [`Self::Unsupported`]: blaming the
    /// server for a local toggle sends people to their administrator over their own checkbox.
    Off,
    /// The server has no save sync at all, so it predates the feature.
    Unsupported,
    /// The server could sync saves but an administrator has switched it off.
    Disabled,
    /// Ludusavi has no manifest entry for this game, so there is nothing to back up yet.
    Unmatched {
        candidates: Vec<String>,
    },
    NeverSynced,
    /// The helper recognised the game but found no save files where it expected them.
    NothingToBackUp {
        /// The title it searched under, which is what the user needs to judge whether the
        /// game was matched to the wrong entry or simply has nothing saved yet.
        title: String,
        /// Whether the helper's database had anything to say about that title at all.
        known: bool,
    },
    InSync {
        last_synced_at: Option<String>,
    },
    /// A local backup the server has not seen.
    LocalNewer {
        local_at: Option<String>,
    },
    /// A version uploaded by another machine.
    RemoteNewer {
        remote_at: Option<String>,
        device: Option<String>,
    },
    /// Both sides moved since the last sync. Only the user can choose.
    Conflict {
        local_at: Option<String>,
        remote: Box<SaveVersion>,
    },
    /// Only saves from a system that does not map onto this one are stored, and this PC has
    /// nothing of its own to upload. Folders mapped by hand bridge the two.
    PlatformMismatch {
        local: SavePlatform,
        remote: SavePlatform,
    },
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum ConflictChoice {
    /// Upload the local backup, keeping the remote version in the history.
    KeepLocal,
    /// Restore the remote version, discarding the local backup.
    KeepRemote,
    /// Upload, and lock the other version so pruning never takes it.
    KeepBoth,
}

/// What this PC makes of a game's saves, which decides which stored versions it can use.
#[derive(Debug, Clone, Copy)]
pub struct ThisPc<'a> {
    pub platform: SavePlatform,
    /// Marks this machine's own uploads.
    pub installation_id: Option<&'a str>,
    /// The user mapped the folders by hand and takes saves from any system.
    pub any_platform: bool,
}

/// Decides what a game's saves need, against the newest version that restores here: a save from a
/// system that does not map onto this one is that system's line. `local_changed` is the caller's.
pub fn decide(
    local: &LocalSaveState,
    versions: &[SaveVersion],
    local_changed: bool,
    here: &ThisPc,
) -> SaveSyncState {
    let local_changed = local_changed || local.upload_pending || local.unpublished;
    let has_own = local.last_backup_hash.is_some() || local_changed;
    let Some(remote) = newest_usable(versions, here) else {
        return match versions.first() {
            // Said only while this PC has nothing to upload: its own save outranks the news.
            Some(other) if !has_own => SaveSyncState::PlatformMismatch {
                local: here.platform,
                remote: platform_of(other),
            },
            _ if local.last_backup_hash.is_some() => SaveSyncState::LocalNewer {
                local_at: local.last_backup_at.clone(),
            },
            _ => SaveSyncState::NeverSynced,
        };
    };

    let remote_is_ours = local.last_synced_save_id.as_deref() == Some(remote.id.as_str());

    match (remote_is_ours, local_changed) {
        (true, false) => SaveSyncState::InSync {
            last_synced_at: remote.created_at.clone(),
        },
        (true, true) => SaveSyncState::LocalNewer {
            local_at: local.last_backup_at.clone(),
        },
        // Restoring a save written without ever seeing ours would drop ours from this PC.
        (false, false) if !forked(versions, remote, local.last_synced_save_id.as_deref()) => {
            SaveSyncState::RemoteNewer {
                remote_at: remote.created_at.clone(),
                device: remote.device_name.clone(),
            }
        }
        (false, _) => SaveSyncState::Conflict {
            local_at: local.last_backup_at.clone(),
            remote: Box::new(remote.clone()),
        },
    }
}

/// Whether `newest` was written without seeing `ours`, both on top of one earlier version. A
/// replicated folder allows that when two PCs upload before it catches up. Unknown counts as no.
fn forked(versions: &[SaveVersion], newest: &SaveVersion, ours: Option<&str>) -> bool {
    let Some(ours) = ours else { return false };
    let Some(our_base) = versions
        .iter()
        .find(|v| v.id == ours)
        .and_then(|v| v.base_save_id.as_deref())
    else {
        return false;
    };
    let mut at = newest;
    // Bounded by the list, so a cycle in hand-edited sidecars cannot hang a refresh.
    for _ in 0..versions.len() {
        if at.id == ours {
            return false;
        }
        match at.base_save_id.as_deref() {
            Some(base) if base == our_base => return true,
            Some(base) => match versions.iter().find(|v| v.id == base) {
                Some(next) => at = next,
                None => return false,
            },
            None => return false,
        }
    }
    false
}

fn platform_of(version: &SaveVersion) -> SavePlatform {
    version
        .platform
        .parse::<SavePlatform>()
        .unwrap_or(SavePlatform::Unknown)
}

/// Whether a stored version restores into the right places on this PC. Our own upload always
/// does, whatever an older client tagged it: it came from these very paths.
pub fn restorable_here(remote: &SaveVersion, here: &ThisPc) -> bool {
    let ours =
        here.installation_id.is_some() && remote.installation_id.as_deref() == here.installation_id;
    here.any_platform || ours || platform_of(remote).interchangeable_with(here.platform)
}

/// The newest stored version this PC can restore. Every store lists newest first.
pub fn newest_usable<'a>(versions: &'a [SaveVersion], here: &ThisPc) -> Option<&'a SaveVersion> {
    versions
        .iter()
        .find(|version| restorable_here(version, here))
}

/// Whether an upload built on `base` may go past the newest stored version: only when all that
/// is newer comes from a system that does not restore here, so nothing this PC could use is buried.
pub fn passes_other_systems(versions: &[SaveVersion], base: Option<&str>, here: &ThisPc) -> bool {
    let usable = newest_usable(versions, here).map(|v| v.id.as_str());
    let newest = versions.first().map(|v| v.id.as_str());
    usable == base && newest != base
}

/// Whether a state needs the user to decide before anything can happen.
pub fn needs_attention(state: &SaveSyncState) -> bool {
    matches!(
        state,
        SaveSyncState::Conflict { .. } | SaveSyncState::PlatformMismatch { .. }
    )
}

/// Where a game's uploadable archive lives. Beside the staging directory, never inside
/// it, or packing would try to include its own output.
pub fn archive_path(saves_root: &Path, game_id: i64) -> PathBuf {
    saves_root.join(format!("{game_id}.zip"))
}

/// Packs a backup directory into the archive a store holds. The whole folder, not the inner
/// zip: a restore ignores any folder without the `mapping.yaml` written beside it.
pub fn pack(staging: &Path, archive: &Path) -> std::io::Result<u64> {
    use std::io::Write;

    if let Some(parent) = archive.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let file = std::fs::File::create(archive)?;
    let mut zip = zip::ZipWriter::new(file);
    // Ludusavi already compressed the payload; compressing it again costs time for nothing.
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    let mut entries = Vec::new();
    collect_files(staging, staging, &mut entries)?;
    // Deterministic order, so the same backup produces the same bytes and the content hash
    // does not change for a save that did not.
    entries.sort();

    for relative in entries {
        let absolute = staging.join(&relative);
        zip.start_file(relative.to_string_lossy().replace('\\', "/"), options)?;
        let bytes = std::fs::read(&absolute)?;
        zip.write_all(&bytes)?;
    }

    zip.finish()?;
    Ok(std::fs::metadata(archive)?.len())
}

/// Unpacks a downloaded archive into the staging directory, replacing what was there: a
/// half-merged mixture of two machines' backups is worse than either.
pub fn unpack(archive: &Path, staging: &Path) -> std::io::Result<()> {
    if staging.exists() {
        std::fs::remove_dir_all(staging)?;
    }
    std::fs::create_dir_all(staging)?;

    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

        // `enclosed_name` rejects absolute paths and `..`, so a hostile archive cannot
        // write outside the staging directory.
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        let target = staging.join(relative);

        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
    }

    Ok(())
}

fn collect_files(root: &Path, dir: &Path, into: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_files(root, &path, into)?;
        } else if let Ok(relative) = path.strip_prefix(root) {
            into.push(relative.to_path_buf());
        }
    }
    Ok(())
}

pub struct SaveSync {
    store: Box<dyn SaveStore>,
    /// Holds the per-game staging directories and the packed archives beside them.
    saves_root: PathBuf,
    installation_id: Option<String>,
    device_name: Option<String>,
}

impl SaveSync {
    pub fn new(store: Box<dyn SaveStore>, saves_root: impl Into<PathBuf>) -> Self {
        Self {
            store,
            saves_root: saves_root.into(),
            installation_id: None,
            device_name: None,
        }
    }

    pub fn describe(&self) -> String {
        self.store.describe()
    }

    pub fn identified_as(
        mut self,
        installation_id: Option<String>,
        device_name: Option<String>,
    ) -> Self {
        self.installation_id = installation_id;
        self.device_name = device_name;
        self
    }

    pub async fn versions(&self, game_id: i64) -> Result<Vec<SaveVersion>, ApiError> {
        self.store.list(game_id).await
    }

    /// Packs the staged backup and uploads it. `base` is the version it was built on.
    pub async fn upload(
        &self,
        game_id: i64,
        base: Option<String>,
        platform: SavePlatform,
        ludusavi_title: Option<String>,
        force: bool,
    ) -> Result<UploadOutcome, ApiError> {
        let archive = archive_path(&self.saves_root, game_id);
        let staging = self.staging_for(game_id);
        let bytes = pack(&staging, &archive).map_err(|e| {
            tracing::error!(game_id, staging = %staging.display(), error = %e, "packing the backup failed");
            ApiError::Other(e.to_string())
        })?;

        let hash = gameyfin_api::hash_file(&archive)
            .await
            .map_err(|e| ApiError::Other(e.to_string()))?;

        // The upload is the half of a backup that was invisible in the log, so a save that
        // scanned fine and never arrived looked identical to one that was never attempted.
        tracing::info!(
            game_id,
            bytes,
            store = self.store.describe(),
            forced = force,
            "uploading a packed save"
        );

        let metadata = UploadMetadata {
            content_hash: hash,
            platform: platform.to_string(),
            installation_id: self.installation_id.clone(),
            device_name: self.device_name.clone(),
            ludusavi_title,
            base_save_id: base,
            force,
        };

        let outcome = self.store.upload(game_id, &archive, &metadata).await;
        match &outcome {
            Ok(UploadOutcome::Stored(version)) => {
                tracing::info!(game_id, version = %version.id, "save uploaded")
            }
            Ok(UploadOutcome::Unchanged) => {
                tracing::info!(game_id, "the store already holds these exact bytes")
            }
            Ok(UploadOutcome::Conflict { remote, .. }) => {
                tracing::warn!(game_id, remote = %remote.id, "the store rejected the upload as a conflict")
            }
            Err(e) => tracing::error!(game_id, error = %e, "the save could not be uploaded"),
        }
        outcome
    }

    /// Fetches a version and unpacks it, ready for Ludusavi to restore from.
    pub async fn fetch(&self, game_id: i64, save_id: &str) -> Result<PathBuf, ApiError> {
        let archive = archive_path(&self.saves_root, game_id);
        self.store.fetch(game_id, save_id, &archive).await?;

        let staging = self.staging_for(game_id);
        unpack(&archive, &staging).map_err(|e| ApiError::Other(e.to_string()))?;
        Ok(staging)
    }

    /// Where Ludusavi reads and writes this game's backup, before packing.
    pub fn staging_for(&self, game_id: i64) -> PathBuf {
        self.saves_root.join(game_id.to_string())
    }
}

/// Hash of the archive currently staged for a game, if there is one.
pub async fn staged_hash(saves_root: &Path, game_id: i64) -> SaveResult<Option<String>> {
    let archive = archive_path(saves_root, game_id);
    if !archive.exists() {
        return Ok(None);
    }
    Ok(Some(gameyfin_api::hash_file(&archive).await?))
}

#[cfg(test)]
mod tests {
    /// The staging directory has to be the one Ludusavi wrote into: packing the wrong level
    /// finds nothing and uploads an empty archive over a good backup.
    #[test]
    fn staging_is_the_directory_ludusavi_backs_up_into() {
        let root = std::path::Path::new("/games/Gameyfin/Saves");
        let sync = SaveSync::new(
            Box::new(crate::save_store::FolderStore::new("/unused", 1)),
            root,
        );

        assert_eq!(root.join("96"), sync.staging_for(96));
        // And the archive lands beside it, never inside what is being packed.
        assert_eq!(root.join("96.zip"), archive_path(root, 96));
        assert!(!archive_path(root, 96).starts_with(sync.staging_for(96)));
    }

    use super::*;

    fn remote(id: i64, platform: &str) -> SaveVersion {
        SaveVersion {
            id: id.to_string(),
            game_id: 42,
            game_title: Some("Celeste".into()),
            size_bytes: 1024,
            content_hash: "abc".into(),
            platform: platform.into(),
            installation_id: None,
            device_name: Some("desktop".into()),
            ludusavi_title: Some("Celeste".into()),
            locked: false,
            created_at: Some("2026-01-01T00:00:00Z".into()),
            base_save_id: None,
        }
    }

    fn on_top_of(mut version: SaveVersion, base: i64) -> SaveVersion {
        version.base_save_id = Some(base.to_string());
        version
    }

    #[test]
    fn only_a_machine_that_has_never_synced_is_asked_before_a_first_play() {
        // Its saves may predate sync, and `local_changed` cannot see what no backup captured.
        assert!(never_synced(&LocalSaveState::default()));
        assert!(!never_synced(&synced_to(7)));
        assert!(!never_synced(&LocalSaveState {
            last_backup_hash: Some("abc".into()),
            ..Default::default()
        }));
    }

    #[test]
    fn forgetting_the_sync_makes_the_next_start_a_first_start() {
        let mut local = synced_to(7);
        local.pull_offer_declined = Some("7".into());
        local.upload_pending = true;
        local.forget_sync();
        assert!(never_synced(&local));
        assert_eq!(FirstStart::Ask, first_start(&local, "7"));
        // How the saves are found, and a session still waiting to go up, survive.
        assert_eq!(Some("Celeste"), local.ludusavi_title.as_deref());
        assert_eq!(Some(SavePlatform::Windows), local.platform);
        assert!(local.upload_pending);
    }

    fn at(rfc3339: &str) -> Option<time::OffsetDateTime> {
        Some(
            time::OffsetDateTime::parse(rfc3339, &time::format_description::well_known::Rfc3339)
                .unwrap(),
        )
    }

    #[test]
    fn a_save_born_after_a_reinstall_is_not_judged_by_the_old_sync() {
        // Synced 2026-01-01, reinstalled in March, defaults written at the first start.
        assert!(synced_before_install(
            &synced_to(7),
            at("2026-03-01T10:00:00Z"),
            at("2026-03-01T10:05:00Z"),
        ));
    }

    #[test]
    fn an_update_over_saves_played_before_it_keeps_the_sync() {
        // Installed again, but the save files predate that install: the player's own.
        assert!(!synced_before_install(
            &synced_to(7),
            at("2026-03-01T10:00:00Z"),
            at("2026-02-01T10:00:00Z"),
        ));
    }

    #[test]
    fn an_install_before_the_last_sync_keeps_it() {
        assert!(!synced_before_install(
            &synced_to(7),
            at("2025-12-01T10:00:00Z"),
            at("2025-12-02T10:00:00Z"),
        ));
    }

    #[test]
    fn without_a_sync_or_the_times_nothing_is_forgotten() {
        let began = at("2026-03-01T10:00:00Z");
        let written = at("2026-03-01T10:05:00Z");
        assert!(!synced_before_install(
            &LocalSaveState::default(),
            began,
            written
        ));
        assert!(!synced_before_install(&synced_to(7), None, written));
        assert!(!synced_before_install(&synced_to(7), began, None));
        let mut undated = synced_to(7);
        undated.last_backup_at = None;
        assert!(!synced_before_install(&undated, began, written));
    }

    fn synced_to(id: i64) -> LocalSaveState {
        LocalSaveState {
            ludusavi_title: Some("Celeste".into()),
            custom_paths: Vec::new(),
            match_attempted: true,
            match_candidates: Vec::new(),
            match_manifest: None,
            last_synced_save_id: Some(id.to_string()),
            last_backup_hash: Some("abc".into()),
            last_backup_at: Some("2026-01-01T00:00:00Z".into()),
            platform: Some(SavePlatform::Windows),
            pull_offer_declined: None,
            upload_pending: false,
            unpublished: false,
        }
    }

    fn on(platform: SavePlatform) -> ThisPc<'static> {
        ThisPc {
            platform,
            installation_id: None,
            any_platform: false,
        }
    }

    #[test]
    fn nothing_anywhere_is_never_synced() {
        let state = decide(
            &LocalSaveState::default(),
            &[],
            false,
            &on(SavePlatform::Windows),
        );
        assert_eq!(SaveSyncState::NeverSynced, state);
    }

    #[test]
    fn a_local_backup_with_no_remote_is_ready_to_upload() {
        let state = decide(&synced_to(1), &[], false, &on(SavePlatform::Windows));
        assert!(matches!(state, SaveSyncState::LocalNewer { .. }));
    }

    #[test]
    fn pending_or_conflicted_backup_is_never_overwritten_by_a_newer_remote() {
        let mut local = synced_to(7);
        let versions = [on_top_of(remote(8, "windows"), 7)];
        for pending in [true, false] {
            local.upload_pending = pending;
            local.unpublished = !pending;
            assert!(matches!(
                decide(&local, &versions, false, &on(SavePlatform::Windows)),
                SaveSyncState::Conflict { .. }
            ));
        }
    }

    #[test]
    fn matching_ids_and_no_local_change_is_in_sync() {
        let versions = [remote(5, "WINDOWS")];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Windows));
        assert!(matches!(state, SaveSyncState::InSync { .. }));
    }

    #[test]
    fn playing_since_the_last_sync_makes_the_local_copy_newer() {
        let versions = [remote(5, "WINDOWS")];
        let state = decide(&synced_to(5), &versions, true, &on(SavePlatform::Windows));
        assert!(matches!(state, SaveSyncState::LocalNewer { .. }));
    }

    #[test]
    fn another_machine_uploading_makes_the_remote_newer() {
        let versions = [remote(9, "WINDOWS"), remote(5, "WINDOWS")];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Windows));
        match state {
            SaveSyncState::RemoteNewer { device, .. } => {
                assert_eq!(Some("desktop".into()), device)
            }
            other => panic!("expected the remote to be newer, got {other:?}"),
        }
    }

    #[test]
    fn both_sides_moving_is_a_conflict_rather_than_a_silent_overwrite() {
        let versions = [remote(9, "WINDOWS"), remote(5, "WINDOWS")];
        let state = decide(&synced_to(5), &versions, true, &on(SavePlatform::Windows));
        match state {
            SaveSyncState::Conflict { remote, .. } => assert_eq!("9", remote.id),
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn a_save_built_on_ours_is_simply_newer() {
        let versions = [
            on_top_of(remote(9, "WINDOWS"), 7),
            on_top_of(remote(7, "WINDOWS"), 5),
            on_top_of(remote(5, "WINDOWS"), 1),
        ];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Windows));
        assert!(matches!(state, SaveSyncState::RemoteNewer { .. }));
    }

    #[test]
    fn two_pcs_uploading_on_one_base_is_a_conflict() {
        // This PC uploaded 5 and another PC uploaded 9, both on 1, before the folder synced.
        let versions = [
            on_top_of(remote(9, "WINDOWS"), 1),
            on_top_of(remote(5, "WINDOWS"), 1),
            remote(1, "WINDOWS"),
        ];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Windows));
        assert!(matches!(state, SaveSyncState::Conflict { .. }));
    }

    #[test]
    fn a_version_without_a_recorded_base_is_trusted() {
        // Server versions and ones from before bases were recorded say nothing either way.
        let versions = [remote(9, "WINDOWS"), on_top_of(remote(5, "WINDOWS"), 1)];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Windows));
        assert!(matches!(state, SaveSyncState::RemoteNewer { .. }));
    }

    #[test]
    fn a_proton_save_restores_onto_windows() {
        let versions = [remote(5, "PROTON")];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Windows));
        assert!(matches!(state, SaveSyncState::InSync { .. }));
    }

    #[test]
    fn a_save_from_another_system_alone_is_reported_on_a_pc_with_nothing_to_upload() {
        let versions = [remote(5, "WINDOWS")];
        let state = decide(
            &LocalSaveState::default(),
            &versions,
            false,
            &on(SavePlatform::Linux),
        );
        assert!(matches!(state, SaveSyncState::PlatformMismatch { .. }));
    }

    #[test]
    fn a_save_from_another_system_does_not_stop_this_pcs_own_line() {
        // A native Linux PC that uploaded 5 is in sync with it, whatever Windows uploaded since.
        let versions = [remote(9, "WINDOWS"), remote(5, "LINUX")];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Linux));
        assert!(matches!(state, SaveSyncState::InSync { .. }));

        // And with progress of its own and nothing of its system stored, it has something to upload.
        let state = decide(
            &synced_to(1),
            &versions[..1],
            true,
            &on(SavePlatform::Linux),
        );
        assert!(matches!(state, SaveSyncState::LocalNewer { .. }));
    }

    #[test]
    fn mapped_folders_take_saves_from_any_system() {
        let versions = [remote(9, "WINDOWS"), remote(5, "LINUX")];
        let here = ThisPc {
            any_platform: true,
            ..on(SavePlatform::Linux)
        };
        let state = decide(&synced_to(5), &versions, false, &here);
        assert!(matches!(state, SaveSyncState::RemoteNewer { .. }));
    }

    #[test]
    fn our_own_upload_is_restorable_whatever_it_is_tagged() {
        // Older clients tagged Proton saves LINUX. They came from these paths, so the machine
        // that wrote them keeps using them.
        let mut mine = remote(5, "LINUX");
        mine.installation_id = Some("this-pc".into());
        let here = ThisPc {
            installation_id: Some("this-pc"),
            ..on(SavePlatform::Proton)
        };

        let state = decide(&synced_to(5), &[mine], false, &here);
        assert!(matches!(state, SaveSyncState::InSync { .. }));
    }

    #[test]
    fn another_machines_upload_is_still_judged_on_its_platform() {
        let mut theirs = remote(5, "LINUX");
        theirs.installation_id = Some("laptop".into());
        let here = ThisPc {
            installation_id: Some("this-pc"),
            ..on(SavePlatform::Proton)
        };
        assert!(!restorable_here(&theirs, &here));
    }

    #[test]
    fn an_untagged_remote_version_is_not_blocked() {
        let versions = [remote(5, "")];
        let state = decide(&synced_to(5), &versions, false, &on(SavePlatform::Linux));
        assert!(matches!(state, SaveSyncState::InSync { .. }));
    }

    #[test]
    fn an_upload_passes_only_saves_this_pc_could_not_use() {
        let here = on(SavePlatform::Linux);
        let versions = [remote(9, "WINDOWS"), remote(5, "LINUX")];
        assert!(passes_other_systems(&versions, Some("5"), &here));
        // Built on something older than this system's newest: a real conflict.
        assert!(!passes_other_systems(&versions, Some("3"), &here));
        // Nothing newer at all: no need to force.
        assert!(!passes_other_systems(&versions[1..], Some("5"), &here));
        // Only the other system has saves, and this PC never uploaded.
        assert!(passes_other_systems(&versions[..1], None, &here));
    }

    #[test]
    fn only_conflicts_and_mismatches_need_the_user() {
        assert!(needs_attention(&SaveSyncState::Conflict {
            local_at: None,
            remote: Box::new(remote(1, "WINDOWS")),
        }));
        assert!(needs_attention(&SaveSyncState::PlatformMismatch {
            local: SavePlatform::Linux,
            remote: SavePlatform::Windows,
        }));
        assert!(!needs_attention(&SaveSyncState::InSync {
            last_synced_at: None
        }));
        assert!(!needs_attention(&SaveSyncState::NeverSynced));
    }

    #[test]
    fn the_state_serializes_with_a_kind_tag_for_the_ui() {
        let json = serde_json::to_value(SaveSyncState::RemoteNewer {
            remote_at: Some("2026-01-01T00:00:00Z".into()),
            device: Some("steam-deck".into()),
        })
        .unwrap();

        assert_eq!("remote-newer", json["kind"].as_str().unwrap());
        assert_eq!("steam-deck", json["device"].as_str().unwrap());
    }

    #[test]
    fn archives_are_staged_per_game() {
        let path = archive_path(Path::new("/saves"), 42);
        assert_eq!(PathBuf::from("/saves/42.zip"), path);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gameyfin-pack-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_backup_folder_round_trips_through_the_archive() {
        let root = scratch("roundtrip");
        let staging = root.join("staging");
        // What Ludusavi actually leaves behind: a game folder with its mapping alongside
        // the payload. A restore ignores a folder with no mapping.yaml, so both must survive.
        std::fs::create_dir_all(staging.join("Celeste")).unwrap();
        std::fs::write(staging.join("Celeste/mapping.yaml"), b"name: Celeste").unwrap();
        std::fs::write(staging.join("Celeste/backup-1.zip"), b"payload bytes").unwrap();

        let archive = root.join("42.zip");
        pack(&staging, &archive).unwrap();

        let restored = root.join("restored");
        unpack(&archive, &restored).unwrap();

        assert_eq!(
            b"name: Celeste".to_vec(),
            std::fs::read(restored.join("Celeste/mapping.yaml")).unwrap()
        );
        assert_eq!(
            b"payload bytes".to_vec(),
            std::fs::read(restored.join("Celeste/backup-1.zip")).unwrap()
        );
    }

    #[test]
    fn packing_the_same_backup_twice_produces_the_same_bytes() {
        // Otherwise every upload would look like changed content and defeat the hash check.
        let root = scratch("deterministic");
        let staging = root.join("staging");
        std::fs::create_dir_all(staging.join("Celeste")).unwrap();
        std::fs::write(staging.join("Celeste/mapping.yaml"), b"name: Celeste").unwrap();
        std::fs::write(staging.join("Celeste/backup-1.zip"), b"payload").unwrap();

        pack(&staging, &root.join("first.zip")).unwrap();
        pack(&staging, &root.join("second.zip")).unwrap();

        assert_eq!(
            std::fs::read(root.join("first.zip")).unwrap(),
            std::fs::read(root.join("second.zip")).unwrap()
        );
    }

    #[test]
    fn unpacking_replaces_whatever_was_staged_before() {
        let root = scratch("replace");
        let staging = root.join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("mapping.yaml"), b"new").unwrap();
        let archive = root.join("42.zip");
        pack(&staging, &archive).unwrap();

        let target = root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("stale.zip"), b"from another machine").unwrap();

        unpack(&archive, &target).unwrap();

        assert!(!target.join("stale.zip").exists());
        assert!(target.join("mapping.yaml").exists());
    }

    #[test]
    fn packing_an_empty_staging_directory_is_not_an_error() {
        let root = scratch("empty");
        let staging = root.join("staging");
        std::fs::create_dir_all(&staging).unwrap();

        let archive = root.join("42.zip");
        assert!(pack(&staging, &archive).is_ok());
        assert!(archive.exists());
    }
}

#[cfg(test)]
mod first_start_tests {
    use super::*;

    #[test]
    fn a_first_start_is_settled_at_launch_even_with_nothing_local() {
        // The launch looks at the files: none restores unasked, a match is adopted.
        assert_eq!(
            FirstStart::Ask,
            first_start(&LocalSaveState::default(), "9")
        );
    }

    #[test]
    fn keeping_this_pcs_save_covers_only_the_version_declined() {
        // Declined once for version 9: a later save, say from the Windows PC, asks again.
        let declined = LocalSaveState {
            pull_offer_declined: Some("9".into()),
            ..Default::default()
        };
        assert_eq!(FirstStart::KeepLocal, first_start(&declined, "9"));
        assert_eq!(FirstStart::Ask, first_start(&declined, "12"));
    }

    #[test]
    fn a_save_from_another_platform_restores_only_when_it_is_ours() {
        let mut version: SaveVersion = serde_json::from_value(serde_json::json!({
            "id": "1", "gameId": 1, "sizeBytes": 1, "contentHash": "h",
            "platform": "LINUX", "installationId": "desk"
        }))
        .unwrap();
        let on = |installation_id| ThisPc {
            platform: SavePlatform::Windows,
            installation_id,
            any_platform: false,
        };
        assert!(!restorable_here(&version, &on(Some("laptop"))));
        assert!(restorable_here(&version, &on(Some("desk"))));

        version.platform = "WINDOWS".into();
        assert!(restorable_here(&version, &on(Some("laptop"))));
    }

    #[test]
    fn a_record_from_before_declines_were_per_version_still_loads() {
        // The legacy permanent flag is dropped, so that PC is asked once more.
        let old: LocalSaveState =
            serde_json::from_str(r#"{"ludusaviTitle":"Celeste","pullOfferAnswered":true}"#)
                .unwrap();
        assert_eq!(Some("Celeste".to_string()), old.ludusavi_title);
        assert_eq!(None, old.pull_offer_declined);
    }
}
