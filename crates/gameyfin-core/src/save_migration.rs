//! Copies saves between stores. Never deletes, and never puts an old save above a newer one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::save_store::{id_millis, safe_id, version_id, SaveStore, StoreResult};
use gameyfin_api::saves::{SaveVersion, UploadMetadata, UploadOutcome};
use gameyfin_api::ApiError;

/// Enough problems to see the pattern, not so many that one broken store floods the UI.
const MAX_PROBLEMS: usize = 20;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MigrationSummary {
    /// Games the source held anything for.
    pub games: usize,
    pub copied: usize,
    /// Already at the destination, byte for byte.
    pub skipped: usize,
    /// Left out: older than the destination's newest save, or than what it keeps.
    pub older: usize,
    pub failed: usize,
    pub bytes: u64,
    pub problems: Vec<String>,
}

impl MigrationSummary {
    fn note(&mut self, problem: String) {
        self.failed += 1;
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(problem);
        }
    }
}

/// The copy last made of each game on a server, which dates it by the upload. Without the
/// original's date, the saves that followed it would look older than their own predecessor.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Copies {
    /// By store, then by game.
    stores: BTreeMap<String, BTreeMap<i64, Copied>>,
    #[serde(skip)]
    file: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
struct Copied {
    id: String,
    /// When the original was saved, in epoch millis.
    written: u64,
}

impl Copies {
    /// Starts empty when unreadable, which only leaves more out as older.
    async fn load(file: &Path) -> Self {
        let text = tokio::fs::read(file).await.unwrap_or_default();
        let mut copies: Self = serde_json::from_slice(&text).unwrap_or_default();
        copies.file = file.to_path_buf();
        copies
    }

    async fn record(&mut self, store: &str, game_id: i64, id: &str, original: &SaveVersion) {
        let games = self.stores.entry(store.to_string()).or_default();
        let Some(written) = written_at(original) else {
            games.remove(&game_id);
            return;
        };
        let id = id.to_string();
        games.insert(game_id, Copied { id, written });
        // Beside it first, so a crash cannot leave half a file.
        let partial = self.file.with_extension("tmp");
        let written = match serde_json::to_vec(self) {
            Ok(text) => match tokio::fs::write(&partial, text).await {
                Ok(()) => tokio::fs::rename(&partial, &self.file).await,
                Err(e) => Err(e),
            },
            Err(e) => Err(e.into()),
        };
        if let Err(e) = written {
            tracing::warn!(game_id, error = %e, "could not record a copied save");
        }
    }

    /// When the content of a store's current save was made, which for a copy is not its date.
    fn written(&self, store: &str, game_id: i64, current: &SaveVersion) -> Option<u64> {
        let copy = self.stores.get(store).and_then(|games| games.get(&game_id));
        copy.filter(|copy| copy.id == current.id)
            .map(|copy| copy.written)
            .or_else(|| written_at(current))
    }
}

/// Copies every game's newest save, or all of them with `all_versions`. `copies` is the file
/// that remembers them for the next run.
pub async fn migrate<F>(
    source: &dyn SaveStore,
    destination: &dyn SaveStore,
    scratch: &Path,
    copies: &Path,
    all_versions: bool,
    mut on_progress: F,
) -> StoreResult<MigrationSummary>
where
    F: FnMut(usize, usize),
{
    let games = source.games().await?;
    let mut summary = MigrationSummary {
        games: games.len(),
        ..Default::default()
    };

    tokio::fs::create_dir_all(scratch)
        .await
        .map_err(|e| ApiError::Other(format!("could not prepare a working folder: {e}")))?;

    let mut copies = Copies::load(copies).await;
    let store = destination.describe();
    for (index, game_id) in games.iter().copied().enumerate() {
        on_progress(index, games.len());

        let versions = match source.list(game_id).await {
            Ok(versions) => versions,
            Err(e) => {
                summary.note(format!("Could not read game {game_id}: {e}"));
                continue;
            }
        };
        let existing = match destination.list(game_id).await {
            Ok(existing) => existing,
            Err(e) => {
                summary.note(format!("Could not read the destination for {game_id}: {e}"));
                continue;
            }
        };

        let reached = existing
            .first()
            .map(|current| copies.written(&store, game_id, current));
        let steps = plan(
            &versions,
            &existing,
            reached,
            destination.keeps(),
            all_versions,
        );
        let mut game = GameCopy {
            source,
            destination,
            scratch,
            game_id,
            newest: existing.into_iter().next().map(|v| v.id),
            copies: &mut copies,
        };
        for step in steps {
            match game.take(step, &mut summary).await {
                Ok(()) => {}
                Err(Problem::Version(problem)) => summary.note(problem),
                // Another PC got in between, so nothing older may go on top any more.
                Err(Problem::Overtaken) => {
                    summary.note(format!(
                        "Game {game_id} got a newer save while copying. Copy again to continue."
                    ));
                    break;
                }
            }
        }
    }

    on_progress(games.len(), games.len());
    let _ = tokio::fs::remove_dir_all(scratch).await;
    Ok(summary)
}

