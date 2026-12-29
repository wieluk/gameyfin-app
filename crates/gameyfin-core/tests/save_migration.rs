//! Migrating between folder stores, and to and from a store that dates saves itself.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

use async_trait::async_trait;
use gameyfin_api::saves::{SaveVersion, UploadMetadata, UploadOutcome};
use gameyfin_api::{hash_file, ApiError};
use gameyfin_core::save_migration::{migrate, MigrationSummary};
use gameyfin_core::save_store::{FolderStore, SaveStore, StoreResult};
use gameyfin_core::save_sync::{decide, LocalSaveState, SaveSyncState, ThisPc};
use gameyfin_saves::SavePlatform;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gameyfin-migrate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Uploads one version and returns its id.
async fn put(store: &dyn SaveStore, dir: &Path, game_id: i64, body: &str) -> String {
    let file = dir.join("upload.zip");
    std::fs::write(&file, body).unwrap();
    let metadata = UploadMetadata {
        content_hash: hash_file(&file).await.unwrap(),
        platform: "WINDOWS".into(),
        installation_id: Some("device-a".into()),
        device_name: Some("desktop".into()),
        ludusavi_title: Some("Celeste".into()),
        base_save_id: None,
        force: true,
    };
    match store.upload(game_id, &file, &metadata).await.unwrap() {
        UploadOutcome::Stored(v) => v.id,
        other => panic!("expected a stored version, got {other:?}"),
    }
}

/// What a store holds for game 42, newest first.
async fn bodies(store: &dyn SaveStore, dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for version in store.list(42).await.unwrap() {
        let file = dir.join("read.zip");
        store.fetch(42, &version.id, &file).await.unwrap();
        found.push(std::fs::read_to_string(&file).unwrap());
    }
    found
}

async fn copy(from: &dyn SaveStore, to: &dyn SaveStore, dir: &Path, all: bool) -> MigrationSummary {
    migrate(
        from,
        to,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        all,
        |_, _| {},
    )
    .await
    .unwrap()
}

/// Files every upload as the newest and dates it itself, like a Gameyfin server.
struct ServerLike {
    held: Mutex<Vec<(SaveVersion, Vec<u8>)>>,
    now: AtomicI64,
    /// Uploads that go through before the connection drops.
    works_for: AtomicUsize,
}

impl ServerLike {
    fn new() -> Self {
        Self {
            held: Mutex::default(),
            // Well past any test's own clock, as an upload is later than the save it copies.
            now: AtomicI64::new(4_000_000_000),
            works_for: AtomicUsize::new(usize::MAX),
        }
    }
}

#[async_trait]
impl SaveStore for ServerLike {
    async fn list(&self, _game_id: i64) -> StoreResult<Vec<SaveVersion>> {
        let held = self.held.lock().unwrap();
        Ok(held.iter().rev().map(|(v, _)| v.clone()).collect())
    }

    async fn upload(
        &self,
        game_id: i64,
        archive: &Path,
        metadata: &UploadMetadata,
    ) -> StoreResult<UploadOutcome> {
        let mut held = self.held.lock().unwrap();
        if let Some((newest, _)) = held.last() {
            if newest.content_hash == metadata.content_hash {
                return Ok(UploadOutcome::Unchanged);
            }
            if !metadata.force && Some(&newest.id) != metadata.base_save_id.as_ref() {
                return Ok(UploadOutcome::Conflict {
                    remote: Box::new(newest.clone()),
                    base_save_id: metadata.base_save_id.clone(),
                });
            }
        }
        if self.works_for.load(SeqCst) == 0 {
            return Err(ApiError::Other("connection lost".into()));
        }
        self.works_for.fetch_sub(1, SeqCst);
        let at = time::OffsetDateTime::from_unix_timestamp(self.now.fetch_add(1, SeqCst)).unwrap();
        let version: SaveVersion = serde_json::from_value(serde_json::json!({
            "id": held.len() + 1, "gameId": game_id, "sizeBytes": 1,
            "contentHash": metadata.content_hash, "installationId": metadata.installation_id,
            "createdAt": at.format(&time::format_description::well_known::Rfc3339).unwrap(),
        }))
        .unwrap();
        held.push((version.clone(), std::fs::read(archive).unwrap()));
        Ok(UploadOutcome::Stored(Box::new(version)))
    }

    async fn fetch(&self, _game_id: i64, id: &str, destination: &Path) -> StoreResult<()> {
        let held = self.held.lock().unwrap();
        let (_, body) = held.iter().find(|(v, _)| v.id == id).unwrap();
        std::fs::write(destination, body).unwrap();
        Ok(())
    }

