use crate::*;

pub(crate) const BRIDGE_HEAD: &str = r#"
(() => {
  // Failures arrive as Error objects whose message starts with a code ("no-folder: …").
  const call = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args || {}).catch(e => { throw new Error(typeof e === "string" ? e : (e && e.message) || String(e)); });
"#;
const BRIDGE_TAIL: &str = r#"
  window.app = Object.freeze(Object.assign({
    store: Object.freeze({ get: key => call("store_get", { key }), set: (key, value) => call("store_set", { key, value }) }),
    notify: text => call("notify", { text: String(text) }),
  }, powers));
  // A fresh page (after a change, too) starts with no global shortcuts; it sets its own.
  call("shortcuts_clear").catch(() => {});
})();
"#;

pub(crate) fn bridge() -> String {
    format!("{BRIDGE_HEAD}{}{BRIDGE_TAIL}", powers::BRIDGE_JS)
}

/// For the conversation column and the manager window (OpenVaffel's own pages).
pub(crate) fn oa_bridge(name: &str) -> String {
    format!(
        r#"(() => {{
  const call = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args || {{}});
  window.oa = Object.freeze({{ appName: {name},
    start: req => call("helper_start", {{ req }}), poll: (job, seen) => call("helper_poll", {{ job, seen }}),
    stop: job => call("helper_stop", {{ job }}),
    state: have => call("talk_state", {{ have }}), note: text => call("talk_note", {{ text }}), stopMaking: () => call("talk_stop"),
    code: () => call("talk_code"), hide: () => call("talk_close"), choose: (save, name, share) => call("talk_choose", {{ save, name, share: !!share }}), carryOn: text => call("talk_continue", {{ text }}), codeView: open => call("draft_code_view", {{ open }}), full: open => call("draft_full", {{ open }}), ask: (save, share) => call("talk_ask", {{ save, share: !!share }}), shared: () => call("shared_pending"),
    shareSheet: (file, rect) => call("share_sheet", {{ file, rect }}), shareThisApp: rect => call("share_this_app", {{ rect }}),
    pickIcon: () => call("pick_icon"),
    drafts: () => call("drafts_list"), showDraft: id => call("draft_show", {{ id }}), home: () => call("draft_home"),
    quitForUpdate: () => call("quit_for_update") }});
  // On Windows the window keeps its own title bar: no room for traffic lights.
  if ({win}) document.documentElement.classList.add("win");
}})();"#,
        win = cfg!(windows),
        name = serde_json::to_string(name).unwrap()
    )
}

/// An installed app's page: a chip when it hits an error, offering a fix.
pub(crate) const GUARD: &str = include_str!("guard.js");

/// Both check windows: animation frames driven while hidden, and watched.
pub(crate) const FRAMES: &str = include_str!("frames.js");

/// The load check: record errors and dialog calls, then after the page has
/// loaded and settled, measure what it shows and report.
pub(crate) const CHECK: &str = r#"
(() => {
  const R = { errors: [], dialogs: [] };
  const add = s => { if (R.errors.length < 20) R.errors.push(String(s).slice(0, 300)); };
  const ce = console.error;
  console.error = (...a) => { add(a.map(x => x && x.message ? x.message : x).join(" ")); ce.apply(console, a); };
  addEventListener("error", e => {
    if (e.target && e.target !== window) add("Failed to load " + (e.target.src || e.target.href || e.target.tagName));
    else add(e.message + " (line " + e.lineno + ")");
  }, true);
  addEventListener("unhandledrejection", e => add("Unhandled: " + (e.reason && e.reason.message || e.reason)));
  addEventListener("securitypolicyviolation", e => add("It tried to reach " + (e.blockedURI || "something") + ", which isn't allowed: an app loads files from its own folder, and reaches the web with app.fetch(url) (wss for live feeds) after app.permissions.request(['internet']) says yes."));
  for (const k of ["alert", "confirm", "prompt"]) window[k] = () => { R.dialogs.push(k); return k === "confirm" ? false : null; };
  const done = () => {
    const b = document.body;
    R.text_chars = b ? (b.innerText || "").trim().length : 0;
    R.elements = document.querySelectorAll("body *").length;
    R.controls = document.querySelectorAll("button,input,select,textarea,a[href],[role=button]").length;
    R.canvases = document.querySelectorAll("canvas,svg").length;
    window.__TAURI_INTERNALS__.invoke("check_report", { report: R });
  };
  addEventListener("load", () => setTimeout(done, 2500));
})();
"#;

