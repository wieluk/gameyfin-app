//! Copies saves between stores. Never deletes, and never puts an old save above a newer one.

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;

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

/// Copies every game's newest save, or all of them with `all_versions`.
pub async fn migrate<F>(
    source: &dyn SaveStore,
    destination: &dyn SaveStore,
    scratch: &Path,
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

        let steps = plan(&versions, &existing, destination.keeps(), all_versions);
        let mut game = GameCopy {
            source,
            destination,
            scratch,
            game_id,
            newest: existing.into_iter().next().map(|v| v.id),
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
fn plan<'a>(
    versions: &'a [SaveVersion],
    existing: &[SaveVersion],
    keeps: Option<usize>,
    all_versions: bool,
) -> Vec<Step<'a>> {
    let same =
        |a: &SaveVersion, b: &SaveVersion| a.content_hash.eq_ignore_ascii_case(&b.content_hash);
    let current = existing.first();
    // A version of the source is the current save there, so only what followed it is newer.
    let caught_up = current.and_then(|current| versions.iter().position(|v| same(v, current)));

    let mut steps = Vec::new();
    // The source's ids as the destination knows them, so a save still names what it was built on.
    let mut renamed: HashMap<&str, String> = HashMap::new();
    let mut floor = 0;
    for (index, version) in versions.iter().enumerate().rev() {
        let written = written_at(version);
        let after_current = match (current, caught_up) {
            (None, _) => true,
            (_, Some(position)) => index < position,
            (Some(current), None) => written > written_at(current),
        };
        let copy = existing
            .iter()
            .find(|v| v.id == version.id && same(v, version))
            // Older content that came back on top is a new save, though its bytes are known.
            .or_else(|| {
                let returned = after_current && written > current.and_then(written_at);
                existing.iter().find(|v| !returned && same(v, version))
            });
        if let Some(copy) = copy {
            // Later versions go above it, unless it stands for a later one with the same bytes.
            if !versions[..index].iter().any(|later| same(later, version)) {
                renamed.insert(&version.id, copy.id.clone());
                floor = floor.max(id_millis(&copy.id).unwrap_or(0));
            }
            steps.push(Step::Present {
                id: copy.id.clone(),
                lock: version.locked && !copy.locked,
            });
            continue;
        }
        if keeps.is_none() {
            steps.push(if after_current {
                Step::Upload(version)
            } else {
                Step::Older
            });
            continue;
        }

        let mut millis = written.unwrap_or(0).max(floor + 1);
        let id = loop {
            let id = version_id(millis, version.installation_id.as_deref());
            // An id is a file name, and one from a store must not steer a write.
            let id = safe_id(&id);
            if !existing.iter().any(|v| v.id == id) {
                break id;
            }
            millis += 1;
        };
        floor = millis;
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

    if !all_versions {
        steps = steps.pop().into_iter().collect();
    }
    if let Some(keeps) = keeps {
        drop_unkept(&mut steps, existing, keeps);
    }
    steps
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