    async fn delete(&self, _game_id: i64, _id: &str) -> StoreResult<()> {
        unreachable!("a copy deletes nothing")
    }

    async fn set_locked(&self, _game_id: i64, id: &str, locked: bool) -> StoreResult<()> {
        let mut held = self.held.lock().unwrap();
        held.iter_mut().find(|(v, _)| v.id == id).unwrap().0.locked = locked;
        Ok(())
    }

    async fn games(&self) -> StoreResult<Vec<i64>> {
        Ok(vec![42])
    }

    fn describe(&self) -> String {
        "a server".into()
    }
}

#[tokio::test]
async fn only_the_newest_version_moves_by_default() {
    let dir = scratch("newest");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);

    put(&source, &dir, 42, "old").await;
    put(&source, &dir, 42, "new").await;

    let summary = migrate(
        &source,
        &destination,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        false,
        |_, _| {},
    )
    .await
    .unwrap();

    assert_eq!(1, summary.games);
    assert_eq!(1, summary.copied);
    assert_eq!(0, summary.failed);

    assert_eq!(vec!["new"], bodies(&destination, &dir).await);
}

#[tokio::test]
async fn the_full_history_moves_when_asked_newest_last() {
    let dir = scratch("history");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);

    put(&source, &dir, 42, "old").await;
    put(&source, &dir, 42, "new").await;

    let summary = migrate(
        &source,
        &destination,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        true,
        |_, _| {},
    )
    .await
    .unwrap();

    assert_eq!(2, summary.copied);
    // Newest first at the destination too, so the order survived the copy.
    assert_eq!(vec!["new", "old"], bodies(&destination, &dir).await);
}

#[tokio::test]
async fn nothing_is_removed_from_the_source() {
    let dir = scratch("intact");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);
    put(&source, &dir, 42, "only").await;

    migrate(
        &source,
        &destination,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        true,
        |_, _| {},
    )
    .await
    .unwrap();

    assert_eq!(1, source.list(42).await.unwrap().len());
    assert_eq!(vec![42], source.games().await.unwrap());
}

#[tokio::test]
async fn running_it_twice_copies_nothing_the_second_time() {
    let dir = scratch("twice");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);
    put(&source, &dir, 42, "only").await;

    migrate(
        &source,
        &destination,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        true,
        |_, _| {},
    )
    .await
    .unwrap();
    let again = migrate(
        &source,
        &destination,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        true,
        |_, _| {},
    )
    .await
    .unwrap();

    assert_eq!(0, again.copied);
    assert_eq!(1, again.skipped);
    assert_eq!(1, destination.list(42).await.unwrap().len());
}

#[tokio::test]
async fn every_game_is_visited_and_reported() {
    let dir = scratch("many");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);
    put(&source, &dir, 1, "a").await;
    put(&source, &dir, 2, "b").await;

    let mut seen = 0;
    let summary = migrate(
        &source,
        &destination,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        false,
        |_, total| {
            seen = total;
        },
    )
    .await
    .unwrap();

    assert_eq!(2, seen);
    assert_eq!(2, summary.games);
    assert_eq!(2, summary.copied);
    assert_eq!(vec![1, 2], destination.games().await.unwrap());
}

#[tokio::test]
async fn an_empty_source_is_a_successful_no_op() {
    let dir = scratch("empty");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);

    let summary = migrate(
        &source,
        &destination,
        &dir.join("tmp"),
        &dir.join("copies.json"),
        true,
        |_, _| {},
    )
    .await
    .unwrap();

    assert_eq!(0, summary.games);
    assert_eq!(0, summary.copied);
    assert!(summary.problems.is_empty());
}

#[tokio::test]
async fn older_versions_copied_later_go_below_the_newest() {
    let dir = scratch("later");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);
    for body in ["first", "second", "third"] {
        put(&source, &dir, 42, body).await;
    }

    copy(&source, &destination, &dir, false).await;
    let summary = copy(&source, &destination, &dir, true).await;

    assert_eq!((2, 1), (summary.copied, summary.skipped));
    assert_eq!(
        vec!["third", "second", "first"],
        bodies(&destination, &dir).await
    );
    // Each still names what it was built on, so another PC can tell progress from a clash.
    assert_eq!(
        source.list(42).await.unwrap(),
        destination.list(42).await.unwrap()
    );
}

