//! The internet, as a permission. An app starts offline; it asks
//! (`app.permissions.request(['internet'])`) when it needs live data, or the
//! person turns it on from the app's menu. Like every power it belongs to one
//! version: after a change, an app that was online asks again, by itself,
//! when its page loads.
//!
//! Kept in `<app>/permissions.json` as `{"network": bool, "version": key}`,
//! next to the code, never inside it. No file is offline; a yes for another
//! version (or from before versions) asks again. A change being tried keeps
//! its own answer in `.pending/permissions.json`: Discard drops it with the
//! change, Save makes it the saved version's. The load check reads the
//! stage's `network` as written by the Helper; a draft being tried in OpenVaffel
//! is online once it asks (`.preview-internet`), and the installed app asks
//! the person again at its first launch.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogResult};

use openvaffel_platform::web;

use super::{version_key, Grant};
use crate::App;

fn read(folder: &Path) -> Value {
    std::fs::read_to_string(folder.join("permissions.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// The change being tried, when there is one (its code is what runs).
pub(crate) fn trying(folder: &Path) -> Option<PathBuf> {
    let p = folder.join(".pending");
    p.join("app/index.html").exists().then_some(p)
}

/// Whether the person allowed the internet for the code that runs now.
pub fn net_state(folder: &Path) -> Grant {
    let saved = read(folder);
    let saved_on = saved.get("network").and_then(Value::as_bool) == Some(true);
    if let Some(p) = trying(folder) {
        return match read(&p).get("network").and_then(Value::as_bool) {
            Some(true) => Grant::Yes,
            Some(false) => Grant::No,
            None if saved_on => Grant::Stale,
            None => Grant::No,
        };
    }
    if !saved_on {
        Grant::No
    } else if saved.get("version").and_then(Value::as_str) == Some(version_key(folder).as_str()) {
        Grant::Yes
    } else {
        Grant::Stale
    }
}

/// Records the person's answer for the code that runs now: a change being
/// tried keeps its own, so the saved version's answer stands if it's dropped.
pub fn set_net(folder: &Path, on: bool) -> Result<(), String> {
    let (dir, body) = match trying(folder) {
        Some(p) => (p, json!({ "network": on })),
        None => (
            folder.to_path_buf(),
            json!({ "network": on, "version": version_key(folder) }),
        ),
    };
    let tmp = dir.join("permissions.json.tmp");
    std::fs::write(&tmp, body.to_string()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("permissions.json")).map_err(|e| e.to_string())
}

/// What only an app with the internet has, besides the content policy: link
/// preconnects (a lookup of any host name). Peer connections are off even
/// online: their TURN and STUN steps go past the gate and the rules, to any
/// address (calls between apps aren't something an app can do yet). Sets
/// them on `prefs`; true if anything changed.
#[cfg(target_os = "macos")]
unsafe fn web_extras(prefs: &objc2::runtime::AnyObject, on: bool) -> bool {
    use objc2::{class, msg_send, runtime::AnyObject, sel};
    let mut changed = false;
    let can: bool = msg_send![prefs, respondsToSelector: sel!(_setPeerConnectionEnabled:)];
    if can {
        let was: bool = msg_send![prefs, _peerConnectionEnabled];
        if was {
            let _: () = msg_send![prefs, _setPeerConnectionEnabled: false];
            changed = true;
        }
    }
    let cls = class!(WKPreferences);
    let listed: bool = msg_send![cls, respondsToSelector: sel!(_features)];
    let settable: bool = msg_send![prefs, respondsToSelector: sel!(_setEnabled:forFeature:)];
    if listed && settable {
        let features: *mut AnyObject = msg_send![cls, _features];
        let n: usize = if features.is_null() {
            0
        } else {
            msg_send![features, count]
        };
        for i in 0..n {
            let f: *mut AnyObject = msg_send![features, objectAtIndex: i];
            let key: *mut AnyObject = msg_send![f, key];
            if key.is_null() {
                continue;
            }
            let utf8: *const std::ffi::c_char = msg_send![key, UTF8String];
            if utf8.is_null() || std::ffi::CStr::from_ptr(utf8).to_bytes() != b"LinkPreconnect" {
                continue;
            }
            let was: bool = msg_send![prefs, _isEnabledForFeature: f];
            if was != on {
                let _: () = msg_send![prefs, _setEnabled: on, forFeature: f];
                changed = true;
            }
        }
    }
    changed
}

// ---- The page's own requests -------------------------------------------------

/// Where the page's own https and wss go (`platform::gate`): only to public
/// addresses, and only while a page here may use the internet. Started once,
/// before any webview; one that couldn't start points nowhere, so pages reach
/// nothing rather than everything.
static GATE: std::sync::OnceLock<std::net::SocketAddr> = std::sync::OnceLock::new();
static GATE_APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

pub(crate) fn start_gate(open: openvaffel_platform::gate::Open) {
    let addr = openvaffel_platform::gate::start(open).unwrap_or_else(|e| {
        eprintln!("the web gate didn't start: {e}");
        ([127, 0, 0, 1], 9).into()
    });
    let _ = GATE.set(addr);
}

/// An app's window (or OpenVaffel's): open while one of its pages may use
/// the internet, from its setup on (`gate_app`).
pub(crate) fn app_gate() -> openvaffel_platform::gate::Open {
    std::sync::Arc::new(|| GATE_APP.get().is_some_and(may_go_online))
}

pub(crate) fn gate_app(app: &AppHandle) {
    let _ = GATE_APP.set(app.clone());
}

fn gate_addr() -> std::net::SocketAddr {
    *GATE.get_or_init(|| ([127, 0, 0, 1], 9).into())
}

/// Whether any page of this process may use the internet now: the app's,
/// or in OpenVaffel's window the draft it shows.
fn may_go_online(app: &AppHandle) -> bool {
    let me = app.state::<App>();
    if me.manager {
        return app
            .try_state::<crate::Who>()
            .and_then(|w| w.shown())
            .is_some_and(|d| online(&d.app));
    }
    online(&me)
}

/// WebView2's start, the same for every webview of the process (they share
/// one browser): Tauri's own defaults (media plays without a click, as in
/// WKWebView), the gate as the only proxy (also for this computer's own
/// addresses, which Chromium otherwise reaches directly), and peer
/// connections only through it, so an app offline has none.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn browser_args() -> String {
    format!(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
         --autoplay-policy=no-user-gesture-required \
         --proxy-server=http://{} --proxy-bypass-list=<-loopback> \
         --force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        gate_addr()
    )
}

/// Where WebView2 keeps a run's browser data when the run has a profile of
/// its own (`own_profile`): processes that share a data folder must start it
/// with the same arguments, and each process's gate is on a port of its own.
static OWN_PROFILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Gives this process's webviews a data folder of their own, for runs that
/// can go side by side with the app or with each other (a check, a picture,
/// a draft being made); they keep nothing anyway. Folders left by earlier
/// runs are cleared as it starts.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn own_profile() {
    let base = std::env::temp_dir().join("openvaffel-webview");
    clear_profiles(&base);
    let _ = OWN_PROFILE.set(profile_dir(&base, std::process::id()));
}

fn profile_dir(base: &Path, pid: u32) -> PathBuf {
    base.join(pid.to_string())
}

/// Removes the folders of runs that have ended; one whose browser is still
/// closing stays (Windows won't remove open files) and goes on a later start.
fn clear_profiles(base: &Path) {
    for e in std::fs::read_dir(base).into_iter().flatten().flatten() {
        let ended = e
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
            .is_none_or(|pid| !openvaffel_platform::process_alive(pid));
        if ended {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The data folder this process's webviews use, if it has its own.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn profile() -> Option<PathBuf> {
    OWN_PROFILE.get().cloned()
}

/// Sends a data store's network through the gate, unless it already goes
/// there; true if it was set now. Needs macOS 14 (before it, the content
/// policy and the loopback rules are all there is).
#[cfg(target_os = "macos")]
unsafe fn use_gate(store: &objc2::runtime::AnyObject) -> bool {
    use objc2::{class, msg_send, runtime::AnyObject, sel};
    use std::ffi::{c_char, c_int, c_void, CString};
    extern "C" {
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    type Host = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut AnyObject;
    type Connect = unsafe extern "C" fn(*mut AnyObject, *mut c_void) -> *mut AnyObject;
    let can: bool = msg_send![store, respondsToSelector: sel!(setProxyConfigurations:)];
    if !can {
        return false;
    }
    let now: *mut AnyObject = msg_send![store, proxyConfigurations];
    if !now.is_null() {
        let n: usize = msg_send![now, count];
        if n > 0 {
            return false;
        }
    }
    let net = dlopen(
        c"/System/Library/Frameworks/Network.framework/Network".as_ptr(),
        1,
    );
    if net.is_null() {
        return false;
    }
    let (host, connect) = (
        dlsym(net, c"nw_endpoint_create_host".as_ptr()),
        dlsym(net, c"nw_proxy_config_create_http_connect".as_ptr()),
    );
    if host.is_null() || connect.is_null() {
        return false;
    }
    let host = std::mem::transmute::<*mut c_void, Host>(host);
    let connect = std::mem::transmute::<*mut c_void, Connect>(connect);
    let addr = gate_addr();
    let (ip, port) = (
        CString::new(addr.ip().to_string()).unwrap(),
        CString::new(addr.port().to_string()).unwrap(),
    );
    let endpoint = host(ip.as_ptr(), port.as_ptr());
    if endpoint.is_null() {
        return false;
    }
    let proxy = connect(endpoint, std::ptr::null_mut());
    if proxy.is_null() {
        return false;
    }
    let list: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: proxy];
    let _: () = msg_send![store, setProxyConfigurations: list];
    true
}

/// What a Mac sends past any proxy: this computer's own addresses and its
/// own networks' (by name or by number). Names that resolve to them go
/// through the gate, which refuses them; what the page writes as an address
/// (any IPv4 or IPv6 literal, after the URL is read, so 127.1 is 127.0.0.1)
/// and `localhost` are blocked here, with or without a user name before the
/// host. Pages reach the web by name; `app.fetch` still takes public
/// addresses. `app:` pages are never matched.
#[cfg(target_os = "macos")]
const LOOPBACK_RULES: &str = r#"[
 {"trigger":{"url-filter":"^[hw][a-z]*://([^/@]*@)?localhost\\.?[:/]"},"action":{"type":"block"}},
 {"trigger":{"url-filter":"^[hw][a-z]*://([^/@]*@)?[^/:]*\\.localhost\\.?[:/]"},"action":{"type":"block"}},
 {"trigger":{"url-filter":"^[hw][a-z]*://([^/@]*@)?[0-9]+\\.[0-9]+\\.[0-9]+\\.[0-9]+[:/]"},"action":{"type":"block"}},
 {"trigger":{"url-filter":"^[hw][a-z]*://([^/@]*@)?\\["},"action":{"type":"block"}}
]"#;

/// `LOOPBACK_RULES` once compiled (a retained WKContentRuleList), else 0.
#[cfg(target_os = "macos")]
static RULES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(target_os = "macos")]
static COMPILING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts compiling `LOOPBACK_RULES` unless that is under way or done (main
/// thread). When WebKit can't, it tries again a few seconds later; when
/// they arrive late, the pages already open get them (`rules_arrived`).
#[cfg(target_os = "macos")]
unsafe fn compile_rules() {
    use block2::RcBlock;
    use objc2::{class, msg_send, runtime::AnyObject};
    use std::sync::atomic::Ordering;
    if RULES.load(Ordering::SeqCst) != 0 || COMPILING.swap(true, Ordering::SeqCst) {
        return;
    }
    // A store of its own, in temp: nothing kept in the person's Library.
    let dir = std::env::temp_dir().join("openvaffel-rules");
    let _ = std::fs::create_dir_all(&dir);
    let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: ns(&dir.to_string_lossy())];
    let store: *mut AnyObject = msg_send![class!(WKContentRuleListStore), storeWithURL: url];
    if store.is_null() {
        COMPILING.store(false, Ordering::SeqCst);
        return retry_rules();
    }
    let done = RcBlock::new(move |list: *mut AnyObject, _err: *mut AnyObject| {
        COMPILING.store(false, Ordering::SeqCst);
        if list.is_null() {
            eprintln!("the loopback rules didn't compile; trying again");
            return retry_rules();
        }
        let _: *mut AnyObject = msg_send![list, retain];
        RULES.store(list as usize, Ordering::SeqCst);
        rules_arrived();
    });
    let _: () = msg_send![store, compileContentRuleListForIdentifier: ns("loopback"), encodedContentRuleList: ns(LOOPBACK_RULES), completionHandler: &*done];
}

#[cfg(target_os = "macos")]
unsafe fn ns(s: &str) -> *mut objc2::runtime::AnyObject {
    use objc2::{class, msg_send};
    let c = std::ffi::CString::new(s).unwrap_or_default();
    msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()]
}

