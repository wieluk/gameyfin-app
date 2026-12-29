//! The library list, downloads, extraction, folders and per-game options.

use std::path::{Path, PathBuf};

use gameyfin_api::Game;
use gameyfin_core::umu::GameFix;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use super::{claim, notify, notify_state, LibraryFolder};
use crate::error::{blocking, off_thread, CommandError, CommandResult, Context};
use crate::library_state::{
    scan_download_setups, Activity, GameState, LibraryState, PartialDownload, Stage, EXTRACT_DIR,
};
use crate::progress::Throttle;
use crate::state::AppState;

#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LibraryEntry {
    pub game: Game,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_only: Option<bool>,
    pub state: GameState,
    pub minutes_played: u32,
    pub last_played_at: Option<String>,
    pub archive_present: bool,
    /// On the `gfimg://` scheme, since an `<img>` cannot present our session.
    pub cover_url: Option<String>,
    pub header_url: Option<String>,
    pub screenshot_urls: Vec<String>,
    /// Third-party links, passed through untouched.
    pub video_urls: Vec<String>,
}

#[tauri::command]
pub async fn list_entries(state: State<'_, AppState>) -> CommandResult<Vec<LibraryEntry>> {
    let _account = state.account.read().await;
    let settings = state.settings();
    if !settings.has_session() {
        return Err(CommandError::NotConnected);
    }
    // Without any list, nothing says a game is gone from the server.
    let (mut games, listed) = match state.games().await {
        Ok(games) => (games.to_vec(), true),
        Err(_) if state.client().is_none() || state.is_unreachable() => (Vec::new(), false),
        Err(e) => return Err(e.into()),
    };
    let library = state.library();
    let queued = settings
        .queue
        .into_iter()
        .filter(|job| !library.is_busy(job.id))
        .collect::<Vec<_>>();
    blocking("could not read the library", move || {
        let catalog = games
            .iter()
            .map(|g| g.id)
            .collect::<std::collections::HashSet<_>>();
        games.extend(library.local_games(&catalog));
        for job in &queued {
            if !games.iter().any(|g| g.id == job.id) {
                games.push(Game {
                    id: job.id,
                    title: job.title.clone(),
                    ..Default::default()
                });
            }
        }
        let image = |i: &gameyfin_api::Image| {
            format!(
                "{}?profile={}",
                crate::images::url_for(&i.path()),
                settings.active_profile
            )
        };
        Ok::<_, std::convert::Infallible>(
            games
                .into_iter()
                .map(|game| {
                    let record = library.record(game.id);
                    LibraryEntry {
                        cover_url: game.cover.as_ref().map(image),
                        header_url: game.header.as_ref().map(image),
                        screenshot_urls: game.images.iter().map(image).collect(),
                        video_urls: game.video_urls.clone(),
                        minutes_played: record.minutes_played,
                        last_played_at: record.last_played_at.clone(),
                        archive_present: record.existing_archive().is_some(),
                        local_only: (listed && !catalog.contains(&game.id)).then_some(true),
                        state: match queued.iter().position(|job| job.id == game.id) {
                            Some(i) if !library.is_busy(game.id) => {
                                GameState::Queued { position: i + 1 }
                            }
                            _ => library.state_from(game.id, record),
                        },
                        game,
                    }
                })
                .collect(),
        )
    })
    .await
}

