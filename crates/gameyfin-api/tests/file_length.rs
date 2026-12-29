//! A game's file is measured without downloading it, and only where the answer vouches for one file.

use std::sync::Arc;

use gameyfin_api::{ApiKeyAuth, Game, GameyfinClient};

async fn length(status: usize, headers: &[(&str, &str)]) -> Result<Option<u64>, u16> {
    let mut server = mockito::Server::new_async().await;
    let mut mock = server
        .mock("HEAD", "/v1/games/7/download?provider=direct")
        .match_header("x-api-key", "gf_pat_test")
        .with_status(status);
    for (name, value) in headers {
        mock = mock.with_header(*name, value);
    }
    mock.create_async().await;
    let auth = Arc::new(ApiKeyAuth::new("gf_pat_test"));
    let client = GameyfinClient::new(server.url(), auth).unwrap();
    let game: Game = serde_json::from_value(serde_json::json!({
        "id": 7, "title": "Hades", "libraryId": 1, "metadata": {"path": "/games/Hades.zip"}
    }))
    .unwrap();
    client
        .file_length(&game, "direct")
        .await
        .map_err(|e| match e {
            gameyfin_api::ApiError::Status { status, .. } => status,
            other => panic!("got {other:?}"),
        })
}

const RANGES: (&str, &str) = ("accept-ranges", "bytes");
const LENGTH: (&str, &str) = ("content-length", "83890546");

#[tokio::test]
async fn a_single_file_is_measured_from_its_headers() {
    let headers = [RANGES, LENGTH, ("etag", "\"v1\"")];
    assert_eq!(length(200, &headers).await, Ok(Some(83_890_546)));
}

#[tokio::test]
async fn a_folder_or_another_page_has_no_length_to_compare() {
    assert_eq!(length(200, &[LENGTH]).await, Ok(None));
    assert_eq!(length(200, &[RANGES, LENGTH]).await, Ok(None));
    let weak = [RANGES, LENGTH, ("etag", "W/\"v1\"")];
    assert_eq!(length(200, &weak).await, Ok(None));
}

#[tokio::test]
async fn a_refusal_is_an_error_not_a_missing_file() {
    assert_eq!(length(404, &[]).await, Err(404));
}