/// What a page may load. An app reaches the internet only once the person
/// allowed it (`powers::net`), never because the model wrote so; OpenVaffel's own
/// pages never do.
/// `ipc:` and `ipc.localhost` are how the page talks to the Runner.
/// Online, the policy can only say "any https address"; what the page asks
/// for itself goes through the gate (`platform::gate`), which reaches public
/// addresses only, as `app.fetch` does.
pub(crate) fn policy(network: bool) -> String {
    policy_for(crate::powers::page_web(network))
}

pub(crate) fn policy_for(web: crate::powers::PageWeb) -> String {
    use crate::powers::PageWeb;
    let ipc = "ipc: http://ipc.localhost";
    match web {
        PageWeb::On => format!("default-src 'self' app: data: blob: https: {ipc}; script-src 'self' app: 'unsafe-inline' 'unsafe-eval'; frame-src 'self' app: data: blob:; \
                 style-src 'self' app: 'unsafe-inline' https:; img-src 'self' app: data: blob: https:; font-src 'self' app: data: https:; \
                 connect-src 'self' {ipc} https: wss:; media-src 'self' app: data: blob: https:; base-uri 'none'"),
        PageWeb::Pictures => format!("default-src 'self' app: data: blob: {ipc}; script-src 'self' app: 'unsafe-inline' 'unsafe-eval'; frame-src 'self' app: data: blob:; \
                 style-src 'self' app: 'unsafe-inline' https:; img-src 'self' app: data: blob: https:; font-src 'self' app: data: https:; \
                 connect-src 'self' {ipc}; media-src 'self' app: data: blob: https:; form-action 'none'; base-uri 'none'"),
        PageWeb::Off => format!("default-src 'self' app: data: blob: {ipc}; script-src 'self' app: 'unsafe-inline' 'unsafe-eval'; \
                 style-src 'self' app: 'unsafe-inline'; img-src 'self' app: data: blob:; font-src 'self' app: data:; \
                 connect-src 'self' {ipc}; media-src 'self' app: data: blob:; form-action 'none'; base-uri 'none'"),
    }
}

pub(crate) fn mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        // UTF-8 unless a file says otherwise: a page without a charset
        // would read "bølge.js" in its own text as Latin-1.
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "wasm" => "application/wasm",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

pub(crate) fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}

pub(crate) fn has_history(folder: &Path) -> bool {
    std::fs::read_dir(folder.join("history")).is_ok_and(|mut d| d.next().is_some())
}

pub(crate) fn url(path: &str) -> WebviewUrl {
    #[cfg(windows)]
    let base = "http://app.localhost";
    #[cfg(not(windows))]
    let base = "app://localhost";
    WebviewUrl::CustomProtocol(format!("{base}{path}").parse().unwrap())
}