pub(super) async fn begin_download(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    root: Option<String>,
) -> CommandResult<()> {
    let library = state.library();
    // Without a named folder, a paused or failed download resumes beside its partial file.
    let previous = library
        .record(game_id)
        .partial_download
        .filter(|_| root.is_none());
    let idle = Activity::Downloading {
        received_bytes: previous.as_ref().map_or(0, |p| p.received_bytes),
        total_bytes: previous.as_ref().map_or(0, |p| p.total_bytes),
        bytes_per_second: 0.0,
        resumable: previous.as_ref().is_some_and(|p| p.resumable),
    };
    let Some(claim) = library.claim(game_id, idle) else {
        return Ok(());
    };
    let cancel = state.downloads.register(game_id);
    notify(&app);

    let client = state.require_client()?;
    let settings = state.settings();
    let game = state.game(game_id).await?;
    let providers = client.download_providers().await.map_err(|e| {
        if e.is_unreachable() {
            state.set_reachable(false);
            CommandError::msg(
                "Cannot reach the server to download from. Installed games still work.",
            )
        } else {
            e.into()
        }
    })?;
    let provider =
        super::session::choose_provider(&providers, settings.download_provider.as_deref())
            .ok_or_else(|| CommandError::msg("The server has no download provider enabled."))?
            .clone();

    let mut partial = match previous {
        Some(partial) => partial,
        None => {
            let root = match root {
                Some(root) => settings.require_root(Some(root))?,
                None => super::root_for_game(&state, game_id)?,
            };
            let destination = crate::downloads::download_path(
                &root,
                game.id,
                &game.title,
                &crate::downloads::provisional_filename(&game.title),
            );
            let unpack_into = destination
                .parent()
                .filter(|_| unpacks_on_arrival(&settings))
                .map(|dir| dir.join(EXTRACT_DIR));
            PartialDownload {
                destination,
                unpack_into,
                received_bytes: 0,
                total_bytes: game.metadata.file_size,
                resumable: false,
            }
        }
    };

    // Refused up front rather than after gigabytes: the server knows the size.
    let remaining = game
        .metadata
        .file_size
        .saturating_sub(partial.received_bytes);
    if remaining > 0 {
        gameyfin_core::download::check_space(&partial.destination, remaining)
            .map_err(|e| CommandError::msg(e.to_string()))?;
    }

    // Recorded before any bytes move, so quitting part way leaves a paused download.
    library
        .update_record(game_id, |r| {
            r.title = Some(game.title.clone());
            r.partial_download = Some(partial.clone());
        })
        .await;

    let mut url = client.download_url(&game, &provider.key);
    // Gameyfin 2.6.0's REST downloads all fail, so an API key falls back to the session.
    let mut fallback = client
        .rest_only()
        .then(|| client.url_for(&game.download_path(&provider.key)));
    let destination = partial.destination.clone();
    let expected_bytes = game.metadata.file_size;
    let credentials = settings.credentials();
    let rate_limit = state.download_limit();
    rate_limit.set(u64::from(settings.download_limit_kib) * 1024);
    let downloader = gameyfin_core::Downloader::new(state.transfer_http())
        .with_shared_rate_limit(rate_limit)
        .with_cancel(cancel);

    tauri::async_runtime::spawn(async move {
        let _claim = claim;
        let last = std::sync::Mutex::new(None::<gameyfin_core::Progress>);
        let mut on_progress = {
            let (library, app, last) = (library.clone(), app.clone(), &last);
            let mut throttle = Throttle::new(300);
            move |p: gameyfin_core::Progress| {
                *crate::state::lock(last) = Some(p);
                library.set_activity(
                    game_id,
                    Activity::Downloading {
                        received_bytes: p.received_bytes,
                        total_bytes: p.total_bytes.unwrap_or(expected_bytes),
                        bytes_per_second: p.bytes_per_second,
                        resumable: p.resumable,
                    },
                );
                if throttle.ready() {
                    notify_state(&app, game_id);
                }
            }
        };
        let authorize = |req: reqwest::RequestBuilder| credentials.apply(req);
        let result = loop {
            let result = downloader
                .download_or_unpack(
                    &url,
                    &destination,
                    partial.unpack_into.as_deref(),
                    &authorize,
                    &mut on_progress,
                )
                .await;
            match result {
                // A format the stream reader refuses is fetched again as a plain file.
                Err(gameyfin_core::CoreError::CannotStream(reason))
                    if partial.unpack_into.is_some() =>
                {
                    tracing::info!(game_id, %reason, "saving the download as a file instead");
                    partial.unpack_into = None;
                }
                Err(gameyfin_core::CoreError::Http(e))
                    if e.status() == Some(reqwest::StatusCode::INTERNAL_SERVER_ERROR)
                        && fallback.is_some() =>
                {
                    tracing::info!(
                        game_id,
                        "the REST API failed the download, using the web session"
                    );
                    url = fallback.take().unwrap_or(url);
                }
                result => break result,
            }
        };
        app.state::<AppState>().downloads.finish(game_id);
        app.state::<AppState>().queue_wake.notify_one();

        let last = *crate::state::lock(&last);
        settle_download(&app, &game, &provider.name, partial, last, result).await;
        notify(&app);
    });
    Ok(())
}

/// Whether an archive is unpacked while it downloads, which leaves no archive to keep.
fn unpacks_on_arrival(settings: &crate::settings::Settings) -> bool {
    (settings.auto_extract || settings.auto_install) && settings.delete_archive_after_extract
}

