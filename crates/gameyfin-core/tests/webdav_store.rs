//! The WebDAV store against a real HTTP server: which verbs go where, how 207 is read.

use std::path::PathBuf;

use gameyfin_api::saves::{UploadMetadata, UploadOutcome};
use gameyfin_core::save_store::SaveStore;
use gameyfin_core::WebDavStore;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gameyfin-dav-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn store(url: &str) -> WebDavStore {
    WebDavStore::new(
        url.to_string(),
        Some("alice".into()),
        Some("secret".into()),
        gameyfin_api::http_client().build().unwrap(),
        5,
    )
}

fn multistatus(names: &[&str]) -> String {
    let entries: String = names
        .iter()
        .map(|n| format!("<d:response><d:href>/dav/42/{n}</d:href></d:response>"))
        .collect();
    format!(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">{entries}</d:multistatus>"#)
}

fn sidecar(id: &str, hash: &str) -> String {
    format!(
        r#"{{"id":"{id}","gameId":42,"sizeBytes":10,"contentHash":"{hash}",
            "platform":"WINDOWS","locked":false,"createdAt":"2026-01-01T00:00:00Z"}}"#
    )
}

fn meta(hash: &str, base: Option<&str>, force: bool) -> UploadMetadata {
    UploadMetadata {
        content_hash: hash.into(),
        platform: "WINDOWS".into(),
        installation_id: Some("device-a".into()),
        device_name: Some("desktop".into()),
        ludusavi_title: None,
        base_save_id: base.map(str::to_string),
        force,
    }
}

#[tokio::test]
async fn a_missing_collection_lists_nothing() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(404)
        .create_async()
        .await;

    assert!(store(&server.url()).list(42).await.unwrap().is_empty());
}

#[tokio::test]
async fn versions_are_read_from_their_sidecars_newest_first() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(207)
        .with_body(multistatus(&[
            "",
            "0000000000001_device-a.zip",
            "0000000000001_device-a.json",
            "0000000000002_device-b.zip",
            "0000000000002_device-b.json",
        ]))
        .create_async()
        .await;
    server
        .mock("GET", "/42/0000000000001_device-a.json")
        .with_body(sidecar("0000000000001_device-a", "older"))
        .create_async()
        .await;
    server
        .mock("GET", "/42/0000000000002_device-b.json")
        .with_body(sidecar("0000000000002_device-b", "newer"))
        .create_async()
        .await;

    let versions = store(&server.url()).list(42).await.unwrap();

    assert_eq!(2, versions.len());
    assert_eq!("newer", versions[0].content_hash, "newest first");
    assert_eq!("older", versions[1].content_hash);
}

#[tokio::test]
async fn credentials_are_sent() {
    let mut server = mockito::Server::new_async().await;
    // "alice:secret" base64 encoded.
    let mock = server
        .mock("PROPFIND", "/42")
        .match_header("authorization", "Basic YWxpY2U6c2VjcmV0")
        .with_status(207)
        .with_body(multistatus(&[""]))
        .create_async()
        .await;

    store(&server.url()).list(42).await.unwrap();

    mock.assert_async().await;
}

#[tokio::test]
async fn an_unauthorised_share_is_reported_as_such() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(401)
        .create_async()
        .await;

    let error = store(&server.url()).list(42).await.unwrap_err();

    assert!(error.is_auth(), "got {error:?}");
}

#[tokio::test]
async fn identical_content_is_not_uploaded_again() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(207)
        .with_body(multistatus(&["0000000000001_device-a.json"]))
        .create_async()
        .await;
    server
        .mock("GET", "/42/0000000000001_device-a.json")
        .with_body(sidecar("0000000000001_device-a", "same"))
        .create_async()
        .await;
    let put = server
        .mock("PUT", mockito::Matcher::Any)
        .expect(0)
        .create_async()
        .await;

    let dir = scratch("same");
    let file = dir.join("a.zip");
    std::fs::write(&file, b"PK\x03\x04").unwrap();

    let outcome = store(&server.url())
        .upload(
            42,
            &file,
            &meta("same", Some("0000000000001_device-a"), false),
        )
        .await
        .unwrap();

    assert_eq!(UploadOutcome::Unchanged, outcome);
    put.assert_async().await;
}

