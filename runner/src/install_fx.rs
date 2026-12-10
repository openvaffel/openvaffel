//! The install moment. When a draft is saved as an app, one line of light
//! carries it from OpenVaffel to its own window: it runs round the preview,
//! the preview folds in place into the app's icon, which breathes while the
//! app installs, then the light leaves the icon, draws the new window where
//! it will open, flashes, and the window fades in there as the rim cools.
//! The stage is readied when the Save card opens (`warm`), so the light
//! starts the moment Save is chosen.
//!
//! Two processes take part. OpenVaffel (`begin`) drives a transparent stage
//! window over its screen (pages/stage.html, through `window.__stage`); the
//! new app (`arriving`) opens hidden at the frame OpenVaffel chose and shows
//! itself when told. They meet through small files in the app's folder, each
//! carrying one token, so a file left from another save never counts:
//!   `.install-fx`  the token, written in the draft before it's saved
//!   `.fx-ready`    the app's page has loaded (the token, and where its window is)
//!   `.fx-reveal`   show the window now (the token)
//! Every wait has a limit: when either side is missing, the app opens as it
//! always did.

use std::sync::atomic::AtomicBool;

use serde::Serialize;

use crate::*;

const TOKEN_FILE: &str = ".install-fx";
const READY_FILE: &str = ".fx-ready";
const REVEAL_FILE: &str = ".fx-reveal";
const STAGE: &str = "stage";

/// The light's lap round the preview, after which the preview leaves from
/// under its picture; and the fold into the icon (stage.html's `TRACE_MS`,
/// `FOLD_MS`).
const TRACE_MS: u64 = 500;
const FOLD_MS: u64 = 560;
/// From the comet's start to the flash at its brightest (stage.html's
/// `FLASH_PEAK_MS`).
const FLASH_PEAK_MS: u64 = 1150;
/// From the reveal to the rim cooled and the dim lifting (stage.html's
/// `COOL_MS`), and from that to the stage's last frame.
const REVEAL_MS: u64 = 520;
const END_MS: u64 = 750;
const FAIL_MS: u64 = 450;
/// The longest the preview's picture may take; without it the stage still runs.
const SNAP_LIMIT: Duration = Duration::from_millis(300);
/// Saving installs the app (copies, signs and registers it): rarely over 3 s.
const MOVED_LIMIT: Duration = Duration::from_secs(20);
/// How long the save waits on a build process that doesn't answer (one
/// talk_choose just started takes a moment to take its lock).
const BUILD_GONE: Duration = Duration::from_secs(5);
/// From installed to the app's page loaded, on either side.
const READY_LIMIT: Duration = Duration::from_secs(8);
/// How long a loaded app waits to be revealed before it shows itself.
const REVEAL_LIMIT: Duration = Duration::from_secs(3);
/// The two processes meet through files, and the window's fade is 0.27 s:
/// a frame's worth of polling keeps them in step.
const TICK: Duration = Duration::from_millis(16);

/// An app's size when its window.json doesn't say (main.rs's default).
const DEFAULT_SIZE: (f64, f64) = (900.0, 640.0);
/// A titled window's bar, above the size window.json gives.
#[cfg(target_os = "macos")]
const TITLE_BAR: f64 = 28.0;
#[cfg(not(target_os = "macos"))]
const TITLE_BAR: f64 = 31.0;
const WINDOW_R: f64 = 10.0;
/// How the flood leaves at the reveal. macOS fades the window in itself, so
/// the flood goes at once. Windows can't fade a WebView2 window safely, so
/// the flood stays solid while it shows (its 16 ms poll, then the show) and
/// dissolves into it at the Mac's pace.
fn reveal_flood() -> Value {
    if cfg!(target_os = "macos") {
        Value::Null
    } else {
        json!({ "hold": 80, "fade": 270 })
    }
}
/// How far the new window keeps from the work area's edges: the flash's
/// glow reaches about this far out and must stay on screen.
const HALO: f64 = 32.0;
/// How much of the new window lies over OpenVaffel's, and how far below its
/// middle it sits (of the screen's height), as in the film this copies.
const OVERLAP: f64 = 0.4;
const DROP: f64 = 0.08;

/// A rectangle in the stage's CSS px, from its top-left (the monitor's).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Rect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
}

impl Rect {
    fn right(&self) -> f64 {
        self.x + self.w
    }
}

