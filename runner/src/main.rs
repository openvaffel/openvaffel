//! OpenVaffel runner: the one window type. It opens an app folder
//! (`<folder>/app/index.html`), serves it from its own `app://` origin, and
//! gives the page `window.app`: `store` (JSON in `<folder>/data/`, which
//! changes never touch) and `notify`. When the app's file changes on disk (a
//! change or an undo), the window reloads.
//!
//! Its menu has "Change This App…" (opens the conversation column beside the
//! app; the Helper does the work) and "Undo Last Change", plus the standard
//! Edit menu (copy and paste).
//!
//! Which app: an installed copy reads its own Info.plist (`OAAppFolder`,
//! `CFBundleName`, `CFBundleIdentifier`, `OAHelper`, `OAManager`) and ignores
//! every flag, so nothing can launch it on another folder under its name. Only
//! the bare Runner takes flags: `--app <folder> [--id <id>]`, and
//! `--check <folder> --report <file>` for the load check (no window shown,
//! nothing saved, exits when done).
//!
//! The manager ("OpenVaffel" itself) is a copy with `OAManager`: its window
//! shows the built-in list and New App page and may make apps. An ordinary
//! app's page can't reach the Helper at all; only its conversation column can,
//! and only for this app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde_json::{json, Map, Value};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{
    http, AppHandle, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_notification::NotificationExt;

mod powers;

/// The prebuilt Runner's id, and the one it had before the rename.
pub(crate) use openvaffel_platform::names::RUNNER_IDS;
pub(crate) const MANAGER_PAGE: &str = include_str!("../pages/manager.html");
pub(crate) const TALK_PAGE: &str = include_str!("../pages/talk.html");
/// OpenVaffel's install moment, drawn over its screen (install_fx.rs).
pub(crate) const STAGE_PAGE: &str = include_str!("../pages/stage.html");
pub(crate) const CARD_PAGE: &str = include_str!("../pages/card.html");
/// Shown where the app will be, until its first file exists.
pub(crate) const WAITING_PAGE: &str = include_str!("../pages/waiting.html");

/// The page an app's preview shows before it has one: the Vaffel, still,
/// until a build is under way; then it breathes and blinks, cooking.
pub(crate) fn waiting_page(cooking: bool) -> Vec<u8> {
    WAITING_PAGE
        .replace("__STATE__", if cooking { "cook" } else { "" })
        .into_bytes()
}
/// The conversation column's width (logical points).
pub(crate) const TALK_W: f64 = 380.0;

mod api;
mod app;
mod dock;
mod helper;
mod install_fx;
mod serve;
mod sheet;
mod snap;
mod talk;
mod who;

use api::*;
use app::*;
use helper::*;
use powers::{online, set_net};
use serve::*;
use talk::*;
pub(crate) use who::{Draft, Who};

/// A shared app's file: `.vaffel`, or `.openas` from before the rename.
fn is_shared_file(p: &std::path::Path) -> bool {
    p.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("vaffel") || x.eq_ignore_ascii_case("openas"))
}

/// A link to OpenVaffel (`openvaffel://…`, from the website). Only its
/// scheme and size are looked at here; the Helper reads the rest.
fn is_link(s: &str) -> bool {
    let scheme = openvaffel_platform::names::LINK_SCHEME;
    s.len() <= 16 << 10
        && s.get(..scheme.len() + 1)
            .is_some_and(|p| p.eq_ignore_ascii_case(&format!("{scheme}:")))
}

/// Shared files and links named on a command line (how Windows opens them
/// with OpenVaffel). A link comes alone, as the first argument; anything
/// after it is the link's, not more to open. Files on other machines
/// (`\\server\share`) are never opened.
#[cfg_attr(not(windows), allow(dead_code))]
fn shared_files(args: &[String]) -> Vec<String> {
    if let Some(link) = args.get(1).filter(|a| is_link(a)) {
        return vec![link.clone()];
    }
    args.iter()
        .skip(1)
        .filter(|a| {
            let p = std::path::Path::new(a);
            !remote_path(a) && is_shared_file(p) && p.is_file()
        })
        .cloned()
        .collect()
}

/// Whether a path names another machine's file (`\\server\share`,
/// `//server/share`, `\\?\UNC\server`) or a device (`\\.\`), with either
/// kind of slash. A local long path (`\\?\C:\…`) is not.
#[cfg_attr(not(windows), allow(dead_code))]
fn remote_path(a: &str) -> bool {
    let n = a.replace('\\', "/").to_ascii_lowercase();
    match n.strip_prefix("//?/") {
        // Only a drive ("\\?\C:\…") is this computer's own; UNC,
        // GLOBALROOT and the rest can reach another one.
        Some(rest) => !matches!(rest.as_bytes(), [d, b':', ..] if d.is_ascii_alphabetic()),
        None => n.starts_with("//"),
    }
}

