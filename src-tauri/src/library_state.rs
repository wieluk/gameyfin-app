//! What this PC knows about each game: records on disk, live activity in memory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use gameyfin_core::Host;
use serde::{Deserialize, Serialize};

use crate::progress::TransferProgress;
use crate::state::{read, write};

pub const RECORDS_FILE: &str = "library.json";

/// Subdirectory of a game's download folder holding its unpacked files.
pub const EXTRACT_DIR: &str = "extracted";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameRecord {
    pub title: Option<String>,
    pub archive_path: Option<PathBuf>,
    pub archive_bytes: u64,
    /// Unpacked files, still in Downloads until the user decides how to install them.
    pub extracted_dir: Option<PathBuf>,
    pub install_dir: Option<PathBuf>,
    /// Relative to `install_dir`.
    pub executable: Option<String>,
    pub installed_at: Option<String>,
    /// Setup programs inside `install_dir`, relative to it.
    pub setup_candidates: Vec<String>,
    /// Setup programs inside `extracted_dir`, cached because listing runs per game per refresh.
    pub staging_setups: Vec<String>,
    /// File names of setup programs that finished, so DLC is not offered again.
    pub installed_setups: Vec<String>,
    pub minutes_played: u32,
    pub last_played_at: Option<String>,
    /// Kept as typed, since that is what the options box shows back.
    pub launch_arguments: String,
    pub installer_arguments: String,
    /// One `KEY=value` per line.
    pub launch_environment: String,
    pub proton_build: Option<String>,
    pub launch_toggles: gameyfin_core::environment::LaunchToggles,
    /// A Proton fix chosen by hand, in place of the one the umu database finds.
    pub game_fix: Option<gameyfin_core::umu::GameFix>,
    /// Winetricks verbs the last failed start pointed at, offered ticked until installed.
    pub suggested_winetricks: Vec<String>,
    /// A setup program Windows refused without elevation, so the retry runs that exact file.
    pub elevation_program: Option<PathBuf>,
    /// The game would not start without administrator rights, so its retry asks for them.
    pub launch_elevation: bool,
    /// Gameyfin unticked "Run as administrator" on it, so a failed start may need it back.
    pub run_as_admin_cleared: bool,
    pub saves: gameyfin_core::LocalSaveState,
    pub save_restore_strategy: SaveRestoreStrategy,
    /// Hand-entered `(source, target)` path mappings.
    pub save_redirects: Vec<(String, String)>,
    /// A download stopped part way, by a pause, a failure or quitting, kept so it can resume.
    pub partial_download: Option<PartialDownload>,
    /// The server's size when downloaded, to notice a change. Zero is unknown.
    pub source_bytes: u64,
    /// The length of the single file it came as, which the server can be asked for again.
    pub file_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialDownload {
    /// Remembered so a resume lands beside the partial file whatever the folder settings say now.
    pub destination: PathBuf,
    /// Set when it was unpacking as it arrived, so a resume unpacks too.
    pub unpack_into: Option<PathBuf>,
    pub received_bytes: u64,
    pub total_bytes: u64,
    /// The server can continue it; otherwise a resume starts over.
    pub resumable: bool,
}

/// Whether saves from another system restore here. Old wire name, so choices carry over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SaveRestoreStrategy {
    #[default]
    Portable,
    /// The user mapped the folders and accepts saves from any system.
    CrossOs,
}

impl From<bool> for SaveRestoreStrategy {
    fn from(cross_os: bool) -> Self {
        if cross_os {
            Self::CrossOs
        } else {
            Self::Portable
        }
    }
}

impl GameRecord {
    /// A failed setup leaves an empty destination, which must not count as installed.
    pub fn is_installed(&self) -> bool {
        self.install_dir.as_deref().is_some_and(has_content)
    }

    pub fn existing_archive(&self) -> Option<PathBuf> {
        self.archive_path.clone().filter(|p| p.exists())
    }

    pub fn existing_staging(&self) -> Option<PathBuf> {
        self.extracted_dir.clone().filter(|d| d.exists())
    }

    /// The folders in Downloads its files are in, a stopped download included.
    pub fn download_dirs(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let partial = self.partial_download.as_ref().map(|p| &p.destination);
        [
            self.extracted_dir.as_ref(),
            self.archive_path.as_ref(),
            partial,
        ]
        .into_iter()
        .flatten()
        .filter_map(|path| path.parent().map(Path::to_path_buf))
    }

    /// The game as this PC knows it, for one the server no longer lists.
    pub fn local_game(self, id: i64) -> Option<gameyfin_api::Game> {
        let path = self
            .install_dir
            .as_ref()
            .filter(|p| has_content(p))
            .cloned()
            .or_else(|| {
                self.existing_archive()
                    .or_else(|| self.existing_staging())
                    .or_else(|| {
                        self.partial_download
                            .as_ref()
                            .map(|p| p.destination.clone())
                    })
                    .and_then(|p| p.parent().map(Path::to_owned))
            })?;
        let title = self
            .title
            .or_else(|| {
                path.file_name()?
                    .to_str()
                    .map(|name| name.trim_start_matches(&format!("({id}) ")).to_owned())
            })
            .unwrap_or_else(|| format!("Game {id}"));
        Some(gameyfin_api::Game {
            id,
            title,
            ..Default::default()
        })
    }
}

/// Setup programs inside a directory, relative to it. Walks the tree, so call it rarely.
pub fn scan_setups(dir: &Path) -> Vec<String> {
    if !Host::current().runs_windows_programs() {
        return Vec::new();
    }
    all_relative_to(gameyfin_core::executable::find_installers(dir), dir)
}

/// Setup and update programs in a download, relative to it.
pub fn scan_download_setups(dir: &Path) -> Vec<String> {
    if !Host::current().runs_windows_programs() {
        return Vec::new();
    }
    all_relative_to(gameyfin_core::executable::find_download_setups(dir), dir)
}