/// What becomes of one version of the source.
#[derive(Debug, PartialEq)]
enum Step<'a> {
    /// There already, under this id. `lock` when only the source protects it.
    Present {
        id: String,
        lock: bool,
    },
    Older,
    /// Uploaded as the newest save, for a store that dates saves itself.
    Upload(&'a SaveVersion),
    /// Put in its place in the destination's history.
    Insert {
        from: &'a SaveVersion,
        to: Box<SaveVersion>,
    },
}

/// Decides per version, oldest first. Both lists are newest first; `keeps` as the store says.
/// `reached` is when the destination's current save was made, if it has one.
fn plan<'a>(
    versions: &'a [SaveVersion],
    existing: &[SaveVersion],
    reached: Option<Option<u64>>,
    keeps: Option<usize>,
    all_versions: bool,
) -> Vec<Step<'a>> {
    let versions = if all_versions {
        versions
    } else {
        &versions[..versions.len().min(1)]
    };
    let current = existing.first();
    // Until a newer save is put above it.
    let mut on_top = true;

    let mut steps = Vec::new();
    // The source's ids as the destination knows them, so a save still names what it was built on.
    let mut renamed: HashMap<&str, String> = HashMap::new();
    let mut taken: HashSet<String> = existing.iter().map(|v| v.id.clone()).collect();
    let mut top = current.and_then(|v| id_millis(&v.id)).unwrap_or(0);
    for (index, version) in versions.iter().enumerate().rev() {
        let written = written_at(version);
        let newer = reached.is_none_or(|reached| written > reached);
        // A newer save counts as there only on top: a player can return to older content.
        let known = |held: &&SaveVersion| {
            same(held, version) && (!newer || on_top && current.is_some_and(|v| v.id == held.id))
        };
        let copy = existing
            .iter()
            .find(|v| v.id == version.id && same(v, version))
            .or_else(|| existing.iter().rev().find(known));
        if let Some(copy) = copy {
            // Unless it stands for a later version with the same bytes.
            if !versions[..index].iter().any(|later| same(later, version)) {
                renamed.insert(&version.id, copy.id.clone());
            }
            steps.push(Step::Present {
                id: copy.id.clone(),
                lock: version.locked && !copy.locked,
            });
            continue;
        }
        on_top &= !newer;
        if keeps.is_none() {
            steps.push(if newer {
                Step::Upload(version)
            } else {
                Step::Older
            });
            continue;
        }

        let mut millis = written.unwrap_or(0);
        if newer {
            millis = millis.max(top + 1);
            top = millis;
        }
        let id = loop {
            // An id is a file name, and one from a store must not steer a write.
            let id = safe_id(&version_id(millis, version.installation_id.as_deref()));
            if taken.insert(id.clone()) {
                break id;
            }
            millis += 1;
        };
        // Whatever its date says, an older save never becomes the current one.
        if !newer && current.is_some_and(|current| id >= current.id) {
            steps.push(Step::Older);
            continue;
        }
        let base = version.base_save_id.as_deref();
        let to = SaveVersion {
            base_save_id: base.map(|b| renamed.get(b).cloned().unwrap_or_else(|| b.to_string())),
            id: id.clone(),
            ..version.clone()
        };
        renamed.insert(&version.id, id);
        steps.push(Step::Insert {
            from: version,
            to: Box::new(to),
        });
    }

    if let Some(keeps) = keeps {
        drop_unkept(&mut steps, existing, keeps);
    }
    steps
}

fn same(a: &SaveVersion, b: &SaveVersion) -> bool {
    a.content_hash.eq_ignore_ascii_case(&b.content_hash)
}

/// Leaves out what the next cleanup would delete again, or every run would copy it anew.
fn drop_unkept(steps: &mut [Step], existing: &[SaveVersion], keeps: usize) {
    let mut unlocked: Vec<String> = existing
        .iter()
        .chain(steps.iter().filter_map(|step| match step {
            Step::Insert { to, .. } => Some(to.as_ref()),
            _ => None,
        }))
        .filter(|v| !v.locked)
        .map(|v| v.id.clone())
        .collect();
    unlocked.sort_unstable_by(|a, b| b.cmp(a));
    let Some(oldest_kept) = unlocked.get(keeps - 1) else {
        return;
    };
    for step in steps {
        if matches!(step, Step::Insert { to, .. } if !to.locked && to.id < *oldest_kept) {
            *step = Step::Older;
        }
    }
}