#[cfg(target_os = "macos")]
fn retry_rules() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(3));
        if let Some(app) = GATE_APP.get() {
            let _ = app.run_on_main_thread(|| unsafe { compile_rules() });
        }
    });
}

/// The rules came after pages had opened: those pages get them, and an
/// app's page loads again (it was given no web until now, `page_web`).
#[cfg(target_os = "macos")]
fn rules_arrived() {
    let Some(app) = GATE_APP.get() else { return };
    let manager = app.try_state::<App>().is_some_and(|me| me.manager);
    for (label, w) in app.webviews() {
        let page = label == "app" || (label == "main" && !manager);
        let _ = w.with_webview(move |p| unsafe {
            use objc2::{msg_send, runtime::AnyObject};
            let view = p.inner().cast::<AnyObject>();
            if view.is_null() {
                return;
            }
            let cfg: *mut AnyObject = msg_send![view, configuration];
            if let Some(cfg) = cfg.as_ref() {
                use_loopback_rules(cfg);
            }
            if page {
                let _: () = msg_send![view, reload];
            }
        });
    }
}

/// The compiled rules, if they are there. The first ask starts compiling and
/// waits for WebKit (up to 3 s, on the main thread), so the first page
/// already has them.
#[cfg(target_os = "macos")]
unsafe fn loopback_rules() -> Option<*mut objc2::runtime::AnyObject> {
    use objc2::{class, msg_send, runtime::AnyObject};
    use std::sync::atomic::Ordering;
    static WAITED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let got = || RULES.load(Ordering::SeqCst);
    if got() == 0 && objc2::MainThreadMarker::new().is_some() {
        compile_rules();
        if !WAITED.swap(true, Ordering::SeqCst) {
            let run_loop: *mut AnyObject = msg_send![class!(NSRunLoop), currentRunLoop];
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while got() == 0 && std::time::Instant::now() < until {
                let soon: *mut AnyObject =
                    msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 0.01f64];
                let _: bool =
                    msg_send![run_loop, runMode: ns("kCFRunLoopDefaultMode"), beforeDate: soon];
            }
        }
    }
    (got() != 0).then_some(got() as *mut AnyObject)
}