fn all_relative_to(found: std::io::Result<Vec<PathBuf>>, dir: &Path) -> Vec<String> {
    let found = found.unwrap_or_default();
    found.iter().filter_map(|p| relative_to(p, dir)).collect()
}

pub fn relative_to(path: &Path, base: &Path) -> Option<String> {
    path.strip_prefix(base)
        .ok()
        .map(|r| r.to_string_lossy().into_owned())
}

/// Points a path inside a moved folder at the folder's new place.
pub fn remap(path: &mut PathBuf, moves: &[(PathBuf, PathBuf)]) {
    for (from, to) in moves {
        if let Ok(tail) = path.strip_prefix(from) {
            // Joining an empty tail would leave a trailing separator.
            *path = if tail.as_os_str().is_empty() {
                to.clone()
            } else {
                to.join(tail)
            };
            return;
        }
    }
}

/// Work happening right now. Not persisted.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum Activity {
    Downloading {
        received_bytes: u64,
        total_bytes: u64,
        bytes_per_second: f64,
        resumable: bool,
    },
    Extracting {
        percent: f64,
    },
    /// A setup program or a move into place.
    Installing {
        progress: Option<TransferProgress>,
        /// Which of several setups is running.
        step: Option<String>,
    },
    /// Anything else that takes a while, described for the row.
    Preparing {
        message: String,
        /// Set while it waits on a download that measures itself.
        progress: Option<TransferProgress>,
    },
    Running {
        since: String,
        executable: Option<String>,
        runtime: Option<String>,
    },
    Failed {
        message: String,
        stage: Stage,
    },
}

impl Activity {
    fn is_busy(&self) -> bool {
        !matches!(self, Activity::Failed { .. })
    }

    fn percent(&self) -> Option<f64> {
        match self {
            Activity::Downloading {
                received_bytes,
                total_bytes,
                ..
            } => Some(if *total_bytes > 0 {
                *received_bytes as f64 / *total_bytes as f64 * 100.0
            } else {
                0.0
            }),
            Activity::Extracting { percent } => Some(*percent),
            Activity::Preparing {
                progress: Some(p), ..
            }
            | Activity::Installing {
                progress: Some(p), ..
            } if p.total_bytes > 0 => Some(p.received_bytes as f64 / p.total_bytes as f64 * 100.0),
            _ => None,
        }
    }

    pub fn installing() -> Self {
        Activity::Installing {
            progress: None,
            step: None,
        }
    }

    pub fn preparing(message: impl Into<String>) -> Self {
        Activity::Preparing {
            message: message.into(),
            progress: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum Stage {
    Download,
    Extract,
    Install,
    Launch,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Download => "Download",
            Stage::Extract => "Extract",
            Stage::Install => "Install",
            Stage::Launch => "Launch",
        }
    }
}

/// Work on an installed game, shown on its installed row rather than moving it to Downloads.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum InstalledBusy {
    Preparing {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        progress: Option<TransferProgress>,
    },
    Installing {
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        progress: Option<TransferProgress>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        step: Option<String>,
    },
    Failed {
        message: String,
        /// Says whether the administrator retry reruns the setup or starts the game.
        stage: Stage,
        /// The retry that helps is "as administrator", not a plain retry.
        elevation_required: bool,
    },
}

/// What the UI renders for a game.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum GameState {
    NotInstalled,
    Queued {
        position: usize,
    },
    Downloading {
        received_bytes: u64,
        total_bytes: u64,
        bytes_per_second: f64,
        /// A pause keeps what arrived; without it a resume starts over.
        resumable: bool,
    },
    Paused {
        received_bytes: u64,
        total_bytes: u64,
        resumable: bool,
    },
    Downloaded {
        archive_path: String,
        bytes: u64,
        /// An archive unpacks first; a setup program or game file goes straight to install.
        extractable: bool,
    },
    Extracting {
        percent: f64,
    },
    Extracted {
        path: String,
        setup_candidates: Vec<String>,
        archive_present: bool,
    },
    Installing {
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        progress: Option<TransferProgress>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        step: Option<String>,
    },
    Preparing {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        progress: Option<TransferProgress>,
    },
    Installed {
        path: String,
        executable: Option<String>,
        setup_candidates: Vec<String>,
        staging_setups: Vec<String>,
        staging_present: bool,
        busy: Option<InstalledBusy>,
    },
    Running {
        since: String,
        executable: Option<String>,
        runtime: Option<String>,
    },
    Failed {
        message: String,
        stage: Stage,
        /// Kept so a failed launch still offers Play and the executable picker.
        path: Option<String>,
        executable: Option<String>,
        /// The retry that helps is "as administrator", not a plain retry.
        elevation_required: bool,
    },
}

struct Slot {
    claim: u64,
    activity: Activity,
}

impl Slot {
    fn is_busy(&self) -> bool {
        self.activity.is_busy()
    }
}

/// Why changes to the library are not on disk yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum LibraryProblem {
    /// The file cannot be read, so games are missing too.
    Unreadable,
    Unsaved,
}

#[derive(Default)]
pub struct LibraryState {
    records: RwLock<HashMap<i64, GameRecord>>,
    activity: RwLock<HashMap<i64, Slot>>,
    /// Where records are saved. Unset while they could not be read, so nothing replaces them.
    config_dir: OnceLock<PathBuf>,
    /// The folder of records that could not be read or moved aside yet.
    unread: RwLock<Option<PathBuf>>,
    /// The last save failed, so what is on disk is behind.
    unsaved: AtomicBool,
    writer: tokio::sync::Mutex<()>,
    claims: AtomicU64,
}

pub type SharedLibraryState = Arc<LibraryState>;