/// Records how a transfer ended, and goes on to unpack or install a finished one.
async fn settle_download(
    app: &AppHandle,
    game: &Game,
    provider: &str,
    mut partial: PartialDownload,
    last: Option<gameyfin_core::Progress>,
    result: Result<gameyfin_core::download::Outcome, gameyfin_core::CoreError>,
) {
    use gameyfin_core::download::Outcome;
    let game_id = game.id;
    let library = app.state::<AppState>().library();
    // Resumable means one unchanging file, whose length can be compared later.
    let file_bytes = last.filter(|p| p.resumable).and_then(|p| p.total_bytes);
    match result {
        // The torrent provider answers with metainfo, which is not a game to install.
        Ok(Outcome::File(outcome))
            if gameyfin_core::extract::is_torrent_metainfo(&outcome.path) =>
        {
            let _ = tokio::fs::remove_file(&outcome.path).await;
            forget_partial(&library, game_id).await;
            let message = format!(
"{provider} hands back a torrent, which Gameyfin cannot download from. Pick another provider under Downloads."
);
            fail(app, game_id, Stage::Download, &game.title, message).await;
        }
        Ok(Outcome::File(outcome)) => {
            tracing::info!(game_id, path = ?outcome.path, bytes = outcome.bytes, "download finished");
            library
                .update_record(game_id, |r| {
                    r.archive_path = Some(outcome.path.clone());
                    r.archive_bytes = outcome.bytes;
                    r.partial_download = None;
                    r.source_bytes = game.metadata.file_size;
                    r.file_bytes = file_bytes;
                })
                .await;
            library.clear_activity(game_id);
            notify(app);
            // A program always waits for Install; an archive waits only with auto extract off.
            let current = app.state::<AppState>().settings();
            let next = if current.auto_install {
                super::install::auto_install_download(app, game_id, &game.title).await
            } else if current.auto_extract && is_archive(&outcome.path).await {
                extract_download(app, game_id, None).await
            } else {
                crate::notify::download_finished(app, game_id, &game.title).await;
                Ok(())
            };
            if let Err(e) = next {
                fail(app, game_id, Stage::Install, &game.title, e.to_string()).await;
            }
        }
        Ok(Outcome::Unpacked { dir, bytes }) => {
            tracing::info!(game_id, ?dir, bytes, "download unpacked as it arrived");
            library
                .update_record(game_id, |r| {
                    r.partial_download = None;
                    r.source_bytes = game.metadata.file_size;
                    r.file_bytes = file_bytes;
                })
                .await;
            let scanned = dir.clone();
            let setups = off_thread(move || scan_download_setups(&scanned)).await;
            record_extracted(app, game_id, &game.title, dir, setups, true).await;
        }
        Err(gameyfin_core::CoreError::Cancelled) => {
            tracing::info!(game_id, "download cancelled");
            discard_partial(&partial).await;
            forget_partial(&library, game_id).await;
            library.clear_activity(game_id);
        }
        Err(e) => {
            stopped_at(&mut partial, last).await;
            let paused = matches!(e, gameyfin_core::CoreError::Paused);
            // A failure with nothing on disk has nothing to resume.
            let keep = paused || left_anything(&partial);
            library
                .update_record(game_id, |r| {
                    r.partial_download = keep.then(|| partial.clone())
                })
                .await;
            if paused {
                tracing::info!(
                    game_id,
                    received = partial.received_bytes,
                    "download paused"
                );
                library.clear_activity(game_id);
            } else {
                fail(app, game_id, Stage::Download, &game.title, e.to_string()).await;
            }
        }
    }
}

/// Where a stopped download got to. A zip resumes from the start of its entry.
async fn stopped_at(partial: &mut PartialDownload, last: Option<gameyfin_core::Progress>) {
    let Some(last) = last else {
        return;
    };
    partial.resumable = last.resumable;
    partial.total_bytes = last.total_bytes.unwrap_or(partial.total_bytes);
    partial.received_bytes = match gameyfin_core::Checkpoint::load(&partial.destination).await {
        Some(checkpoint) if last.resumable => checkpoint.received_bytes,
        _ => last.received_bytes,
    };
}

async fn forget_partial(library: &LibraryState, game_id: i64) {
    library
        .update_record(game_id, |r| r.partial_download = None)
        .await;
}

fn left_anything(partial: &PartialDownload) -> bool {
    let mut paths = std::iter::once(&partial.destination).chain(&partial.unpack_into);
    paths.any(|path| path.exists())
}

/// Deletes what a stopped download left, and the game's download folder if empty.
async fn discard_partial(partial: &PartialDownload) {
    let _ = tokio::fs::remove_file(&partial.destination).await;
    let _ = gameyfin_core::Checkpoint::clear(&partial.destination).await;
    if let Some(dir) = &partial.unpack_into {
        if let Err(e) = tokio::fs::remove_dir_all(dir).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(?dir, "could not remove a cancelled download: {e}");
            }
        }
    }
    if let Some(folder) = partial.destination.parent() {
        // Only succeeds when empty, which is the point.
        let _ = tokio::fs::remove_dir(folder).await;
    }
}

/// Records a failure on the game's row and tells the desktop.
pub async fn fail(app: &AppHandle, game_id: i64, stage: Stage, title: &str, message: String) {
    tracing::error!(game_id, ?stage, "{message}");
    app.state::<AppState>()
        .library()
        .fail(game_id, stage, message.clone());
    crate::notify::failed(app, game_id, stage, title, &message).await;
}