#[tokio::test]
async fn copying_again_into_a_smaller_history_changes_nothing() {
    let dir = scratch("limit");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 1);
    put(&source, &dir, 42, "old").await;
    put(&source, &dir, 42, "new").await;

    let first = copy(&source, &destination, &dir, true).await;
    let again = copy(&source, &destination, &dir, true).await;

    assert_eq!((1, 1), (first.copied, first.older));
    assert_eq!((0, 1, 1), (again.copied, again.skipped, again.older));
    assert_eq!(vec!["new"], bodies(&destination, &dir).await);
}

#[tokio::test]
async fn newer_progress_at_the_destination_stays_the_newest() {
    let dir = scratch("newer");
    let source = FolderStore::new(dir.join("from"), 10);
    put(&source, &dir, 42, "old").await;
    put(&source, &dir, 42, "new").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    let folder = FolderStore::new(dir.join("to"), 10);
    put(&folder, &dir, 42, "played here since").await;
    copy(&source, &folder, &dir, true).await;
    assert_eq!(
        vec!["played here since", "new", "old"],
        bodies(&folder, &dir).await
    );

    // A server cannot take a save into its past, so there the older ones are left out.
    let server = ServerLike::new();
    put(&server, &dir, 42, "played here since").await;
    for all in [false, true] {
        let summary = copy(&source, &server, &dir, all).await;
        assert_eq!(0, summary.copied + summary.failed);
        assert_eq!(if all { 2 } else { 1 }, summary.older);
        assert_eq!(vec!["played here since"], bodies(&server, &dir).await);
    }
}

#[tokio::test]
async fn a_copy_never_removes_what_the_destination_held() {
    let dir = scratch("keepsall");
    let destination = FolderStore::new(dir.join("to"), 1);
    put(&destination, &dir, 42, "only here").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let source = FolderStore::new(dir.join("from"), 10);
    put(&source, &dir, 42, "newer").await;

    copy(&source, &destination, &dir, true).await;

    assert_eq!(vec!["newer", "only here"], bodies(&destination, &dir).await);
}

#[tokio::test]
async fn a_server_ends_on_the_newest_save_whatever_was_copied_before() {
    let dir = scratch("server");
    let source = FolderStore::new(dir.join("from"), 10);
    for body in ["first", "second"] {
        put(&source, &dir, 42, body).await;
    }
    let server = ServerLike::new();

    copy(&source, &server, &dir, false).await;
    let everything = copy(&source, &server, &dir, true).await;
    assert_eq!((1, 1), (everything.skipped, everything.older));
    assert_eq!(vec!["second"], bodies(&server, &dir).await);

    // What was played on the old place since is newer, although the server dated its copy later.
    put(&source, &dir, 42, "third").await;
    copy(&source, &server, &dir, true).await;
    assert_eq!(vec!["third", "second"], bodies(&server, &dir).await);
}

#[tokio::test]
async fn an_interrupted_copy_to_a_server_carries_on_where_it_stopped() {
    let dir = scratch("interrupted");
    let source = FolderStore::new(dir.join("from"), 10);
    for body in ["first", "second", "third"] {
        put(&source, &dir, 42, body).await;
    }
    let server = ServerLike::new();
    server.works_for.store(1, SeqCst);

    let first = copy(&source, &server, &dir, true).await;
    assert_eq!((1, 2), (first.copied, first.failed));

    server.works_for.store(usize::MAX, SeqCst);
    let again = copy(&source, &server, &dir, true).await;
    assert_eq!((2, 1, 0), (again.copied, again.skipped, again.failed));
    assert_eq!(
        vec!["third", "second", "first"],
        bodies(&server, &dir).await
    );
}

#[tokio::test]
async fn returning_to_an_older_save_is_copied_as_the_newest() {
    let dir = scratch("returned");
    let source = FolderStore::new(dir.join("from"), 10);
    let folder = FolderStore::new(dir.join("to"), 10);
    put(&source, &dir, 42, "liked").await;
    put(&source, &dir, 42, "regretted").await;
    copy(&source, &folder, &dir, true).await;

    put(&source, &dir, 42, "liked").await;
    copy(&source, &folder, &dir, false).await;

    assert_eq!(
        vec!["liked", "regretted", "liked"],
        bodies(&folder, &dir).await
    );
}