/// A game's busy state. Dropping it clears the activity unless it failed or was taken over.
pub struct Claim {
    library: SharedLibraryState,
    game_id: i64,
    id: u64,
    /// A failure to show again afterwards.
    failure: Option<Activity>,
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut activity = write(&self.library.activity);
        let held = |slot: &Slot| slot.claim == self.id && slot.activity.is_busy();
        if !activity.get(&self.game_id).is_some_and(held) {
            return;
        }
        activity.remove(&self.game_id);
        if let Some(failure) = self.failure.take() {
            let slot = Slot {
                claim: 0,
                activity: failure,
            };
            activity.insert(self.game_id, slot);
        }
    }
}

impl LibraryState {
    pub async fn load(&self, config_dir: PathBuf) {
        *write(&self.unread) = Some(config_dir.clone());
        match crate::persist::read_json_map(&config_dir.join(RECORDS_FILE)).await {
            Ok(records) => self.adopt_records(config_dir, records).await,
            Err(e) => tracing::error!("library records left alone, no changes are saved: {e}"),
        }
    }

    /// The records could not be read, so games are missing and changes are not saved.
    pub fn is_unreadable(&self) -> bool {
        read(&self.unread).is_some()
    }

    pub fn problem(&self) -> Option<LibraryProblem> {
        if self.is_unreadable() {
            Some(LibraryProblem::Unreadable)
        } else {
            let unsaved = self.unsaved.load(Ordering::SeqCst);
            unsaved.then_some(LibraryProblem::Unsaved)
        }
    }

    /// Tries again what failed: reading the records, then saving them.
    pub async fn retry(&self) {
        self.retry_load().await;
        if self.problem() == Some(LibraryProblem::Unsaved) {
            self.persist().await;
        }
    }

