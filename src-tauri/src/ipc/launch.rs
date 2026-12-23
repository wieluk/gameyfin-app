//! Launching games and preparing the compatibility prefixes Windows programs run in.

use std::path::{Path, PathBuf};

use gameyfin_core::{PrefixState, WindowsRuntime};
use tauri::{AppHandle, Manager, State};

use super::notify;
use crate::error::{CommandError, CommandResult, Context};
use crate::library_state::{Activity, Stage};
use crate::saves::LaunchGate;
use crate::state::AppState;

/// Every failure is logged: a launch that fails silently leaves nothing to diagnose.
#[tauri::command]
pub async fn launch_game(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<()> {
    start(&app, &state, game_id, false).await
}

/// Only offered once the game would not start without administrator rights.
#[tauri::command]
pub async fn launch_game_elevated(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<()> {
    if !cfg!(windows) {
        return Err(CommandError::msg(
            "Running as administrator only applies on Windows.",
        ));
    }
    start(&app, &state, game_id, true).await
}

async fn start(
    app: &AppHandle,
    state: &AppState,
    game_id: i64,
    elevated: bool,
) -> CommandResult<()> {
    let _account = state.account.read().await;
    if !state.settings().has_session() {
        return Err(CommandError::msg(
            "Sign in to the account that owns this game first.",
        ));
    }
    tracing::info!(game_id, elevated, "launch requested");
    let Some(claim) = state
        .library()
        .claim(game_id, Activity::preparing("Starting"))
    else {
        tracing::info!(game_id, "already busy; ignoring the launch request");
        return Ok(());
    };
    notify(app);
    let result = launch(app, state, game_id, claim, elevated).await;
    if let Err(e) = &result {
        tracing::error!(game_id, "could not launch: {e}");
    }
    notify(app);
    result
}

async fn launch(
    app: &AppHandle,
    state: &AppState,
    game_id: i64,
    claim: crate::library_state::Claim,
    elevated: bool,
) -> CommandResult<()> {
    let record = state.library().record(game_id);
    let install_dir = record
        .install_dir
        .clone()
        .filter(|d| d.exists())
        .ok_or_else(|| CommandError::msg("This game is not installed."))?;
    // The two cases read the same to the code and not at all the same to the user: one
    // has never been asked, the other picked a file that has since gone.
    let executable = match record.executable.as_deref() {
        Some(chosen) => super::contained(&install_dir, chosen)
            .ok()
            .filter(|p| p.is_file())
            .ok_or_else(|| {
                CommandError::msg(format!(
                    "{chosen} is no longer in this game's folder. \
                     Choose another file under Installed."
                ))
            })?,
        None => {
            return Err(CommandError::msg(
                "No launch executable has been chosen yet. Choose one under Installed.",
            ))
        }
    };
    super::ensure_windows_program(&executable, "install")?;

    let mut launched_with = None;
    let mut config = if gameyfin_core::needs_proton(&executable) {
        let (runtime, prefix, prepared) =
            ready_windows_prefix(app, game_id, Some(&executable)).await?;
        tracing::info!(
            game_id,
            runtime = runtime.kind(),
            dxvk = prepared.dxvk.as_deref().unwrap_or("none"),
            vkd3d = prepared.vkd3d.as_deref().unwrap_or("none"),
            ?executable,
            "launching a Windows game"
        );
        launched_with = Some(runtime.description());
        // The prefix's own record, since it knows which components actually went in.
        let overrides = gameyfin_core::graphics::overrides_for_prefix(&prepared);
        let mut config = gameyfin_core::LaunchConfig::for_windows_program_with(
            &executable,
            prefix,
            &runtime,
            &overrides,
        );
        apply_game_runtime(state, game_id, &runtime, &mut config).await;
        config
    } else {
        gameyfin_core::extract::make_runnable(&executable);
        gameyfin_core::LaunchConfig::native(&executable)
    };

    // After the prefix exists (Proton saves live inside it) and before the game reads them.
    if crate::saves::before_launch(app, state, game_id).await == LaunchGate::AwaitingSaveDecision {
        tracing::info!(
            game_id,
            "holding the launch until the save question is answered"
        );
        return Ok(());
    }

    let gog = super::gog_task(&install_dir, &executable).await;
    config.working_dir = gog.as_ref().and_then(|task| task.working_dir.clone());
    // Typed options replace GOG's, which the options box shows while it is empty.
    config
        .arguments
        .extend(if record.launch_arguments.trim().is_empty() {
            gog.map(|task| task.arguments).unwrap_or_default()
        } else {
            gameyfin_core::arguments::split(&record.launch_arguments)
        });
    apply_game_options(&record, &mut config);

    let command =
        gameyfin_core::resolve_command(&config).context("could not build the launch command")?;
    tracing::debug!(game_id, program = ?command.program, args = ?command.args, "resolved command");

    let stopper = state.processes.register(game_id);
    let teardown = command.wine_teardown();
    let running = Activity::Running {
        since: super::now_iso8601(),
        executable: Some(super::file_label(&executable)),
        runtime: launched_with,
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Dropped last, since it may quit the app.
        let _session = crate::tray::PlaySession::begin(&app, game_id);
        let _claim = claim;
        let state = app.state::<AppState>();
        let library = state.library().clone();
        library
            .update_record(game_id, |r| r.launch_elevation = false)
            .await;
        let started = || {
            library.set_activity(game_id, running);
            notify(&app);
            crate::tray::game_started(&app);
        };
        let ((ended, counted), lowered) = if elevated {
            started();
            let run = run_as_administrator(&command, &stopper);
            (counting_playtime(&library, game_id, run).await, false)
        } else {
            let (spawned, lowered) =
                spawn_without_elevation(&library, game_id, &command, &executable).await;
            let supervisor = match spawned {
                Ok(supervisor) => supervisor,
                Err(e) => {
                    state.processes.finish(game_id);
                    if matches!(e, gameyfin_core::CoreError::ElevationRequired { .. }) {
                        offer_elevation(&library, game_id).await;
                    }
                    library.fail(game_id, Stage::Launch, e.to_string());
                    return notify(&app);
                }
            };
            started();
            let run = supervisor.wait_or_stop(&stopper, teardown);
            (counting_playtime(&library, game_id, run).await, lowered)
        };
        crate::tray::game_ended();
        state.processes.finish(game_id);
        // Back to Gameyfin, where the save upload and any failure to start are shown.
        if state.settings().focus_after_game && !crate::tray::quits_after_game() {
            crate::tray::reveal(&app, None);
        }
        match ended {
            Ok(session) if session.is_meaningful() => {
                tracing::info!(game_id, duration = ?session.duration, end = ?session.end, "game ended");
                let minutes = session.minutes_played().saturating_sub(counted);
                library
                    .update_record(game_id, |r| {
                        r.minutes_played += minutes;
                        r.last_played_at = Some(super::now_iso8601());
                        r.suggested_winetricks.clear();
                    })
                    .await;
                library.set_activity(game_id, Activity::preparing("Finishing save backup"));
                notify(&app);
                crate::saves::after_exit(&app, &state, game_id).await;
                library.clear_activity(game_id);
            }
            Ok(session) => {
                let verbs = gameyfin_core::diagnose::winetricks_for(&session.error_output);
                match failed_to_start(&session, &verbs) {
                    Some(mut message) => {
                        if lowered {
                            offer_elevation(&library, game_id).await;
                            message.push_str(
                                "\n\nIt was started without the administrator rights its settings ask for. \
                                 If it needs them, run it as administrator.",
                            );
                        }
                        tracing::error!(
                            game_id,
                            duration = ?session.duration,
                            end = ?session.end,
                            output = %session.error_output,
                            "the game exited immediately"
                        );
                        // Kept so the game's prefix options can offer these ticked.
                        library
                            .update_record(game_id, |r| {
                                r.suggested_winetricks =
                                    verbs.iter().map(|v| v.to_string()).collect();
                            })
                            .await;
                        library.fail(game_id, Stage::Launch, message);
                    }
                    None => library.clear_activity(game_id),
                }
            }
            Err(e) => {
                // A dismissed consent dialog, which the same button retries.
                if elevated {
                    offer_elevation(&library, game_id).await;
                }
                library.fail(game_id, Stage::Launch, e.to_string());
            }
        }
        notify(&app);
        crate::proton::remove_replaced_later(&app);
    });
    Ok(())
}

/// Adds playtime to the record as it passes, so a crash or a logout costs a minute rather
/// than the session. Returns the minutes already added.
async fn counting_playtime<T>(
    library: &crate::library_state::LibraryState,
    game_id: i64,
    session: impl std::future::Future<Output = T>,
) -> (T, u32) {
    let started = std::time::Instant::now();
    let mut counted = 0;
    tokio::pin!(session);
    loop {
        tokio::select! {
            ended = &mut session => return (ended, counted),
            _ = tokio::time::sleep(COUNT_EVERY) => {}
        }
        let minutes = (started.elapsed().as_secs() / 60) as u32;
        let more = minutes.saturating_sub(counted);
        if more == 0 {
            continue;
        }
        counted = minutes;
        library
            .update_record(game_id, |r| {
                r.minutes_played += more;
                r.last_played_at = Some(super::now_iso8601());
            })
            .await;
    }
}

const COUNT_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Installers often tick "Run as administrator" on a game that does not need it, and Windows
/// then refuses to start it from here. Returns whether it started without those rights.
async fn spawn_without_elevation(
    library: &crate::library_state::LibraryState,
    game_id: i64,
    command: &gameyfin_core::ResolvedCommand,
    executable: &Path,
) -> (gameyfin_core::CoreResult<gameyfin_core::Supervisor>, bool) {
    use gameyfin_core::compat_flags;

    let refused = |spawned: &gameyfin_core::CoreResult<_>| {
        matches!(
            spawned,
            Err(gameyfin_core::CoreError::ElevationRequired { .. })
        )
    };
    let spawned = gameyfin_core::Supervisor::spawn(command);
    if !refused(&spawned) {
        // Unticked by us earlier, so a game that fails now may be one that needed it after all.
        return (spawned, library.record(game_id).run_as_admin_cleared);
    }

    let mut invoker = command.clone();
    let (key, value) = compat_flags::RUN_AS_INVOKER;
    invoker.env.insert(key.to_string(), value.to_string());
    let spawned = gameyfin_core::Supervisor::spawn(&invoker);
    if !refused(&spawned) {
        tracing::info!(
            game_id,
            "started without the administrator rights it asks for"
        );
        return (spawned, true);
    }

    // What unticking the box on the Compatibility tab does, which the variable did not override.
    if !compat_flags::clear_run_as_admin(executable) {
        return (spawned, false);
    }
    tracing::info!(
        game_id,
        ?executable,
        "unticked Run as administrator in its compatibility settings"
    );
    library
        .update_record(game_id, |r| r.run_as_admin_cleared = true)
        .await;
    (gameyfin_core::Supervisor::spawn(command), true)
}

/// Started by the shell, which waits for it, so only its run time and exit code come back.
async fn run_as_administrator(
    command: &gameyfin_core::ResolvedCommand,
    stop: &gameyfin_core::Stopper,
) -> gameyfin_core::CoreResult<gameyfin_core::Session> {
    let since = std::time::Instant::now();
    let run = gameyfin_core::run_elevated(command, stop).await?;
    Ok(gameyfin_core::Session {
        duration: since.elapsed(),
        end: match run.status {
            None if stop.was_stopped() => gameyfin_core::SessionEnd::Terminated,
            code => gameyfin_core::SessionEnd::Exited { code },
        },
        error_output: run.stderr,
    })
}

async fn offer_elevation(library: &crate::library_state::LibraryState, game_id: i64) {
    library
        .update_record(game_id, |r| r.launch_elevation = true)
        .await;
}

/// Stops an installer or a game, including a repack installer frozen out of memory.
#[tauri::command]
pub async fn stop_game(
    app: AppHandle,
    state: State<'_, AppState>,
    game_id: i64,
) -> CommandResult<()> {
    if let Some(stopper) = state.processes.get(game_id) {
        stopper.stop();
    }
    notify(&app);
    Ok(())
}

/// Explains a short run. The supervisor waits out a launcher's hand-off, so even a clean
/// exit this early means the game is gone. Only a stop the user asked for stays quiet.
fn failed_to_start(session: &gameyfin_core::Session, verbs: &[&str]) -> Option<String> {
    let code = match session.end {
        gameyfin_core::SessionEnd::Exited { code } => code,
        gameyfin_core::SessionEnd::Terminated => return None,
    };
    let seconds = session.duration.as_secs();
    let how = match code {
        Some(0) => format!("The game closed after {seconds}s without reporting an error"),
        Some(code) => format!("The game exited after {seconds}s with code {code}"),
        None => format!("The game was killed after {seconds}s"),
    };
    // Wine prints pages of `fixme:` on a normal run; what went wrong is at the end.
    let lines: Vec<&str> = session
        .error_output
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let tail = lines[lines.len().saturating_sub(12)..].join("\n");
    // A named missing component has a precise fix, ahead of the general advice.
    let advice = if verbs.is_empty() {
        gameyfin_core::diagnose::explain(&session.error_output).map(str::to_string)
    } else {
        Some(format!(
            "Windows components the game needs are missing: {}. Install them from the game's \
             Compatibility prefix under Installed, where they are already ticked.",
            verbs.join(", ")
        ))
    };
    Some(match (advice, tail.is_empty()) {
        (Some(advice), true) => format!("{advice}\n\n{how}."),
        (Some(advice), false) => format!("{advice}\n\n{how}:\n{tail}"),
        // Silent exits are often DRM or a launcher check failing before any window opens.
        (None, true) => format!(
            "{how} and wrote nothing that explains why. Games that need Steam, an Xbox \
             service or anti-cheat often close like this."
        ),
        (None, false) => format!("{how}:\n{tail}"),
    })
}

/// Settings that follow the game into its Windows runtime: library mounts and the umu id.
/// The game's own switches and variables, for its setup programs as well as the game itself.
pub fn apply_game_options(
    record: &crate::library_state::GameRecord,
    config: &mut gameyfin_core::LaunchConfig,
) {
    // Before the typed block, so a variable set by hand still wins.
    let proton = matches!(config.runtime, gameyfin_core::Runtime::Proton { .. });
    config
        .environment
        .extend(gameyfin_core::environment::for_toggles(
            &record.launch_toggles,
            proton,
        ));
    // DLL overrides merge, so `dxgi=builtin` does not also bring back the Mono and Gecko prompts.
    for (key, value) in gameyfin_core::environment::parse(&record.launch_environment) {
        let value = if key == "WINEDLLOVERRIDES" {
            let current = config.environment.get(&key).cloned().unwrap_or_default();
            gameyfin_core::DllOverrides::parse(&current)
                .merged_with(gameyfin_core::DllOverrides::parse(&value))
                .to_env()
        } else {
            value
        };
        config.environment.insert(key, value);
    }
}

pub async fn apply_game_runtime(
    state: &AppState,
    game_id: i64,
    runtime: &WindowsRuntime,
    config: &mut gameyfin_core::LaunchConfig,
) {
    config
        .environment
        .extend(crate::proton::container_mounts(state, runtime));
    if let gameyfin_core::Runtime::Proton {
        umu_id,
        store,
        proton,
        ..
    } = &mut config.runtime
    {
        let fix = state.game_fix(game_id, Some(proton)).await;
        tracing::info!(game_id, umu_id = %fix.id, store = %fix.store, "the Proton fix this run names");
        (*umu_id, *store) = (fix.id, fix.store);
    }
}

/// Finds a Windows runtime and readies the game's prefix, reporting it as `Preparing`
/// because a first run downloads hundreds of megabytes.
pub async fn ready_windows_prefix(
    app: &AppHandle,
    game_id: i64,
    program: Option<&Path>,
) -> CommandResult<(WindowsRuntime, PathBuf, PrefixState)> {
    let state = app.state::<AppState>();
    let config_dir = state.config_dir();
    let preparing = |message: String| {
        state
            .library()
            .set_activity(game_id, Activity::preparing(message));
        super::notify_state(app, game_id);
    };

    // Wine when umu cannot run, or for a 32-bit program without 32-bit host libraries.
    let wine_only = crate::proton::umu_launcher().await.is_err()
        || (!gameyfin_core::runtime::has_32bit_support()
            && program.is_some_and(gameyfin_core::executable::is_32bit_windows_program));
    {
        let _runtime_lock = state.runtime_lock().await;
        let missing = if wine_only {
            gameyfin_core::wine::installed(&config_dir)
                .is_none()
                .then_some("Wine")
        } else {
            gameyfin_core::proton::installed(&config_dir)
                .is_empty()
                .then_some("Proton")
        };
        if let Some(name) = missing {
            preparing(format!(
                "Downloading {name} for Windows games. This happens once and can take several minutes."
            ));
            if wine_only {
                if let Err(e) = crate::wine::ensure(app, &state, game_id).await {
                    tracing::warn!(game_id, error = %e, "could not download Wine");
                }
            } else {
                crate::proton::ensure_default(app, &state, Some(game_id)).await;
            }
        }
    }

    let runtime = {
        // Shared with the installer of builds, which removes the ones no game runs on.
        let _runtime_lock = state.runtime_lock().await;
        let runtime = crate::proton::runtime_for_game(&state, game_id, program).await?;
        if let WindowsRuntime::Umu { proton, .. } = &runtime {
            state.runs_on_proton(game_id, proton);
        }
        runtime
    };
    // Wine fails within milliseconds when the prefix's parent is missing.
    let prefix = super::layout_for(&state, game_id)?.prefix_dir(game_id);
    tokio::fs::create_dir_all(&prefix)
        .await
        .context("could not create the compatibility prefix")?;

    // A different runtime version must update the prefix, or reinstalls Wine's Direct3D DLLs.
    let runtime_identity = match &runtime {
        WindowsRuntime::Umu { build, .. } => format!("umu {build}"),
        _ => gameyfin_core::wine::installed(&config_dir).map_or_else(
            || runtime.kind().to_string(),
            |w| format!("wine {}", w.version),
        ),
    };
    let mut wanted = PrefixState {
        dpi: screen_dpi(app),
        runtime: runtime_identity,
        ..PrefixState::default()
    };
    let needs_setup = !gameyfin_core::prefix::is_prepared(&prefix, &wanted);
    if needs_setup {
        let container = if runtime.is_wine() {
            ""
        } else {
            " It may also download the Steam Runtime."
        };
        preparing(format!(
            "Setting up {} for this game. The first run can take several minutes.{container}",
            runtime.description()
        ));
    }

    // Proton manages its own DXVK; only resolved when needed, so a plain launch stays offline.
    let components = if !runtime.is_wine() {
        gameyfin_core::InstalledGraphics::default()
    } else if needs_setup {
        let _runtime_lock = state.runtime_lock().await;
        crate::graphics::ensure_installed(app, &state, game_id).await?
    } else {
        gameyfin_core::graphics::installed(&config_dir)
    };
    (wanted.dxvk, wanted.vkd3d) = components.versions();

    if !gameyfin_core::prefix::is_prepared(&prefix, &wanted) {
        let mounts = crate::proton::container_mounts(&state, &runtime);
        prepare_prefix(&runtime, &prefix, &wanted, &components, mounts)
            .await
            .map_err(CommandError::Message)?;
    }
    Ok((runtime, prefix, wanted))
}

async fn run_logged(command: &gameyfin_core::ResolvedCommand, what: &str) -> bool {
    match gameyfin_core::run_capturing(command).await {
        Ok(run) if run.success() => true,
        Ok(run) => {
            tracing::warn!(output = %run.tail(4), "could not {what}");
            false
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not {what}");
            false
        }
    }
}

/// Initialises a prefix once. The overrides suppress Mono and Gecko dialogs that hang boot.
async fn prepare_prefix(
    runtime: &WindowsRuntime,
    prefix: &Path,
    wanted: &PrefixState,
    components: &gameyfin_core::InstalledGraphics,
    mounts: Option<(String, String)>,
) -> Result<(), String> {
    use gameyfin_core::prefix;

    if !runtime.is_wine() {
        return prepare_umu_prefix(runtime, prefix, wanted, mounts).await;
    }
    tracing::info!(
        ?prefix,
        dpi = wanted.dpi,
        runtime = runtime.kind(),
        "preparing a Wine prefix"
    );

    match gameyfin_core::run_capturing(&prefix::boot_command(runtime, prefix)).await {
        Ok(run) if !run.success() => {
            tracing::warn!(?prefix, output = %run.tail(8), "prefix initialisation reported an error; continuing")
        }
        Ok(_) => {}
        Err(e) => {
            return Err(format!(
                "could not initialise the compatibility prefix: {e}"
            ))
        }
    }
    run_logged(
        &prefix::dpi_command(runtime, prefix, wanted.dpi),
        "set the prefix DPI",
    )
    .await;
    // Without an active theme Wine draws Windows 2000 controls.
    if prefix::has_bundled_theme(prefix) {
        for command in prefix::theme_commands(runtime, prefix) {
            run_logged(&command, "set the prefix theme").await;
        }
    }
    // wineboot can report success and still leave no drive_c.
    if !prefix::wine_root(prefix).join("drive_c").is_dir() {
        return Err(format!(
            "The compatibility prefix at {} was not set up correctly: drive_c is missing. Deleting that folder and trying again usually fixes it.",
            prefix.display()
        ));
    }

    // Last: wineboot reinstalls Wine's own Direct3D DLLs over anything copied earlier.
    let mut installed = PrefixState {
        dxvk: None,
        vkd3d: None,
        ..wanted.clone()
    };
    match gameyfin_core::graphics::install_into_prefix(prefix, components) {
        Ok(dlls) if !dlls.is_empty() => {
            let overrides = gameyfin_core::graphics::overrides_for(&dlls);
            for command in prefix::override_commands(runtime, prefix, &overrides) {
                run_logged(&command, "set a DLL override").await;
            }
            (installed.dxvk, installed.vkd3d) = components.versions();
        }
        Ok(_) => {}
        // Not fatal: WineD3D still runs, and recording nothing makes the next launch retry.
        Err(e) => tracing::warn!(?prefix, error = %e, "could not install the Direct3D components"),
    }
    if let Err(e) = prefix::mark_prepared(prefix, &installed) {
        tracing::debug!(?prefix, error = %e, "could not record prefix preparation");
    }
    Ok(())
}

/// Proton's script builds or upgrades the prefix itself, so setup is one registry import.
async fn prepare_umu_prefix(
    runtime: &WindowsRuntime,
    prefix: &Path,
    wanted: &PrefixState,
    mounts: Option<(String, String)>,
) -> Result<(), String> {
    use gameyfin_core::prefix;

    tracing::info!(?prefix, dpi = wanted.dpi, runtime = %runtime.description(), "preparing a prefix through umu");
    let file = prefix.join(prefix::REGISTRY_FILE);
    tokio::fs::write(&file, prefix::registry_file(wanted.dpi))
        .await
        .map_err(|e| format!("could not write the prefix setup: {e}"))?;
    let mut import = prefix::import_command(runtime, prefix, &file);
    import.env.extend(mounts);
    let output = match gameyfin_core::run_capturing(&import).await {
        Ok(run) if run.success() => String::new(),
        Ok(run) => run.tail(12),
        Err(e) => return Err(format!("could not start umu: {e}")),
    };
    let _ = tokio::fs::remove_file(&file).await;

    if !prefix::wine_root(prefix).join("drive_c").is_dir() {
        return Err(match gameyfin_core::diagnose::explain(&output) {
            Some(advice) => advice.to_string(),
            None => format!(
                "umu could not set up the compatibility prefix at {}:\n{output}",
                prefix.display()
            ),
        });
    }
    if let Err(e) = prefix::mark_prepared(prefix, wanted) {
        tracing::debug!(?prefix, error = %e, "could not record prefix preparation");
    }
    Ok(())
}

/// From the monitor the window is on, where an installer will open. No monitor, no guess.
fn screen_dpi(app: &AppHandle) -> u32 {
    let window = app.get_webview_window("main");
    let monitor = window
        .as_ref()
        .and_then(|w| w.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    match monitor {
        Some(monitor) => {
            let scale = monitor.scale_factor();
            let height = (f64::from(monitor.size().height) / scale).round() as u32;
            gameyfin_core::dpi_for_screen(scale, Some(height))
        }
        None => gameyfin_core::dpi_for_screen(
            window.and_then(|w| w.scale_factor().ok()).unwrap_or(1.0),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gameyfin_core::{Session, SessionEnd};
    use std::time::Duration;

    fn session(end: SessionEnd, output: &str) -> Session {
        Session {
            duration: Duration::from_secs(3),
            end,
            error_output: output.to_string(),
        }
    }

    #[test]
    fn a_clean_quick_exit_is_reported() {
        let message = failed_to_start(&session(SessionEnd::Exited { code: Some(0) }, ""), &[])
            .expect("a silent exit should explain itself");
        assert!(message.starts_with("The game closed after 3s without reporting an error"));
    }

    #[test]
    fn a_crash_shows_its_code_and_output() {
        let message = failed_to_start(
            &session(SessionEnd::Exited { code: Some(5) }, "err: something broke"),
            &[],
        )
        .unwrap();
        assert_eq!(
            message,
            "The game exited after 3s with code 5:\nerr: something broke"
        );
    }

    #[test]
    fn a_signal_is_reported() {
        let message =
            failed_to_start(&session(SessionEnd::Exited { code: None }, ""), &[]).unwrap();
        assert!(message.starts_with("The game was killed after 3s"));
    }

    #[test]
    fn a_stop_the_user_asked_for_stays_quiet() {
        assert_eq!(
            failed_to_start(&session(SessionEnd::Terminated, ""), &[]),
            None
        );
    }
}