/// Whether WebKit here can send a page's requests through a proxy (macOS 14
/// on: `WKWebsiteDataStore.proxyConfigurations` and Network's proxy calls).
#[cfg(target_os = "macos")]
fn proxy_api() -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN.get_or_init(|| unsafe {
        use objc2::{class, msg_send, sel};
        use std::ffi::{c_char, c_int, c_void};
        extern "C" {
            fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        }
        let can: bool = msg_send![class!(WKWebsiteDataStore), instancesRespondToSelector: sel!(setProxyConfigurations:)];
        let net = dlopen(c"/System/Library/Frameworks/Network.framework/Network".as_ptr(), 1);
        can && !net.is_null()
            && !dlsym(net, c"nw_endpoint_create_host".as_ptr()).is_null()
            && !dlsym(net, c"nw_proxy_config_create_http_connect".as_ptr()).is_null()
    })
}

/// What an app's page may reach of the web itself (`serve::policy`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum PageWeb {
    /// Nothing: an app without the internet.
    Off,
    /// Pictures, fonts, styles and media by https only. On a Mac without a
    /// proxy for pages (before macOS 14) the page's own requests would go
    /// straight to whatever a name points at, this computer included, and
    /// could read the answer: it fetches with `app.fetch`, which checks
    /// every address, and has no live feeds (wss) of its own. Pictures and
    /// the like still go straight to the address a name gives. (Only a Mac
    /// ever needs it.)
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Pictures,
    /// Through the gate (any https and wss).
    On,
}