    /// Tries records that could not be read again, so the next change is made to them.
    async fn retry_load(&self) {
        let Some(dir) = read(&self.unread).clone() else {
            return;
        };
        let file = dir.join(RECORDS_FILE);
        // One quick look first, as every change comes through here.
        match tokio::fs::File::open(&file).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return,
            _ => {}
        }
        if let Ok(records) = crate::persist::read_json_map(&file).await {
            tracing::info!("the library records can be read again");
            self.adopt_records(dir, records).await;
        }
    }

    async fn adopt_records(&self, config_dir: PathBuf, mut records: HashMap<i64, GameRecord>) {
        // The record predates the server's answer about resuming, so ask the files.
        let mut moved = false;
        for partial in records
            .values_mut()
            .filter_map(|r| r.partial_download.as_mut())
        {
            let point =
                gameyfin_core::resume_point(&partial.destination, partial.unpack_into.as_deref())
                    .await;
            let resumable = point.resumable.unwrap_or(partial.resumable);
            moved |= point.at != partial.received_bytes || resumable != partial.resumable;
            partial.received_bytes = point.at;
            partial.resumable = resumable;
        }
        {
            let _writer = self.writer.lock().await;
            // Another caller was first, and may have changed the records since.
            if write(&self.unread).take().is_none() {
                return;
            }
            let _ = self.config_dir.set(config_dir);
            let mut current = write(&self.records);
            for (id, changed) in current.drain() {
                moved = true;
                let record = records.entry(id).or_default();
                *record = with_changes(record, &changed);
            }
            *current = records;
        }
        if moved {
            self.persist().await;
        }
    }

    pub fn local_games(&self, catalog: &std::collections::HashSet<i64>) -> Vec<gameyfin_api::Game> {
        let records = read(&self.records)
            .iter()
            .filter(|(id, _)| !catalog.contains(id))
            .map(|(id, r)| (*id, r.clone()))
            .collect::<Vec<_>>();
        records
            .into_iter()
            .filter_map(|(id, r)| r.local_game(id))
            .collect()
    }

    pub fn paused_ids(&self) -> Vec<i64> {
        let mut ids = read(&self.records)
            .iter()
            .filter_map(|(id, r)| r.partial_download.as_ref().map(|_| *id))
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    }

    pub fn record(&self, game_id: i64) -> GameRecord {
        read(&self.records)
            .get(&game_id)
            .cloned()
            .unwrap_or_default()
    }

    pub async fn update_record(&self, game_id: i64, f: impl FnOnce(&mut GameRecord)) {
        self.retry_load().await;
        f(write(&self.records).entry(game_id).or_default());
        self.persist().await;
    }

    /// Every folder a record points into, to tell adopted folders from strays.
    pub fn tracked_dirs(&self) -> Vec<PathBuf> {
        read(&self.records)
            .values()
            .flat_map(|r| r.download_dirs().chain(r.install_dir.clone()))
            .collect()
    }

    /// Installs a rescan attached that nothing has looked in yet. Busy games are skipped.
    pub fn unadopted_installs(&self) -> Vec<(i64, PathBuf)> {
        let busy: Vec<i64> = read(&self.activity)
            .iter()
            .filter(|(_, slot)| slot.is_busy())
            .map(|(id, _)| *id)
            .collect();
        read(&self.records)
            .iter()
            .filter(|(id, record)| {
                !busy.contains(id) && record.installed_at.is_none() && record.is_installed()
            })
            .filter_map(|(id, record)| {
                let dir = record.install_dir.clone()?;
                let launchable = record
                    .executable
                    .as_ref()
                    .is_some_and(|exe| dir.join(exe).is_file());
                (!launchable).then_some((*id, dir))
            })
            .collect()
    }

    pub fn any_busy(&self) -> bool {
        read(&self.activity).values().any(Slot::is_busy)
    }

    pub fn is_busy(&self, game_id: i64) -> bool {
        read(&self.activity)
            .get(&game_id)
            .is_some_and(Slot::is_busy)
    }

    /// Games whose backup after playing is still waiting for the store.
    pub fn pending_uploads(&self) -> Vec<i64> {
        read(&self.records)
            .iter()
            .filter(|(_, record)| record.saves.upload_pending)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Forgets every game's last synced version, for a store that never held those ids.
    pub async fn forget_synced_save_ids(&self) {
        self.retry_load().await;
        for record in write(&self.records).values_mut() {
            record.saves.last_synced_save_id = None;
        }
        self.persist().await;
    }

    /// Commit the new paths before removing any originals.
    pub async fn commit_move(&self, id: i64, paths: &[(PathBuf, PathBuf)]) -> std::io::Result<()> {
        self.retry_load().await;
        let _writer = self.writer.lock().await;
        let dir = self
            .config_dir
            .get()
            .ok_or_else(|| std::io::Error::other("Library unavailable"))?;
        let mut records = read(&self.records).clone();
        let relocate = |r: &mut GameRecord| {
            let update = |s: &mut String| {
                let mut path = PathBuf::from(&*s);
                remap(&mut path, paths);
                *s = path.to_string_lossy().into_owned();
            };
            r.install_dir = Some(paths[0].1.clone());
            if let Some(path) = &mut r.elevation_program {
                remap(path, paths);
            }
            for path in &mut r.saves.custom_paths {
                update(path);
            }
            for (from, to) in &mut r.save_redirects {
                update(from);
                update(to);
            }
        };
        relocate(records.entry(id).or_default());
        crate::persist::write_json(&dir.join(RECORDS_FILE), &records, false).await?;
        self.unsaved.store(false, Ordering::SeqCst);
        relocate(write(&self.records).entry(id).or_default());
        Ok(())
    }

    /// Snapshots inside the writer lock, so the last write always carries every change.
    async fn persist(&self) {
        let Some(dir) = self.config_dir.get() else {
            return;
        };
        let _writer = self.writer.lock().await;
        let records = read(&self.records).clone();
        let saved = crate::persist::write_json(&dir.join(RECORDS_FILE), &records, false).await;
        if let Err(e) = &saved {
            tracing::error!("could not save library records, trying again later: {e}");
        }
        self.unsaved.store(saved.is_err(), Ordering::SeqCst);
    }

    /// A claim for work the user did not ask for, which leaves a failure they have yet to read.
    pub fn claim_in_background(
        self: &Arc<Self>,
        game_id: i64,
        activity: Activity,
    ) -> Option<Claim> {
        let failure = read(&self.activity)
            .get(&game_id)
            .map(|slot| slot.activity.clone())
            .filter(|activity| !activity.is_busy());
        let mut claim = self.claim(game_id, activity)?;
        claim.failure = failure;
        Some(claim)
    }

    /// Marks a game busy. `None` when it already is.
    pub fn claim(self: &Arc<Self>, game_id: i64, activity: Activity) -> Option<Claim> {
        let mut slots = write(&self.activity);
        if slots.get(&game_id).is_some_and(Slot::is_busy) {
            return None;
        }
        let id = self.claims.fetch_add(1, Ordering::Relaxed) + 1;
        slots.insert(
            game_id,
            Slot {
                claim: id,
                activity,
            },
        );
        Some(Claim {
            library: self.clone(),
            game_id,
            id,
            failure: None,
        })
    }

    /// Replaces the activity, keeping whichever claim holds the game.
    pub fn set_activity(&self, game_id: i64, activity: Activity) {
        let mut slots = write(&self.activity);
        let claim = slots.get(&game_id).map_or(0, |slot| slot.claim);
        slots.insert(game_id, Slot { claim, activity });
    }

    pub fn fail(&self, game_id: i64, stage: Stage, message: impl Into<String>) {
        self.set_activity(
            game_id,
            Activity::Failed {
                message: message.into(),
                stage,
            },
        );
    }

    /// False when the game is neither preparing nor installing.
    pub fn show_progress(&self, game_id: i64, progress: TransferProgress) -> bool {
        let mut slots = write(&self.activity);
        match slots.get_mut(&game_id).map(|slot| &mut slot.activity) {
            Some(
                Activity::Preparing {
                    progress: shown, ..
                }
                | Activity::Installing {
                    progress: shown, ..
                },
            ) => {
                *shown = Some(progress);
                true
            }
            _ => false,
        }
    }

    pub fn clear_activity(&self, game_id: i64) {
        write(&self.activity).remove(&game_id);
    }

    /// Mean progress of everything that measures itself, for the taskbar.
    pub fn overall_progress(&self) -> Option<f64> {
        let slots = read(&self.activity);
        let percents: Vec<f64> = slots
            .values()
            .filter_map(|slot| slot.activity.percent())
            .collect();
        (!percents.is_empty()).then(|| percents.iter().sum::<f64>() / percents.len() as f64)
    }

    /// Live activity wins over what is on disk. Touches the filesystem.
    pub fn state_of(&self, game_id: i64) -> GameState {
        self.state_from(game_id, self.record(game_id))
    }

    pub fn state_from(&self, game_id: i64, record: GameRecord) -> GameState {
        let activity = read(&self.activity)
            .get(&game_id)
            .map(|slot| slot.activity.clone());
        let Some(activity) = activity else {
            return resting_state(record);
        };

        if record.is_installed() {
            if let Some(busy) = busy_for(&activity, &record) {
                return installed_state(record, Some(busy));
            }
        }
        match activity {
            Activity::Downloading {
                received_bytes,
                total_bytes,
                bytes_per_second,
                resumable,
            } => GameState::Downloading {
                received_bytes,
                total_bytes,
                bytes_per_second,
                resumable,
            },
            Activity::Extracting { percent } => GameState::Extracting { percent },
            Activity::Installing { progress, step } => GameState::Installing { progress, step },
            Activity::Preparing { message, progress } => GameState::Preparing { message, progress },
            Activity::Running {
                since,
                executable,
                runtime,
            } => GameState::Running {
                since,
                executable,
                runtime,
            },
            Activity::Failed { message, stage } => GameState::Failed {
                message,
                stage,
                elevation_required: offers_elevation(&record, stage),
                path: record.install_dir.as_deref().map(display),
                executable: record.executable,
            },
        }
    }

    /// Re-attaches `(id) Title` folders found under a games folder. Returns how many.
    pub async fn rescan(&self, library_root: &Path) -> usize {
        self.retry_load().await;
        // Guessing at installs would only compete with what their records say.
        if self.is_unreadable() {
            return 0;
        }
        let root = library_root.to_path_buf();
        let found = crate::error::off_thread(move || scan_root(&root)).await;
        let count = found.len();
        if count == 0 {
            return 0;
        }
        {
            let mut records = write(&self.records);
            for (game_id, found) in found {
                if self.is_busy(game_id) {
                    continue;
                }
                let record = records.entry(game_id).or_default();
                match found {
                    Found::Installed(dir) => {
                        if record
                            .install_dir
                            .as_ref()
                            .is_some_and(|existing| existing != &dir && has_content(existing))
                        {
                            continue;
                        }
                        // An install recorded in another folder says nothing about this one.
                        if record.install_dir.as_ref() != Some(&dir) {
                            record.installed_at = None;
                        }
                        record.install_dir = Some(dir);
                    }
                    Found::Download {
                        archive,
                        bytes,
                        staging,
                    } => {
                        // Another games folder may hold the archive this one lacks.
                        if archive.is_some() || record.existing_archive().is_none() {
                            record.archive_path = archive;
                            record.archive_bytes = bytes;
                        }
                        if let Some((dir, setups)) = staging {
                            record.extracted_dir = Some(dir);
                            record.staging_setups = setups;
                        }
                    }
                }
            }
        }
        self.persist().await;
        count
    }
}

