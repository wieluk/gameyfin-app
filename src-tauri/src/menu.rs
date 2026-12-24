//! The menu bar on a Mac. Tauri's own would quit without waiting for a game's saves.

use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::AppHandle;

const QUIT: &str = "menu-quit";

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let separator = PredefinedMenuItem::separator(app)?;
    let about = AboutMetadata {
        name: Some("Gameyfin".into()),
        version: Some(app.package_info().version.to_string()),
        ..Default::default()
    };
    let own = Submenu::with_items(
        app,
        "Gameyfin",
        true,
        &[
            &PredefinedMenuItem::about(app, Some("About Gameyfin"), Some(about))?,
            &separator,
            &PredefinedMenuItem::hide(app, Some("Hide Gameyfin"))?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &separator,
            &MenuItem::with_id(app, QUIT, "Quit Gameyfin", true, Some("Cmd+Q"))?,
        ],
    )?;
    // Without this menu the usual keys for copy and paste do nothing in a text field.
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &separator,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::fullscreen(app, None)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    app.set_menu(Menu::with_items(app, &[&own, &edit, &window])?)?;
    app.on_menu_event(|app, event| {
        if event.id().as_ref() == QUIT {
            crate::tray::quit(app);
        }
    });
    Ok(())
}
