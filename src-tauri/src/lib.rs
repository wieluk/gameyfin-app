//! The app shell: window, IPC and setup. What is testable lives in the `gameyfin-*` crates.

mod auth_flow;
mod cli;
mod downloads;
mod error;
mod gamepad;
mod graphics;
mod image_cache;
mod images;
mod integrations;
mod ipc;
mod library_state;
#[cfg(target_os = "macos")]
mod menu;
mod notify;
mod open;
mod persist;
mod progress;
mod proton;
mod rendering;
mod sandbox;
mod saves;
mod server_watch;
mod settings;
mod sidecar;
mod state;
mod taskbar;
mod tray;
mod updater;
mod wine;

use tauri::{Emitter, Manager};

use state::AppState;

/// The bundle identifier, which names the app's folders.
const APP_ID: &str = "org.gameyfin.gameyfin-app";

/// Lets the log level change once the user's setting is known.
static LOG_RELOAD: std::sync::OnceLock<
    tracing_subscriber::reload::Handle<tracing_subscriber::EnvFilter, tracing_subscriber::Registry>,
> = std::sync::OnceLock::new();

pub fn set_log_level(level: settings::LogLevel) -> Result<(), String> {
    let Some(handle) = LOG_RELOAD.get() else {
        return Err("logging is not initialised".into());
    };
    handle
        .reload(tracing_subscriber::EnvFilter::new(level.filter()))
        .map_err(|e| format!("could not change the log level: {e}"))?;
    tracing::info!(?level, "log level changed");
    Ok(())
}

/// Mirrors Tauri's own resolution without an AppHandle, so logging starts before the app.
pub fn log_directory() -> std::path::PathBuf {
    let (base, logs) = if cfg!(windows) {
        (env_dir("APPDATA"), "logs")
    } else if cfg!(target_os = "macos") {
        let logs = env_dir("HOME").map(|home| home.join("Library/Logs"));
        return logs.map_or_else(std::env::temp_dir, |dir| dir.join(APP_ID));
    } else {
        let home = || Some(env_dir("HOME")?.join(".local/share"));
        (env_dir("XDG_DATA_HOME").or_else(home), "logs")
    };
    base.map_or_else(std::env::temp_dir, |dir| dir.join(APP_ID).join(logs))
}

fn env_dir(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os(name).map(std::path::PathBuf::from)
}

/// Tauri's `app_config_dir`, for what is read before the app exists. Only used on Linux.
fn early_config_dir() -> std::path::PathBuf {
    #[cfg(target_os = "linux")]
    let base = env_dir("XDG_CONFIG_HOME")
        .or_else(|| Some(env_dir("HOME")?.join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(not(target_os = "linux"))]
    let base = std::env::temp_dir();
    base.join(APP_ID)
}

/// Console and rolling file logs. The guard must live as long as the process, or lines are lost.
fn init_logging() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    // RUST_LOG still wins, for when the app will not start far enough to change the setting.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(settings::LogLevel::default().filter())
    });
    let (filter, reload_handle) = tracing_subscriber::reload::Layer::new(filter);
    let _ = LOG_RELOAD.set(reload_handle);

    let dir = log_directory();
    let registry = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("could not create log directory {dir:?}: {e}");
        registry.init();
        return None;
    }
    let daily = tracing_appender::rolling::daily(&dir, "gameyfin.log");
    let (writer, guard) = tracing_appender::non_blocking(daily);
    let to_file = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(writer);
    registry.with(to_file).init();
    tracing::info!("logging to {dir:?}");
    Some(guard)
}

/// Refreshes the umu database daily, also in an app left running.
async fn keep_umu_database_fresh(app: tauri::AppHandle) {
    const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);
    let state = app.state::<AppState>();
    loop {
        let stale = gameyfin_core::umu::cache_age(&state.config_dir())
            .is_none_or(|age| age > gameyfin_core::umu::CACHE_TTL);
        if stale && state.settings().umu_auto_update {
            // Advisory data: a failure costs per-title fixes, not the ability to play.
            if let Err(e) = state.refresh_umu_database().await {
                tracing::info!("could not refresh the umu database: {e}");
            }
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

/// Sends large blocks to mmap: glibc's heap would keep every cover's and chunk's peak.
fn limit_retained_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: called before any other thread exists, and only changes an allocator tunable.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 1 << 20);
    }
}