/// `record` with what was changed while it could not be read, which started from an empty one.
fn with_changes(record: &GameRecord, changed: &GameRecord) -> GameRecord {
    use serde_json::Value;
    fn apply(onto: &mut Value, changed: Value, empty: &Value) {
        match (onto, changed) {
            (_, changed) if changed == *empty => {}
            (Value::Object(onto), Value::Object(changed)) => {
                for (key, value) in changed {
                    let empty = empty.get(&key).unwrap_or(&Value::Null);
                    apply(onto.entry(key).or_insert(Value::Null), value, empty);
                }
            }
            (onto, changed) => *onto = changed,
        }
    }
    let json = |record: &GameRecord| serde_json::to_value(record).unwrap_or_default();
    let mut merged = json(record);
    apply(&mut merged, json(changed), &json(&GameRecord::default()));
    let mut merged: GameRecord = serde_json::from_value(merged).unwrap_or_else(|_| record.clone());
    merged.minutes_played = record.minutes_played + changed.minutes_played;
    merged
}

enum Found {
    Installed(PathBuf),
    Download {
        archive: Option<PathBuf>,
        bytes: u64,
        staging: Option<(PathBuf, Vec<String>)>,
    },
}

fn scan_root(root: &Path) -> Vec<(i64, Found)> {
    let layout = gameyfin_core::InstallLayout::new(root);
    let mut found = Vec::new();
    for (dir, installed) in [
        (layout.installs_root(), true),
        (layout.downloads_root(), false),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for path in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            let Some(game_id) = gameyfin_core::InstallLayout::game_id_from_dir(&path) else {
                continue;
            };
            if installed {
                if has_content(&path) {
                    found.push((game_id, Found::Installed(path)));
                }
                continue;
            }
            let archive = finished_download(&path);
            let bytes = archive
                .as_ref()
                .and_then(|a| std::fs::metadata(a).ok())
                .map_or(0, |m| m.len());
            let staged = path.join(EXTRACT_DIR);
            let staging = staged.is_dir().then(|| {
                let setups = scan_download_setups(&staged);
                (staged, setups)
            });
            found.push((
                game_id,
                Found::Download {
                    archive,
                    bytes,
                    staging,
                },
            ));
        }
    }
    found
}

fn resting_state(record: GameRecord) -> GameState {
    if record.is_installed() {
        return installed_state(record, None);
    }
    if let Some(partial) = record.partial_download {
        return GameState::Paused {
            received_bytes: partial.received_bytes,
            total_bytes: partial.total_bytes,
            resumable: partial.resumable,
        };
    }
    if let Some(dir) = record.existing_staging() {
        return GameState::Extracted {
            path: display(&dir),
            archive_present: record.existing_archive().is_some(),
            setup_candidates: record.setup_candidates,
        };
    }
    match record.existing_archive() {
        Some(archive) => GameState::Downloaded {
            extractable: gameyfin_core::classify(&archive).is_ok_and(|p| p.is_archive()),
            archive_path: display(&archive),
            bytes: record.archive_bytes,
        },
        None => GameState::NotInstalled,
    }
}

/// Downloading and extracting stay Downloads-side work even for an installed game.
fn busy_for(activity: &Activity, record: &GameRecord) -> Option<InstalledBusy> {
    match activity {
        Activity::Preparing { message, progress } => Some(InstalledBusy::Preparing {
            message: message.clone(),
            progress: progress.clone(),
        }),
        Activity::Installing { progress, step } => Some(InstalledBusy::Installing {
            progress: progress.clone(),
            step: step.clone(),
        }),
        Activity::Failed {
            message,
            stage: stage @ (Stage::Install | Stage::Launch),
        } => Some(InstalledBusy::Failed {
            message: message.clone(),
            stage: *stage,
            elevation_required: offers_elevation(record, *stage),
        }),
        _ => None,
    }
}

fn offers_elevation(record: &GameRecord, stage: Stage) -> bool {
    match stage {
        Stage::Install => record.elevation_program.is_some(),
        Stage::Launch => record.launch_elevation,
        _ => false,
    }
}