/// Where the new app's window goes: to the right of OpenVaffel's window and
/// over part of it, a little below its middle, so it reads as coming out of
/// it. Always inside the work area with `HALO` to spare, so its light is
/// drawn whole, and smaller than the app asked for if it must be. `size` is
/// the window's outer size.
pub(crate) fn target_rect(manager: Rect, work: Rect, size: (f64, f64)) -> Rect {
    let room = Rect {
        x: work.x + HALO,
        y: work.y + HALO,
        w: (work.w - 2.0 * HALO).max(1.0),
        h: (work.h - 2.0 * HALO).max(1.0),
    };
    let (w, h) = (size.0.min(room.w), size.1.min(room.h));
    let x = manager.right() - w * OVERLAP;
    let y = manager.y + (manager.h - h) / 2.0 + work.h * DROP;
    Rect {
        x: x.clamp(room.x, room.right() - w),
        y: y.clamp(room.y, room.y + room.h - h),
        w,
        h,
    }
}

/// A file speaks for this save only if it carries its token.
fn same_token(found: Option<&str>, token: &str) -> bool {
    !token.is_empty() && found.map(str::trim) == Some(token)
}

/// A token for one save. It only has to differ from any earlier save's:
/// std's hasher keys are random per process, and the clock and pid differ
/// between saves.
fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.write_u32(std::process::id());
    format!("{:016x}", h.finish())
}

// ---- OpenVaffel's side: the stage -------------------------------------------

/// OpenVaffel's screen, its window and the preview, in the stage's px.
struct Scene {
    origin: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
    work: Rect,
    window: Rect,
    preview: Rect,
}

impl Scene {
    fn measure(app: &AppHandle) -> Option<Scene> {
        let win = app.get_window("main")?;
        let view = app.get_webview("app")?;
        let mon = win.current_monitor().ok()??;
        let (origin, scale) = (*mon.position(), mon.scale_factor());
        let px = |x: i32, y: i32, w: u32, h: u32| Rect {
            x: f64::from(x - origin.x) / scale,
            y: f64::from(y - origin.y) / scale,
            w: f64::from(w) / scale,
            h: f64::from(h) / scale,
        };
        let wa = mon.work_area();
        let (wp, ws) = (win.outer_position().ok()?, win.outer_size().ok()?);
        let (ip, vp, vs) = (
            win.inner_position().ok()?,
            view.position().ok()?,
            view.size().ok()?,
        );
        Some(Scene {
            origin,
            size: *mon.size(),
            scale,
            work: px(wa.position.x, wa.position.y, wa.size.width, wa.size.height),
            window: px(wp.x, wp.y, ws.width, ws.height),
            preview: px(ip.x + vp.x, ip.y + vp.y, vs.width, vs.height),
        })
    }

    /// The frame as `.window.json` keeps it (serve.rs `restore_frame`):
    /// physical px, the outer position and the inner size, with the screen's
    /// scale so the app places it right whichever screen it opens on.
    fn window_json(&self, r: Rect) -> Value {
        let s = self.scale;
        json!({
            "x": self.origin.x + (r.x * s).round() as i32,
            "y": self.origin.y + (r.y * s).round() as i32,
            "w": (r.w * s).round() as u32,
            "h": ((r.h - TITLE_BAR) * s).round() as u32,
            "scale": s,
        })
    }

    /// A frame on screen (physical px, outer) in the stage's px.
    fn on_stage(&self, f: &Value) -> Option<Rect> {
        let n = |k: &str| f.get(k).and_then(Value::as_f64);
        let (x, y, w, h) = (n("x")?, n("y")?, n("w")?, n("h")?);
        (w > 0.0 && h > 0.0).then(|| Rect {
            x: (x - f64::from(self.origin.x)) / self.scale,
            y: (y - f64::from(self.origin.y)) / self.scale,
            w: w / self.scale,
            h: h / self.scale,
        })
    }
}

/// Everything one save's animation needs, measured before the draft moves.
struct Save {
    stage: tauri::WebviewWindow,
    folder: PathBuf,
    token: String,
    scene: Scene,
    target: Rect,
    img: Option<String>,
    icon: Option<String>,
    /// Let go when the thread ends.
    _running: Running,
}