/// Stops a download, keeping what arrived so it can resume.
#[tauri::command]
pub async fn pause_download(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<()> {
    if let Some(cancel) = state.downloads.get(game_id) {
        cancel.pause();
    }
    notify(&app);
    Ok(())
}

/// Stops a download and deletes what it left. A paused one goes straight away.
#[tauri::command]
pub async fn cancel_download(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<()> {
    if let Some(cancel) = state.downloads.get(game_id) {
        cancel.cancel();
    } else if let Some(partial) = state.library().record(game_id).partial_download {
        let _claim = claim(
            &state,
            game_id,
            Activity::preparing("Cancelling the download"),
        )?;
        discard_partial(&partial).await;
        forget_partial(&state.library(), game_id).await;
        state.library().clear_activity(game_id);
    }
    notify(&app);
    Ok(())
}

/// Unpacks beside the archive; the files stay in Downloads until the user decides.
pub async fn extract_download(
    app: &AppHandle,
    game_id: i64,
    delete_archive: Option<bool>,
) -> CommandResult<()> {
    let state = app.state::<AppState>();
    let library = state.library().clone();
    let record = library.record(game_id);
    let archive = super::downloaded(&record)?;
    let had_staging = record.existing_staging().is_some();
    let staging = archive
        .parent()
        .ok_or_else(|| CommandError::msg("The download has no folder."))?
        .join(EXTRACT_DIR);
    let Some(claim) = library.claim(game_id, Activity::Extracting { percent: 0.0 }) else {
        return Ok(());
    };
    let settings = state.settings();
    let password = settings.extraction_password;
    let delete_archive = delete_archive.unwrap_or(settings.delete_archive_after_extract);
    tracing::info!(game_id, ?staging, delete_archive, "extracting download");
    notify_state(app, game_id);

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _claim = claim;
        let unpack = {
            let (library, app, archive, staging) = (
                library.clone(),
                app.clone(),
                archive.clone(),
                staging.clone(),
            );
            tokio::task::spawn_blocking(move || {
                let mut throttle = Throttle::new(200);
                let bytes = gameyfin_core::extract::extract_with(
                    &archive,
                    &staging,
                    password.as_deref(),
                    |p| {
                        if throttle.ready() {
                            library.set_activity(
                                game_id,
                                Activity::Extracting {
                                    percent: p.percent(),
                                },
                            );
                            notify_state(&app, game_id);
                        }
                    },
                )?;
                Ok::<_, gameyfin_core::CoreError>((bytes, scan_download_setups(&staging)))
            })
            .await
        };
        let title = app.state::<AppState>().title(game_id).await;

        let setups = match unpack
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
        {
            Ok((bytes, setups)) => {
                tracing::info!(game_id, bytes, ?setups, "extraction finished");
                setups
            }
            Err(e) => {
                // A rescan would take what did arrive for a finished unpack. The archive is still here.
                if !had_staging {
                    let _ = tokio::fs::remove_dir_all(&staging).await;
                }
                return fail(&app, game_id, Stage::Extract, &title, e).await;
            }
        };

        if delete_archive {
            if let Err(e) = tokio::fs::remove_file(&archive).await {
                tracing::warn!(game_id, error = %e, "could not remove the archive");
            }
        }
        record_extracted(&app, game_id, &title, staging, setups, delete_archive).await;
    });
    Ok(())
}

/// Opens the disk images an archive brought, and says why a Mac could not play what is there.
/// Without `must_start` a folder with nothing to start passes. Never a problem elsewhere.
pub async fn settle_for_mac(dir: &Path, must_start: bool) -> CommandResult<()> {
    let dir = dir.to_path_buf();
    let problem = off_thread(move || {
        if let Err(e) = gameyfin_core::mac::unpack_nested(&dir) {
            return Some(e.to_string());
        }
        if gameyfin_core::executable::is_only_for_windows(&dir) {
            return Some(gameyfin_core::runtime::NO_WINDOWS_ON_MAC.to_string());
        }
        (must_start && gameyfin_core::executable::has_nothing_for_a_mac(&dir))
            .then(|| gameyfin_core::mac::NOTHING_TO_START.to_string())
    })
    .await;
    problem.map_or(Ok(()), |problem| Err(CommandError::msg(problem)))
}

/// Records unpacked files, then installs them when that is switched on.
async fn record_extracted(
    app: &AppHandle,
    game_id: i64,
    title: &str,
    staging: PathBuf,
    setups: Vec<String>,
    archive_gone: bool,
) {
    let library = app.state::<AppState>().library().clone();
    library
        .update_record(game_id, |r| {
            r.extracted_dir = Some(staging.clone());
            r.staging_setups = setups.clone();
            r.setup_candidates = setups.clone();
            if archive_gone {
                r.archive_path = None;
                r.archive_bytes = 0;
            }
        })
        .await;
    if let Err(problem) = settle_for_mac(&staging, true).await {
        return fail(app, game_id, Stage::Install, title, problem.to_string()).await;
    }
    library.clear_activity(game_id);

    if app.state::<AppState>().settings().auto_install {
        let plan = gameyfin_core::setups::plan(&setups, title);
        match auto_setup(&plan) {
            AutoSetup::Move => super::install::finish_auto_install(app, game_id).await,
            AutoSetup::Run => {
                let started = match super::install::planned_steps(&staging, &plan) {
                    Ok(steps) => super::install::auto_run_setups(app, game_id, title, steps).await,
                    Err(e) => Err(e),
                };
                if let Err(e) = started {
                    fail(app, game_id, Stage::Install, title, e.to_string()).await;
                }
            }
            AutoSetup::Choose => {
                crate::notify::setup_needed(
                    app,
                    game_id,
                    "/downloads",
                    &format!(
                        "{title} has {} setup programs and it is unclear which is the game. Choose in Downloads.",
                        setups.len()
                    ),
                )
                .await;
            }
        }
    } else {
        crate::notify::download_finished(app, game_id, title).await;
    }
    notify_state(app, game_id);
}