/// Shared files or links arrived: the home window shows them.
#[cfg_attr(not(windows), allow(dead_code))]
fn take_shared(app: &tauri::AppHandle, files: Vec<String>) {
    if files.is_empty() || !app.state::<App>().manager {
        return;
    }
    app.state::<Inbox>()
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend(files);
    if let Some(w) = app.get_webview("main") {
        let _ = w.eval("window.__shared && window.__shared()");
    }
    if let Some(w) = app.get_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn main() {
    // The builder's eyes: a separate, short-lived mode (see snap.rs).
    let mut context = tauri::generate_context!();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--snap") {
        snap::run(&args[2..], context);
    }
    let me = which_app();
    // The Helper as it is now (OpenVaffel may have moved since this copy was made).
    powers::files::close_own_code(helper::helper_path(&me).as_deref());
    // Windows: the process is this app on the taskbar (its shortcut's id).
    if let Some(id) = &me.id {
        openvaffel_platform::adopt_identity(id);
    }
    let checking = me.check.clone();
    // Before any webview: the page's own requests go through it.
    powers::start_gate(powers::app_gate());
    // A check or a draft being made can run beside the app, or beside
    // another, each with its own gate: its webviews keep their own data.
    #[cfg(windows)]
    if checking.is_some() || me.making {
        powers::own_profile();
    }
    let manager = me.manager;
    let store = if checking.is_some() {
        // The Helper names the data to check with when the saved data
        // mustn't be shown (core's `check::seed`).
        let given = args
            .windows(2)
            .find(|w| w[0] == "--seed")
            .map(|w| std::path::PathBuf::from(&w[1]));
        let online = openvaffel_platform::network_switch(&me.folder);
        app::check_store(
            &me.folder,
            &snap::seed(&me.folder, online, given.as_deref()),
        )
    } else {
        load_store(&me.folder, true)
    };
    let root_dir = me.folder.join("app");
    let folder = me.folder.clone();
    let index = root_dir.join("index.html");
    // Edits not yet saved: the app shows them until Save as App or Discard.
    let pending_root = me.folder.join(".pending/app");
    let pending_index = pending_root.join("index.html");
    let title = me.name.clone();
    if let Some(id) = &me.id {
        context.config_mut().identifier = id.clone();
    }
    let downloads = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
    // Asked per file: the code that runs (saved, or a change being tried)
    // decides, and a change of answer reloads the page.
    let me_proto = me.clone();
    let me_web = me.clone();

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default();
    // Windows: one window per app, as on a Mac. Opening it again brings the
    // window forward (and hands OpenVaffel a shared file opened with it). Only
    // installed copies: checks and drafts run side by side.
    #[cfg(windows)]
    if me.id.is_some() && checking.is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(w) = app.get_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
            take_shared(app, shared_files(&argv));
        }));
    }
    builder
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .register_uri_scheme_protocol("app", move |ctx, req| {
            if serve::worker_script(&req) {
                return not_found();
            }
            let rel = req.uri().path().trim_start_matches('/');
            // OpenVaffel's window: the draft's page gets the draft's files and
            // nothing else; with no draft shown, nothing at all.
            if ctx.webview_label() == "app" {
                if let Some(who) = ctx.app_handle().try_state::<Who>().filter(|w| w.home.manager) {
                    return match who.shown() {
                        // The builder's first pages are its own tests: the
                        // Vaffel stays until the first step is done.
                        Some(Draft { app: d, .. }) if matches!(rel, "" | "index.html") && who::cooking(&d.folder) => {
                            serve::respond(waiting_page(true), "text/html", &policy(false))
                        }
                        Some(Draft { app: d, .. }) => serve_dir(&d.folder.join("app"), rel, &policy(online(&d))),
                        None => not_found(),
                    };
                }
            }
            let csp = policy(online(&me_proto));
            let ok = respond;
            // OpenVaffel's own pages: never any internet (the build preview
            // inside the manager inherits this).
            match rel {
                "__oa/manager.html" => return ok(MANAGER_PAGE.as_bytes().to_vec(), "text/html", &policy(false)),
                "__oa/talk.html" => return ok(TALK_PAGE.as_bytes().to_vec(), "text/html", &policy(false)),
                "__oa/stage.html" => return ok(STAGE_PAGE.as_bytes().to_vec(), "text/html", &policy(false)),
                "__oa/card.html" => return ok(CARD_PAGE.as_bytes().to_vec(), "text/html", &policy(false)),
                _ => {}
            }
            // The app's files (or its edits waiting to be saved).
            let root_dir = if pending_root.join("index.html").exists() { &pending_root } else { &root_dir };
            serve_dir(root_dir, rel, &csp)
        })
        .manage(me.clone())
        .manage(Who::new(me, store))
        .manage(Jobs::default())
        .manage(Inbox::default())
        .manage(powers::Tray(Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![store_get, store_set, notify, check_report, helper_start, helper_poll, helper_stop, quit_for_update, who::drafts_list, who::draft_show, who::draft_home, who::draft_code_view, who::draft_full, talk_state, talk_note, talk_stop, talk_continue, talk_ask, talk_choose, shared_pending, talk_code, talk_close, app_error_fix, app_building, sheet::card_done, powers::ask::perm_has, powers::perm_request, powers::net::net_fetch, powers::files_op, powers::extras::menubar_set, powers::extras::menubar_clear, powers::extras::shortcuts_set, powers::extras::shortcuts_clear, powers::system_run, powers::extras::window_op])
        .on_menu_event(|app, event| match event.id().as_ref() {
            "change" | "versions" => show_talk(app, true),
            "share" => {
                // One file with the app's code and icon (never its data), shown in Finder.
                let me = app.state::<App>();
                let (Some(helper), id, env) = (helper::helper_path(&me), me.app_id(), me.env.clone()) else { return };
                std::thread::spawn(move || {
                    let out = std::process::Command::new(&helper).arg("share").arg(&id).envs(env).output();
                    match out {
                        Ok(o) if o.status.success() => {
                            let file = String::from_utf8_lossy(&o.stdout).trim().to_string();
                            openvaffel_platform::reveal(std::path::Path::new(&file));
                        }
                        other => eprintln!("share failed: {other:?}"),
                    }
                });
            }
            "internet" => {
                // Only the person, from the app's own menu, changes this
                // (for the code that runs now, like an answer to the ask).
                let me = app.state::<App>();
                // An Explore app goes online only if its listing says so.
                let on = !online(&me) && powers::listed(&me.folder, "internet");
                let _ = set_net(&me.folder, on);
                powers::apply(app, on);
            }
            "mb-open" => {
                if let Some(w) = app.get_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            "mb-quit" => app.exit(0),
            id if id.starts_with("mb:") => powers::emit(app, "menu-bar", json!(&id[3..])),
            // A finished app's own edits (OpenVaffel's window only shows drafts).
            "save-app" | "discard-app" if !app.state::<App>().making && !app.state::<App>().manager => {
                let me = app.state::<App>();
                let op = if event.id().as_ref() == "save-app" { "save_change" } else { "discard_change" };
                let req = json!({ "op": op, "app": me.app_id() });
                start_job(app, req);
            }
            // A draft: the menu opens a sheet on the window that asks first.
            "save-app" | "discard-app" => {
                show_talk(app, true);
                sheet::ask(app, event.id().as_ref() == "save-app");
            }
            "undo-change" => {
                let me = app.state::<App>();
                let req = json!({ "op": "undo", "app": me.app_id() });
                start_job(app, req);
            }
            _ => {}
        })
        .setup(move |app| {
            powers::gate_app(app.handle());
            #[cfg(target_os = "macos")]
            if checking.is_some() || openvaffel_platform::names::var("QUIET_WINDOW").is_ok() {
                // The load check never shows in the Dock; nor do test windows,
                // which also never take focus from the person at the Mac.
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }
            let page = if manager { "/__oa/manager.html" } else { "/index.html" };
            // The size the app was made for (window.json, written by the builder).
            let made: Value = std::fs::read_to_string(app.state::<App>().folder.join("window.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
            let (start_w, start_h) = match (made.get("width").and_then(Value::as_f64), made.get("height").and_then(Value::as_f64)) {
                (Some(w), Some(h)) if !manager => (w, h),
                _ => if manager { (900.0, 720.0) } else { (900.0, 640.0) },
            };
            let dl = downloads.clone();
            // The load check never sends anything to the browser: its page is
            // unchecked, and nobody is there to have clicked.
            // No browser tabs opened from a check or from the making window.
            let quiet = checking.is_some() || app.state::<App>().making;
            let downloads_ok = may_download(checking.is_some());
            let (net_nav, net_win) = (me_web.clone(), me_web.clone());
            // OpenVaffel's own window may open its few help links (a new window,
            // like the token page) in the browser; it never navigates away.
            let own_links = manager;
            let making = app.state::<App>().making;
            let split = !manager && checking.is_none();
            macro_rules! wire {
                ($b:expr) => {{
                    let (net_nav, net_win, net_load, dl) = (net_nav.clone(), net_win.clone(), net_nav.clone(), dl.clone());
                    // The first page, too, starts with no peer connections. A
                    // check's store is its own and kept nowhere (incognito: this
                    // configuration, not the builder's flag, decides that here).
                    #[cfg(target_os = "macos")]
                    let b = match powers::no_peers_config(checking.is_some(), online(&net_load)) {
                        Some(c) => $b.with_webview_configuration(c),
                        None => $b,
                    };
                    #[cfg(not(target_os = "macos"))]
                    let b = $b;
                    #[cfg(windows)]
                    let b = b.additional_browser_args(&crate::powers::browser_args());
                    #[cfg(windows)]
                    let b = match crate::powers::profile() {
                        Some(d) => b.data_directory(d),
                        None => b,
                    };
                    b
                // Links to the web open in the user's browser, never in the app window.
                .on_navigation(move |u| {
                    let web = matches!(u.scheme(), "http" | "https") && u.host_str() != Some("app.localhost");
                    // A web link opens in the browser only if this app may use
                    // the internet: otherwise a page could send data out in a URL.
                    if web && !quiet && online(&net_nav) {
                        openvaffel_platform::open_url(u.as_str());
                    }
                    // The window stays on the app: web pages open in the browser,
                    // and other schemes (file:, ssh:, …) go nowhere.
                    let own = u.scheme() == "app" || u.host_str() == Some("app.localhost");
                    own && !web || u.scheme() == "about" || u.scheme() == "data" || u.scheme() == "blob"
                })
                .on_new_window(move |u, _| {
                    // Only web pages go to the browser; never file:, ssh:, other apps' schemes.
                    if matches!(u.scheme(), "http" | "https") && !quiet && (own_links || online(&net_win)) {
                        openvaffel_platform::open_url(u.as_str());
                    }
                    NewWindowResponse::Deny
                })
                // Each page starts under the answer for the code it runs: no
                // peer connections offline, and an app that changed since
                // the person allowed the internet asks again.
                .on_page_load(move |w, p| {
                    if matches!(p.event(), tauri::webview::PageLoadEvent::Started) {
                        powers::peer_connections(&w, online(&net_load));
                    } else {
                        powers::sync_tick(w.app_handle(), online(&net_load));
                        powers::ask_if_changed(w.app_handle());
                        install_fx::page_loaded(w.app_handle());
                    }
                })
                // Downloads (an app's Export button) land in Downloads; never
                // from the load check, where nobody clicked (as the making
                // preview, `who::show`).
                .on_download(move |_w, event| {
                    if !downloads_ok {
                        return false;
                    }
                    if let DownloadEvent::Requested { url, destination } = event {
                        let name = destination
                            .file_name()
                            .map(|f| f.to_string_lossy().into_owned())
                            .filter(|n| !n.is_empty())
                            .or_else(|| url.path_segments().and_then(|mut s| s.next_back().map(str::to_string)))
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| "download".into());
                        let mut path = dl.join(&name);
                        let mut n = 2;
                        while path.exists() {
                            let p = Path::new(&name);
                            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                            let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
                            path = dl.join(format!("{stem} {n}{ext}"));
                            n += 1;
                        }
                        *destination = path;
                    }
                    true
                })
                }};
            }
            let mut b = WebviewWindowBuilder::new(app, "main", url(page)).title(&title).inner_size(start_w, start_h);
            if !split {
                b = wire!(b);
            }
            b = if manager { b.initialization_script(oa_bridge("OpenVaffel")) } else { b.initialization_script(bridge()) };
            if let Some(report) = checking.clone() {
                // Incognito: nothing the page stores outlives the check (no data carried
                // from one check, or app, into the next). On macOS `wire!` sets it.
                b = b.initialization_script(CHECK).initialization_script(FRAMES).visible(false).focused(false).skip_taskbar(true).incognito(true);
                // A page that never finishes loading still gets a report.
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    // WebView2's first start on a fresh PC can take over 20 s.
                    std::thread::sleep(Duration::from_secs(if cfg!(windows) { 50 } else { 20 }));
                    let _ = std::fs::write(&report, json!({ "timeout": true }).to_string());
                    handle.exit(0);
                });
            }
            // An app's window holds two webviews: the app, and the conversation
            // column beside it (hidden until asked for, open while it's made).
            let open_talk = making;
            let main: tauri::Window = if split {
                let quiet_win = openvaffel_platform::names::var("QUIET_WINDOW").is_ok();
                // Just saved in OpenVaffel: the window waits, hidden at the
                // frame OpenVaffel chose, until its arrival is drawn there.
                let arriving = !making && install_fx::arriving(app.handle(), &folder);
                let win = tauri::window::WindowBuilder::new(app, "main").title(&title).inner_size(start_w + if open_talk { TALK_W } else { 0.0 }, start_h).focused(!quiet_win).visible(!arriving).build()?;
                let ab = wire!(tauri::webview::WebviewBuilder::new("app", url("/index.html"))).initialization_script(bridge());
                // Not while it is being made: half-written files throw as they land.
                let ab = if making { ab } else { ab.initialization_script(GUARD) };
                win.add_child(ab, tauri::LogicalPosition::new(0.0, 0.0), tauri::LogicalSize::new(start_w, start_h))?;
                let tb = tauri::webview::WebviewBuilder::new("talk", url("/__oa/talk.html")).initialization_script(oa_bridge(&title));
                // On Windows both pages are http://app.localhost: the column
                // keeps a profile of its own (it stores nothing), so nothing
                // the app's page leaves there (a service worker) reaches it.
                #[cfg(windows)]
                let tb = tb.additional_browser_args(&crate::powers::browser_args()).incognito(true);
                #[cfg(windows)]
                let tb = match crate::powers::profile() {
                    Some(d) => tb.data_directory(d),
                    None => tb,
                };
                win.add_child(tb, tauri::LogicalPosition::new(start_w, 0.0), tauri::LogicalSize::new(TALK_W, start_h))?;
                app.manage(Talk { open: std::sync::atomic::AtomicBool::new(open_talk), prefill: Mutex::default() });
                win
            } else if manager && checking.is_none() {
                // OpenVaffel's window: Home, and in its place an app being made
                // (its page and its conversation), added by `who::show`.
                // One bar across the whole window, drawn by the pages, with the
                // traffic lights inside it (as Claude's own window does).
                let cfg = tauri::utils::config::WindowConfig {
                    label: "main".into(),
                    title: title.clone(),
                    width: start_w,
                    height: start_h,
                    #[cfg(target_os = "macos")]
                    title_bar_style: tauri::TitleBarStyle::Overlay,
                    #[cfg(target_os = "macos")]
                    hidden_title: true,
                    #[cfg(target_os = "macos")]
                    traffic_light_position: Some(tauri::utils::config::LogicalPosition { x: 18.0, y: who::BAR_H / 2.0 + 1.0 }),
                    create: false,
                    ..Default::default()
                };
                let win = tauri::window::WindowBuilder::from_config(app, &cfg)?.build()?;
                let hb = wire!(tauri::webview::WebviewBuilder::new("main", url(page))).initialization_script(oa_bridge("OpenVaffel"));
                win.add_child(hb, tauri::LogicalPosition::new(0.0, 0.0), tauri::LogicalSize::new(start_w, start_h))?;
                win
            } else {
                let w = b.build()?;
                let win = w.as_ref().window();
                if checking.is_some() {
                    return Ok(());
                }
                win
            };
            restore_frame(&main, &folder);
            layout(app.handle());
            let frame_file = folder.join(".window.json");
            let w2 = main.clone();
            let lh = app.handle().clone();
            let ch = app.handle().clone();
            main.on_window_event(move |e| {
                // A menu bar app keeps running when its window closes.
                if let WindowEvent::CloseRequested { api, .. } = e {
                    if ch.state::<powers::Tray>().0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some() {
                        api.prevent_close();
                        if let Some(w) = ch.get_window("main") {
                            let _ = w.hide();
                        }
                    }
                }
                if matches!(e, WindowEvent::Resized(_)) {
                    layout(&lh);
                }
                if matches!(e, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
                    if let (Ok(p), Ok(s)) = (w2.outer_position(), w2.inner_size()) {
                        let _ = std::fs::write(&frame_file, json!({ "x": p.x, "y": p.y, "w": s.width, "h": s.height }).to_string());
                    }
                }
            });

            // The menu: the app's own items, then the standard Edit and Window menus.
            let h = app.handle();
            let change = MenuItem::with_id(h, "change", "Change This App…", !manager, None::<&str>)?;
            let undo = MenuItem::with_id(h, "undo-change", "Undo Last Change", !manager && has_history(&folder), None::<&str>)?;
            let versions = MenuItem::with_id(h, "versions", "Versions…", !manager, None::<&str>)?;
            let share = MenuItem::with_id(h, "share", "Share…", !manager, None::<&str>)?;
            let internet = tauri::menu::CheckMenuItem::with_id(h, "internet", "Allow Internet Access", !manager && powers::listed(&app.state::<App>().folder, "internet"), online(&app.state::<App>()), None::<&str>)?;
            // While an app is being made, its menu is about the draft: save it
            // as an app once it's done, or discard it.
            let save_app = MenuItem::with_id(h, "save-app", if making || manager { "Save as App" } else { "Keep Changes" }, false, None::<&str>)?;
            let discard_app = MenuItem::with_id(h, "discard-app", if making || manager { "Discard" } else { "Discard Changes" }, false, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(h)?;
            let (hide, hide_others, show_all, quit) = (
                PredefinedMenuItem::hide(h, None)?,
                PredefinedMenuItem::hide_others(h, None)?,
                PredefinedMenuItem::show_all(h, None)?,
                PredefinedMenuItem::quit(h, None)?,
            );
            let (sep2, sep3, sep4, sep5) = (PredefinedMenuItem::separator(h)?, PredefinedMenuItem::separator(h)?, PredefinedMenuItem::separator(h)?, PredefinedMenuItem::separator(h)?);
            let items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = if making || manager {
                vec![&save_app, &discard_app, &sep, &hide, &hide_others, &show_all, &sep2, &quit]
            } else {
                // Save as App is there in a finished app too, greyed out until
                // there are edits to keep.
                vec![&save_app, &discard_app, &sep5, &change, &undo, &versions, &sep, &share, &sep2, &internet, &sep3, &hide, &hide_others, &show_all, &sep4, &quit]
            };
            let app_menu = Submenu::with_items(h, &title, true, &items)?;
            let edit = Submenu::with_items(
                h,
                "Edit",
                true,
                &[
                    &PredefinedMenuItem::undo(h, None)?,
                    &PredefinedMenuItem::redo(h, None)?,
                    &PredefinedMenuItem::separator(h)?,
                    &PredefinedMenuItem::cut(h, None)?,
                    &PredefinedMenuItem::copy(h, None)?,
                    &PredefinedMenuItem::paste(h, None)?,
                    &PredefinedMenuItem::select_all(h, None)?,
                ],
            )?;
            let window = Submenu::with_items(
                h,
                "Window",
                true,
                &[&PredefinedMenuItem::minimize(h, None)?, &PredefinedMenuItem::maximize(h, None)?, &PredefinedMenuItem::close_window(h, None)?],
            )?;
            app.set_menu(Menu::with_items(h, &[&app_menu, &edit, &window])?)?;
            app.manage(NetToggle { item: internet.clone() });

            if manager {
                who::watch(app.handle().clone(), save_app, discard_app);
                return Ok(());
            }
            // Reload when a change or an undo rewrites the app's file, and keep
            // Undo enabled only when there is something to undo.
            let handle = app.handle().clone();
            let watch = folder.clone();
            std::thread::spawn(move || {
                let version = watch.join("version.json");
                let mut seen = (modified(&index), modified(&version), modified(&pending_index));
                let (mut files_seq, mut ghost_seq, mut ghost_cleared) = (0u64, 0u64, false);
                let mut reload_at: Option<std::time::Instant> = None;
                loop {
                    std::thread::sleep(Duration::from_millis(250));
                    let app_view = handle.get_webview("app");
                    let now = (modified(&index), modified(&version), modified(&pending_index));
                    if !making {
                        let edited = pending_index.exists();
                        let _ = save_app.set_enabled(edited);
                        let _ = discard_app.set_enabled(edited);
                    }
                    if now.0.is_some() && now != seen {
                        seen = now;
                        powers::forget_fingerprint(&watch);
                        reload_at = Some(std::time::Instant::now());
                    }
                    if making {
                        let m = read_json(&watch.join("making.json"));
                        let ready = m["phase"] == "done" && !watch.with_extension("keep").exists() && !watch.with_extension("discard").exists();
                        let _ = save_app.set_enabled(ready);
                        let _ = discard_app.set_enabled(ready);
                        let fs = m["files_seq"].as_u64().unwrap_or(0);
                        if fs != files_seq {
                            files_seq = fs;
                            // Reload once the writing pauses, not on every edit.
                            reload_at = Some(std::time::Instant::now());
                        }
                        // Done: the last check's pointer and caption leave the app.
                        if m["phase"] == "done" && !ghost_cleared {
                            ghost_cleared = true;
                            if let Some(a) = &app_view {
                                let _ = a.eval("document.getElementById('__oa_ghost')?.remove()");
                            }
                        }
                        let gs = m["ghost"]["seq"].as_u64().unwrap_or(0);
                        if gs != ghost_seq && m["phase"] != "done" {
                            ghost_seq = gs;
                            if let Some(a) = &app_view {
                                let _ = a.eval(ghost_js(&m["ghost"]));
                            }
                        }
                        let moved = watch.with_extension("moved");
                        // Installed: the finished app opens in this one's place.
                        // Discarded: long enough to read so, then gone.
                        if moved.exists() {
                            let saved = !std::fs::read_to_string(&moved).unwrap_or_default().contains("discarded");
                            std::thread::sleep(Duration::from_millis(if saved { 900 } else { 1800 }));
                            handle.exit(0);
                            return;
                        }
                    }
                    // Saved: the app view is on its way into the Dock; never reload it.
                    if making && !watch.exists() {
                        reload_at = None;
                    }
                    if reload_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(if making { 900 } else { 300 })) {
                        reload_at = None;
                        if let Some(a) = &app_view {
                            let on = online(&a.app_handle().state::<App>());
                            powers::reload(a, on);
                        }
                    }
                    let _ = undo.set_enabled(!manager && !making && has_history(&watch));
                    // A link's words, left by the Helper: the conversation
                    // column opens with them in its box, unsent.
                    if !making {
                        if let Some(words) = take_prefill(&watch) {
                            if let Some(talk) = handle.try_state::<Talk>() {
                                *talk.prefill.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(words);
                                show_talk(&handle, true);
                            }
                        }
                    }
                }
            });
            Ok(())
        })
        .build(context)
        .expect("runner failed to start")
        .run(|app, e| {
            // A click on the Dock icon brings back a window that was closed
            // while the app kept running in the menu bar.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { has_visible_windows: false, .. } = e {
                if let Some(w) = app.get_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            // A shared app file or a link opened with OpenVaffel: the home
            // window shows it.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &e {
                let files = urls.iter().filter_map(|u| u.to_file_path().ok()).filter(|p| is_shared_file(p)).map(|p| p.to_string_lossy().into_owned());
                let links = urls.iter().map(|u| u.as_str()).filter(|u| is_link(u)).map(str::to_string);
                take_shared(app, files.chain(links).collect());
            }
            // The app's own icon in the Dock. The Runner is built without
            // Tauri's custom-protocol feature, and in that mode Tauri sets the
            // Dock icon to the one compiled into the program (OpenVaffel's),
            // after this app's Info.plist has given it its own; nil puts the
            // bundle's icon back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Ready = e {
                use objc2::runtime::AnyObject;
                use objc2::{class, msg_send};
                // SAFETY: Ready is delivered on the main thread, where AppKit
                // calls belong; sharedApplication always returns the app.
                unsafe {
                    let ns_app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                    let none: *mut AnyObject = std::ptr::null_mut();
                    let _: () = msg_send![ns_app, setApplicationIconImage: none];
                }
            }
            #[cfg(windows)]
            if let tauri::RunEvent::Ready = e {
                // The app's own icon on its window and taskbar button.
                if let Some(w) = app.get_window("main") {
                    if let Ok(img) = tauri::image::Image::from_path(app.state::<App>().folder.join("icon.png")) {
                        let _ = w.set_icon(img);
                    }
                }
                take_shared(app, shared_files(&std::env::args().collect::<Vec<_>>()));
            }
            // The making window is gone: the build saves the app by itself.
            if let tauri::RunEvent::Exit = e {
                let me = app.state::<App>();
                if me.making {
                    let _ = std::fs::remove_file(me.folder.with_extension("open"));
                }
            }
            let _ = (app, e);
        });
}

