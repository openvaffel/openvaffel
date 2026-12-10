use super::*;

#[tauri::command]
pub fn menubar_set(
    spec: Value,
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
    tray: State<Tray>,
) -> Result<bool, String> {
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    if me.check.is_some() || me.making {
        return Ok(true);
    }
    need(&me, "menu-bar")?;
    // Never an empty title: a Mac shows no icon up there, so the item (and
    // the app, once its window is closed) would be out of sight.
    let title: String = spec
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&me.name)
        .chars()
        .take(40)
        .collect();
    let tip = spec
        .get("tooltip")
        .and_then(Value::as_str)
        .unwrap_or(&me.name)
        .to_string();
    let menu = Menu::new(&app).map_err(|e| e.to_string())?;
    for it in spec
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .take(40)
    {
        if it.as_str() == Some("-") || it.get("separator").and_then(Value::as_bool) == Some(true) {
            menu.append(&PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            continue;
        }
        let id = it.get("id").and_then(Value::as_str).unwrap_or("");
        let label: String = it
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .chars()
            .take(80)
            .collect();
        let enabled = it.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let label = if it.get("checked").and_then(Value::as_bool) == Some(true) {
            format!("✓ {label}")
        } else {
            label
        };
        menu.append(
            &MenuItem::with_id(&app, format!("mb:{id}"), label, enabled, None::<&str>)
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    menu.append(&PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    menu.append(
        &MenuItem::with_id(
            &app,
            "mb-open",
            format!("Open {}", me.name),
            true,
            None::<&str>,
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    menu.append(
        &MenuItem::with_id(
            &app,
            "mb-quit",
            format!("Quit {}", me.name),
            true,
            None::<&str>,
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut slot = tray
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(t) = slot.as_ref() {
        t.set_title(Some(&title)).map_err(|e| e.to_string())?;
        t.set_tooltip(Some(&tip)).map_err(|e| e.to_string())?;
        t.set_menu(Some(menu)).map_err(|e| e.to_string())?;
    } else {
        // Text only, like other menu bar items (the app's colour icon would
        // look out of place up there; a symbol can go in the title).
        #[allow(unused_mut)]
        let mut b = TrayIconBuilder::with_id("app");
        // Windows' tray shows an icon, never text: the app's own icon, with
        // the title in its tooltip.
        #[cfg(windows)]
        {
            if let Ok(img) = tauri::image::Image::from_path(me.folder.join("icon.png")) {
                b = b.icon(img);
            } else if let Some(i) = app.default_window_icon() {
                b = b.icon(i.clone());
            }
        }
        let t = b
            .title(&title)
            .tooltip(if cfg!(windows) && !title.is_empty() {
                &title
            } else {
                &tip
            })
            .menu(&menu)
            .show_menu_on_left_click(true)
            .on_tray_icon_event(|t, e| {
                if let TrayIconEvent::Click { .. } = e {
                    emit(t.app_handle(), "menu-bar-click", json!(null));
                }
            })
            .build(&app)
            .map_err(|e| e.to_string())?;
        *slot = Some(t);
    }
    Ok(true)
}

#[tauri::command]
pub fn menubar_clear(
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
    tray: State<Tray>,
) -> Result<bool, String> {
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    if let Some(t) = tray
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        let _ = app.remove_tray_by_id(t.id());
    }
    Ok(true)
}

#[tauri::command]
pub fn window_op(
    op: String,
    on: Option<bool>,
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
) -> Result<bool, String> {
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    if me.check.is_some() || me.making {
        return Ok(true);
    }
    let w = app.get_window("main").ok_or("no window")?;
    match op.as_str() {
        "show" => {
            // Coming forward takes the person's typing from whatever they
            // are doing: now and then, never on a timer.
            static FOCUS: Rate = Rate::new(&[(1, std::time::Duration::from_secs(10))]);
            w.show().map_err(|e| e.to_string())?;
            if FOCUS.allow() {
                w.set_focus().map_err(|e| e.to_string())?;
            }
        }
        "hide" => w.hide().map_err(|e| e.to_string())?,
        "alwaysOnTop" => {
            need(&me, "overlay")?;
            w.set_always_on_top(on.unwrap_or(true))
                .map_err(|e| e.to_string())?;
        }
        _ => return Err(format!("unknown window call “{op}”")),
    }
    Ok(true)
}

/// Runs a program (never through a shell unless the app asks for one) and
/// returns its exit code and output. Needs full access.
#[tauri::command]
pub async fn system_run(
    program: String,
    args: Option<Vec<String>>,
    opts: Option<Value>,
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<Value, String> {
    let who = app.state::<Who>();
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    if me.check.is_some() || me.making {
        return Err("not-allowed: programs don't run while the app is being made or checked".into());
    }
    need(&me, "full")?;
    let o = opts.unwrap_or(Value::Null);
    let timeout = o
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(30_000)
        .clamp(100, 600_000);
    let home = dirs::home_dir().unwrap_or_default();
    let cwd = match o.get("cwd").and_then(Value::as_str) {
        Some("~") | None => home.clone(),
        Some(p) if p.starts_with("~/") => home.join(&p[2..]),
        Some(p) => PathBuf::from(p),
    };
    let stdin = o.get("stdin").and_then(Value::as_str).map(str::to_string);
    let args = args.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || run_program(&program, &args, &cwd, stdin, timeout))
        .await
        .map_err(|e| e.to_string())?
}

pub fn run_program(
    program: &str,
    args: &[String],
    cwd: &Path,
    stdin: Option<String>,
    timeout_ms: u64,
) -> Result<Value, String> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    const CAP: usize = 8 << 20;
    // Its own group (and on a Mac the usual PATH, which apps opened from the
    // Finder lack), so a time limit stops everything it started.
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    openvaffel_platform::proc::grouped(&mut cmd);
    let mut child = cmd
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run “{program}”: {e}"))?;
    let group = openvaffel_platform::proc::Group::of(&child);
    if let (Some(text), Some(mut w)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = w.write_all(text.as_bytes());
        });
    }
    // Each stream is read on its own thread into a buffer shared with this
    // one, so the call can stop waiting at its time limit even when
    // something it started keeps the output open.
    type Buf = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let grab = |r: Option<Box<dyn Read + Send>>| {
        let buf: Buf = Default::default();
        let (b, done) = (buf.clone(), done_tx.clone());
        std::thread::spawn(move || {
            // Keep reading past the cap (and drop it), so a chatty program
            // never blocks on a full pipe.
            let mut chunk = [0u8; 65536];
            if let Some(mut r) = r {
                while let Ok(n) = r.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut b = b.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if b.len() < CAP {
                        let take = n.min(CAP - b.len());
                        b.extend_from_slice(&chunk[..take]);
                    }
                }
            }
            let _ = done.send(());
        });
        buf
    };
    let out = grab(
        child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let err = grab(
        child
            .stderr
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    drop(done_tx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let mut status = loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(st);
        }
        if std::time::Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    };
    // The program is done; its output ends when everything it started
    // has let go of it, within the same limit.
    let mut open = 2;
    while open > 0 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || done_rx.recv_timeout(left).is_err() {
            break;
        }
        open -= 1;
    }
    if status.is_none() || open > 0 {
        group.kill();
        let _ = child.kill();
        timed_out = true;
        if status.is_none() {
            status = child.wait().ok();
        }
        // What was written before the stop, without waiting on anything
        // that left the group and still holds the output.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(200);
        while open > 0
            && done_rx
                .recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
                .is_ok()
        {
            open -= 1;
        }
    }
    let text = |b: &Buf| {
        String::from_utf8_lossy(&b.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
            .into_owned()
    };
    Ok(json!({
        "code": status.and_then(|s| s.code()),
        "stdout": text(&out),
        "stderr": text(&err),
        "timedOut": timed_out,
    }))
}

/// A shortcut needs two modifiers, one of them ⌘, ⌃ or ⌥, so an app can never
/// listen to plain typing or take everyday keys like ⌘C or ⌘Q from other apps.
/// Judged on what the shortcut parser makes of it (the chord that is really
/// taken): a modifier named twice ("Command+Cmd+C" is ⌘C) is refused, and so
/// are the system's own chords (switching apps, screenshots, force quit).
pub(crate) fn shortcut_ok(acc: &str) -> bool {
    use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};
    let Ok(parsed) = acc.parse::<Shortcut>() else {
        return false;
    };
    let tokens: Vec<String> = acc.split('+').map(|t| t.trim().to_uppercase()).collect();
    let mut seen = Modifiers::empty();
    for t in &tokens[..tokens.len().saturating_sub(1)] {
        let bit = match t.as_str() {
            "OPTION" | "ALT" => Modifiers::ALT,
            "CONTROL" | "CTRL" => Modifiers::CONTROL,
            "COMMAND" | "CMD" | "SUPER" => Modifiers::SUPER,
            "SHIFT" => Modifiers::SHIFT,
            "COMMANDORCONTROL" | "COMMANDORCTRL" | "CMDORCTRL" | "CMDORCONTROL"
                if cfg!(target_os = "macos") =>
            {
                Modifiers::SUPER
            }
            "COMMANDORCONTROL" | "COMMANDORCTRL" | "CMDORCTRL" | "CMDORCONTROL" => {
                Modifiers::CONTROL
            }
            _ => return false,
        };
        if seen.contains(bit) {
            return false;
        }
        seen |= bit;
    }
    let (m, k) = (parsed.mods, parsed.key);
    if m != seen
        || m.bits().count_ones() < 2
        || !m.intersects(Modifiers::SUPER | Modifiers::CONTROL | Modifiers::ALT)
    {
        return false;
    }
    let (cmd, ctrl, alt, shift) = (
        Modifiers::SUPER,
        Modifiers::CONTROL,
        Modifiers::ALT,
        Modifiers::SHIFT,
    );
    // Switching apps or windows, and Escape with ⌘ or ⌃ (force quit, Task Manager).
    if matches!(k, Code::Tab | Code::Backquote) && m.intersects(cmd | ctrl | alt)
        || k == Code::Escape && m.intersects(cmd | ctrl)
        || k == Code::Delete && m.contains(ctrl | alt)
    {
        return false;
    }
    // The Windows key's chords all belong to Windows.
    if cfg!(windows) && m.contains(cmd) {
        return false;
    }
    let taken: &[(Modifiers, Code)] = &[
        // Screenshots, redo, paste as plain text, log out.
        (cmd | shift, Code::Digit3),
        (cmd | shift, Code::Digit4),
        (cmd | shift, Code::Digit5),
        (cmd | shift, Code::Digit6),
        (cmd | shift, Code::KeyZ),
        (ctrl | shift, Code::KeyZ),
        (cmd | shift, Code::KeyV),
        (ctrl | shift, Code::KeyV),
        (cmd | shift, Code::KeyQ),
        (cmd | alt | shift, Code::KeyV),
        // Lock screen, emoji, full screen, Spotlight's Finder search.
        (cmd | ctrl, Code::KeyQ),
        (cmd | ctrl, Code::Space),
        (cmd | ctrl, Code::KeyF),
        (cmd | alt, Code::Space),
        // Hide others, minimise all, close all, the Dock.
        (cmd | alt, Code::KeyH),
        (cmd | alt, Code::KeyM),
        (cmd | alt, Code::KeyW),
        (cmd | alt, Code::KeyD),
    ];
    !taken.contains(&(m, k))
}

/// Global shortcuts: heard while the person is in other apps. At most 8,
/// each with ⌘, ⌃ or ⌥. Pressing one sends "shortcut" with its text.
/// Returns the ones that are now active; one another app already owns fails.
#[tauri::command]
pub fn shortcuts_set(
    list: Vec<String>,
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
) -> Result<Value, String> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    if me.check.is_some() || me.making {
        return Ok(json!({ "active": list, "failed": [] }));
    }
    need(&me, "shortcuts")?;
    if list.len() > 8 {
        return Err("too-many: an app can have at most 8 shortcuts".into());
    }
    if let Some(bad) = list.iter().find(|a| !shortcut_ok(a)) {
        return Err(format!("bad-shortcut: “{bad}” needs two modifiers, one of them Command, Control or Alt (like \"CommandOrControl+Shift+R\")"));
    }
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let (mut active, mut failed) = (vec![], vec![]);
    for acc in list {
        let text = acc.clone();
        match gs.on_shortcut(acc.as_str(), move |app, _s, ev| {
            if ev.state == ShortcutState::Pressed {
                emit(app, "shortcut", json!(text));
            }
        }) {
            Ok(()) => active.push(acc),
            Err(e) => failed.push(json!({ "shortcut": acc, "error": e.to_string() })),
        }
    }
    Ok(json!({ "active": active, "failed": failed }))
}

#[tauri::command]
pub fn shortcuts_clear(
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
) -> Result<bool, String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    let _ = app.global_shortcut().unregister_all();
    Ok(true)
}