/// Setups not yet run, such as DLC, keep the download for later.
fn deletes_download(choice: Option<bool>, setting: bool, pending_setups: usize) -> bool {
    choice.unwrap_or(setting && pending_setups == 0)
}

#[derive(Debug, PartialEq)]
enum AutoSetup {
    Move,
    /// The game, then its patches and DLC.
    Run,
    /// No setup is clearly the game, so someone has to choose.
    Choose,
}

fn auto_setup(plan: &gameyfin_core::setups::SetupPlan) -> AutoSetup {
    if plan.setups.is_empty() {
        AutoSetup::Move
    } else if plan.confident {
        AutoSetup::Run
    } else {
        AutoSetup::Choose
    }
}

async fn is_archive(path: &Path) -> bool {
    let path = path.to_path_buf();
    off_thread(move || gameyfin_core::classify(&path).is_ok_and(|payload| payload.is_archive()))
        .await
}

/// Adopts games restored from a backup or copied from another machine, in every games folder.
#[tauri::command]
pub async fn rescan_library(app: AppHandle, state: State<'_, AppState>) -> CommandResult<usize> {
    let _account = state.account.read().await;
    let roots = state.settings().library_roots();
    if roots.is_empty() {
        return Err(CommandError::msg(
            "No games folder configured yet. Set one in Settings.",
        ));
    }
    // Every view rescans on open; a known-down server would only add a connect timeout.
    if !state.is_unreachable() {
        state.invalidate_catalog();
    }
    let mut found = 0;
    for root in &roots {
        found += state.library().rescan(Path::new(root)).await;
    }
    notify(&app);
    adopt_in_background(app);
    Ok(found)
}

/// Finds what to launch in rescanned games, in the background as folders can hold many.
pub(crate) fn adopt_in_background(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        super::install::adopt_found_installs(&state).await;
        notify(&app);
    });
}

/// Deletes the unpacked files left in Downloads after installing.
#[tauri::command]
pub async fn delete_staging(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<()> {
    let _claim = claim(
        &state,
        game_id,
        Activity::preparing("Deleting the unpacked files"),
    )?;
    let staging = state.library().record(game_id).existing_staging();
    if let Some(dir) = &staging {
        remove_tree(dir).await?;
    }
    super::forget_staging(&state, game_id, staging.as_deref()).await;
    notify(&app);
    Ok(())
}

/// Deletes everything a game has in Downloads and any failure left from it.
#[tauri::command]
pub async fn delete_download(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    expected_folder: Option<String>,
) -> CommandResult<()> {
    let _account = state.account.read().await;
    let claim = claim(
        &state,
        game_id,
        Activity::preparing("Deleting the download"),
    )?;
    let record = state.library().record(game_id);
    let mut targets = download_targets(
        &record,
        super::downloads_dir_for(&state, game_id).await.ok(),
    );
    if let Some(expected) = expected_folder {
        let path = Path::new(&expected);
        targets.retain(|target| target.try_exists().unwrap_or(true));
        if !matches_download(&targets, path, game_id, &state.settings().library_roots())
            || record.partial_download.is_some()
            || state.settings().queue.iter().any(|job| job.id == game_id)
        {
            return Err(CommandError::msg(
                "This download changed. Refresh Storage and try again.",
            ));
        }
    }
    remove_targets(&state, game_id, record.install_dir.as_deref(), targets).await?;
    drop(claim);
    state.library().clear_activity(game_id);
    notify(&app);
    Ok(())
}

async fn remove_tree(dir: &Path) -> CommandResult<()> {
    tracing::info!(?dir, "deleting");
    tokio::fs::remove_dir_all(dir)
        .await
        .context(format!("Could not delete {}", dir.display()))
}

/// Where a game's download files can be, deduplicated so a parent takes its children.
fn download_targets(
    record: &crate::library_state::GameRecord,
    derived: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = Vec::new();
    let recorded = record.download_dirs().chain(record.extracted_dir.clone());
    for candidate in recorded.chain(derived) {
        if !targets.iter().any(|t| candidate.starts_with(t)) {
            targets.retain(|t| !t.starts_with(&candidate));
            targets.push(candidate);
        }
    }
    targets
}

/// Removes and forgets a game's download files. Keeps everything when `keep` sits inside them.
async fn remove_download(state: &AppState, game_id: i64, keep: Option<&Path>) -> CommandResult<()> {
    let record = state.library().record(game_id);
    let targets = download_targets(&record, super::downloads_dir_for(state, game_id).await.ok());
    remove_targets(state, game_id, keep, targets).await
}

fn matches_download(targets: &[PathBuf], path: &Path, id: i64, roots: &[String]) -> bool {
    path.is_dir()
        && !path.is_symlink()
        && gameyfin_core::InstallLayout::game_id_from_dir(path) == Some(id)
        && roots.iter().any(|root| {
            path.parent() == Some(&gameyfin_core::InstallLayout::new(root).downloads_root())
        })
        && targets.iter().any(|t| t == path)
        && targets
            .iter()
            .all(|t| t == path || !t.try_exists().unwrap_or(true))
}

async fn remove_targets(
    state: &AppState,
    game_id: i64,
    keep: Option<&Path>,
    targets: Vec<PathBuf>,
) -> CommandResult<()> {
    if keep.is_some_and(|keep| targets.iter().any(|t| keep.starts_with(t))) {
        tracing::warn!(
            game_id,
            ?keep,
            "not deleting a download the game is installed in"
        );
        return Ok(());
    }
    for target in targets.iter().filter(|t| t.exists()) {
        remove_tree(target).await?;
    }
    state
        .library()
        .update_record(game_id, |r| {
            r.archive_path = None;
            r.archive_bytes = 0;
            r.extracted_dir = None;
            r.staging_setups.clear();
            r.partial_download = None;
        })
        .await;
    Ok(())
}

/// After an install, deletes the download if asked. `choice` overrides the setting. Failure only logs.
pub async fn discard_download_if_asked(
    app: &AppHandle,
    game_id: i64,
    install_dir: &Path,
    choice: Option<bool>,
) {
    let state = app.state::<AppState>();
    let title = state.title(game_id).await;
    let pending = super::install::pending_setups(&state.library().record(game_id), &title);
    if !deletes_download(
        choice,
        state.settings().delete_download_after_install,
        pending,
    ) {
        return;
    }
    if let Err(e) = remove_download(&state, game_id, Some(install_dir)).await {
        tracing::warn!(
            game_id,
            "could not delete the download after installing: {e}"
        );
    }
}

/// Opens a local folder. Files are refused, since the OS handler would run a program.
#[tauri::command]
pub async fn open_folder(app: AppHandle, path: String) -> CommandResult<()> {
    if !Path::new(&path).is_dir() {
        return Err(CommandError::msg(format!("{path} is not a folder.")));
    }
    crate::open::folder(&app, Path::new(&path))
}

/// Opens a web page. Only http and https, since links can come from the server.
#[tauri::command]
pub async fn open_url(app: AppHandle, url: String) -> CommandResult<()> {
    let parsed = url::Url::parse(&url).context("That is not a web address")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(CommandError::msg("Only web addresses can be opened."));
    }
    crate::open::link(&app, &parsed)
}