#[tokio::test]
async fn a_server_history_keeps_its_order_and_dates_in_a_folder() {
    let dir = scratch("fromserver");
    let server = ServerLike::new();
    put(&server, &dir, 42, "old").await;
    put(&server, &dir, 42, "new").await;
    let folder = FolderStore::new(dir.join("to"), 10);

    copy(&server, &folder, &dir, false).await;
    copy(&server, &folder, &dir, true).await;

    assert_eq!(vec!["new", "old"], bodies(&folder, &dir).await);
    let dates = |versions: Vec<SaveVersion>| -> Vec<_> {
        versions.into_iter().map(|v| v.created_at).collect()
    };
    assert_eq!(
        dates(server.list(42).await.unwrap()),
        dates(folder.list(42).await.unwrap())
    );
}

#[tokio::test]
async fn a_protected_version_is_copied_past_the_limit_and_stays_protected() {
    let dir = scratch("protected");
    let source = FolderStore::new(dir.join("from"), 10);
    let kept = put(&source, &dir, 42, "kept").await;
    put(&source, &dir, 42, "between").await;
    put(&source, &dir, 42, "new").await;
    source.set_locked(42, &kept, true).await.unwrap();

    let folder = FolderStore::new(dir.join("to"), 1);
    copy(&source, &folder, &dir, true).await;
    assert_eq!(vec!["new", "kept"], bodies(&folder, &dir).await);
    let locks = |versions: Vec<SaveVersion>| -> Vec<bool> {
        versions.into_iter().map(|v| v.locked).collect()
    };
    assert_eq!(vec![false, true], locks(folder.list(42).await.unwrap()));

    let server = ServerLike::new();
    copy(&source, &server, &dir, true).await;
    assert_eq!(
        vec![false, false, true],
        locks(server.list(42).await.unwrap())
    );

    // A lock the last run could not set is set by the next.
    server.set_locked(42, "1", false).await.unwrap();
    copy(&source, &server, &dir, true).await;
    assert!(server.list(42).await.unwrap()[2].locked);
}

#[tokio::test]
async fn a_half_synced_archive_is_reported_and_copied_once_it_is_whole() {
    let dir = scratch("halfsynced");
    let source = FolderStore::new(dir.join("from"), 10);
    let destination = FolderStore::new(dir.join("to"), 10);
    let id = put(&source, &dir, 42, "whole").await;
    let archive = dir.join(format!("from/42/{id}.zip"));
    std::fs::write(&archive, "wh").unwrap();

    let summary = copy(&source, &destination, &dir, true).await;
    assert_eq!((0, 1), (summary.copied, summary.failed));
    assert!(destination.list(42).await.unwrap().is_empty());

    std::fs::write(&archive, "whole").unwrap();
    copy(&source, &destination, &dir, true).await;
    assert_eq!(vec!["whole"], bodies(&destination, &dir).await);
}

#[tokio::test]
async fn two_pcs_first_saves_in_a_folder_synced_later_are_a_conflict() {
    let dir = scratch("firstsaves");
    let here = FolderStore::new(dir.join("here"), 10);
    let there = FolderStore::new(dir.join("there"), 10);
    let ours = put(&here, &dir, 42, "ours").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    put(&there, &dir, 42, "theirs").await;
    // What Syncthing does once both PCs are online.
    for file in std::fs::read_dir(dir.join("there/42")).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), dir.join("here/42").join(file.file_name())).unwrap();
    }

    let local = LocalSaveState {
        last_synced_save_id: Some(ours),
        last_backup_hash: Some("ours".into()),
        ..Default::default()
    };
    let this_pc = ThisPc {
        platform: SavePlatform::Windows,
        installation_id: Some("device-a"),
        any_platform: false,
    };
    let state = decide(&local, &here.list(42).await.unwrap(), false, &this_pc);
    assert!(
        matches!(state, SaveSyncState::Conflict { .. }),
        "got {state:?}"
    );
}