/// Everything that needs the settings, the session or the library, once they are readable.
async fn start_up(app: tauri::AppHandle, launched_hidden: bool) {
    let state = app.state::<AppState>();
    let config_dir = app
        .path()
        .app_config_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join(APP_ID));
    let restored = state.restore(config_dir.clone()).await;
    tracing::info!(restored, "stored session restored");

    // A sign-in profile that was locked when cleared can go now.
    auth_flow::sweep_stale_profiles(&app).await;

    // From cache first, so an early launch is not delayed by a fetch.
    state.load_umu_database(&config_dir);
    tauri::async_runtime::spawn(keep_umu_database_fresh(app.clone()));
    tauri::async_runtime::spawn(proton::watch_for_updates(app.clone()));
    tauri::async_runtime::spawn(server_watch::run(app.clone()));
    tauri::async_runtime::spawn(server_watch::retry_library(app.clone()));
    tauri::async_runtime::spawn(ipc::queue::run(app.clone()));
    if let Some(cache) = state.image_cache() {
        tokio::task::spawn_blocking(move || cache.prune());
    }
    let settings = state.settings();
    if let Err(e) = set_log_level(settings.log_level) {
        tracing::warn!("{e}");
    }

    // Controllers are polled on their own thread; the handle carries settings changes to it.
    let pad = gamepad::Handle::new(settings.gamepad_enabled, settings.gamepad_deadzone);
    state.set_gamepad(pad.clone());
    gamepad::spawn(app.clone(), pad.clone());

    tauri::async_runtime::spawn(updater::watch_for_updates(app.clone()));
    // The first fetch is 17 MB, so the first backup should not be what waits for it.
    if settings.save_sync_enabled {
        tauri::async_runtime::spawn(saves::ensure_manifest(app.clone()));
    }
    // Runs whatever the setting is now, since sync can be switched on later.
    tauri::async_runtime::spawn(saves::retry_pending_uploads(app.clone()));

    // Only a start at login hides, and only when the tray is there to hide in.
    if launched_hidden && settings.autostart_hidden && tray::has_tray() {
        tray::hide(&app);
    }
    // After any hiding, so a start in the tray does not begin by reading the pad.
    gamepad::follow_focus(&app, pad);
    // The UI waits for this before deciding what to show.
    let _ = app.emit("connection-restored", restored);

    // Last, once the library is readable. A running copy gets it by the plugin hook.
    let args = std::env::args().collect::<Vec<_>>();
    if let Some(game_id) = cli::launch_target(&args) {
        cli::handle_launch(&app, game_id, None, &args).await;
    }
}