#[tokio::test]
async fn a_stale_base_is_a_conflict_and_writes_nothing() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(207)
        .with_body(multistatus(&["0000000000009_device-b.json"]))
        .create_async()
        .await;
    server
        .mock("GET", "/42/0000000000009_device-b.json")
        .with_body(sidecar("0000000000009_device-b", "theirs"))
        .create_async()
        .await;
    let put = server
        .mock("PUT", mockito::Matcher::Any)
        .expect(0)
        .create_async()
        .await;

    let dir = scratch("conflict");
    let file = dir.join("a.zip");
    std::fs::write(&file, b"PK\x03\x04").unwrap();

    let outcome = store(&server.url())
        .upload(
            42,
            &file,
            &meta("mine", Some("0000000000001_device-a"), false),
        )
        .await
        .unwrap();

    assert!(
        matches!(outcome, UploadOutcome::Conflict { .. }),
        "got {outcome:?}"
    );
    put.assert_async().await;
}

#[tokio::test]
async fn an_upload_writes_the_archive_then_the_sidecar() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(207)
        .with_body(multistatus(&[""]))
        .create_async()
        .await;
    server
        .mock("MKCOL", "/42")
        .with_status(201)
        .create_async()
        .await;
    let puts = server
        .mock(
            "PUT",
            mockito::Matcher::Regex(r"^/42/\d{13}_device-a\.(zip|json)$".into()),
        )
        .with_status(201)
        .expect(2)
        .create_async()
        .await;

    let dir = scratch("upload");
    let file = dir.join("a.zip");
    std::fs::write(&file, b"PK\x03\x04payload").unwrap();

    let outcome = store(&server.url())
        .upload(42, &file, &meta("fresh", None, false))
        .await
        .unwrap();

    assert!(
        matches!(outcome, UploadOutcome::Stored(_)),
        "got {outcome:?}"
    );
    puts.assert_async().await;
}

#[tokio::test]
async fn fetching_writes_the_archive_to_disk() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/42/0000000000001_device-a.zip")
        .with_body(b"PK\x03\x04payload")
        .create_async()
        .await;

    let dir = scratch("fetch");
    let destination = dir.join("out.zip");
    store(&server.url())
        .fetch(42, "0000000000001_device-a", &destination)
        .await
        .unwrap();

    assert_eq!(
        b"PK\x03\x04payload".to_vec(),
        std::fs::read(&destination).unwrap()
    );
}

#[tokio::test]
async fn games_are_the_numeric_collections_at_the_root() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/")
        .with_status(207)
        .with_body(
            r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">
                 <d:response><d:href>/dav/</d:href></d:response>
                 <d:response><d:href>/dav/42/</d:href></d:response>
                 <d:response><d:href>/dav/7/</d:href></d:response>
                 <d:response><d:href>/dav/notes.txt</d:href></d:response>
               </d:multistatus>"#,
        )
        .create_async()
        .await;

    let games = store(&server.url()).games().await.unwrap();

    assert_eq!(vec![7, 42], games, "numeric collections only, sorted");
}

#[tokio::test]
async fn a_save_on_top_of_one_from_a_faster_clock_gets_an_id_above_it() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(207)
        .with_body(multistatus(&["9000000000000_device-b.json"]))
        .create_async()
        .await;
    server
        .mock("GET", "/42/9000000000000_device-b.json")
        .with_body(sidecar("9000000000000_device-b", "theirs"))
        .create_async()
        .await;
    server
        .mock("MKCOL", "/42")
        .with_status(405)
        .create_async()
        .await;
    let puts = server
        .mock(
            "PUT",
            mockito::Matcher::Regex(r"^/42/9000000000001_device-a\.(zip|json)$".into()),
        )
        .with_status(201)
        .expect(2)
        .create_async()
        .await;

    let file = scratch("skew").join("a.zip");
    std::fs::write(&file, b"PK\x03\x04").unwrap();
    store(&server.url())
        .upload(
            42,
            &file,
            &meta("mine", Some("9000000000000_device-b"), false),
        )
        .await
        .unwrap();

    puts.assert_async().await;
}