#[tokio::test]
async fn returning_to_an_older_save_at_the_destination_is_newer_progress() {
    // The current save there has the bytes of an old one, but it is no copy.
    let dir = scratch("returnedthere");
    let source = FolderStore::new(dir.join("from"), 10);
    for body in ["a", "b"] {
        put(&source, &dir, 42, body).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    for (name, played) in [
        ("known", &["a", "b", "a"][..]),
        ("unknown", &["a", "c", "a"]),
        ("cleaned", &["c", "a"]),
        ("alone", &["a"]),
    ] {
        let folder = FolderStore::new(dir.join(name), 10);
        let server = ServerLike::new();
        for body in played {
            put(&folder, &dir, 42, body).await;
            put(&server, &dir, 42, body).await;
        }
        for all in [false, true, true] {
            copy(&source, &folder, &dir, all).await;
            copy(&source, &server, &dir, all).await;
        }
        assert_eq!("a", bodies(&folder, &dir).await[0], "{name} folder");
        let newest_first: Vec<_> = played.iter().rev().copied().collect();
        assert_eq!(newest_first, bodies(&server, &dir).await, "{name} server");
    }
}

#[tokio::test]
async fn a_return_after_a_copy_survives_copying_again() {
    let dir = scratch("returnedafter");
    let source = FolderStore::new(dir.join("from"), 10);
    for body in ["a", "b"] {
        put(&source, &dir, 42, body).await;
    }
    let folder = FolderStore::new(dir.join("to"), 3);
    let server = ServerLike::new();
    copy(&source, &folder, &dir, true).await;
    copy(&source, &server, &dir, true).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    for body in ["c", "d", "a"] {
        put(&folder, &dir, 42, body).await;
        put(&server, &dir, 42, body).await;
    }

    for all in [false, true] {
        let to_folder = copy(&source, &folder, &dir, all).await;
        let to_server = copy(&source, &server, &dir, all).await;
        assert_eq!(0, to_folder.copied + to_server.copied);
    }
    assert_eq!(vec!["a", "d", "c"], bodies(&folder, &dir).await);
    assert_eq!(vec!["a", "d", "c", "b", "a"], bodies(&server, &dir).await);
}

#[tokio::test]
async fn an_interrupted_copy_onto_older_saves_still_carries_on() {
    let dir = scratch("interruptedonto");
    let server = ServerLike::new();
    // Dated before the source's saves, as it was there first.
    server.now.store(1_000_000_000, SeqCst);
    put(&server, &dir, 42, "before").await;
    server.now.store(4_000_000_000, SeqCst);
    let source = FolderStore::new(dir.join("from"), 10);
    for body in ["a", "b", "a", "c"] {
        put(&source, &dir, 42, body).await;
    }
    server.works_for.store(3, SeqCst);
    copy(&source, &server, &dir, true).await;
    assert_eq!(vec!["a", "b", "a", "before"], bodies(&server, &dir).await);

    server.works_for.store(usize::MAX, SeqCst);
    copy(&source, &server, &dir, true).await;
    assert_eq!(
        vec!["c", "a", "b", "a", "before"],
        bodies(&server, &dir).await
    );
}

#[tokio::test]
async fn a_return_on_a_server_that_keeps_one_save_survives_copying_again() {
    let dir = scratch("keepsone");
    let source = FolderStore::new(dir.join("from"), 10);
    for body in ["a", "b"] {
        put(&source, &dir, 42, body).await;
    }
    let server = ServerLike::new();
    copy(&source, &server, &dir, true).await;
    put(&server, &dir, 42, "a").await;
    // Looks just like a copy that stopped after its first save.
    server.held.lock().unwrap().drain(..2);

    let again = copy(&source, &server, &dir, true).await;
    assert_eq!(0, again.copied);
    assert_eq!(vec!["a"], bodies(&server, &dir).await);
}

#[tokio::test]
async fn without_a_record_of_the_copy_the_server_keeps_its_current_save() {
    // Another PC repeats the copy, or the file is damaged.
    let dir = scratch("norecord");
    let source = FolderStore::new(dir.join("from"), 10);
    put(&source, &dir, 42, "a").await;
    let server = ServerLike::new();
    copy(&source, &server, &dir, true).await;
    put(&source, &dir, 42, "b").await;
    std::fs::write(dir.join("copies.json"), "{ half").unwrap();

    let again = copy(&source, &server, &dir, true).await;
    assert_eq!((0, 1, 1), (again.copied, again.skipped, again.older));
    assert_eq!(vec!["a"], bodies(&server, &dir).await);
}

#[tokio::test]
async fn a_newest_save_the_destination_already_had_still_ends_on_top() {
    let dir = scratch("samebytes");
    let folder = FolderStore::new(dir.join("to"), 10);
    let server = ServerLike::new();
    server.now.store(1_000_000_000, SeqCst);
    put(&folder, &dir, 42, "a").await;
    put(&server, &dir, 42, "a").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let source = FolderStore::new(dir.join("from"), 10);
    put(&source, &dir, 42, "b").await;
    put(&source, &dir, 42, "a").await;

    // Already the current save, so there is nothing to do.
    assert_eq!(0, copy(&source, &server, &dir, false).await.copied);
    copy(&source, &folder, &dir, true).await;
    copy(&source, &server, &dir, true).await;

    assert_eq!(vec!["a", "b", "a"], bodies(&folder, &dir).await);
    assert_eq!(vec!["a", "b", "a"], bodies(&server, &dir).await);
}