/// What a page may reach when its app has the internet (`network`): on a
/// Mac only once the rules are in place (until then, nothing), and without
/// fetches of its own where WebKit has no proxy for pages.
pub(crate) fn page_web(network: bool) -> PageWeb {
    #[cfg(target_os = "macos")]
    {
        use std::sync::atomic::Ordering;
        if !network || RULES.load(Ordering::SeqCst) == 0 {
            return PageWeb::Off;
        }
        if !proxy_api() {
            return PageWeb::Pictures;
        }
        PageWeb::On
    }
    #[cfg(not(target_os = "macos"))]
    if network {
        PageWeb::On
    } else {
        PageWeb::Off
    }
}

/// Adds the loopback rules to a configuration's pages (once).
#[cfg(target_os = "macos")]
unsafe fn use_loopback_rules(cfg: &objc2::runtime::AnyObject) {
    use objc2::{msg_send, runtime::AnyObject};
    if let Some(rules) = loopback_rules() {
        let ucc: *mut AnyObject = msg_send![cfg, userContentController];
        if !ucc.is_null() {
            let _: () = msg_send![ucc, removeContentRuleList: rules];
            let _: () = msg_send![ucc, addContentRuleList: rules];
        }
    }
}

/// A configuration whose first page starts with the extras set for the
/// app's answer (`web_extras`), so it loads once. None off the main thread
/// (the page's start then sets them, reloading once).
#[cfg(target_os = "macos")]
pub(crate) fn no_peers_config(
    incognito: bool,
    on: bool,
) -> Option<objc2::rc::Retained<objc2_web_kit::WKWebViewConfiguration>> {
    let mtm = objc2::MainThreadMarker::new()?;
    unsafe {
        let cfg = objc2_web_kit::WKWebViewConfiguration::new(mtm);
        let prefs = cfg.preferences();
        web_extras(&prefs, on);
        if incognito {
            cfg.setWebsiteDataStore(&objc2_web_kit::WKWebsiteDataStore::nonPersistentDataStore(
                mtm,
            ));
        }
        use_gate(&cfg.websiteDataStore());
        use_loopback_rules(&cfg);
        Some(cfg)
    }
}