#[tokio::test]
async fn a_save_that_cannot_be_read_fails_the_listing_instead_of_vanishing() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("PROPFIND", "/42")
        .with_status(207)
        .with_body(multistatus(&["0000000000009_device-b.json"]))
        .create_async()
        .await;
    let busy = server
        .mock("GET", "/42/0000000000009_device-b.json")
        .with_status(503)
        .create_async()
        .await;
    assert!(store(&server.url()).list(42).await.is_err());

    // Deleted by another PC since the listing, which is no failure.
    busy.remove_async().await;
    server
        .mock("GET", "/42/0000000000009_device-b.json")
        .with_status(404)
        .create_async()
        .await;
    assert!(store(&server.url()).list(42).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_inserted_version_keeps_its_id_and_its_protection() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("MKCOL", "/42")
        .with_status(405)
        .create_async()
        .await;
    let mut puts = Vec::new();
    for extension in ["zip", "locked", "json"] {
        let path = format!("/42/0000000000001_device-a.{extension}");
        let put = server.mock("PUT", path.as_str()).with_status(201);
        puts.push(put.expect(1).create_async().await);
    }

    let file = scratch("insert").join("a.zip");
    std::fs::write(&file, b"PK\x03\x04").unwrap();
    let mut version: gameyfin_api::saves::SaveVersion =
        serde_json::from_str(&sidecar("0000000000001_device-a", "old")).unwrap();
    version.locked = true;
    store(&server.url())
        .insert(42, &file, &version)
        .await
        .unwrap();

    for put in puts {
        put.assert_async().await;
    }
}

#[tokio::test]
async fn a_protection_the_share_refuses_is_an_error() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("MKCOL", "/42")
        .with_status(405)
        .create_async()
        .await;
    let archive = server
        .mock("PUT", "/42/0000000000001_device-a.zip")
        .with_status(201)
        .create_async()
        .await;
    // A share answers 404 or 409 when the folder it belongs in is gone.
    server
        .mock("PUT", "/42/0000000000001_device-a.locked")
        .with_status(404)
        .create_async()
        .await;
    let sidecar_put = server
        .mock("PUT", "/42/0000000000001_device-a.json")
        .expect(0)
        .create_async()
        .await;
    server
        .mock("DELETE", "/42/0000000000001_device-a.locked")
        .with_status(404)
        .create_async()
        .await;
    let store = store(&server.url());

    let file = scratch("refusedlock").join("a.zip");
    std::fs::write(&file, b"PK\x03\x04").unwrap();
    let mut version: gameyfin_api::saves::SaveVersion =
        serde_json::from_str(&sidecar("0000000000001_device-a", "old")).unwrap();
    version.locked = true;
    assert!(store.insert(42, &file, &version).await.is_err());
    assert!(store.set_locked(42, &version.id, true).await.is_err());
    archive.assert_async().await;
    // Never listed as a save that only looks protected.
    sidecar_put.assert_async().await;

    // Not being protected is what unlocking is after.
    store.set_locked(42, &version.id, false).await.unwrap();
}

/// A share whose sidecars hold `bodies`, by file name.
async fn share_with(bodies: &[(&str, String)]) -> mockito::ServerGuard {
    let mut server = mockito::Server::new_async().await;
    let names: Vec<_> = bodies.iter().map(|(name, _)| *name).collect();
    server
        .mock("PROPFIND", "/42")
        .with_status(207)
        .with_body(multistatus(&names))
        .create_async()
        .await;
    for (name, body) in bodies {
        server
            .mock("GET", format!("/42/{name}").as_str())
            .with_body(body)
            .create_async()
            .await;
    }
    server
}

#[tokio::test]
async fn an_unreadable_newest_save_fails_the_listing_and_is_named() {
    let old = sidecar("0000000000001_device-a", "old");
    for broken in ["{", "", r#"{"id":"0000000000002_device-b"}"#] {
        let server = share_with(&[
            ("0000000000001_device-a.json", old.clone()),
            ("0000000000002_device-b.json", broken.into()),
        ])
        .await;
        let error = store(&server.url()).list(42).await.unwrap_err();
        assert!(
            error.to_string().contains("42/0000000000002_device-b.json"),
            "{error}"
        );
    }
    // Also when it is the only one, which would otherwise look like an empty share.
    let server = share_with(&[("0000000000001_device-a.json", "{".into())]).await;
    assert!(store(&server.url()).list(42).await.is_err());
}

#[tokio::test]
async fn an_old_unreadable_save_or_a_foreign_file_does_not_stop_the_sync() {
    let server = share_with(&[
        ("0000000000001_device-a.json", "{".into()),
        (
            "0000000000002_device-b.json",
            sidecar("0000000000002_device-b", "new"),
        ),
        ("notes.json", "{".into()),
    ])
    .await;
    let listed = store(&server.url()).list(42).await.unwrap();
    assert_eq!(1, listed.len());
    assert_eq!("new", listed[0].content_hash);
}