/// `folder` picks which of the game's folders, since Downloads must open the download.
#[tauri::command]
pub async fn open_game_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    folder: Option<LibraryFolder>,
) -> CommandResult<()> {
    let record = state.library().record(game_id);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if folder != Some(LibraryFolder::Downloads) {
        candidates.extend(record.install_dir.clone());
    }
    if folder != Some(LibraryFolder::Installations) {
        candidates.extend(record.download_dirs());
        candidates.extend(super::downloads_dir_for(&state, game_id).await.ok());
    }

    // The portal silently ignores a missing path, so fall back to the library folder.
    let dir = match candidates.into_iter().find(|p| p.is_dir()) {
        Some(existing) => existing,
        None => {
            let layout = super::layout_for(&state, game_id)?;
            let root = folder.unwrap_or(LibraryFolder::Downloads).dir(&layout);
            super::create_folder(&root).await?;
            root
        }
    };
    tracing::info!(game_id, ?dir, "opening a game folder");
    crate::open::folder(&app, &dir)
}

/// A named games folder must be a configured one.
#[tauri::command]
pub async fn open_library_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    folder: LibraryFolder,
    root: Option<String>,
) -> CommandResult<()> {
    let root = state.settings().require_root(root)?;
    let dir = folder.dir(&gameyfin_core::InstallLayout::new(&root));
    super::create_folder(&dir).await?;
    crate::open::folder(&app, &dir)
}

/// A partial update of a game's own options; a field not sent is left alone.
#[derive(Debug, Default, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[ts(export, optional_fields)]
pub struct GameOptionsPatch {
    pub launch_arguments: Option<String>,
    pub installer_arguments: Option<String>,
    pub launch_environment: Option<String>,
    /// Empty clears the pin.
    pub proton_build: Option<String>,
    pub launch_toggles: Option<gameyfin_core::environment::LaunchToggles>,
    /// An empty id returns to the fix the umu database finds.
    pub game_fix: Option<GameFix>,
}

#[tauri::command]
pub async fn set_game_options(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    options: GameOptionsPatch,
) -> CommandResult<()> {
    let chosen = |value: String| Some(value).filter(|v| !v.is_empty() && v != "auto");
    // Checked before anything is stored, so a refused fix leaves the other fields alone too.
    let game_fix = match options.game_fix {
        Some(fix) if fix.id.trim().is_empty() => Some(None),
        Some(fix) => Some(Some(
            GameFix::checked(&fix.id, &fix.store).map_err(CommandError::msg)?,
        )),
        None => None,
    };
    state
        .library()
        .update_record(game_id, |r| {
            if let Some(v) = options.launch_arguments {
                r.launch_arguments = v;
            }
            if let Some(v) = options.installer_arguments {
                r.installer_arguments = v;
            }
            if let Some(v) = options.launch_environment {
                r.launch_environment = v;
            }
            if let Some(v) = options.proton_build {
                r.proton_build = chosen(v);
            }
            if let Some(v) = options.launch_toggles {
                r.launch_toggles = v;
            }
            if let Some(v) = game_fix {
                r.game_fix = v;
            }
        })
        .await;
    notify(&app);
    Ok(())
}