/// The JS side, added to the page's `window.app`.
pub const BRIDGE_JS: &str = r#"
  const handlers = {};
  Object.defineProperty(window, "__oaEmit", { value: (ev, data) => (handlers[ev] || []).forEach(f => { try { f(data); } catch (e) { console.error(e); } }), writable: false, configurable: false });
  const fop = (op, args) => call("files_op", { op, args: args || {} });
  const powers = {
    permissions: Object.freeze({ has: name => call("perm_has", { name }), request: (names, why) => call("perm_request", { names: [].concat(names), why: why || null }) }),
    files: Object.freeze({
      folder: () => fop("folder"), list: (path = "") => fop("list", { path }), stat: path => fop("stat", { path }),
      readText: path => fop("readText", { path }), readDataURL: path => fop("readDataURL", { path }),
      writeText: (path, text) => fop("writeText", { path, text: String(text) }), mkdir: path => fop("mkdir", { path }),
      move: (from, to) => fop("move", { from, to }), copy: (from, to) => fop("copy", { from, to }),
      trash: path => fop("trash", { path }), reveal: path => fop("reveal", { path }) }),
    menuBar: Object.freeze({ set: spec => call("menubar_set", { spec }), clear: () => call("menubar_clear") }),
    system: Object.freeze({ run: (program, args, opts) => call("system_run", { program: String(program), args: [].concat(args || []).map(String), opts: opts || null }) }),
    shortcuts: Object.freeze({ set: list => call("shortcuts_set", { list: [].concat(list || []) }), clear: () => call("shortcuts_clear") }),
    window: Object.freeze({ show: () => call("window_op", { op: "show" }), hide: () => call("window_op", { op: "hide" }), setAlwaysOnTop: on => call("window_op", { op: "alwaysOnTop", on: !!on }) }),
    on: (ev, f) => { (handlers[ev] = handlers[ev] || []).push(f); },
    // fetch's shape, made by OpenVaffel (powers/net.rs): any public https
    // source answers, and a failure says why. It rejects with a TypeError, as
    // fetch does, or with the signal's reason when aborted. Quietly: a service
    // that's down while a version is checked isn't the version's fault (the
    // builder's own check reports it, desk.js).
    fetch: async (input, init) => {
      const rq = new Request(input, init);
      if (rq.signal.aborted) throw rq.signal.reason;
      const enc = u => { let s = ""; for (let i = 0; i < u.length; i += 32768) s += String.fromCharCode.apply(null, u.subarray(i, i + 32768)); return btoa(s); };
      const dec = b => { if (typeof Uint8Array.fromBase64 === "function") return Uint8Array.fromBase64(b); const s = atob(b), u = new Uint8Array(s.length); for (let i = 0; i < s.length; i++) u[i] = s.charCodeAt(i); return u; };
      const body = rq.method === "GET" || rq.method === "HEAD" ? null : enc(new Uint8Array(await rq.arrayBuffer()));
      const aborted = new Promise((_, no) => rq.signal.addEventListener("abort", () => no(rq.signal.reason), { once: true }));
      let r;
      try { r = await Promise.race([call("net_fetch", { req: { method: rq.method, url: rq.url, headers: [...rq.headers], body } }), aborted]); }
      catch (e) { if (rq.signal.aborted) throw rq.signal.reason; throw new TypeError(e.message); }
      const empty = rq.method === "HEAD" || [204, 205, 304].includes(r.status);
      const res = new Response(empty ? null : dec(r.body), { status: r.status >= 200 && r.status <= 599 ? r.status : 502, headers: r.headers });
      Object.defineProperty(res, "url", { value: r.url });
      return res;
    },
  };
"#;