/// Starts the install moment for a draft about to be saved in OpenVaffel's
/// window: pictures the preview, readies the stage, presets the new app's
/// frame and token in the draft, and hands the rest to a thread. Call it
/// before `.keep` is written (after that the build moves the draft's files
/// away), and off the main thread: it waits for the picture and the stage's
/// page, which the main thread delivers. If anything is missing it does
/// nothing, and the save goes on as before.
pub(crate) fn begin(app: &AppHandle, folder: &Path) {
    let who = app.state::<Who>();
    if !who.home.manager || !who.preview_shown() {
        return;
    }
    // One at a time: a second save while one plays just saves.
    let Some(running) = Running::claim() else {
        return;
    };
    let (Some(scene), Some(view)) = (Scene::measure(app), app.get_webview("app")) else {
        return;
    };
    // The picture taken when the card opened, or one taken now.
    let warm = WARM_SHOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .filter(|(f, at, _)| f == folder && at.elapsed() < Duration::from_secs(600))
        .map(|(_, _, png)| png);
    let (tx, rx) = std::sync::mpsc::channel();
    if warm.is_none() {
        snap::snapshot(&view, tx);
    }
    // No token without a stage to draw it: the app would wait for nothing.
    let Some(stage) = stage(app, &scene) else {
        return;
    };
    let made = read_json(&folder.join("window.json"));
    let size = match (made["width"].as_f64(), made["height"].as_f64()) {
        (Some(w), Some(h)) => (w, h),
        _ => DEFAULT_SIZE,
    };
    let target = target_rect(scene.window, scene.work, (size.0, size.1 + TITLE_BAR));
    let token = new_token();
    let preset = std::fs::write(
        folder.join(".window.json"),
        scene.window_json(target).to_string(),
    )
    .and_then(|()| std::fs::write(folder.join(TOKEN_FILE), &token));
    if preset.is_err() {
        let _ = std::fs::remove_file(folder.join(TOKEN_FILE));
        return;
    }
    who.start_saving(folder);
    let icon = std::fs::read(folder.join("icon.svg"))
        .ok()
        .map(|b| format!("data:image/svg+xml;base64,{}", powers::b64(&b)));
    let img = warm
        .or_else(|| rx.recv_timeout(SNAP_LIMIT).ok().flatten())
        .map(|png| format!("data:image/png;base64,{}", powers::b64(&png)));
    let save = Save {
        stage,
        folder: folder.to_path_buf(),
        token,
        scene,
        target,
        img,
        icon,
        _running: running,
    };
    let app = app.clone();
    std::thread::spawn(move || run(&app, &save));
}

/// The save didn't go through after `begin` (writing `.keep` failed, or the
/// build couldn't start): the stage takes the tile back to the preview.
pub(crate) fn abort(app: &AppHandle, folder: &Path) {
    let _ = std::fs::remove_file(folder.join(TOKEN_FILE));
    // The frame was chosen for this save only.
    let _ = std::fs::remove_file(folder.join(".window.json"));
    if app.state::<Who>().stop_saving(folder) {
        layout(app);
    }
}

/// Holds the draft for the animation; however the thread ends, the preview
/// comes back if it's still shown and the watcher takes over again.
struct Owner<'a> {
    app: &'a AppHandle,
    folder: &'a Path,
}

impl Drop for Owner<'_> {
    fn drop(&mut self) {
        if self.app.state::<Who>().stop_saving(self.folder) {
            layout(self.app);
        }
    }
}

/// Takes the stage down however the animation ends, a panic included: the
/// dim covers the whole screen and must never stay up.
struct StageDown<'a>(&'a tauri::WebviewWindow);

impl Drop for StageDown<'_> {
    fn drop(&mut self) {
        let _ = self.0.hide();
        let _ = self
            .0
            .eval("window.__stage && window.__stage('reset', null)");
    }
}