#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FixCheck {
    /// The Proton build looked in.
    pub build: String,
    /// Without the file, umu runs the game with no fix and says nothing.
    pub shipped: bool,
}

#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GameOptions {
    pub launch_arguments: String,
    /// What the game's store starts it with while `launch_arguments` is empty.
    pub default_arguments: String,
    pub installer_arguments: String,
    pub launch_environment: String,
    pub proton_build: Option<String>,
    pub proton_builds: Vec<gameyfin_core::proton::InstalledProton>,
    pub launch_toggles: gameyfin_core::environment::LaunchToggles,
    /// The Proton fix chosen by hand, if one was.
    pub game_fix: Option<GameFix>,
    /// What the umu database finds for this game, which applies unless one was chosen.
    pub automatic_fix: GameFix,
    /// The fix filed under the game's Steam AppID, when the Proton build ships one.
    pub steam_fix: Option<GameFix>,
    /// Whether the build this game runs ships the fix it launches with. `None` for no fix or no build.
    pub fix_check: Option<FixCheck>,
    /// Winetricks verbs the last failed start pointed at.
    pub suggested_winetricks: Vec<String>,
}

#[tauri::command]
pub async fn game_options(state: State<'_, AppState>, game_id: i64) -> CommandResult<GameOptions> {
    let record = state.library().record(game_id);
    let proton_builds = crate::proton::installed(&state).await;
    // The build this game would run, since each ships its own set of fixes.
    let build = gameyfin_core::proton::pick(&proton_builds, record.proton_build.as_deref());
    let proton = build.as_ref().map(|build| build.path.clone());
    let automatic_fix = state.automatic_fix(game_id, proton.as_deref()).await;
    let steam_fix = match (state.game(game_id).await, &proton) {
        (Ok(game), Some(build)) => game
            .steam_app_id()
            .map(GameFix::steam)
            .filter(|fix| fix.shipped_in(build)),
        _ => None,
    };
    let fix = record.game_fix.as_ref().unwrap_or(&automatic_fix);
    let fix_check = build.filter(|_| !fix.is_default()).map(|build| FixCheck {
        shipped: fix.shipped_in(&build.path),
        build: build.name,
    });

    let default_arguments = match (&record.install_dir, &record.executable) {
        (Some(dir), Some(executable)) => super::gog_task(dir, &dir.join(executable))
            .await
            .map(|task| gameyfin_core::arguments::join(&task.arguments))
            .unwrap_or_default(),
        _ => String::new(),
    };

    Ok(GameOptions {
        launch_arguments: record.launch_arguments,
        default_arguments,
        installer_arguments: record.installer_arguments,
        launch_environment: record.launch_environment,
        proton_build: record.proton_build,
        proton_builds,
        launch_toggles: record.launch_toggles,
        game_fix: record.game_fix,
        automatic_fix,
        steam_fix,
        fix_check,
        suggested_winetricks: record.suggested_winetricks,
    })
}

/// `executable` must be inside the install folder, given relative or absolute.
#[tauri::command]
pub async fn set_game_executable(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
    executable: String,
) -> CommandResult<()> {
    let dir = state
        .library()
        .record(game_id)
        .install_dir
        .ok_or_else(|| CommandError::msg("This game is not installed."))?;
    let chosen = program_of(Path::new(&executable));
    let relative = relative_choice(&dir, &chosen.to_string_lossy())?;
    if !super::contained(&dir, &relative)?.is_file() {
        return Err(CommandError::msg(format!("{executable} is not a file.")));
    }
    state
        .library()
        .update_record(game_id, |r| r.executable = Some(relative))
        .await;
    notify(&app);
    Ok(())
}

/// The program behind a chosen file. A Mac's file picker answers with the whole app.
fn program_of(chosen: &Path) -> PathBuf {
    let app = cfg!(target_os = "macos") && chosen.extension().is_some_and(|e| e == "app");
    app.then(|| gameyfin_core::mac::bundle_program(chosen))
        .flatten()
        .unwrap_or_else(|| chosen.to_path_buf())
}

/// The path to store for a chosen file, relative since the folder can move.
fn relative_choice(dir: &Path, chosen: &str) -> CommandResult<String> {
    let path = Path::new(chosen);
    if !path.is_absolute() {
        return Ok(chosen.to_string());
    }
    let outside = || CommandError::msg(format!("{chosen} is not inside this game's folder."));
    // Through the resolved paths, so a symlinked games folder does not read as outside it.
    let (resolved, root) = (
        path.canonicalize().map_err(|_| outside())?,
        dir.canonicalize().map_err(|_| outside())?,
    );
    crate::library_state::relative_to(&resolved, &root).ok_or_else(outside)
}