/// A draft tried in OpenVaffel that asked for the internet.
pub(crate) fn preview_mark(folder: &Path) -> PathBuf {
    folder.join(".preview-internet")
}

/// What this window's page may reach now.
pub(crate) fn online(me: &App) -> bool {
    if me.check.is_some() {
        // The stage's switch, as the Helper copied it from the app.
        return read(&me.folder).get("network").and_then(Value::as_bool) == Some(true);
    }
    if me.making {
        return preview_mark(&me.folder).exists();
    }
    net_state(&me.folder) == Grant::Yes && super::listed(&me.folder, "internet")
}

/// Called as each page starts: an app without the internet has no peer
/// connections or preconnects (`web_extras`). A page that started under the
/// other setting is loaded again (once; next time it matches).
pub(crate) fn peer_connections(w: &impl PageView, on: bool) {
    let w = w.view();
    #[cfg(target_os = "macos")]
    let _ = w.with_webview(move |p| unsafe {
        use objc2::{msg_send, runtime::AnyObject};
        let view = p.inner().cast::<AnyObject>();
        if view.is_null() {
            return;
        }
        let cfg: *mut AnyObject = msg_send![view, configuration];
        let prefs: *mut AnyObject = if cfg.is_null() {
            std::ptr::null_mut()
        } else {
            msg_send![cfg, preferences]
        };
        if let Some(prefs) = prefs.as_ref() {
            let mut changed = web_extras(prefs, on);
            // Rules not there yet (WebKit was slow or failed): they come to
            // this page too when they do.
            compile_rules();
            // A page made without our configuration (off the main thread,
            // `no_peers_config`): the gate and the rules now, and a fresh
            // page under them.
            let store: *mut AnyObject = msg_send![cfg, websiteDataStore];
            if let Some(store) = store.as_ref() {
                if use_gate(store) {
                    use_loopback_rules(&*cfg);
                    changed = true;
                }
            }
            if changed {
                let _: () = msg_send![view, reload];
            }
        }
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (w, on);
}

/// A fresh page under `on`: the switches first, so the new page starts with
/// them, then the reload. Every reload of an app's page goes through here.
pub(crate) fn reload(w: &impl PageView, on: bool) {
    let w = w.view();
    #[cfg(target_os = "macos")]
    {
        let _ = w.with_webview(move |p| unsafe {
            use objc2::{msg_send, runtime::AnyObject};
            let view = p.inner().cast::<AnyObject>();
            if view.is_null() {
                return;
            }
            let cfg: *mut AnyObject = msg_send![view, configuration];
            let prefs: *mut AnyObject = if cfg.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![cfg, preferences]
            };
            if let Some(prefs) = prefs.as_ref() {
                web_extras(prefs, on);
            }
            let _: () = msg_send![view, reload];
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (on, w.eval("location.reload()"));
    }
}

/// A page's webview, from a window that is one or from the webview itself.
pub(crate) trait PageView {
    fn view(&self) -> &tauri::Webview;
}
impl PageView for tauri::Webview {
    fn view(&self) -> &tauri::Webview {
        self
    }
}
impl PageView for tauri::WebviewWindow {
    fn view(&self) -> &tauri::Webview {
        self.as_ref()
    }
}

/// The app's page webview (beside the conversation column, or the window's).
pub(crate) fn page(app: &AppHandle) -> Option<tauri::Webview> {
    app.get_webview("app").or_else(|| app.get_webview("main"))
}

/// The menu's tick follows what the page that just loaded may reach.
pub(crate) fn sync_tick(app: &AppHandle, on: bool) {
    if let Some(t) = app.try_state::<crate::NetToggle>() {
        let _ = t.item.set_checked(on);
    }
}

/// After the answer changed: menu tick, peer connections, then a fresh page
/// under the new content policy.
pub(crate) fn apply(app: &AppHandle, on: bool) {
    if let Some(t) = app.try_state::<crate::NetToggle>() {
        let _ = t.item.set_checked(on);
    }
    if let Some(w) = page(app) {
        reload(&w, on);
    }
}

static ASKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An app that was online and has changed since asks again as its page
/// loads, whether or not its code asks: its new code may use the internet
/// differently. Only in an installed app's own window.
pub(crate) fn ask_if_changed(app: &AppHandle) {
    let me = app.state::<App>().inner().clone();
    if me.manager || me.making || me.check.is_some() || net_state(&me.folder) != Grant::Stale {
        return;
    }
    if ASKING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let yes = ask(&app, &me.name, true);
        // Asked about the code that runs now; a change saved meanwhile asks
        // again on its own page load.
        if net_state(&me.folder) == Grant::Stale {
            let _ = set_net(&me.folder, yes);
            if yes {
                apply(&app, true);
            } else if let Some(t) = app.try_state::<crate::NetToggle>() {
                let _ = t.item.set_checked(false);
            }
        }
        ASKING.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// The native ask, on its own (from a background thread: it blocks).
pub(crate) fn ask(app: &AppHandle, name: &str, changed: bool) -> bool {
    let mut text = format!("• {}", LINE);
    if changed {
        text.push_str("\n\nYou allowed this before. The app has changed since, so it asks again.");
    }
    let mut d = app
        .dialog()
        .message(text)
        .title(format!("{name} would like to:"))
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Allow".into(),
            "Don't Allow".into(),
        ));
    if let Some(w) = app.get_window("main") {
        d = d.parent(&w);
    }
    match d.blocking_show_with_result() {
        MessageDialogResult::Ok | MessageDialogResult::Yes => true,
        MessageDialogResult::Custom(s) => s == "Allow",
        _ => false,
    }
}

/// How the ask names it.
pub(crate) const LINE: &str = "Connect to the internet";

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a proxy for pages, a page keeps pictures, fonts and media but
    /// fetches nothing itself; and until the rules are in place it has no web.
    #[test]
    fn a_page_reaches_the_web_only_where_it_is_checked() {
        let p = crate::serve::policy_for(PageWeb::Pictures);
        let part = |name: &str| {
            p.split(';')
                .map(str::trim)
                .find(|d| d.starts_with(name))
                .unwrap()
                .to_string()
        };
        for d in ["connect-src", "default-src"] {
            assert!(
                !part(d).contains("https:") && !part(d).contains("wss:"),
                "{d}"
            );
        }
        for d in ["img-src", "font-src", "style-src", "media-src"] {
            assert!(part(d).contains("https:"), "{d}");
        }
        assert!(part("form-action").contains("'none'"));
        assert!(crate::serve::policy_for(PageWeb::On).contains("wss:"));
        assert_eq!(page_web(false), PageWeb::Off);
        // No rules compiled in a test run: a Mac page waits for them.
        #[cfg(target_os = "macos")]
        assert_eq!(page_web(true), PageWeb::Off);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(page_web(true), PageWeb::On);
    }

    /// Every run gets the same start but its own gate: runs that go side
    /// by side keep their own browser data, and media still plays at once.
    #[test]
    fn side_by_side_runs_keep_their_own_browser_data() {
        assert!(browser_args().contains("--autoplay-policy=no-user-gesture-required"));
        let base = std::env::temp_dir().join(format!("ov-profiles-{}", std::process::id()));
        // A run that has ended leaves its folder; a run still going keeps it.
        let mut gone = if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", "exit"])
                .spawn()
        } else {
            std::process::Command::new("true").spawn()
        }
        .unwrap();
        let gone_pid = gone.id();
        gone.wait().unwrap();
        let old = profile_dir(&base, gone_pid);
        let live = profile_dir(&base, std::process::id());
        for d in [&old, &live] {
            std::fs::create_dir_all(d.join("EBWebView")).unwrap();
        }
        clear_profiles(&base);
        assert!(!old.exists());
        assert!(live.exists());
        assert_ne!(profile_dir(&base, 1), profile_dir(&base, 2));
        own_profile();
        let p = profile().unwrap();
        assert!(p.ends_with(std::process::id().to_string()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_loopback_rules_are_a_rule_list() {
        let v: Value = serde_json::from_str(LOOPBACK_RULES).unwrap();
        let rules = v.as_array().unwrap();
        assert_eq!(rules.len(), 4);
        for r in rules {
            let f = r["trigger"]["url-filter"].as_str().unwrap();
            // Only the page's own web requests, never its app: pages; and
            // no alternation, which WebKit's rule lists can't read.
            assert!(f.starts_with("^[hw][a-z]*://([^/@]*@)?"), "{f}");
            assert!(!f.contains('|'), "{f}");
            assert_eq!(r["action"]["type"], "block");
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oa-net-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("version.json"), r#"{"t":1}"#).unwrap();
        d
    }

    #[test]
    fn offline_unless_allowed_for_this_version() {
        let f = tmp("versions");
        // No file: offline, and nothing to ask again about.
        assert_eq!(net_state(&f), Grant::No);
        // A file from before versions: asks once.
        std::fs::write(f.join("permissions.json"), r#"{"network":true}"#).unwrap();
        assert_eq!(net_state(&f), Grant::Stale);
        set_net(&f, true).unwrap();
        assert_eq!(net_state(&f), Grant::Yes);
        // A change being tried asks again, and keeps its own answer...
        std::fs::create_dir_all(f.join(".pending/app")).unwrap();
        std::fs::write(f.join(".pending/app/index.html"), "x").unwrap();
        assert_eq!(net_state(&f), Grant::Stale);
        set_net(&f, false).unwrap();
        assert_eq!(net_state(&f), Grant::No);
        // ...so dropping it leaves the saved version's yes as it was.
        std::fs::remove_dir_all(f.join(".pending")).unwrap();
        assert_eq!(net_state(&f), Grant::Yes);
        // Saved as a new version: asks again.
        std::fs::write(f.join("version.json"), r#"{"t":2}"#).unwrap();
        assert_eq!(net_state(&f), Grant::Stale);
        set_net(&f, false).unwrap();
        assert_eq!(net_state(&f), Grant::No);
    }

    fn me(folder: &Path, making: bool, check: bool) -> App {
        App {
            folder: folder.to_path_buf(),
            name: "x".into(),
            id: None,
            check: check.then(|| folder.join("report.json")),
            helper: None,
            helper_team: None,
            manager: false,
            making,
            env: vec![],
        }
    }

    #[test]
    fn what_each_window_may_reach() {
        let f = tmp("windows");
        assert!(!online(&me(&f, false, false)));
        // A draft tried in OpenVaffel: online once it asked.
        assert!(!online(&me(&f, true, false)));
        std::fs::write(preview_mark(&f), "").unwrap();
        assert!(online(&me(&f, true, false)));
        // ...which says nothing about the installed app.
        assert!(!online(&me(&f, false, false)));
        // The load check follows the stage's switch as written.
        std::fs::write(f.join("permissions.json"), r#"{"network":true}"#).unwrap();
        assert!(online(&me(&f, false, true)));
        assert!(!online(&me(&f, false, false)));
    }
}

// ---- app.fetch --------------------------------------------------------------

/// A request from the page, as the bridge sends it.
#[derive(serde::Deserialize)]
pub struct FetchReq {
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    /// The body, base64 (JSON has no bytes).
    #[serde(default)]
    body: Option<String>,
}

impl TryFrom<FetchReq> for web::Request {
    type Error = String;
    fn try_from(r: FetchReq) -> Result<Self, String> {
        let body = match r.body.as_deref() {
            None | Some("") => vec![],
            Some(b) => super::unb64(b).ok_or("the request's body isn't base64")?,
        };
        Ok(web::Request {
            method: r.method,
            url: r.url,
            headers: r.headers,
            body,
        })
    }
}

/// The answer as the page's bridge reads it (the body in base64). The check's
/// stand-in (snap.rs) answers in the same shape.
pub(crate) fn fetched_json(r: &web::Response) -> Value {
    json!({ "status": r.status, "url": r.url, "headers": r.headers, "body": super::b64(&r.body) })
}

/// Requests one app may have going at once; more wait their turn, up to
/// `WAITING` of them, so a loop can't tie up every thread.
const AT_ONCE: usize = 8;
const WAITING: usize = AT_ONCE * 4;
/// (going, waiting)
static GOING: (std::sync::Mutex<(usize, usize)>, std::sync::Condvar) =
    (std::sync::Mutex::new((0, 0)), std::sync::Condvar::new());

/// A turn to make a request: taken before, given back however it ends.
pub(crate) struct Turn;

impl Turn {
    pub(crate) fn take() -> Result<Turn, String> {
        let (n, cv) = &GOING;
        let mut g = n.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.0 >= AT_ONCE {
            if g.1 >= WAITING {
                return Err("too many requests at once".into());
            }
            g.1 += 1;
            while g.0 >= AT_ONCE {
                g = cv
                    .wait(g)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            g.1 -= 1;
        }
        g.0 += 1;
        Ok(Turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let (n, cv) = &GOING;
        let mut g = n.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        g.0 = g.0.saturating_sub(1);
        cv.notify_one();
    }
}

/// Whether a call may make a request: from an app's own page, while it may
/// use the internet.
fn fetch_gate(own_page: bool, online: bool) -> Result<(), String> {
    if !own_page {
        return Err("not allowed".into());
    }
    if !online {
        return Err("not-allowed: this app may not use the internet yet; call app.permissions.request(['internet']) first".into());
    }
    Ok(())
}

#[cfg(test)]
mod fetch_tests {
    use super::*;

    #[test]
    fn only_an_apps_own_page_while_online_may_fetch() {
        assert!(fetch_gate(true, true).is_ok());
        assert_eq!(fetch_gate(false, true).unwrap_err(), "not allowed");
        assert_eq!(fetch_gate(false, false).unwrap_err(), "not allowed");
        assert!(fetch_gate(true, false)
            .unwrap_err()
            .starts_with("not-allowed:"));
    }

    #[test]
    fn a_changed_version_is_offline_until_asked_again() {
        // The gate reads `online` on every call; the grant belongs to a version.
        let dir = std::env::temp_dir().join(format!("oa-net-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(net_state(&dir), Grant::No);
        set_net(&dir, true).unwrap();
        assert_eq!(net_state(&dir), Grant::Yes);
        std::fs::write(dir.join("version.json"), r#"{"t":2}"#).unwrap();
        assert_eq!(net_state(&dir), Grant::Stale);
        // So the page's requests are refused until it's allowed again.
        assert!(fetch_gate(true, net_state(&dir) == Grant::Yes).is_err());
        set_net(&dir, true).unwrap();
        assert!(fetch_gate(true, net_state(&dir) == Grant::Yes).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Makes a request from the web for the page (`app.fetch`), through
/// `openvaffel_platform::web`: only an app's own page, and only while it may
/// use the internet, asked again on every call, so a changed version that
/// hasn't been allowed yet gets nothing.
#[tauri::command]
pub async fn net_fetch(
    req: FetchReq,
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<Value, String> {
    let me = app.state::<crate::Who>().me(&webview)?;
    fetch_gate(super::ask::only_app(&webview, &me).is_ok(), online(&me))?;
    let req = web::Request::try_from(req)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _turn = Turn::take()?;
        web::fetch(&req).map(|r| fetched_json(&r))
    })
    .await
    .map_err(|e| e.to_string())?
}