/// The animation, step by step, as the save goes.
fn run(app: &AppHandle, s: &Save) {
    // Declared first, so it's dropped last: after the preview is back.
    let _down = StageDown(&s.stage);
    let owner = Owner {
        app,
        folder: &s.folder,
    };
    let stage = &s.stage;
    let step = |name: &str, data: Value| {
        let _ = stage.eval(format!(
            "window.__stage && window.__stage({}, {data})",
            json!(name)
        ));
    };
    let fail = |owner: Owner| {
        // No arrival to draw: the app, if it's still installed, opens as usual.
        let _ = std::fs::remove_file(s.folder.join(TOKEN_FILE));
        step("fail", Value::Null);
        drop(owner);
        std::thread::sleep(Duration::from_millis(FAIL_MS));
        let _ = stage.hide();
        step("reset", Value::Null);
    };
    step("reset", Value::Null);
    let _ = stage.show();
    step(
        "trace",
        json!({ "source": s.scene.preview, "radius": who::PANEL_R, "img": s.img }),
    );
    if !hold(app, &s.folder, Duration::from_millis(TRACE_MS)) {
        return fail(owner);
    }
    // The light has gone round: the preview leaves from under its picture
    // and the conversation takes the window, under the dim.
    if app.state::<Who>().hide_preview(&s.folder) {
        layout(app);
    }
    step("fold", json!({ "icon": s.icon }));
    let folded = std::time::Instant::now() + Duration::from_millis(FOLD_MS);
    step("wait", Value::Null);
    let Some((id, name)) = installed(app, &s.folder) else {
        return fail(owner);
    };
    let folder = s.folder.parent().map(|p| p.join(&id));
    if let Some(frame) = folder.as_deref().and_then(|f| ready(f, &s.token)) {
        let target = s.scene.on_stage(&frame).unwrap_or(s.target);
        if let Some(f) = &folder {
            log_geometry(f, &s.scene, s.target, &frame, target);
        }
        // The fold finishes before the light leaves it.
        if let Some(rest) = folded.checked_duration_since(std::time::Instant::now()) {
            std::thread::sleep(rest);
        }
        step("comet", json!({ "target": target, "radius": WINDOW_R }));
        std::thread::sleep(Duration::from_millis(FLASH_PEAK_MS));
        if let Some(f) = &folder {
            let _ = std::fs::write(f.join(REVEAL_FILE), &s.token);
        }
        step("reveal", reveal_flood());
        std::thread::sleep(Duration::from_millis(REVEAL_MS));
    } else if let Some(f) = &folder {
        // No word from the app in time: no light on an empty spot, and it
        // shows itself as soon as its page loads.
        let _ = std::fs::write(f.join(REVEAL_FILE), &s.token);
    }
    // Home while the dim is still up, so OpenVaffel has settled by the time
    // it lifts (and leaves the new app in front). Home first: letting the
    // draft go before would put its page back.
    let still_shown = app
        .state::<Who>()
        .shown()
        .is_some_and(|d| d.app.folder == s.folder);
    if still_shown {
        who::go_home(app, Some(&name));
    }
    step("end", Value::Null);
    std::thread::sleep(Duration::from_millis(END_MS));
    let _ = stage.hide();
    step("reset", Value::Null);
    drop(owner);
}

/// What the last save drew against, for when the light and the window don't
/// line up: the work area, the frame chosen, and the one the app reported.
fn log_geometry(folder: &Path, scene: &Scene, chosen: Rect, reported: &Value, drawn: Rect) {
    let note = json!({
        "scale": scene.scale,
        "work": scene.work,
        "window": scene.window,
        "chosen": chosen,
        "reported_px": reported,
        "drawn": drawn,
    });
    let _ = std::fs::write(folder.join(".fx-geometry.json"), note.to_string());
}

/// The preview's picture taken when the Save card opened: whose, and when.
type Shot = (PathBuf, std::time::Instant, Vec<u8>);
static WARM_SHOT: std::sync::Mutex<Option<Shot>> = std::sync::Mutex::new(None);

/// Readies the install moment while the Save card is up: the stage made,
/// placed and loaded (hidden), and the preview's picture taken, so the light
/// starts the moment Save is chosen. Harmless if the card is cancelled.
pub(crate) fn warm(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if RUNNING.load(Ordering::Acquire) {
            return;
        }
        let who = app.state::<Who>();
        let Some(folder) = who.shown().map(|d| d.app.folder.clone()) else {
            return;
        };
        if !who.home.manager || !who.preview_shown() {
            return;
        }
        let (Some(scene), Some(view)) = (Scene::measure(&app), app.get_webview("app")) else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        snap::snapshot(&view, tx);
        let _ = stage(&app, &scene);
        if let Ok(Some(png)) = rx.recv_timeout(Duration::from_secs(1)) {
            *WARM_SHOT
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some((folder, std::time::Instant::now(), png));
        }
    });
}

