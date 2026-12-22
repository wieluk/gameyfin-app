//! Waiting jobs survive a closed window or restart. Active transfers own their checkpoints.
use crate::{
    error::{CommandError, CommandResult},
    library_state::Stage,
    state::AppState,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Job {
    pub id: i64,
    pub root: Option<String>,
    pub title: String,
}

fn enqueue(queue: &mut Vec<Job>, job: Job) {
    if !queue.iter().any(|j| j.id == job.id) {
        queue.push(job);
    }
}

#[tauri::command]
pub async fn start_download(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    root: Option<String>,
) -> CommandResult<()> {
    let _account = state.account.read().await;
    let library = state.library();
    if library.is_busy(game_id) {
        return Ok(());
    }
    let record = library.record(game_id);
    let game = state.game(game_id).await?;
    let root = if record.partial_download.is_some() {
        None
    } else {
        Some(
            state
                .settings()
                .require_root(root)
                .map_err(CommandError::Message)?,
        )
    };
    state
        .set_settings(|s| {
            enqueue(
                &mut s.queue,
                Job {
                    id: game_id,
                    root,
                    title: game.title,
                },
            )
        })
        .await?;
    super::notify(&app);
    state.queue_wake.notify_one();
    Ok(())
}

fn reorder(
    queue: &mut Vec<Job>,
    id: i64,
    action: &str,
    anchor_id: Option<i64>,
) -> Result<(), String> {
    let Some(i) = queue.iter().position(|j| j.id == id) else {
        return Err("That download has already left the queue.".into());
    };
    match action {
        "up" if i > 0 => queue.swap(i, i - 1),
        "down" if i + 1 < queue.len() => queue.swap(i, i + 1),
        // An earlier job can start while dragging, so positions on screen may be stale.
        "before" | "after" => {
            let anchor = queue
                .iter()
                .position(|job| Some(job.id) == anchor_id)
                .ok_or("The queue changed. Choose a new position.")?;
            if i != anchor {
                let job = queue.remove(i);
                let to = anchor - usize::from(i < anchor) + usize::from(action == "after");
                queue.insert(to, job);
            }
        }
        "remove" => {
            queue.remove(i);
        }
        "up" | "down" => {}
        _ => return Err("Unknown queue action.".into()),
    }
    Ok(())
}

#[tauri::command]
pub async fn change_queue(
    app: AppHandle,
    state: State<'_, AppState>,
    action: String,
    game_id: Option<i64>,
    limit: Option<usize>,
    anchor_id: Option<i64>,
) -> CommandResult<()> {
    let _account = state.account.read().await;
    let library = state.library();
    if [game_id, anchor_id]
        .into_iter()
        .flatten()
        .any(|id| library.is_busy(id))
    {
        return Err(CommandError::msg("That download has already started."));
    }
    let mut resume = Vec::new();
    if action == "resume" {
        for id in library.paused_ids() {
            if !library.is_busy(id) {
                if let Ok(game) = state.game(id).await {
                    resume.push(Job {
                        id,
                        root: None,
                        title: game.title,
                    });
                }
            }
        }
    }
    state
        .update_settings(|s| {
            match action.as_str() {
                "limit" => {
                    s.parallel_downloads = limit
                        .filter(|n| (1..=4).contains(n))
                        .ok_or("Choose one to four downloads.")?
                }
                "pause" => s.queue_paused = true,
                "resume" => {
                    s.queue_paused = false;
                    for job in resume {
                        enqueue(&mut s.queue, job);
                    }
                }
                action => reorder(
                    &mut s.queue,
                    game_id.ok_or("Choose a game.")?,
                    action,
                    anchor_id,
                )?,
            }
            Ok(())
        })
        .await?;
    if action == "pause" {
        for cancel in state.downloads.active() {
            cancel.pause();
        }
    }
    super::notify(&app);
    state.queue_wake.notify_one();
    Ok(())
}

async fn dispatch(app: &AppHandle, state: &AppState) -> CommandResult<bool> {
    let _account = state.account.read().await;
    let settings = state.settings();
    if !settings.has_session()
        || state.client().is_none()
        || state.is_unreachable()
        || settings.queue_paused
        || state.downloads.active().len() >= settings.parallel_downloads.clamp(1, 4)
    {
        return Ok(false);
    }
    let library = state.library();
    let Some(job) = settings.queue.iter().find(|job| !library.is_busy(job.id)) else {
        return Ok(false);
    };
    let id = job.id;
    let record = library.record(id);
    // A crash between finishing a job and removing it must not start a second copy.
    let ready = record.is_installed()
        || record.existing_archive().is_some()
        || (record.partial_download.is_none() && record.existing_staging().is_some());
    // Keep the job durable while resolving the provider. Once begin_download
    // returns, the transfer has recorded its own restart checkpoint.
    if !ready {
        if let Err(e) =
            super::library::begin_download(app.clone(), app.state(), id, job.root.clone()).await
        {
            state.downloads.finish(id);
            if state.is_unreachable() {
                super::notify(app);
                return Ok(false);
            }
            super::library::fail(app, id, Stage::Download, &job.title, e.to_string()).await;
        }
    }
    state
        .set_settings(|s| s.queue.retain(|j| j.id != id))
        .await?;
    super::notify(app);
    Ok(true)
}

pub async fn run(app: AppHandle) {
    let state = app.state::<AppState>();
    loop {
        match dispatch(&app, &state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => tracing::warn!("could not advance download queue: {e}"),
        }
        tokio::select! {
            _=state.queue_wake.notified()=>{},
            _=tokio::time::sleep(std::time::Duration::from_secs(5))=>{},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_moves_relative_to_a_waiting_game_even_if_the_head_started() {
        let mut jobs: Vec<_> = (1..=5)
            .map(|id| Job {
                id,
                title: id.to_string(),
                root: Some(format!("/{id}")),
            })
            .collect();
        jobs.remove(0);
        let ids = |jobs: &[Job]| jobs.iter().map(|j| j.id).collect::<Vec<_>>();
        reorder(&mut jobs, 5, "before", Some(2)).unwrap();
        assert_eq!(ids(&jobs), [5, 2, 3, 4]);
        reorder(&mut jobs, 5, "after", Some(4)).unwrap();
        assert_eq!(ids(&jobs), [2, 3, 4, 5]);
        assert_eq!(jobs[3].root.as_deref(), Some("/5"));
        assert!(reorder(&mut jobs, 2, "after", Some(1)).is_err());
        assert!(reorder(&mut jobs, 1, "before", Some(2)).is_err());
        assert_eq!(ids(&jobs), [2, 3, 4, 5]);
    }

    #[test]
    fn reorder_and_remove_keep_the_chosen_destinations() {
        let mut jobs = vec![];
        for id in [1, 2, 1, 3] {
            enqueue(
                &mut jobs,
                Job {
                    id,
                    title: id.to_string(),
                    root: Some(format!("/{id}")),
                },
            );
        }
        assert_eq!(jobs.len(), 3);
        reorder(&mut jobs, 2, "up", None).unwrap();
        reorder(&mut jobs, 1, "down", None).unwrap();
        reorder(&mut jobs, 3, "remove", None).unwrap();
        assert_eq!(jobs[0].root.as_deref(), Some("/2"));
        assert_eq!(jobs[1].id, 1);
        assert!(reorder(&mut jobs, 3, "remove", None).is_err());
    }
}
