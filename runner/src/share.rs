//! Share…: the system's share sheet for an app as one file (its code and
//! icon, never its data). The Helper writes the file into the setup's
//! sharing folder (`names::sharing_dir`); the sheet shows only files from
//! there, so no page can share anything else. OpenVaffel's window shows it
//! at the app's tile; an app's own menu, at the top of its window; the Share
//! button in a saved app's column, under that button (`share_this_app`).
//!
//! Save and Share, from the bar over a draft in OpenVaffel's window, saves
//! the draft as Save as App does and marks it (`mark_on_open`); the new
//! app's first window then shares itself as its own Share… does
//! (`on_open`, `window_shown`).
//!
//! Windows has no share sheet here yet: the Helper puts the file in
//! Downloads and File Explorer shows it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::{App, Who};

/// A rectangle in a page's CSS pixels, as `getBoundingClientRect` gives it.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub(crate) struct CssRect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
}

/// `NSRectEdge`: which side of the rect the sheet comes out of.
const MIN_Y_EDGE: usize = 1;
const MAX_Y_EDGE: usize = 3;

/// The sheet for the file at `file`, at `rect` on the page: OpenVaffel's
/// window only, and only for a file it wrote for sharing.
#[tauri::command]
pub(crate) fn share_sheet(
    file: String,
    rect: CssRect,
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<(), String> {
    let who = app.state::<Who>();
    // Home's tiles, and the bar over a saved draft.
    if !matches!(webview.label(), "main" | "talk") || !who.home.manager {
        return Err("not allowed".into());
    }
    let sharing = openvaffel_platform::names::sharing_dir(&crate::app::root(&who.home));
    let file = exported_file(&sharing, Path::new(&file))?;
    show_at(&webview, file, rect)
}

/// This app as one file for sharing, written by the Helper (`share-export`
/// with the app's own id): the file, checked, or None when File Explorer
/// shows it already (Windows). Blocks while the Helper works.
fn export_this_app(me: &App) -> Result<Option<PathBuf>, String> {
    let helper = crate::helper::helper_path(me)
        .ok_or("OpenVaffel isn't where it was. Open it once, then try again.")?;
    let sharing = openvaffel_platform::names::sharing_dir(&crate::app::root(me));
    let out = std::process::Command::new(&helper)
        .arg("share-export")
        .arg(me.app_id())
        .envs(me.env.clone())
        .output();
    match out {
        Ok(o) if o.status.success() => exported(&o.stdout, &sharing),
        Ok(o) => Err(helper_error(&String::from_utf8_lossy(&o.stderr))),
        Err(e) => Err(format!("OpenVaffel couldn't be started ({e}).")),
    }
}

/// The Share button in a saved app's own column: the sheet opens under the
/// button (`rect`, in the column's CSS pixels). Only that column asks, and
/// it shares only its own app; a draft's column shares through OpenVaffel's
/// window (`share_sheet`).
#[tauri::command]
pub(crate) async fn share_this_app(
    rect: CssRect,
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<(), String> {
    crate::talk::only_talk(&webview)?;
    let me = app.state::<App>();
    if me.making || app.state::<Who>().home.manager {
        return Err("not allowed".into());
    }
    let me = (*me).clone();
    let file = tauri::async_runtime::spawn_blocking(move || export_this_app(&me))
        .await
        .map_err(|e| e.to_string())??;
    match file {
        Some(file) => show_at(&webview, file, rect),
        None => Ok(()),
    }
}

/// The app's own Share… menu item: the Helper writes the file, then the
/// sheet opens at the top of the window. What goes wrong is said in a dialog.
pub(crate) fn from_menu(app: &AppHandle) {
    let me = (*app.state::<App>()).clone();
    let app = app.clone();
    std::thread::spawn(move || {
        let name = me.name.clone();
        match export_this_app(&me) {
            Ok(Some(file)) => show_in_window(&app, file),
            // Shown in File Explorer already (Windows).
            Ok(None) => {}
            Err(e) => tell(&app, &name, &e),
        }
    });
}

/// The mark a draft saved with Save and Share carries into the app's folder
/// (the draft folder becomes it): its words are when Save was chosen, in
/// seconds since 1970.
const ON_OPEN: &str = ".share-on-open";
/// A mark older than this is from a save that never opened (it failed and
/// the draft was saved later some other way): it doesn't count.
const ON_OPEN_FRESH: u64 = 10 * 60;

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Marks the draft in `folder` to share once it opens as an app, or, for a
/// plain Save as App, takes an earlier mark away.
pub(crate) fn mark_on_open(folder: &Path, share: bool) -> std::io::Result<()> {
    let file = folder.join(ON_OPEN);
    if share {
        return std::fs::write(file, now_secs().to_string());
    }
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether the app in `folder` was just saved with Save and Share: the mark
/// is taken, so it counts for this launch only, and only if it's fresh.
fn take_on_open(folder: &Path, now: u64) -> bool {
    let file = folder.join(ON_OPEN);
    let asked = std::fs::read_to_string(&file).ok();
    let _ = std::fs::remove_file(&file);
    asked
        .and_then(|t| t.trim().parse::<u64>().ok())
        .is_some_and(|t| now.abs_diff(t) < ON_OPEN_FRESH)
}

/// This launch shares the app once its window shows (`window_shown`).
struct OnOpen(AtomicBool);

/// At an app's launch: if it was just saved with Save and Share, its window
/// shares it once it shows. Never in a test run, which shows nothing.
pub(crate) fn on_open(app: &AppHandle, folder: &Path) {
    let quiet = openvaffel_platform::names::var("QUIET_WINDOW").is_ok();
    if take_on_open(folder, now_secs()) && !quiet {
        app.manage(OnOpen(AtomicBool::new(true)));
    }
}

/// The app's window shows: after `wait` (for the install moment's light to
/// clear), the share sheet opens at its top, once, as from its own menu.
pub(crate) fn window_shown(app: &AppHandle, wait: Duration) {
    let Some(on) = app.try_state::<OnOpen>() else {
        return;
    };
    if !on.0.swap(false, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        from_menu(&app);
    });
}

/// Only a file OpenVaffel wrote for sharing: a `.vaffel` file inside
/// `sharing`, once links and `..` are resolved.
pub(crate) fn exported_file(sharing: &Path, file: &Path) -> Result<PathBuf, String> {
    let refused = || "That isn't a file OpenVaffel made for sharing.".to_string();
    // The sharing folder itself must be a real folder, not a link elsewhere.
    if !std::fs::symlink_metadata(sharing).is_ok_and(|m| m.is_dir()) {
        return Err(refused());
    }
    let dir = std::fs::canonicalize(sharing).map_err(|_| refused())?;
    let file = std::fs::canonicalize(file).map_err(|_| refused())?;
    let vaffel = file
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("vaffel"));
    if file.starts_with(&dir) && file != dir && vaffel && file.is_file() {
        Ok(file)
    } else {
        Err(refused())
    }
}

/// What `openvaffel share-export` answered (its last line, JSON): the file
/// for the sheet, checked, or None when File Explorer shows it already.
fn exported(stdout: &[u8], sharing: &Path) -> Result<Option<PathBuf>, String> {
    let unread = || "OpenVaffel's answer couldn't be read.".to_string();
    let text = String::from_utf8_lossy(stdout);
    let line = text
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .ok_or_else(unread)?;
    let v: Value = serde_json::from_str(line).map_err(|_| unread())?;
    if v["revealed"] == true {
        return Ok(None);
    }
    let file = v["file"].as_str().ok_or_else(unread)?;
    exported_file(sharing, Path::new(file)).map(Some)
}

/// The Helper's error, as it printed it (`Error: …`), first line only.
fn helper_error(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let line = line.strip_prefix("Error:").map(str::trim).unwrap_or(line);
    if line.is_empty() {
        "Something went wrong writing the file.".into()
    } else {
        line.to_string()
    }
}

/// Where in a view, in points, the sheet points: `css` kept inside the
/// view's `w` by `h` bounds (at least a point across), upright for a view
/// that isn't flipped (AppKit's y runs up), with the edge that is the
/// rect's bottom on screen, so the sheet hangs below it. None for a rect or
/// view that isn't a real size.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn in_view(css: CssRect, w: f64, h: f64, flipped: bool) -> Option<([f64; 4], usize)> {
    let all = [css.x, css.y, css.w, css.h, w, h];
    if all.iter().any(|v| !v.is_finite()) || w < 1.0 || h < 1.0 || css.w < 0.0 || css.h < 0.0 {
        return None;
    }
    // One side, kept inside 0..len and at least a point long.
    let span = |from: f64, len: f64, max: f64| {
        let a = from.clamp(0.0, max - 1.0);
        let b = (from + len).clamp(a + 1.0, max);
        (a, b - a)
    };
    let (x, rw) = span(css.x, css.w, w);
    let (y, rh) = span(css.y, css.h, h);
    Some(if flipped {
        ([x, y, rw, rh], MAX_Y_EDGE)
    } else {
        ([x, h - y - rh, rw, rh], MIN_Y_EDGE)
    })
}