/// Waits `d`, or less if the save is called off (Home, another draft, an
/// error): whether it's still on.
fn hold(app: &AppHandle, folder: &Path, d: Duration) -> bool {
    let until = std::time::Instant::now() + d;
    while std::time::Instant::now() < until {
        if !app.state::<Who>().is_saving(folder) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    app.state::<Who>().is_saving(folder)
}

/// Waits for the build to install the draft: the app's id and name, or
/// nothing if it failed, was called off or took too long.
fn installed(app: &AppHandle, folder: &Path) -> Option<(String, String)> {
    let start = std::time::Instant::now();
    // When the save was asked for, in the build's clock (making.json's `ms`).
    let asked = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let moved = folder.with_extension("moved");
    // When the build process last answered; a save whose build is gone
    // doesn't keep the screen dim for the whole limit.
    let mut alive_at = std::time::Instant::now();
    while start.elapsed() < MOVED_LIMIT {
        if moved.exists() {
            let info = read_json(&moved);
            // Written in one go but not atomically: a read mid-write is
            // read again.
            if info.is_null() {
                std::thread::sleep(TICK);
                continue;
            }
            let id = info["id"].as_str().filter(|i| !i.is_empty())?;
            let name = info["app"]
                .as_str()
                .and_then(|p| Path::new(p).file_stem())
                .map_or_else(|| id.to_string(), |s| s.to_string_lossy().into_owned());
            return Some((id.to_string(), name));
        }
        let making = read_json(&folder.join("making.json"));
        // The install didn't work: the draft stays, and its window says why.
        if making["save_error"]["ms"]
            .as_u64()
            .is_some_and(|t| t >= asked)
        {
            return None;
        }
        // The draft folder is renamed into place once it's installed: when
        // it's gone, the install is all but done and `MOVED_LIMIT` is the limit.
        if !folder.exists() || crate::who::build_alive(folder, &making) {
            alive_at = std::time::Instant::now();
        }
        let phase = &making["phase"];
        if phase == "failed"
            || phase == "stopped"
            || alive_at.elapsed() > BUILD_GONE
            || !hold(app, folder, TICK * 3)
        {
            return None;
        }
    }
    None
}

/// Waits for the new app to say its page has loaded, with this save's token:
/// its window's frame on screen (or null, if it couldn't tell).
fn ready(folder: &Path, token: &str) -> Option<Value> {
    let start = std::time::Instant::now();
    let file = folder.join(READY_FILE);
    while start.elapsed() < READY_LIMIT {
        if let Ok(t) = std::fs::read_to_string(&file) {
            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
            if same_token(v["token"].as_str(), token) {
                return Some(v["frame"].clone());
            }
        }
        std::thread::sleep(TICK);
    }
    None
}

/// Set once the stage's page can take steps.
static STAGE_LOADED: AtomicBool = AtomicBool::new(false);

/// Puts the stage over the scene's screen. On macOS in points, by that
/// screen's scale: tao reads physical px with the scale of the screen the
/// window was last on. Windows takes physical px as they are.
fn place(w: &tauri::WebviewWindow, scene: &Scene) {
    #[cfg(target_os = "macos")]
    {
        let s = scene.scale;
        let _ = w.set_size(tauri::LogicalSize::new(
            f64::from(scene.size.width) / s,
            f64::from(scene.size.height) / s,
        ));
        let _ = w.set_position(tauri::LogicalPosition::new(
            f64::from(scene.origin.x) / s,
            f64::from(scene.origin.y) / s,
        ));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = w.set_size(scene.size);
        let _ = w.set_position(scene.origin);
    }
}

/// Held while an install moment plays (the stage is shared).
struct Running;

static RUNNING: AtomicBool = AtomicBool::new(false);

impl Running {
    fn claim() -> Option<Running> {
        (!RUNNING.swap(true, Ordering::AcqRel)).then_some(Running)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

/// The stage: a transparent window over OpenVaffel's whole screen that never
/// takes a click or focus. Made on the first save, reused after.
fn stage(app: &AppHandle, scene: &Scene) -> Option<tauri::WebviewWindow> {
    // One maker at a time: the card's warm-up and a save can overlap.
    static MAKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = MAKING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let w = match app.get_webview_window(STAGE) {
        Some(w) => w,
        None => {
            // A stage made again (the old one closed) loads again.
            STAGE_LOADED.store(false, Ordering::Release);
            let w = WebviewWindowBuilder::new(app, STAGE, url("/__oa/stage.html"));
            #[cfg(windows)]
            let w = w.additional_browser_args(&crate::powers::browser_args());
            #[cfg(windows)]
            let w = match crate::powers::profile() {
                Some(d) => w.data_directory(d),
                None => w,
            };
            let w = w
                .title("")
                .transparent(true)
                .decorations(false)
                .shadow(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .resizable(false)
                .focusable(false)
                .focused(false)
                .visible(false)
                .on_navigation(|u| u.scheme() == "app" || u.host_str() == Some("app.localhost"))
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .on_page_load(|_, p| {
                    if matches!(p.event(), tauri::webview::PageLoadEvent::Finished) {
                        STAGE_LOADED.store(true, Ordering::Release);
                    }
                })
                .build()
                .ok()?;
            let _ = w.set_ignore_cursor_events(true);
            above_everything(&w);
            // The stage must not keep OpenVaffel running once its window is gone.
            if let Some(main) = app.get_window("main") {
                let stage = w.clone();
                main.on_window_event(move |e| {
                    if matches!(e, WindowEvent::Destroyed) {
                        let _ = stage.close();
                    }
                });
            }
            w
        }
    };
    // Size first: on macOS a resize keeps the bottom-left corner, so sizing
    // after placing would push the stage's top off the screen and draw
    // everything too high.
    place(&w, scene);
    let start = std::time::Instant::now();
    while !STAGE_LOADED.load(Ordering::Acquire) {
        if start.elapsed() > Duration::from_secs(2) {
            return None;
        }
        std::thread::sleep(TICK);
    }
    // The setters land through the main thread: give them a moment to,
    // but a stage a pixel off still plays.
    while !covers(&w, scene) && start.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(TICK);
    }
    Some(w)
}

/// Whether the stage lies over the screen, so its drawing lines up with the
/// windows under it (to a pixel, for rounding on scaled displays).
fn covers(w: &tauri::WebviewWindow, scene: &Scene) -> bool {
    let near = |a: i64, b: i64| (a - b).abs() <= 1;
    match (w.outer_position(), w.outer_size()) {
        (Ok(p), Ok(s)) => {
            near(p.x.into(), scene.origin.x.into())
                && near(p.y.into(), scene.origin.y.into())
                && near(s.width.into(), scene.size.width.into())
                && near(s.height.into(), scene.size.height.into())
        }
        _ => false,
    }
}

/// macOS: over the Dock and the menu bar, on the Space in use (a full-screen
/// one too), and out of the window cycle.
#[cfg(target_os = "macos")]
fn above_everything(w: &tauri::WebviewWindow) {
    let w2 = w.clone();
    let _ = w.run_on_main_thread(move || {
        let Ok(ns) = w2.ns_window() else {
            return;
        };
        // NSPopUpMenuWindowLevel.
        const LEVEL: isize = 101;
        // FullScreenAuxiliary | Stationary | IgnoresCycle.
        const BEHAVIOUR: usize = (1 << 8) | (1 << 4) | (1 << 6);
        // SAFETY: the pointer is this live stage window's NSWindow, used on
        // the main thread; both setters take plain integers.
        unsafe {
            use objc2::{msg_send, runtime::AnyObject};
            let ns = ns.cast::<AnyObject>();
            let _: () = msg_send![ns, setLevel: LEVEL];
            let _: () = msg_send![ns, setCollectionBehavior: BEHAVIOUR];
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn above_everything(_w: &tauri::WebviewWindow) {}

// ---- The new app's side: arriving -------------------------------------------

/// A new app's first window, while OpenVaffel draws its arrival.
pub(crate) struct Arrival {
    folder: PathBuf,
    token: String,
    loaded: AtomicBool,
    shown: AtomicBool,
}

/// Whether this app was just saved with the install moment: then its window
/// is built hidden and shows when OpenVaffel says so (or by itself after a
/// while). The token is used once: it's removed here, so the next launch
/// opens as usual.
pub(crate) fn arriving(app: &AppHandle, folder: &Path) -> bool {
    let file = folder.join(TOKEN_FILE);
    let token = std::fs::read_to_string(&file).unwrap_or_default();
    for f in [TOKEN_FILE, READY_FILE, REVEAL_FILE] {
        let _ = std::fs::remove_file(folder.join(f));
    }
    let token = token.trim();
    if token.is_empty() {
        return false;
    }
    app.manage(Arrival {
        folder: folder.to_path_buf(),
        token: token.to_string(),
        loaded: AtomicBool::new(false),
        shown: AtomicBool::new(false),
    });
    // A page that never loads still gets its window.
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(READY_LIMIT + REVEAL_LIMIT);
        reveal(&app);
    });
    true
}

/// The app's page has loaded: tell OpenVaffel where the window is, then show
/// it when told, or after `REVEAL_LIMIT`. Once only: later loads (a change,
/// a reload) find the window shown.
pub(crate) fn page_loaded(app: &AppHandle) {
    let Some(a) = app.try_state::<Arrival>() else {
        // No arrival to draw: the window shows already.
        crate::share::window_shown(app, Duration::ZERO);
        return;
    };
    // Shown already (the fallback got there first): nothing to announce,
    // and no token file to leave behind.
    if a.loaded.swap(true, Ordering::AcqRel) || a.shown.load(Ordering::Acquire) {
        return;
    }
    let frame = app.get_window("main").and_then(|w| {
        let (p, s) = (w.outer_position().ok()?, w.outer_size().ok()?);
        Some(json!({ "x": p.x, "y": p.y, "w": s.width, "h": s.height }))
    });
    let note = json!({ "token": a.token, "frame": frame });
    let _ = std::fs::write(a.folder.join(READY_FILE), note.to_string());
    let (app, file, token) = (app.clone(), a.folder.join(REVEAL_FILE), a.token.clone());
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while start.elapsed() < REVEAL_LIMIT {
            let found = std::fs::read_to_string(&file).ok();
            if same_token(found.as_deref(), &token) {
                break;
            }
            std::thread::sleep(TICK);
        }
        reveal(&app);
    });
}

/// Shows the window, once: on macOS it fades in over 0.27 s, under the
/// stage's warm light; elsewhere it appears under the flood, which then
/// dissolves into it (`reveal_flood`).
fn reveal(app: &AppHandle) {
    let Some(a) = app.try_state::<Arrival>() else {
        return;
    };
    if a.shown.swap(true, Ordering::AcqRel) {
        return;
    }
    for f in [READY_FILE, REVEAL_FILE] {
        let _ = std::fs::remove_file(a.folder.join(f));
    }
    // Saved with Save and Share: the sheet once OpenVaffel's light has gone.
    crate::share::window_shown(app, Duration::from_millis(REVEAL_MS + END_MS));
    let focus = openvaffel_platform::names::var("QUIET_WINDOW").is_err();
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(w) = app2.get_window("main") else {
            return;
        };
        // Already shown (a click on the Dock icon meanwhile): no fade.
        if w.is_visible().unwrap_or(false) {
            return;
        }
        #[cfg(target_os = "macos")]
        let ns = w
            .ns_window()
            .ok()
            .map(|p| p.cast::<objc2::runtime::AnyObject>());
        #[cfg(target_os = "macos")]
        if let Some(ns) = ns {
            // SAFETY: the pointer is this live window's NSWindow, used on the
            // main thread; setAlphaValue: takes a CGFloat (f64).
            unsafe {
                let _: () = objc2::msg_send![ns, setAlphaValue: 0.0f64];
            }
        }
        let _ = w.show();
        if focus {
            let _ = w.set_focus();
        }
        #[cfg(target_os = "macos")]
        if let Some(ns) = ns {
            // SAFETY: as above; NSAnimationContext's grouping class methods
            // and the window's animator proxy are AppKit's, on the main thread.
            unsafe {
                use objc2::{class, msg_send, runtime::AnyObject};
                let _: () = msg_send![class!(NSAnimationContext), beginGrouping];
                let ctx: *mut AnyObject = msg_send![class!(NSAnimationContext), currentContext];
                let _: () = msg_send![ctx, setDuration: 0.27f64];
                let animator: *mut AnyObject = msg_send![ns, animator];
                let _: () = msg_send![animator, setAlphaValue: 1.0f64];
                let _: () = msg_send![class!(NSAnimationContext), endGrouping];
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    const WORK: Rect = Rect {
        x: 0.0,
        y: 25.0,
        w: 1512.0,
        h: 857.0,
    };

    fn inside(a: Rect, b: Rect) -> bool {
        a.x >= b.x && a.y >= b.y && a.right() <= b.right() && a.y + a.h <= b.y + b.h
    }

    #[test]
    fn the_new_window_sits_right_of_openvaffel_and_over_it() {
        let manager = r(80.0, 120.0, 900.0, 640.0);
        let t = target_rect(manager, WORK, (600.0, 428.0));
        assert_eq!((t.w, t.h), (600.0, 428.0));
        assert!(t.x > manager.x && t.x < manager.right(), "{t:?}");
        assert!(t.right() > manager.right(), "{t:?}");
        // Below the window's middle, as it comes out of it.
        assert!(t.y + t.h / 2.0 > manager.y + manager.h / 2.0, "{t:?}");
        assert!(inside(t, WORK));
    }

    #[test]
    fn the_new_window_stays_on_screen() {
        // OpenVaffel against the right edge: the window comes back inside.
        let t = target_rect(r(900.0, 500.0, 600.0, 380.0), WORK, (900.0, 668.0));
        assert!(inside(t, WORK), "{t:?}");
        assert_eq!(t.right(), WORK.right() - HALO);
        // Bigger than the screen: it shrinks to the work area, its glow's
        // width in from every edge.
        let t = target_rect(r(0.0, 25.0, 800.0, 600.0), WORK, (3000.0, 2000.0));
        assert_eq!(
            t,
            r(HALO, 25.0 + HALO, WORK.w - 2.0 * HALO, WORK.h - 2.0 * HALO)
        );
        // The owner's screen: a 1200 x 800 app (828 tall with its bar) on
        // 1280 x 832 points fits, with room for the light.
        let air = r(0.0, 37.0, 1280.0, 795.0);
        let t = target_rect(r(40.0, 60.0, 1100.0, 700.0), air, (1200.0, 828.0));
        assert!(
            inside(
                t,
                r(HALO, 37.0 + HALO, 1280.0 - 2.0 * HALO, 795.0 - 2.0 * HALO)
            ),
            "{t:?}"
        );
        // A work area that doesn't start at the monitor's corner.
        let off = r(-1440.0, 0.0, 1440.0, 900.0);
        let t = target_rect(r(-1400.0, 50.0, 700.0, 500.0), off, (500.0, 400.0));
        assert!(inside(t, off), "{t:?}");
    }

    #[test]
    fn the_timeline_matches_the_stage() {
        let page = include_str!("../pages/stage.html");
        let n = |name: &str| -> u64 {
            let at = page.find(&format!("{name} = ")).expect(name) + name.len() + 3;
            page[at..]
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .parse()
                .unwrap()
        };
        assert_eq!(n("TRACE_MS"), TRACE_MS);
        assert_eq!(n("FOLD_MS"), FOLD_MS);
        assert_eq!(n("FLASH_PEAK_MS"), FLASH_PEAK_MS);
        assert_eq!(n("COOL_MS"), REVEAL_MS);
    }

    #[test]
    fn only_this_saves_token_counts() {
        assert!(same_token(Some("ab12"), "ab12"));
        assert!(same_token(Some("ab12\n"), "ab12"));
        assert!(!same_token(Some("ab13"), "ab12"));
        assert!(!same_token(None, "ab12"));
        // An empty token never matches, not even an empty file.
        assert!(!same_token(Some(""), ""));
        assert!(!same_token(Some("  "), ""));
        assert_ne!(new_token(), new_token());
    }

    #[test]
    fn a_preset_frame_round_trips_through_window_json() {
        let scene = Scene {
            origin: PhysicalPosition::new(-2880, 0),
            size: PhysicalSize::new(2880, 1800),
            scale: 2.0,
            work: r(0.0, 25.0, 1440.0, 875.0),
            window: r(100.0, 100.0, 900.0, 600.0),
            preview: r(480.0, 152.0, 512.0, 540.0),
        };
        let t = r(600.0, 300.0, 700.0, 528.0);
        let f = scene.window_json(t);
        let inner_h = ((528.0 - TITLE_BAR) * 2.0) as u32;
        assert_eq!(
            f,
            json!({ "x": -1680, "y": 600, "w": 1400, "h": inner_h, "scale": 2.0 })
        );
        // The app reports its outer frame: back in the stage's px.
        let outer = json!({ "x": -1680, "y": 600, "w": 1400, "h": 1056 });
        assert_eq!(scene.on_stage(&outer), Some(t));
        assert_eq!(scene.on_stage(&Value::Null), None);
    }
}