/// When a version was saved: a folder's id says so, a server gives a date.
fn written_at(version: &SaveVersion) -> Option<u64> {
    id_millis(&version.id).or_else(|| {
        let rfc3339 = &time::format_description::well_known::Rfc3339;
        let at = time::OffsetDateTime::parse(version.created_at.as_deref()?, rfc3339).ok()?;
        u64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()
    })
}

enum Problem {
    /// This version could not be copied. The others still can.
    Version(String),
    Overtaken,
}

/// Copies one game's versions.
struct GameCopy<'a> {
    source: &'a dyn SaveStore,
    destination: &'a dyn SaveStore,
    scratch: &'a Path,
    game_id: i64,
    /// The destination's newest save as far as this run knows.
    newest: Option<String>,
    copies: &'a mut Copies,
}

impl GameCopy<'_> {
    async fn take(
        &mut self,
        step: Step<'_>,
        summary: &mut MigrationSummary,
    ) -> Result<(), Problem> {
        let version = match &step {
            Step::Present { id, lock } => {
                summary.skipped += 1;
                return if *lock { self.lock(id).await } else { Ok(()) };
            }
            Step::Older => {
                summary.older += 1;
                return Ok(());
            }
            Step::Upload(version) => version,
            Step::Insert { from, .. } => from,
        };

        // The id came from the source store, so it is not a name to build a path from.
        let archive = self
            .scratch
            .join(format!("{}-{}.zip", self.game_id, safe_id(&version.id)));
        let copied = match self.fetch(version, &archive).await {
            Ok(()) => self.store(&step, version, &archive).await,
            Err(problem) => Err(problem),
        };
        let _ = tokio::fs::remove_file(&archive).await;
        if copied? {
            summary.copied += 1;
            summary.bytes += version.size_bytes;
        } else {
            summary.skipped += 1;
        }
        // After counting: a copy that could not be locked is a copy all the same.
        match step {
            Step::Upload(version) if version.locked => match self.newest.clone() {
                Some(id) => self.lock(&id).await,
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }

    async fn fetch(&self, version: &SaveVersion, archive: &Path) -> Result<(), Problem> {
        let game_id = self.game_id;
        let id = &version.id;
        let failed =
            |e: String| Problem::Version(format!("Could not download {id} of {game_id}: {e}"));
        self.source
            .fetch(game_id, id, archive)
            .await
            .map_err(|e| failed(e.to_string()))?;
        // A folder still syncing holds half a file, which would count as copied from then on.
        let hash = gameyfin_api::hash_file(archive)
            .await
            .map_err(|e| failed(e.to_string()))?;
        if !hash.eq_ignore_ascii_case(&version.content_hash) {
            return Err(failed("the file is damaged or still being synced".into()));
        }
        Ok(())
    }

    /// Whether it was stored, rather than there already.
    async fn store(
        &mut self,
        step: &Step<'_>,
        version: &SaveVersion,
        archive: &Path,
    ) -> Result<bool, Problem> {
        let game_id = self.game_id;
        let failed = |e: ApiError| {
            Problem::Version(format!("Could not upload {} of {game_id}: {e}", version.id))
        };
        if let Step::Insert { to, .. } = step {
            return self
                .destination
                .insert(game_id, archive, to)
                .await
                .map(|()| true)
                .map_err(failed);
        }

        let metadata = UploadMetadata {
            content_hash: version.content_hash.clone(),
            platform: version.platform.clone(),
            installation_id: version.installation_id.clone(),
            device_name: version.device_name.clone(),
            ludusavi_title: version.ludusavi_title.clone(),
            // Not forced, so a save another PC uploads meanwhile is not buried.
            base_save_id: self.newest.clone(),
            force: false,
        };
        match self.destination.upload(game_id, archive, &metadata).await {
            Ok(UploadOutcome::Stored(stored)) => {
                let store = self.destination.describe();
                self.copies
                    .record(&store, game_id, &stored.id, version)
                    .await;
                self.newest = Some(stored.id);
                Ok(true)
            }
            Ok(UploadOutcome::Unchanged) => Ok(false),
            Ok(UploadOutcome::Conflict { .. }) => Err(Problem::Overtaken),
            Err(e) => Err(failed(e)),
        }
    }

    async fn lock(&self, id: &str) -> Result<(), Problem> {
        let game_id = self.game_id;
        self.destination
            .set_locked(game_id, id, true)
            .await
            .map_err(|e| {
                Problem::Version(format!(
                    "Could not protect {id} of {game_id} from cleanup: {e}"
                ))
            })
    }
}
