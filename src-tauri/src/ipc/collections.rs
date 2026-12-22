//! Only personal collections can be edited. REST collections are shared and read-only here.
use crate::{
    error::{CommandError, CommandResult},
    state::AppState,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

#[derive(Default, Serialize, Deserialize, ts_rs::TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export)]
pub struct Collection {
    id: i64,
    name: String,
    game_ids: Option<Vec<i64>>,
    kind: Option<String>,
    owner_name: Option<String>,
    smart_enabled: bool,
}

#[derive(Deserialize)]
struct Sync {
    collections: Vec<Collection>,
}

#[tauri::command]
pub async fn collections(state: State<'_, AppState>) -> CommandResult<Vec<Collection>> {
    let client = state.require_client()?;
    if client.rest_only() {
        return Ok(client
            .collection_list()
            .await?
            .into_iter()
            .map(|c| Collection {
                id: c.id,
                name: c.name,
                ..Default::default()
            })
            .collect());
    }
    let mut list = client
        .call::<Sync>("CollectionEndpoint", "sync", json!({"since":null}))
        .await?
        .collections;
    for c in &mut list {
        c.game_ids.get_or_insert_default();
    }
    Ok(list)
}

#[tauri::command]
pub async fn collection_games(state: State<'_, AppState>, id: i64) -> CommandResult<Vec<i64>> {
    Ok(state.require_client()?.collection_games(id).await?)
}

#[tauri::command]
pub async fn edit_collection(
    state: State<'_, AppState>,
    action: String,
    id: Option<i64>,
    game_id: i64,
    present: bool,
    name: Option<String>,
) -> CommandResult<()> {
    let _account = state.account.read().await;
    let client = state.require_client()?;
    let (method, args) = match action.as_str() {
        "favorite" => ("setFavourite", json!({"gameId":game_id,"present":present})),
        "membership" => (
            "setOwnedMembership",
            json!({"collectionId":id,"gameId":game_id,"present":present}),
        ),
        "create" => (
            "createCustomCollection",
            json!({"dto":{"name":name,"gameIds":[game_id],"visibility":"PRIVATE"}}),
        ),
        _ => return Err(CommandError::msg("Unknown collection action.")),
    };
    client
        .call::<Value>("CollectionEndpoint", method, args)
        .await?;
    Ok(())
}