/// A point just under the middle of a view's top edge, `w` wide.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn top_centre(w: f64) -> CssRect {
    CssRect {
        x: w / 2.0 - 0.5,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    }
}

#[cfg(target_os = "macos")]
fn show_at(webview: &tauri::Webview, file: PathBuf, rect: CssRect) -> Result<(), String> {
    webview
        .with_webview(move |p| {
            // SAFETY: wry hands over its live WKWebView, on the main thread.
            unsafe { mac::show(p.inner().cast(), &file, |_| rect) }
        })
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
fn show_at(_webview: &tauri::Webview, _file: PathBuf, _rect: CssRect) -> Result<(), String> {
    // Windows: the Helper showed the file in File Explorer instead.
    Err("There's no share sheet here yet.".into())
}

#[cfg(target_os = "macos")]
fn show_in_window(app: &AppHandle, file: PathBuf) {
    let Some(w) = app.get_window("main") else {
        return;
    };
    let _ = app.run_on_main_thread(move || {
        let Ok(ns) = w.ns_window() else {
            return;
        };
        // SAFETY: the window pointer is this live window, used on the main
        // thread; its content view lives as long as it does.
        unsafe {
            use objc2::{msg_send, runtime::AnyObject};
            let ns = ns.cast::<AnyObject>();
            let view: *mut AnyObject = msg_send![ns, contentView];
            mac::show(view, &file, top_centre);
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn show_in_window(_app: &AppHandle, _file: PathBuf) {
    // Windows: the Helper showed the file in File Explorer instead.
}

/// What went wrong, in a dialog on the app's window.
fn tell(app: &AppHandle, name: &str, why: &str) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    app.dialog()
        .message(why)
        .title(format!("Couldn't share {name}"))
        .kind(MessageDialogKind::Error)
        .show(|_| {});
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::ffi::CString;
    use std::path::Path;

    use objc2::encode::{Encode, Encoding};
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    use super::{in_view, CssRect};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }
    unsafe impl Encode for Rect {
        const ENCODING: Encoding = Encoding::Struct(
            "CGRect",
            &[
                Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]),
                Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]),
            ],
        );
    }

    thread_local! {
        /// The picker shown last, kept until the next one: it may outlive
        /// the call that showed it while the person chooses.
        static PICKER: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    }

    /// Shows the share sheet for `file` at `at(view width)`, a rect in the
    /// view's own top-left points.
    ///
    /// # Safety
    /// `view` is a live NSView (or null), and this runs on the main thread.
    pub(super) unsafe fn show(view: *mut AnyObject, file: &Path, at: impl FnOnce(f64) -> CssRect) {
        let Some(view) = view.as_ref() else {
            return;
        };
        let bounds: Rect = msg_send![view, bounds];
        let flipped: bool = msg_send![view, isFlipped];
        let Some(([x, y, w, h], edge)) = in_view(at(bounds.w), bounds.w, bounds.h, flipped) else {
            return;
        };
        let Ok(path) = CString::new(file.to_string_lossy().as_bytes()) else {
            return;
        };
        let path: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: path.as_ptr()];
        if path.is_null() {
            return;
        }
        let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: path];
        let items: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: url];
        let picker: *mut AnyObject = msg_send![class!(NSSharingServicePicker), alloc];
        let picker: *mut AnyObject = msg_send![picker, initWithItems: items];
        let Some(picker) = Retained::from_raw(picker) else {
            return;
        };
        let _: () = msg_send![&*picker, showRelativeToRect: Rect { x, y, w, h }, ofView: view, preferredEdge: edge];
        PICKER.with(|p| *p.borrow_mut() = Some(picker));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ov-share-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_files_written_for_sharing_are_shown() {
        let root = tmp("only");
        let sharing = root.join("sharing");
        std::fs::create_dir_all(sharing.join("1")).unwrap();
        let ok = sharing.join("1/Tea.vaffel");
        std::fs::write(&ok, "x").unwrap();
        std::fs::write(root.join("Secret.vaffel"), "x").unwrap();
        std::fs::write(sharing.join("1/notes.txt"), "x").unwrap();
        std::fs::create_dir_all(sharing.join("Dir.vaffel")).unwrap();
        // Inside, as written: taken, in its resolved form.
        assert_eq!(
            exported_file(&sharing, &ok).unwrap(),
            std::fs::canonicalize(&ok).unwrap()
        );
        // Outside, or out again through `..`.
        assert!(exported_file(&sharing, &root.join("Secret.vaffel")).is_err());
        assert!(exported_file(&sharing, &sharing.join("1/../../Secret.vaffel")).is_err());
        // In there, but not a shared app's file; the folder itself; nothing.
        assert!(exported_file(&sharing, &sharing.join("1/notes.txt")).is_err());
        assert!(exported_file(&sharing, &sharing.join("Dir.vaffel")).is_err());
        assert!(exported_file(&sharing, &sharing).is_err());
        assert!(exported_file(&sharing, &sharing.join("1/None.vaffel")).is_err());
        // No sharing folder yet.
        assert!(exported_file(&root.join("none"), &ok).is_err());
        let e = exported_file(&sharing, Path::new("/etc/hosts")).unwrap_err();
        assert!(e.contains("isn't a file OpenVaffel made"), "{e}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A link inside the sharing folder is followed before the check: one
    /// pointing out is refused; a sharing folder that is itself a link is
    /// refused, but one inside a data folder reached through a link (as it
    /// is after the rename) works.
    #[test]
    #[cfg(unix)]
    fn links_are_resolved_before_the_check() {
        use std::os::unix::fs::symlink;
        let root = tmp("links");
        let sharing = root.join("sharing");
        std::fs::create_dir_all(sharing.join("1")).unwrap();
        std::fs::write(root.join("Secret.vaffel"), "x").unwrap();
        symlink(root.join("Secret.vaffel"), sharing.join("1/Link.vaffel")).unwrap();
        assert!(exported_file(&sharing, &sharing.join("1/Link.vaffel")).is_err());
        std::fs::write(sharing.join("1/Tea.vaffel"), "x").unwrap();
        symlink(&sharing, root.join("alias")).unwrap();
        // A sharing folder that is itself a link is refused (it could point
        // anywhere); a file reached through a link to the real one is fine.
        assert!(exported_file(&root.join("alias"), &sharing.join("1/Tea.vaffel")).is_err());
        assert!(exported_file(&sharing, &root.join("alias/1/Tea.vaffel")).is_ok());
        // The data folder reached through a link, its sharing folder real.
        let data = root.join("data");
        symlink(&root, &data).unwrap();
        assert!(exported_file(&data.join("sharing"), &data.join("sharing/1/Tea.vaffel")).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_page_rect_becomes_the_views_own() {
        let r = CssRect {
            x: 100.0,
            y: 50.0,
            w: 80.0,
            h: 40.0,
        };
        // A flipped view (y down, as the page): the same rect, out of its bottom.
        assert_eq!(
            in_view(r, 900.0, 700.0, true),
            Some(([100.0, 50.0, 80.0, 40.0], MAX_Y_EDGE))
        );
        // A view whose y runs up: measured from the bottom; its bottom is MinY.
        assert_eq!(
            in_view(r, 900.0, 700.0, false),
            Some(([100.0, 610.0, 80.0, 40.0], MIN_Y_EDGE))
        );
    }

    #[test]
    fn a_rect_off_the_view_is_kept_inside_it() {
        let r = |x, y, w, h| CssRect { x, y, w, h };
        // Partly off: cut to the view.
        assert_eq!(
            in_view(r(-20.0, 680.0, 60.0, 60.0), 900.0, 700.0, true),
            Some(([0.0, 680.0, 40.0, 20.0], MAX_Y_EDGE))
        );
        // Wholly off, or empty: a point at the nearest edge.
        assert_eq!(
            in_view(r(2000.0, -50.0, 10.0, 10.0), 900.0, 700.0, true),
            Some(([899.0, 0.0, 1.0, 1.0], MAX_Y_EDGE))
        );
        assert_eq!(
            in_view(r(10.0, 10.0, 0.0, 0.0), 900.0, 700.0, false),
            Some(([10.0, 689.0, 1.0, 1.0], MIN_Y_EDGE))
        );
        // Not numbers, negative sizes, or no view to speak of.
        assert_eq!(
            in_view(r(f64::NAN, 0.0, 1.0, 1.0), 900.0, 700.0, true),
            None
        );
        assert_eq!(
            in_view(r(0.0, 0.0, f64::INFINITY, 1.0), 900.0, 700.0, true),
            None
        );
        assert_eq!(in_view(r(0.0, 0.0, -1.0, 1.0), 900.0, 700.0, true), None);
        assert_eq!(in_view(r(0.0, 0.0, 1.0, 1.0), 0.0, 700.0, true), None);
    }

    /// An app's own menu points at the middle of its window's top.
    #[test]
    fn the_menus_sheet_hangs_from_the_top_centre() {
        let at = top_centre(900.0);
        assert_eq!(
            in_view(at, 900.0, 640.0, false),
            Some(([449.5, 639.0, 1.0, 1.0], MIN_Y_EDGE))
        );
        assert_eq!(
            in_view(at, 900.0, 640.0, true),
            Some(([449.5, 0.0, 1.0, 1.0], MAX_Y_EDGE))
        );
    }

    #[test]
    fn the_helpers_answer_is_read_and_checked() {
        let root = tmp("answer");
        let sharing = root.join("sharing");
        std::fs::create_dir_all(sharing.join("1")).unwrap();
        let file = sharing.join("1/Tea.vaffel");
        std::fs::write(&file, "x").unwrap();
        let answer = |v: Value| format!("a log line\n{v}\n").into_bytes();
        assert_eq!(
            exported(
                &answer(serde_json::json!({ "file": file, "revealed": false })),
                &sharing
            ),
            Ok(Some(std::fs::canonicalize(&file).unwrap()))
        );
        assert_eq!(
            exported(
                &answer(serde_json::json!({ "file": "C:/x.vaffel", "revealed": true })),
                &sharing
            ),
            Ok(None)
        );
        // A file from anywhere else is refused, as from the page.
        assert!(exported(
            &answer(serde_json::json!({ "file": "/etc/hosts" })),
            &sharing
        )
        .is_err());
        assert!(exported(b"", &sharing).is_err());
        assert!(exported(b"not json", &sharing).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn save_and_share_marks_the_draft_for_its_first_launch_only() {
        let dir = tmp("mark");
        let now = now_secs();
        // Save and Share: the next launch shares, and only that one.
        mark_on_open(&dir, true).unwrap();
        assert!(take_on_open(&dir, now));
        assert!(!dir.join(ON_OPEN).exists());
        assert!(!take_on_open(&dir, now));
        // A plain Save as App after a Save and Share that didn't go through
        // takes the mark away; with no mark, that's fine too.
        mark_on_open(&dir, true).unwrap();
        mark_on_open(&dir, false).unwrap();
        assert!(!take_on_open(&dir, now));
        mark_on_open(&dir, false).unwrap();
        // An old mark, or one that can't be read, is taken but doesn't count.
        std::fs::write(dir.join(ON_OPEN), (now - ON_OPEN_FRESH).to_string()).unwrap();
        assert!(!take_on_open(&dir, now));
        assert!(!dir.join(ON_OPEN).exists());
        std::fs::write(dir.join(ON_OPEN), "soon").unwrap();
        assert!(!take_on_open(&dir, now));
        assert!(!dir.join(ON_OPEN).exists());
        // A clock a little off either way still counts.
        std::fs::write(dir.join(ON_OPEN), (now + 5).to_string()).unwrap();
        assert!(take_on_open(&dir, now));
        // A folder that can't hold the mark says so.
        assert!(mark_on_open(&dir.join("gone"), true).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The page, the bridge and this command use the same names.
    #[test]
    fn the_home_page_reaches_the_sheet_by_name() {
        let bridge = crate::serve::oa_bridge("OpenVaffel");
        assert!(
            bridge.contains(r#"shareSheet: (file, rect) => call("share_sheet", { file, rect })"#)
        );
        for hook in [
            "oa.shareSheet(r.ok.file, rect)",
            r#"op: "share_export""#,
            r#"op: "reveal""#,
            "id=\"tileMenu\"",
            "id=\"appsMsg\"",
        ] {
            assert!(
                crate::MANAGER_PAGE.contains(hook),
                "manager.html lost {hook}"
            );
        }
        // The bar over a draft: its button, the saved app's sheet under it,
        // and Save and Share for one not saved yet.
        for hook in [
            "id=\"tbShare\"",
            r#"run({ op: "share_export" })"#,
            "oa.shareSheet(r.ok.file, rect)",
            "oa.ask(true, true)",
            "oa.choose(true, chosenName, !!share)",
        ] {
            assert!(crate::TALK_PAGE.contains(hook), "talk.html lost {hook}");
        }
    }

    #[test]
    fn the_helpers_error_is_told_in_its_own_words() {
        assert_eq!(
            helper_error("Error: no app called tea\n\nCaused by:\n  x"),
            "no app called tea"
        );
        assert_eq!(helper_error("\n  plain words\n"), "plain words");
        assert_eq!(helper_error(""), "Something went wrong writing the file.");
    }
}