/// Where the window was, kept beside the app (not in its data).
pub(crate) fn restore_frame(w: &tauri::Window, folder: &Path) {
    let Ok(t) = std::fs::read_to_string(folder.join(".window.json")) else {
        return;
    };
    let Ok(v) = serde_json::from_str::<Value>(&t) else {
        return;
    };
    let n = |k: &str| v.get(k).and_then(Value::as_i64);
    if let (Some(x), Some(y), Some(wd), Some(ht)) = (n("x"), n("y"), n("w"), n("h")) {
        if wd > 200 && ht > 150 {
            // A frame with its screen's scale (the install moment's preset)
            // is placed in points, so it lands right on any screen; physical
            // px are read with the scale of the screen the window is on.
            // Windows takes physical px as they are.
            let scale = v.get("scale").and_then(Value::as_f64).filter(|s| *s > 0.0);
            match scale.filter(|_| cfg!(target_os = "macos")) {
                Some(s) => {
                    let _ = w.set_size(tauri::LogicalSize::new(wd as f64 / s, ht as f64 / s));
                    let _ = w.set_position(tauri::LogicalPosition::new(x as f64 / s, y as f64 / s));
                }
                None => {
                    let _ = w.set_size(PhysicalSize::new(wd as u32, ht as u32));
                    let _ = w.set_position(PhysicalPosition::new(x as i32, y as i32));
                }
            }
        }
    }
}

pub(crate) type Reply = http::Response<Cow<'static, [u8]>>;

pub(crate) fn respond(bytes: Vec<u8>, mime: &str, csp: &str) -> Reply {
    http::Response::builder()
        .header("Content-Type", mime)
        .header("Cache-Control", "no-store")
        .header("Content-Security-Policy", csp)
        // No lookups of names a page only mentions (an offline page could
        // spell data into them).
        .header("X-DNS-Prefetch-Control", "off")
        .body(Cow::Owned(bytes))
        .unwrap()
}

/// Nothing here. With the strictest policy: an empty document a page frames
/// is still under one (WebView2 would let a parent script it otherwise).
pub(crate) fn not_found() -> Reply {
    http::Response::builder()
        .status(404)
        .header("Content-Security-Policy", policy(false))
        .body(Cow::Borrowed(&b""[..]))
        .unwrap()
}

/// A request's path as the file's name: "my%20file.js" is "my file.js",
/// "b%C3%B8lge.js" "bølge.js"; a "%" that starts no escape is itself
/// ("100%.png"). None for a part that decodes to something a name can't
/// hold (a slash, a NUL, "..") or bytes that aren't UTF-8.
pub(crate) fn file_path(raw: &str) -> Option<String> {
    let mut parts = vec![];
    for part in raw.split('/') {
        let b = part.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            let escape = b
                .get(i + 1..i + 3)
                .filter(|h| b[i] == b'%' && h.iter().all(u8::is_ascii_hexdigit));
            if let Some(h) = escape {
                out.push(u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()?);
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        let part = String::from_utf8(out).ok()?;
        if part.contains(['/', '\\', '\0']) || part == ".." {
            return None;
        }
        parts.push(part);
    }
    Some(parts.join("/"))
}

/// A service worker's script. No page here may have one: on Windows an
/// app's page and its conversation column share an origin, and a worker
/// registered by the app would answer for the column's page too.
pub(crate) fn worker_script<B>(req: &http::Request<B>) -> bool {
    req.headers().contains_key("service-worker")
}

/// A file from an app's folder: only files inside `dir`, no climbing out
/// with "..". Before the app's first page exists, the waiting page.
pub(crate) fn serve_dir(dir: &Path, rel: &str, csp: &str) -> Reply {
    let Some(rel) = file_path(rel) else {
        return not_found();
    };
    let rel = if rel.is_empty() { "index.html" } else { &rel };
    let path = dir.join(rel);
    if rel == "index.html" && !path.exists() {
        return respond(
            crate::waiting_page(
                dir.parent()
                    .is_some_and(|d| crate::who::building(&read_json(&d.join("making.json")))),
            ),
            "text/html",
            &policy(false),
        );
    }
    let inside = path
        .canonicalize()
        .ok()
        .zip(dir.canonicalize().ok())
        .is_some_and(|(p, r)| p.starts_with(r));
    match std::fs::read(&path) {
        Ok(bytes) if inside => respond(bytes, mime(&path), csp),
        _ => not_found(),
    }
}