/// Whether a page may save a download: not in the load check, whose page
/// is unchecked and where nobody is there to have clicked.
fn may_download(checking: bool) -> bool {
    !checking
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No page here gets a service worker (on Windows the app's would answer
    /// for its conversation column), and nothing is served without a policy.
    #[test]
    fn no_service_workers_and_a_policy_on_every_answer() {
        let req = |h: Option<&str>| {
            let mut b = http::Request::builder().uri("http://app.localhost/sw.js");
            if let Some(v) = h {
                b = b.header("Service-Worker", v);
            }
            b.body(()).unwrap()
        };
        assert!(serve::worker_script(&req(Some("script"))));
        assert!(!serve::worker_script(&req(None)));
        let r = not_found();
        assert_eq!(r.status(), 404);
        assert_eq!(
            r.headers()["Content-Security-Policy"],
            policy(false).as_str()
        );
    }

    #[test]
    fn served_paths_are_read_as_file_names() {
        assert_eq!(
            serve::file_path("my%20file.js").as_deref(),
            Some("my file.js")
        );
        assert_eq!(
            serve::file_path("b%C3%B8lge.js").as_deref(),
            Some("bølge.js")
        );
        assert_eq!(serve::file_path("sub/a.js").as_deref(), Some("sub/a.js"));
        assert_eq!(serve::file_path("").as_deref(), Some(""));
        assert_eq!(serve::file_path("100%.png").as_deref(), Some("100%.png"));
        assert_eq!(serve::file_path("a%2").as_deref(), Some("a%2"));
        assert_eq!(serve::file_path("%zz").as_deref(), Some("%zz"));
        for bad in ["..%2fx", "%2e%2e/x", "a%5cb", "a%00", "%ff"] {
            assert_eq!(serve::file_path(bad), None, "{bad}");
        }
        let d = std::env::temp_dir().join(format!("oa-serve-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("bølge.js"), "x").unwrap();
        assert_eq!(serve_dir(&d, "b%C3%B8lge.js", "").status(), 200);
        assert_eq!(serve_dir(&d, "%2e%2e/etc", "").status(), 404);
        assert_eq!(serve::mime(Path::new("a.html")), "text/html; charset=utf-8");
        let r = respond(vec![], "text/html", &policy(false));
        assert_eq!(r.headers()["X-DNS-Prefetch-Control"], "off");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_load_check_downloads_nothing() {
        assert!(!may_download(true));
        assert!(may_download(false));
    }

    #[test]
    fn links_and_shared_files_come_from_the_command_line() {
        assert!(is_link("openvaffel://explore/a?prompt=x"));
        assert!(is_link("OpenVaffel:x"));
        assert!(!is_link("https://openvaffel.com/explore/a"));
        assert!(!is_link("openvaffe"));
        assert!(!is_link(&format!("openvaffel://{}", "a".repeat(16 << 10))));
        let dir = std::env::temp_dir().join(format!("ov-args-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Tea.vaffel");
        std::fs::write(&file, b"x").unwrap();
        let file = file.to_string_lossy().into_owned();
        let args = |a: &[&str]| -> Vec<String> {
            std::iter::once("OpenVaffel")
                .chain(a.iter().copied())
                .map(String::from)
                .collect()
        };
        // A link is taken alone, only as the first argument.
        assert_eq!(
            shared_files(&args(&["openvaffel://explore/a", &file])),
            ["openvaffel://explore/a"]
        );
        assert_eq!(
            shared_files(&args(&[&file, "openvaffel://explore/a"])),
            [file]
        );
        assert!(remote_path("\\\\server\\share\\Tea.vaffel"));
        assert!(remote_path(
            "\\\\?\\GLOBALROOT\\Device\\Mup\\server\\share\\Tea.vaffel"
        ));
        assert!(!remote_path("\\\\?\\C:\\Users\\me\\Tea.vaffel"));
        assert!(!remote_path("C:\\Users\\me\\Tea.vaffel"));
        assert!(remote_path("//server/share/Tea.vaffel"));
        assert!(remote_path("\\/server/share/Tea.vaffel"));
        assert!(remote_path("\\\\?\\UNC\\server\\share\\Tea.vaffel"));
        assert!(remote_path("\\\\.\\pipe\\x"));
        assert!(!remote_path("\\\\?\\C:\\Users\\me\\Tea.vaffel"));
        assert!(!remote_path("C:\\Users\\me\\Tea.vaffel"));
        assert!(!remote_path("/Users/me/Tea.vaffel"));
        // Only shared files that exist here; never ones on other machines.
        assert!(shared_files(&args(&[
            "\\\\server\\share\\Tea.vaffel",
            "//server/share/Tea.vaffel",
            "/no/such/Tea.vaffel"
        ]))
        .is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_manager_page_keeps_its_hooks_and_plain_dashes() {
        // The window calls these by name; and UI copy uses "-" or "·", never an em dash.
        for hook in [
            "window.__home",
            "window.__shared",
            "id=\"pdGet\"",
            "id=\"exploreVeil\"",
            "id=\"pill\"",
        ] {
            assert!(MANAGER_PAGE.contains(hook), "manager.html lost {hook}");
        }
        assert!(
            !MANAGER_PAGE.contains('\u{2014}'),
            "manager.html has an em dash"
        );
        // Choices use the page's own menus: a native pop-up looks out of place in the window.
        assert!(
            !MANAGER_PAGE.contains("<select") && !MANAGER_PAGE.contains("el(\"select\""),
            "manager.html has a native <select>"
        );
    }
}