fn installed_state(record: GameRecord, busy: Option<InstalledBusy>) -> GameState {
    let staging_present = record.existing_staging().is_some();
    GameState::Installed {
        path: record
            .install_dir
            .as_deref()
            .map(display)
            .unwrap_or_default(),
        executable: record.executable,
        setup_candidates: record.setup_candidates,
        staging_setups: if staging_present {
            record.staging_setups
        } else {
            Vec::new()
        },
        staging_present,
        busy,
    }
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn has_content(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// The archive in a download folder, skipping partial transfers and torrent metainfo.
fn finished_download(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        let name = path.file_name()?.to_string_lossy();
        let partial = name.ends_with(".gameyfin-part")
            || gameyfin_core::Checkpoint::sidecar_path(&path).exists();
        (path.is_file() && !partial && !gameyfin_core::extract::is_torrent_metainfo(&path))
            .then_some(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gameyfin-ls-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn downloading(received_bytes: u64, total_bytes: u64) -> Activity {
        Activity::Downloading {
            received_bytes,
            total_bytes,
            bytes_per_second: 0.0,
            resumable: true,
        }
    }

    fn elevation_offered(state: &LibraryState, game_id: i64) -> bool {
        match state.state_of(game_id) {
            GameState::Failed {
                elevation_required, ..
            } => elevation_required,
            other => panic!("expected failed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unreadable_records_are_kept_aside_and_cost_only_themselves() {
        let dir = scratch("records-broken");
        let (file, broken) = (dir.join(RECORDS_FILE), dir.join("library.json.broken"));
        let text = r#"{"7":{"minutesPlayed":90},"8":{"minutesPlayed":"many"}}"#;
        std::fs::write(&file, text).unwrap();

        let state = LibraryState::default();
        state.load(dir.clone()).await;
        assert_eq!(state.record(7).minutes_played, 90);
        assert_eq!(state.record(8).minutes_played, 0);
        state.update_record(8, |r| r.minutes_played = 1).await;
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), text);

        // Cut off part way, so nothing in it can be read. The first copy must survive it.
        std::fs::write(&file, &text[..30]).unwrap();
        for _ in 0..2 {
            let state = LibraryState::default();
            state.load(dir.clone()).await;
            assert_eq!(state.record(7).minutes_played, 0);
        }
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), text);
        let second = dir.join("library.json.broken-2");
        assert_eq!(std::fs::read_to_string(second).unwrap(), text[..30]);
        assert!(!dir.join("library.json.broken-3").exists(), "kept once");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn records_that_cannot_be_opened_are_never_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let allow = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let dir = scratch("records-locked");
        let (file, broken) = (dir.join(RECORDS_FILE), dir.join("library.json.broken"));
        let text = r#"{"7":{"minutesPlayed":90,"saves":{"customPaths":["/saves"]}}}"#;
        std::fs::write(&file, text).unwrap();
        allow(&file, 0o000);

        // It cannot be moved aside either, so nothing may be saved over it.
        allow(&dir, 0o500);
        let state = LibraryState::default();
        state.load(dir.clone()).await;
        assert!(state.is_unreadable());
        allow(&dir, 0o700);
        let args = |text: &str| {
            let text = text.to_string();
            move |r: &mut GameRecord| r.launch_arguments = text
        };
        state.update_record(7, args("-first")).await;
        state.update_record(7, |r| r.minutes_played += 5).await;
        state.update_record(8, args("-other")).await;
        allow(&file, 0o600);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);

        // Once it can be read, changes made before and after that are both kept.
        state
            .update_record(7, |r| r.installer_arguments = "/S".into())
            .await;
        assert!(!state.is_unreadable());
        let reloaded = LibraryState::default();
        reloaded.load(dir.clone()).await;
        let seven = reloaded.record(7);
        assert_eq!(seven.minutes_played, 95);
        assert_eq!(seven.launch_arguments, "-first");
        assert_eq!(seven.installer_arguments, "/S");
        assert_eq!(seven.saves.custom_paths, ["/saves"]);
        assert_eq!(reloaded.record(8).launch_arguments, "-other");

        // Read access can come back before write access: nothing counts as saved until it is.
        allow(&file, 0o000);
        allow(&dir, 0o500);
        let state = LibraryState::default();
        state.load(dir.clone()).await;
        state.update_record(7, args("-second")).await;
        assert_eq!(state.problem(), Some(LibraryProblem::Unreadable));
        allow(&file, 0o600);
        state.retry().await;
        assert_eq!(state.record(7).minutes_played, 95);
        assert_eq!(state.problem(), Some(LibraryProblem::Unsaved));
        allow(&dir, 0o700);
        state.retry().await;
        assert_eq!(state.problem(), None);
        let reloaded = LibraryState::default();
        reloaded.load(dir.clone()).await;
        assert_eq!(reloaded.record(7).launch_arguments, "-second");

        // The same for a save that fails later on.
        allow(&dir, 0o500);
        reloaded.update_record(7, args("-third")).await;
        assert_eq!(reloaded.problem(), Some(LibraryProblem::Unsaved));
        allow(&dir, 0o700);
        reloaded.retry().await;
        assert_eq!(reloaded.problem(), None);
        let again = LibraryState::default();
        again.load(dir.clone()).await;
        assert_eq!(again.record(7).launch_arguments, "-third");

        // Where it can be moved, each one is kept beside those before it.
        for (name, minutes) in [("library.json.broken", 90), ("library.json.broken-2", 0)] {
            let text = format!(r#"{{"7":{{"minutesPlayed":{minutes}}}}}"#);
            std::fs::write(&file, &text).unwrap();
            allow(&file, 0o000);
            let state = LibraryState::default();
            state.load(dir.clone()).await;
            state.update_record(8, |r| r.minutes_played = 1).await;
            allow(&dir.join(name), 0o600);
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), text);
        }
        let first = std::fs::read_to_string(&broken).unwrap();
        assert!(first.contains("90"), "{first}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn only_a_refused_install_offers_the_administrator_retry() {
        let state = LibraryState::default();
        state
            .update_record(7, |r| {
                r.elevation_program = Some(PathBuf::from("setup.exe"))
            })
            .await;
        state.fail(7, Stage::Install, "needs administrator");
        assert!(elevation_offered(&state, 7));

        state.fail(7, Stage::Download, "connection reset");
        assert!(!elevation_offered(&state, 7));

        state.fail(8, Stage::Install, "exit code 1");
        assert!(!elevation_offered(&state, 8));

        // A game that would not start without the rights gets the same way out.
        state.update_record(9, |r| r.launch_elevation = true).await;
        state.fail(9, Stage::Launch, "needs administrator");
        assert!(elevation_offered(&state, 9));
        state.fail(9, Stage::Install, "exit code 1");
        assert!(!elevation_offered(&state, 9));
    }

    #[tokio::test]
    async fn work_on_an_installed_game_keeps_it_installed() {
        let dir = scratch("busy");
        std::fs::write(dir.join("game.exe"), b"x").unwrap();
        let state = LibraryState::default();
        state
            .update_record(4, |r| {
                r.install_dir = Some(dir.clone());
                r.executable = Some("game.exe".into());
            })
            .await;

        state.set_activity(4, Activity::preparing("Setting up Wine"));
        assert!(matches!(
            state.state_of(4),
            GameState::Installed {
                busy: Some(InstalledBusy::Preparing { .. }),
                executable: Some(_),
                ..
            }
        ));
        state.set_activity(4, Activity::installing());
        assert!(matches!(
            state.state_of(4),
            GameState::Installed {
                busy: Some(InstalledBusy::Installing { .. }),
                ..
            }
        ));
        state.fail(4, Stage::Install, "exit code 1");
        assert!(matches!(
            state.state_of(4),
            GameState::Installed {
                busy: Some(InstalledBusy::Failed { .. }),
                ..
            }
        ));
        state
            .update_record(4, |r| r.elevation_program = Some(dir.join("setup.exe")))
            .await;
        state.fail(4, Stage::Install, "needs administrator");
        // Installed reruns setups too, so it needs the same way out as Downloads.
        assert!(matches!(
            state.state_of(4),
            GameState::Installed {
                busy: Some(InstalledBusy::Failed {
                    elevation_required: true,
                    ..
                }),
                ..
            }
        ));
        state.set_activity(4, downloading(1, 9));
        assert!(matches!(state.state_of(4), GameState::Downloading { .. }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_partial_download_rests_as_paused_until_it_resumes() {
        let state = LibraryState::default();
        state
            .update_record(1, |r| {
                r.partial_download = Some(PartialDownload {
                    destination: PathBuf::from("/library/Gameyfin/Downloads/(1) A/A"),
                    unpack_into: None,
                    received_bytes: 4,
                    total_bytes: 9,
                    resumable: true,
                })
            })
            .await;
        assert!(matches!(
            state.state_of(1),
            GameState::Paused {
                received_bytes: 4,
                total_bytes: 9,
                resumable: true
            }
        ));

        state.set_activity(1, downloading(5, 9));
        assert!(matches!(state.state_of(1), GameState::Downloading { .. }));
    }

    #[tokio::test]
    async fn a_restart_shows_where_a_quit_download_will_resume() {
        let dir = scratch("quit-download");
        let destination = dir.join("A.zip");
        std::fs::write(&destination, [0u8; 40]).unwrap();
        gameyfin_core::Checkpoint::new(Some(100), Some("\"v1\"".into()), None)
            .save(&destination)
            .await
            .unwrap();

        // Quitting kills the task, so the record keeps the position it started from.
        let before = LibraryState::default();
        before.load(dir.clone()).await;
        before
            .update_record(1, |r| {
                r.partial_download = Some(PartialDownload {
                    destination: destination.clone(),
                    unpack_into: None,
                    received_bytes: 0,
                    total_bytes: 100,
                    // Recorded at the start, before the server answered.
                    resumable: false,
                })
            })
            .await;

        let after = LibraryState::default();
        after.load(dir).await;
        assert!(matches!(
            after.state_of(1),
            GameState::Paused {
                received_bytes: 40,
                total_bytes: 100,
                resumable: true,
            }
        ));
    }

    #[tokio::test]
    async fn resting_states_follow_what_is_on_disk() {
        let dir = scratch("resting");
        let state = LibraryState::default();
        assert!(matches!(state.state_of(1), GameState::NotInstalled));

        let archive = dir.join("game.zip");
        std::fs::write(&archive, b"x").unwrap();
        state
            .update_record(1, |r| r.archive_path = Some(archive.clone()))
            .await;
        // Named .zip but not one, so the file's bytes decide, not its name.
        assert!(matches!(
            state.state_of(1),
            GameState::Downloaded {
                extractable: false,
                ..
            }
        ));
        std::fs::write(&archive, b"PK\x03\x04rest").unwrap();
        assert!(matches!(
            state.state_of(1),
            GameState::Downloaded {
                extractable: true,
                ..
            }
        ));

        let staged = dir.join(EXTRACT_DIR);
        std::fs::create_dir_all(&staged).unwrap();
        state
            .update_record(1, |r| r.extracted_dir = Some(staged.clone()))
            .await;
        assert!(matches!(
            state.state_of(1),
            GameState::Extracted {
                archive_present: true,
                ..
            }
        ));

        let installed = dir.join("installed");
        std::fs::create_dir_all(&installed).unwrap();
        state
            .update_record(1, |r| {
                r.install_dir = Some(installed.clone());
                r.staging_setups = vec!["dlc/setup.exe".into()];
            })
            .await;
        assert!(
            matches!(state.state_of(1), GameState::Extracted { .. }),
            "an empty install folder is not an install"
        );

        std::fs::write(installed.join("game.exe"), b"x").unwrap();
        assert!(matches!(
            state.state_of(1),
            GameState::Installed { staging_present: true, ref staging_setups, .. } if staging_setups.len() == 1
        ));

        std::fs::remove_dir_all(&staged).unwrap();
        assert!(matches!(
            state.state_of(1),
            GameState::Installed { staging_present: false, ref staging_setups, .. } if staging_setups.is_empty()
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn work_in_the_background_leaves_an_unread_failure() {
        let state = Arc::new(LibraryState::default());
        state.fail(5, Stage::Launch, "boom");
        let claim = state
            .claim_in_background(5, Activity::preparing("x"))
            .unwrap();
        assert!(state.is_busy(5));
        assert!(state.claim(5, Activity::installing()).is_none());
        drop(claim);
        assert!(!state.is_busy(5));
        assert!(
            matches!(state.state_of(5), GameState::Failed { message, .. } if message == "boom")
        );

        drop(
            state
                .claim_in_background(6, Activity::preparing("x"))
                .unwrap(),
        );
        assert!(matches!(state.state_of(6), GameState::NotInstalled));
    }

    #[test]
    fn every_activity_but_a_failure_is_busy() {
        let state = Arc::new(LibraryState::default());
        for activity in [
            downloading(1, 2),
            Activity::Extracting { percent: 1.0 },
            Activity::installing(),
            Activity::preparing("x"),
        ] {
            state.set_activity(5, activity);
            assert!(state.claim(5, Activity::installing()).is_none());
        }
        state.fail(5, Stage::Download, "boom");
        assert!(state.claim(5, Activity::installing()).is_some());
    }

    #[test]
    fn a_dropped_claim_clears_busy_state_but_keeps_a_failure() {
        let state = Arc::new(LibraryState::default());
        drop(state.claim(1, Activity::installing()).unwrap());
        assert!(matches!(state.state_of(1), GameState::NotInstalled));

        let claim = state.claim(1, Activity::installing()).unwrap();
        state.set_activity(1, Activity::preparing("still mine"));
        state.fail(1, Stage::Install, "boom");
        drop(claim);
        assert!(matches!(state.state_of(1), GameState::Failed { .. }));
    }

    #[test]
    fn a_stale_claim_does_not_clear_a_newer_one() {
        let state = Arc::new(LibraryState::default());
        let old = state.claim(1, Activity::installing()).unwrap();
        state.clear_activity(1);
        let _new = state.claim(1, downloading(0, 0)).unwrap();
        drop(old);
        assert!(
            state.claim(1, Activity::installing()).is_none(),
            "the newer claim still holds"
        );
    }

    #[tokio::test]
    async fn records_round_trip_through_disk() {
        let dir = scratch("roundtrip");
        let state = LibraryState::default();
        state.load(dir.clone()).await;
        state
            .update_record(7, |r| {
                r.executable = Some("Celeste.exe".into());
                r.minutes_played = 42;
            })
            .await;

        let reloaded = LibraryState::default();
        reloaded.load(dir.clone()).await;
        assert_eq!(reloaded.record(7).minutes_played, 42);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_install_shows_progress_only_while_it_runs() {
        let state = LibraryState::default();
        let progress = |received_bytes, total_bytes| TransferProgress {
            received_bytes,
            total_bytes,
            bytes_per_second: 1.0,
        };
        state.set_activity(3, Activity::installing());
        assert!(state.show_progress(3, progress(30, 0)));
        assert_eq!(
            state.overall_progress(),
            None,
            "a setup program knows no total"
        );
        assert!(matches!(
            state.state_of(3),
            GameState::Installing {
                progress: Some(_),
                ..
            }
        ));

        assert!(state.show_progress(3, progress(30, 120)));
        assert_eq!(state.overall_progress(), Some(25.0));

        state.fail(3, Stage::Install, "boom");
        assert!(!state.show_progress(3, progress(60, 120)));
    }

    #[test]
    fn taskbar_progress_averages_what_measures_itself() {
        let state = LibraryState::default();
        assert_eq!(state.overall_progress(), None);
        state.set_activity(1, downloading(25, 100));
        state.set_activity(2, Activity::Extracting { percent: 75.0 });
        state.set_activity(3, Activity::installing());
        assert_eq!(state.overall_progress(), Some(50.0));

        state.set_activity(1, downloading(900, 0));
        assert_eq!(
            state.overall_progress(),
            Some(37.5),
            "unknown size reads as 0%"
        );

        state.clear_activity(1);
        state.clear_activity(2);
        assert_eq!(state.overall_progress(), None);
    }

    #[tokio::test]
    async fn installs_a_rescan_attaches_are_offered_for_adoption_once() {
        let root = scratch("adopt");
        let layout = gameyfin_core::InstallLayout::new(&root);
        for (id, title) in [(1, "Found"), (2, "Launchable"), (3, "Adopted")] {
            let dir = layout.install_dir(id, title);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("game.exe"), b"x").unwrap();
        }

        let state = LibraryState::default();
        // Installed elsewhere before, the games folder now points here.
        state
            .update_record(1, |r| r.installed_at = Some("2026-01-01T00:00:00Z".into()))
            .await;
        state
            .update_record(2, |r| r.executable = Some("game.exe".into()))
            .await;
        state.rescan(&root).await;
        let dir3 = layout.install_dir(3, "Adopted");
        state
            .update_record(3, |r| r.installed_at = Some("2026-01-01T00:00:00Z".into()))
            .await;
        state.set_activity(3, Activity::installing());
        state.rescan(&root).await;

        let found: Vec<i64> = state
            .unadopted_installs()
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(
            vec![1],
            found,
            "only the one with nothing to launch and no install here"
        );
        assert_eq!(Some(dir3), state.record(3).install_dir);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn a_rescan_skips_partial_downloads_and_empty_installs() {
        let root = scratch("rescan");
        let layout = gameyfin_core::InstallLayout::new(&root);

        let finished = layout.downloads_dir(1, "Done");
        std::fs::create_dir_all(&finished).unwrap();
        std::fs::write(finished.join("done.zip"), b"zip").unwrap();

        let partial = layout.downloads_dir(2, "Partial");
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join("half.zip"), b"zi").unwrap();
        std::fs::write(partial.join("half.zip.gameyfin-part"), b"{}").unwrap();

        std::fs::create_dir_all(layout.install_dir(3, "Empty")).unwrap();

        let state = LibraryState::default();
        assert_eq!(state.rescan(&root).await, 2);
        assert!(state.record(1).archive_path.is_some());
        assert!(state.record(2).archive_path.is_none());
        assert!(state.record(3).install_dir.is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