pub fn run() {
    limit_retained_memory();
    // Before the single-instance plugin, which would swallow the argument.
    let args: Vec<String> = std::env::args().collect();
    if cli::is_vulkan_probe(&args) {
        cli::run_vulkan_probe();
    }
    #[cfg(target_os = "linux")]
    {
        cli::forward_activation_token(&args);
        // Spent by this launch; a game started later must not inherit it.
        std::env::remove_var("XDG_ACTIVATION_TOKEN");
    }
    // A packaged app's stdout goes nowhere, so a failure in the field needs a log file.
    let _log_guard = init_logging();
    rendering::prepare(early_config_dir());
    let launched_hidden = args.iter().any(|arg| arg == "--hidden");
    let activation_token = cli::activation_token(&args);

    let mut single_instance =
        tauri_plugin_single_instance::Builder::new().callback(|app, argv, _cwd| {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let token = cli::activation_token(&argv);
                match cli::launch_target(&argv) {
                    Some(game_id) => cli::handle_launch(&app, game_id, token, &argv).await,
                    // An autostart launch must not reveal a window the user hid.
                    None if argv.iter().any(|arg| arg == "--hidden") => {}
                    // Starting it again is how people ask for the window back.
                    None => tray::reveal_activated(&app, None, token),
                }
            });
        });
    // A sandbox may only own D-Bus names under its app id, or every launch starts a copy.
    if let Ok(app_id) = std::env::var("FLATPAK_ID") {
        single_instance = single_instance.dbus_id(app_id);
    }

    tauri::Builder::default()
        // Registered first: it only stops the duplicate during its own setup.
        .plugin(single_instance.build())
        .plugin(rendering::plugin())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // `--hidden` matches what the autostart entry passes, so a login launch is quiet.
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .register_asynchronous_uri_scheme_protocol(images::SCHEME, images::handle)
        .manage(AppState::default())
        .manage(notify::Inbox::default())
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            menu::install(app.handle())?;
            tray::install(app.handle())?;
            tray::guard_window(app.handle());
            // Early, while the launcher's token is still fresh.
            if !launched_hidden && activation_token.is_some() {
                tray::reveal_activated(app.handle(), None, activation_token.clone());
            }
            // Found once: the bundled umu-run cannot move while the app runs.
            proton::remember_launcher(app.handle());
            // Reconnecting before the window asks lands a returning user on their library.
            tauri::async_runtime::spawn(start_up(app.handle().clone(), launched_hidden));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ipc::session::connection_status,
            ipc::session::gamepad_connection,
            ipc::session::server_version,
            ipc::session::probe_server,
            ipc::session::set_server_url,
            ipc::session::begin_login,
            ipc::session::poll_login,
            ipc::session::cancel_login,
            ipc::session::reset_login,
            ipc::session::sign_out,
            ipc::session::quit_app,
            ipc::session::get_settings,
            ipc::session::update_settings,
            ipc::session::reset_settings,
            ipc::session::suggest_library_root,
            ipc::session::config_directory,
            ipc::session::log_directory,
            ipc::session::report_crash,
            ipc::session::image_cache_size,
            ipc::session::clear_image_cache,
            ipc::session::memory_info,
            ipc::session::download_providers,
            ipc::session::set_download_provider,
            ipc::session::list_library_roots,
            ipc::session::add_library_root,
            ipc::session::remove_library_root,
            ipc::session::set_default_library_root,
            ipc::session::previous_servers,
            ipc::session::keep_library,
            ipc::session::list_libraries,
            ipc::library::list_entries,
            ipc::queue::start_download,
            ipc::queue::change_queue,
            ipc::collections::collections,
            ipc::collections::collection_games,
            ipc::collections::edit_collection,
            ipc::storage::disk_usage,
            ipc::storage::move_game,
            ipc::library::cancel_download,
            ipc::library::pause_download,
            ipc::library::rescan_library,
            ipc::library::delete_staging,
            ipc::library::delete_download,
            ipc::library::open_folder,
            ipc::library::open_url,
            ipc::library::open_game_folder,
            ipc::library::open_library_folder,
            ipc::library::game_options,
            ipc::library::set_game_options,
            ipc::library::set_game_executable,
            ipc::library::list_executables,
            ipc::install::install_options,
            ipc::install::install_game,
            ipc::install::locate_install,
            ipc::untracked::list_untracked_folders,
            ipc::untracked::assign_untracked_folder,
            ipc::untracked::delete_untracked_folder,
            ipc::install::list_setups,
            ipc::install::install_setups,
            ipc::install::run_setup_path,
            ipc::install::run_setup_elevated,
            ipc::install::find_game_uninstaller,
            ipc::install::uninstall_game,
            ipc::launch::launch_game,
            ipc::launch::launch_game_elevated,
            ipc::launch::stop_game,
            proton::proton_status,
            proton::install_proton,
            proton::install_32bit_support,
            proton::remove_proton,
            integrations::shortcut_status,
            integrations::set_shortcut,
            integrations::set_steam_shortcut,
            integrations::list_prefixes,
            integrations::delete_prefix,
            integrations::open_prefix_tool,
            integrations::run_winetricks,
            integrations::umu_status,
            integrations::search_game_fixes,
            integrations::refresh_umu_database,
            saves::save_state,
            saves::save_overview,
            saves::list_save_versions,
            saves::backup_saves,
            saves::restore_saves,
            saves::delete_save_versions,
            saves::set_save_locked,
            saves::delete_all_saves,
            saves::resolve_save_conflict,
            saves::search_save_titles,
            saves::set_save_title,
            saves::detected_device_name,
            saves::save_paths,
            saves::save_locations,
            saves::scan_this_pc,
            saves::skip_save_sync,
            saves::set_save_mapping,
            saves::migrate_saves,
            saves::save_tool_status,
            saves::update_save_manifest,
            saves::install_save_tool,
            saves::remove_save_tool,
            saves::test_save_store,
            saves::answer_save_pull_offer,
            updater::update_status,
            updater::install_update,
            updater::restart_app,
            notify::list_notifications,
            notify::dismiss_notification,
            notify::mark_notifications_read,
            rendering::rendering_status,
            rendering::set_gpu_rendering,
            rendering::confirm_rendering,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Gameyfin")
        .run(|_app, event| {
            // A click on the Dock icon, which is how a Mac brings a hidden window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                tray::reveal(_app, None);
            }
            if let tauri::RunEvent::Exit = event {
                rendering::settled();
            }
            // A window let go in the tray is the last one closing, which is no reason to quit.
            if let tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                if !tray::is_quitting() {
                    api.prevent_exit();
                }
            }
        });
}
