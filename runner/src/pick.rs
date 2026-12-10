//! Change Icon…: the system's open panel, over OpenVaffel's window, for a
//! picture to make an app's icon. The page then asks the Helper
//! (`set_icon`) with the file picked; the Helper reads and checks it.

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::Who;

/// The kinds of picture an icon can be made from.
const PICTURES: [&str; 4] = ["png", "jpg", "jpeg", "svg"];

/// The picture picked, or None when the panel was cancelled. OpenVaffel's
/// own window only. Async, so the panel never waits on the main thread.
#[tauri::command]
pub(crate) async fn pick_icon(
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<Option<String>, String> {
    if webview.label() != "main" || !app.state::<Who>().home.manager {
        return Err("not allowed".into());
    }
    let window = webview.window();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Choose a picture for the icon")
            .add_filter("Pictures", &PICTURES)
            .set_parent(&window)
            .blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    match picked {
        None => Ok(None),
        Some(p) => p
            .into_path()
            .map(|p| Some(p.to_string_lossy().into_owned()))
            .map_err(|e| e.to_string()),
    }
}