/// Everything launchable, best first, the user's choice on top while it exists.
#[tauri::command]
pub async fn list_executables(
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<Vec<String>> {
    let record = state.library().record(game_id);
    let Some(dir) = record.install_dir.filter(|d| d.exists()) else {
        return Ok(Vec::new());
    };
    let scan_dir = dir.clone();
    let title = state.title(game_id).await;
    // Every candidate: a picker offering one file cannot change anything.
    let paths = blocking("could not scan for executables", move || {
        gameyfin_core::executable::candidates(&scan_dir, &title)
    })
    .await?
    .into_iter()
    .map(|candidate| candidate.path)
    .collect::<Vec<_>>();

    let settings = state.settings();
    let mut listed: Vec<String> = paths
        .iter()
        .filter_map(|p| crate::library_state::relative_to(p, &dir))
        .filter(|relative| !settings.is_ignored_executable(relative))
        .collect();
    if let Some(chosen) = record.executable.filter(|rel| dir.join(rel).exists()) {
        listed.retain(|rel| rel != &chosen);
        listed.insert(0, chosen);
    }
    Ok(listed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_download_with_nothing_for_a_mac_is_not_installed_over_a_game() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Manual.pdf"), b"x").unwrap();
        assert!(settle_for_mac(&root, true).await.is_err());
        // Nothing would be lost, so someone who knows better may go on.
        assert!(settle_for_mac(&root, false).await.is_ok());

        std::fs::write(root.join("Game.exe"), b"MZ").unwrap();
        assert!(settle_for_mac(&root, false).await.is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn storage_only_cleans_the_download_that_was_confirmed() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let roots = vec![root.display().to_string()];
        let layout = gameyfin_core::InstallLayout::new(&root);
        let download = layout.downloads_dir(1, "Game");
        let game = layout.install_dir(1, "Game");
        std::fs::create_dir_all(&download).unwrap();
        std::fs::create_dir_all(&game).unwrap();
        let wanted = std::slice::from_ref(&download);
        assert!(matches_download(wanted, &download, 1, &roots));
        assert!(!matches_download(wanted, &download, 2, &roots));
        assert!(!matches_download(wanted, &game, 1, &roots));
        assert!(!matches_download(
            &[download.clone(), game],
            &download,
            1,
            &roots
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_archive_to_keep_is_saved_before_it_is_unpacked() {
        let settings =
            |auto_extract, auto_install, delete_archive_after_extract| crate::settings::Settings {
                auto_extract,
                auto_install,
                delete_archive_after_extract,
                ..Default::default()
            };
        assert!(unpacks_on_arrival(&settings(true, false, true)));
        assert!(unpacks_on_arrival(&settings(false, true, true)));
        assert!(!unpacks_on_arrival(&settings(true, true, false)));
        assert!(!unpacks_on_arrival(&settings(false, false, true)));
    }

    #[test]
    fn setups_still_to_run_keep_the_download_unless_the_user_says_otherwise() {
        assert!(deletes_download(None, true, 0));
        assert!(!deletes_download(None, true, 1));
        assert!(!deletes_download(None, false, 0));
        assert!(deletes_download(Some(true), false, 2));
        assert!(!deletes_download(Some(false), true, 0));
    }

    #[test]
    fn automatic_install_runs_a_clear_plan_and_asks_otherwise() {
        let plan = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            gameyfin_core::setups::plan(&names, "Wall World")
        };
        assert_eq!(auto_setup(&plan(&[])), AutoSetup::Move);
        assert_eq!(auto_setup(&plan(&["setup.exe"])), AutoSetup::Run);
        let game_and_dlc = plan(&[
            "setup_wall_world_1.2.4.513_(64bit)_(67993).exe",
            "setup_wall_world_deep_threat_1.2.4.513_(64bit)_(67993).exe",
        ]);
        assert_eq!(auto_setup(&game_and_dlc), AutoSetup::Run);
        assert_eq!(
            auto_setup(&plan(&["setup_alpha.exe", "setup_beta.exe"])),
            AutoSetup::Choose
        );
    }

    #[test]
    fn a_browsed_file_is_stored_relative_to_the_game() {
        let root = std::env::temp_dir().join(format!("gameyfin-choice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("game");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("game.exe"), b"MZ").unwrap();
        // Built rather than written out: the separator is the platform's.
        let relative = Path::new("bin").join("game.exe").display().to_string();

        // What a file dialog hands back.
        let absolute = dir.join("bin").join("game.exe").display().to_string();
        assert_eq!(relative_choice(&dir, &absolute).unwrap(), relative);
        // A relative path is already what we store.
        assert_eq!(relative_choice(&dir, &relative).unwrap(), relative);

        // Free choice stops at the game's folder.
        let elsewhere = root.join("other");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("game.exe"), b"MZ").unwrap();
        let outside = elsewhere.join("game.exe").display().to_string();
        assert!(relative_choice(&dir, &outside).is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn download_targets_collapse_into_their_parents() {
        let record = crate::library_state::GameRecord {
            archive_path: Some("/g/Downloads/(1) A/a.zip".into()),
            extracted_dir: Some("/g/Downloads/(1) A/extracted".into()),
            ..Default::default()
        };
        assert_eq!(
            download_targets(&record, Some("/g/Downloads/(1) A".into())),
            vec![PathBuf::from("/g/Downloads/(1) A")]
        );
        assert!(download_targets(&Default::default(), None).is_empty());
    }
}
