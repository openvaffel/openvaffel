//! The Helper: one background process that holds the provider settings and
//! the key, makes and changes apps, and answers only callers it can name.
//!
//! Transport: a Unix socket at `<root>/helper.sock`, one JSON request per
//! connection, answered with `{"progress": "..."}` lines and then one final
//! `{"ok": ...}` or `{"error": "..."}` line. Two requests are about the
//! Helper itself and are answered for anyone (see `platform::handover`):
//! `hello` (which program, as it was at startup) and `retire` (step aside).
//!
//! Who's calling (S4): the peer's process id, its executable, and that
//! executable's bundle. A caller is trusted only as
//! - the owner: this same `openvaffel` binary (the command line);
//! - the manager: the "OpenVaffel" copy recorded in `<root>/manager.json`;
//! - an app: an installed copy recorded in some app's `app.json`, whose code
//!   hash still matches the one taken at install. An app may change and undo
//!   only itself.
//!
//! This gives per-app attribution (a usage log; no caps yet); it is not protection from
//! malware running as the same user, which could read the key file directly.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use openvaffel_core::{make, model, paths};
use openvaffel_platform::handover::{HelperId, MAX_LINE};
use openvaffel_platform::ipc::{Conn, Listener};
use serde_json::{json, Value};

/// How often a running Helper brings saved apps closed since an update up
/// to date.
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);

const IDLE_EXIT: Duration = Duration::from_secs(600);
/// How often a Helper that stepped aside looks whether it's done.
const DRAIN_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq)]
pub enum Caller {
    Owner,
    Manager,
    App(String),
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn same(a: &Path, b: &Path) -> bool {
    a.canonicalize()
        .ok()
        .zip(b.canonicalize().ok())
        .is_some_and(|(a, b)| a == b)
}

fn trusted_copy(bundle: &Path, recorded: Option<&str>) -> bool {
    recorded.is_some_and(|want| openvaffel_platform::sealed(bundle, want))
}

pub fn manager_record() -> Option<Value> {
    manager_record_in(&paths::root())
}

pub fn manager_record_in(root: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(root.join("manager.json")).ok()?).ok()
}

/// Records `app` as the manager of the setup at `root`: the one copy
/// trusted to make apps, while its code hash is still `cdhash`.
pub fn record_manager(root: &Path, app: &Path, cdhash: Option<&str>) -> Result<()> {
    let record = json!({ "installed": app, "cdhash": cdhash });
    std::fs::write(
        root.join("manager.json"),
        serde_json::to_string_pretty(&record)?,
    )?;
    Ok(())
}

fn identify(conn: &Conn) -> Result<Caller> {
    let exe = conn
        .peer_exe()
        .ok_or_else(|| anyhow!("can't see who is calling"))?;
    if same(&exe, &std::env::current_exe()?) {
        return Ok(Caller::Owner);
    }
    let bundle = openvaffel_platform::bundle_of(&exe)
        .ok_or_else(|| anyhow!("{} is not an OpenVaffel app", exe.display()))?;
    if let Some(m) = manager_record() {
        if m.get("installed")
            .and_then(Value::as_str)
            .is_some_and(|p| same(Path::new(p), &bundle))
            && trusted_copy(&bundle, m.get("cdhash").and_then(Value::as_str))
        {
            return Ok(Caller::Manager);
        }
    }
    for info in make::list()? {
        if info.installed.as_deref().is_some_and(|p| same(p, &bundle))
            && trusted_copy(&bundle, info.cdhash.as_deref())
        {
            return Ok(Caller::App(info.id));
        }
    }
    Err(untrusted(&bundle))
}

/// Why a caller's app isn't trusted: a downloaded OpenVaffel opened from a
/// place it can't stay is told to move; anything else is a stranger.
fn untrusted(bundle: &Path) -> anyhow::Error {
    if openvaffel_platform::shipped_in(bundle).is_some()
        && openvaffel_platform::temporary_place(bundle)
    {
        return anyhow!(openvaffel_platform::MOVE_TO_APPLICATIONS);
    }
    anyhow!(
        "{} is not an app OpenVaffel installed (or it was modified)",
        bundle.display()
    )
}

fn allowed(caller: &Caller, op: &str, app: Option<&str>) -> bool {
    match caller {
        Caller::Owner | Caller::Manager => true,
        Caller::App(id) => {
            matches!(
                op,
                "change" | "save_change" | "discard_change" | "undo" | "versions" | "restore"
            ) && app == Some(id.as_str())
        }
    }
}

fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn yes() -> bool {
    true
}

/// One request to the Helper, as its `op` names it. Unknown fields are
/// ignored; a missing one is an error before anything runs.
#[derive(Debug, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// The step-wise builder: a draft that builds in its own process, shown
    /// in its own window while it's made.
    Make {
        request: String,
        /// Open the separate making window. OpenVaffel's own window sends false:
        /// it shows the draft in place.
        #[serde(default = "yes")]
        window: bool,
    },
    Rename {
        app: String,
        name: String,
    },
    Change {
        app: String,
        request: String,
    },
    /// Keep the edits made since the last save (Save as App), or drop them.
    SaveChange {
        app: String,
    },
    DiscardChange {
        app: String,
    },
    Versions {
        app: String,
    },
    Restore {
        app: String,
        version: u64,
    },
    Undo {
        app: String,
    },
    List,
    Open {
        app: String,
    },
    Settings,
    /// A shared file someone sent: what it is, and its code, before installing.
    SharePeek {
        file: String,
    },
    ShareInstall {
        file: String,
        #[serde(default)]
        name: String,
    },
    Models {
        provider: String,
        #[serde(default)]
        key: Option<String>,
    },
    Connect {
        provider: String,
        model: String,
        #[serde(default)]
        key: Option<String>,
    },
    SettingsSet {
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        build_model: Option<String>,
    },
    /// The spending limits, in dollars: per calendar month and per app.
    LimitsSet {
        monthly: f64,
        per_app: f64,
    },
}

impl Request {
    /// The `op` name, for the permission check and the usage log.
    pub fn op(&self) -> &'static str {
        match self {
            Request::Make { .. } => "make",
            Request::Rename { .. } => "rename",
            Request::Change { .. } => "change",
            Request::SaveChange { .. } => "save_change",
            Request::DiscardChange { .. } => "discard_change",
            Request::Versions { .. } => "versions",
            Request::Restore { .. } => "restore",
            Request::Undo { .. } => "undo",
            Request::List => "list",
            Request::Open { .. } => "open",
            Request::Settings => "settings",
            Request::SharePeek { .. } => "share_peek",
            Request::ShareInstall { .. } => "share_install",
            Request::Models { .. } => "models",
            Request::Connect { .. } => "connect",
            Request::SettingsSet { .. } => "settings_set",
            Request::LimitsSet { .. } => "limits_set",
        }
    }

    /// The app it acts on, if any.
    pub fn app(&self) -> Option<&str> {
        match self {
            Request::Rename { app, .. }
            | Request::Change { app, .. }
            | Request::SaveChange { app }
            | Request::DiscardChange { app }
            | Request::Versions { app }
            | Request::Restore { app, .. }
            | Request::Undo { app }
            | Request::Open { app } => Some(app),
            _ => None,
        }
    }
}

/// A key typed into a field: blank means "use the saved one".
fn typed_key(key: Option<String>) -> Option<String> {
    key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
}

/// Runs one request, telling the window how it goes through `ev`.
pub fn handle(caller: &Caller, req: &Value, ev: &make::Events) -> Result<Value> {
    let say = ev.say;
    let op_name = req.get("op").and_then(Value::as_str).unwrap_or("");
    let req: Request =
        serde_json::from_value(req.clone()).map_err(|e| anyhow!("bad request ({op_name}): {e}"))?;
    let op = req.op();
    if !allowed(caller, op, req.app()) {
        bail!("not allowed: {op}");
    }
    match req {
        Request::Make { request, window } => {
            let ws =
                openvaffel_core::agent::start_make(&request, &std::env::current_exe()?, window)?;
            Ok(json!({ "draft": ws.file_name().map(|f| f.to_string_lossy().into_owned()) }))
        }
        Request::Rename { app, name } => {
            let info = make::rename(&app, &name)?;
            Ok(json!({ "id": info.id, "name": info.name }))
        }
        Request::Change { app, request } => {
            let (_, f) = openvaffel_core::agent::change(&app, &request, ev)?;
            Ok(json!({ "id": app, "problems": [], "summary": f.summary, "pending": true }))
        }
        Request::SaveChange { app } => {
            openvaffel_core::agent::save_change(&app)?;
            Ok(json!({ "saved": true }))
        }
        Request::DiscardChange { app } => {
            openvaffel_core::agent::discard_change(&app)?;
            Ok(json!({ "discarded": true }))
        }
        Request::Versions { app } => Ok(json!({ "versions": make::versions(&app)? })),
        Request::Restore { app, version } => {
            openvaffel_core::agent::discard_change(&app)?;
            make::restore(&app, version)?;
            Ok(json!({ "restored": true }))
        }
        Request::Undo { app } => {
            openvaffel_core::agent::discard_change(&app)?;
            make::undo(&app)?;
            Ok(json!({ "undone": true }))
        }
        Request::List => {
            let apps: Vec<Value> = make::list()?
                .into_iter()
                .map(|i| {
                    let icon = std::fs::read(paths::apps().join(&i.id).join("icon.png")).ok().map(|b| format!("data:image/png;base64,{}", b64(&b)));
                    json!({ "id": i.id, "name": i.name, "model": i.model, "created": i.created, "installed": i.installed, "icon": icon })
                })
                .collect();
            Ok(json!({ "apps": apps }))
        }
        Request::Open { app } => {
            let folder = make::find(&app)?;
            let info = make::read_info(&folder)?;
            let path = info.installed.ok_or_else(|| anyhow!("not installed"))?;
            openvaffel_platform::launch(&path, false)?;
            Ok(json!({ "opened": true }))
        }
        Request::Settings => {
            let s = model::settings();
            // Whether a key is set, never the key.
            let providers: Vec<Value> = model::providers()?
                .into_iter()
                .map(|(id, p)| {
                    let has_key = p.key_env.as_ref().map(|v| model::key_for(&id, v).is_some()).unwrap_or(true);
                    json!({ "id": id, "name": p.name, "needs_key": p.key_env.is_some(), "has_key": has_key,
                            "base_url": p.base_url, "kind": p.kind, "key_url": p.key_url })
                })
                .collect();
            let configured = model::configured();
            let ready = configured
                && providers
                    .iter()
                    .any(|p| p["id"] == json!(s.provider) && p["has_key"] == json!(true));
            Ok(
                json!({ "provider": s.provider, "build_model": s.build_model, "providers": providers, "ready": ready,
                       "first_run": !configured, "monthly_limit": s.monthly_limit, "app_limit": s.app_limit,
                       "spent_this_month": openvaffel_core::agent::spent_this_month() }),
            )
        }
        Request::SharePeek { file } => {
            let r = openvaffel_core::share::open(std::path::Path::new(&file))?;
            Ok(
                json!({ "name": r.name, "made_with": r.made_with, "icon": openvaffel_core::share::icon(&r), "files": openvaffel_core::share::code(&r) }),
            )
        }
        Request::ShareInstall { file, name } => {
            let r = openvaffel_core::share::open(std::path::Path::new(&file))?;
            let info = openvaffel_core::share::install(&r, &name)?;
            if let Some(app) = &info.installed {
                let _ = openvaffel_platform::launch(app, false);
            }
            Ok(json!({ "id": info.id, "name": info.name }))
        }
        Request::Models { provider, key } => {
            // The ids a provider offers, with this key (or the saved one); never the key itself.
            let p = model::providers()?
                .get(&provider)
                .cloned()
                .ok_or_else(|| anyhow!("no provider called {provider}"))?;
            if p.api.as_deref() == Some("anthropic") {
                return Ok(
                    json!({ "models": ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"] }),
                );
            }
            let key = typed_key(key).or_else(|| {
                p.key_env
                    .as_ref()
                    .and_then(|v| model::key_for(&provider, v))
            });
            match openvaffel_core::oai::list_models(&p.base_url, key.as_deref()) {
                Ok(m) => Ok(json!({ "models": m })),
                Err(_) => Ok(
                    json!({ "models": [], "message": format!("Couldn't get {}'s model list.", p.name) }),
                ),
            }
        }
        Request::Connect {
            provider,
            model: model_id,
            key,
        } => {
            // Try the provider with this key (or the saved one) and model;
            // save both only if it answers.
            let model_id = model_id.trim().to_string();
            let fresh = typed_key(key);
            let p = model::providers()?
                .get(&provider)
                .cloned()
                .ok_or_else(|| anyhow!("no provider called {provider}"))?;
            let key = fresh.clone().or_else(|| {
                p.key_env
                    .as_ref()
                    .and_then(|v| model::key_for(&provider, v))
            });
            if p.key_env.is_some() && key.is_none() {
                return Ok(
                    json!({ "connected": false, "message": format!("Paste your {} key first.", p.name) }),
                );
            }
            say(&format!("Trying {}…", p.name));
            match model::Client::trial(&provider, key)?.test(&model_id) {
                model::Test::Ok => {
                    if let Some(k) = &fresh {
                        openvaffel_core::keys::set(&provider, k)?;
                    }
                    let mut s = model::settings();
                    s.provider = provider;
                    s.build_model = model_id;
                    model::save_settings(&s)?;
                    Ok(json!({ "connected": true }))
                }
                model::Test::Refused(why) => Ok(json!({ "connected": false, "message": why })),
            }
        }
        Request::SettingsSet {
            provider,
            build_model,
        } => {
            let mut s = model::settings();
            if let Some(p) = provider {
                s.provider = p;
            }
            if let Some(m) = build_model {
                s.build_model = m;
            }
            model::save_settings(&s)?;
            Ok(json!({ "saved": true }))
        }
        Request::LimitsSet { monthly, per_app } => {
            if !(monthly.is_finite() && per_app.is_finite() && monthly > 0.0 && per_app > 0.0) {
                bail!("limits must be more than $0");
            }
            let mut s = model::settings();
            s.monthly_limit = monthly;
            s.app_limit = per_app;
            model::save_settings(&s)?;
            Ok(json!({ "saved": true }))
        }
    }
}

/// What every connection of one running Helper shares.
struct Shared {
    listener: Listener,
    /// What `hello` answers: this program as it was when the Helper started.
    me: HelperId,
    /// When a connection last came or went (seconds), for the idle exit.
    last: AtomicU64,
    /// Connections in flight, counted from the moment one is accepted, so
    /// the Helper can't exit between accepting a caller and counting it.
    busy: AtomicUsize,
    retiring: AtomicBool,
    /// One change at a time per app.
    locks: Mutex<HashSet<String>>,
}

impl Shared {
    /// Steps aside, once: on a Mac the socket file goes (only if it's still
    /// ours, so a newer Helper's is never removed) and no new caller finds
    /// this Helper; then it exits as soon as nothing is in flight. A Windows
    /// pipe's name can't be handed on while this one holds it, so there it
    /// keeps serving and exits the first time it's idle.
    fn step_aside(self: &Arc<Self>) {
        if self.retiring.swap(true, Ordering::SeqCst) {
            return;
        }
        self.listener.close();
        let me = self.clone();
        // Polled rather than checked here, so callers who connected just
        // before the socket went are still accepted and served.
        std::thread::spawn(move || loop {
            std::thread::sleep(DRAIN_POLL);
            if me.busy.load(Ordering::SeqCst) == 0 {
                std::process::exit(0);
            }
        });
    }
}

/// One connection in flight; it stops counting when dropped, even if its
/// thread panics.
struct InFlight(Arc<Shared>);

impl InFlight {
    fn new(helper: &Arc<Shared>) -> InFlight {
        helper.busy.fetch_add(1, Ordering::SeqCst);
        helper.last.store(now(), Ordering::SeqCst);
        InFlight(helper.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.last.store(now(), Ordering::SeqCst);
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The Helper's own work (bringing apps up to date). It doesn't step aside
/// or exit in the middle of it, but it isn't a use either: an idle Helper
/// still exits on time.
struct OwnWork(Arc<Shared>);

impl OwnWork {
    fn new(helper: &Arc<Shared>) -> OwnWork {
        helper.busy.fetch_add(1, Ordering::SeqCst);
        OwnWork(helper.clone())
    }
}

impl Drop for OwnWork {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether `exe` is the Helper the installed OpenVaffel window names.
fn is_installed_helper(exe: &Path) -> bool {
    manager_record()
        .and_then(|m| m.get("installed")?.as_str().map(PathBuf::from))
        .and_then(|app| openvaffel_platform::read_identity(&app)?.helper)
        .is_some_and(|h| openvaffel_platform::canonical(&h) == openvaffel_platform::canonical(exe))
}

/// The request line, read with a cap (a caller can't make the Helper hold
/// an endless line); None if the caller hung up before sending one, as
/// `Listener::bind` does when it checks whether a Helper runs.
fn read_request(conn: &Conn) -> Result<Option<String>> {
    let mut line = String::new();
    BufReader::new(conn)
        .take(MAX_LINE as u64 + 1)
        .read_line(&mut line)?;
    if line.len() > MAX_LINE {
        bail!("the request is too long");
    }
    Ok((!line.is_empty()).then_some(line))
}

pub fn serve() -> Result<()> {
    // A downloaded OpenVaffel opened from the disk image or a translocated
    // copy never serves: the real Helper keeps running, and its window says
    // to move it.
    let shipped = openvaffel_platform::shipped();
    if shipped
        .as_ref()
        .is_some_and(|s| openvaffel_platform::temporary_place(&s.app))
    {
        bail!(openvaffel_platform::MOVE_TO_APPLICATIONS);
    }
    let listener = match Listener::bind(&paths::root()) {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => bail!("a Helper is already running"),
        r => r.context("opening the Helper's socket")?,
    };
    // Taken once: a rebuild or a reinstall changes the file on disk, not
    // the program this process is running.
    let exe = std::env::current_exe().context("finding the Helper's own program")?;
    let me = HelperId {
        fingerprint: openvaffel_platform::file_fingerprint(&exe).unwrap_or_default(),
        exe,
        pid: std::process::id(),
    };
    // A downloaded OpenVaffel is the manager wherever it is now (moved, or
    // updated in place), before its window's first request is answered.
    if let Some(shipped) = &shipped {
        if let Err(e) = crate::own_shipped(&paths::root(), shipped, false) {
            eprintln!("{e}");
        }
    }
    let helper = Arc::new(Shared {
        listener,
        me,
        last: AtomicU64::new(now()),
        busy: AtomicUsize::new(0),
        retiring: AtomicBool::new(false),
        locks: Mutex::default(),
    });
    // Aside, so `hello` is answered at once. Then, while it runs, saved apps
    // closed since an update get the new Runner (setup leaves open ones),
    // but only from the Helper the installed OpenVaffel names: one an older
    // app started, or a test build, would point every app at itself.
    {
        let helper = helper.clone();
        std::thread::spawn(move || {
            make::sweep_drafts();
            if !is_installed_helper(&helper.me.exe) {
                return;
            }
            while !helper.retiring.load(Ordering::SeqCst) {
                {
                    let _working = OwnWork::new(&helper);
                    make::refresh_all();
                }
                std::thread::sleep(REFRESH_EVERY);
            }
        });
    }
    {
        let helper = helper.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(15));
            if helper.busy.load(Ordering::SeqCst) == 0
                && now() - helper.last.load(Ordering::SeqCst) > IDLE_EXIT.as_secs()
            {
                helper.step_aside();
                return;
            }
        });
    }
    loop {
        let Ok(stream) = helper.listener.accept() else {
            continue;
        };
        let in_flight = InFlight::new(&helper);
        let helper = helper.clone();
        std::thread::spawn(move || connection(&helper, stream, in_flight));
    }
}

/// Serves one connection: one request, its progress lines, one final line.
fn connection(helper: &Arc<Shared>, stream: Conn, in_flight: InFlight) {
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    let req = match read_request(&stream) {
        Ok(None) => return,
        Ok(Some(line)) => serde_json::from_str::<Value>(&line).context("bad request"),
        Err(e) => Err(e),
    };
    // Who are you, and step aside: answered before asking who's calling, on
    // purpose. Anyone who can reach the socket is this user and could end
    // this process anyway; neither gives them anything else.
    match req.as_ref().ok().and_then(|r| r.get("op")?.as_str()) {
        Some("hello") => {
            let _ = writeln!(out, "{}", json!({ "ok": true, "helper": helper.me }));
            return;
        }
        Some("retire") => {
            let _ = writeln!(out, "{}", json!({ "ok": true }));
            // Asking to step aside isn't work the Helper waits for.
            drop(in_flight);
            helper.step_aside();
            return;
        }
        _ => {}
    }
    // The window going away (closed, or Stop) is noticed on the next
    // line sent, at most a second later, and stops the model call.
    let gone = AtomicBool::new(false);
    let send = |v: Value| {
        if writeln!(&stream, "{v}").is_err() {
            gone.store(true, Ordering::SeqCst);
        }
    };
    let result = (|| -> Result<Value> {
        let caller = identify(&stream)?;
        let req = req?;
        let key = req
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let writes = matches!(
            req.get("op").and_then(Value::as_str),
            Some("change" | "undo" | "restore")
        );
        let locks = || {
            helper
                .locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if writes && !locks().insert(key.clone()) {
            bail!("this app is already being changed");
        }
        let say = |p: &str| send(json!({ "progress": p }));
        let preview = |h: &str| send(json!({ "preview": h }));
        let stopped = || gone.load(Ordering::SeqCst);
        let thought = |t: &str| send(json!({ "thought": t }));
        let r = handle(
            &caller,
            &req,
            &make::Events {
                say: &say,
                preview: &preview,
                stopped: &stopped,
                thought: &thought,
            },
        );
        if writes {
            locks().remove(&key);
        }
        r
    })();
    let final_line = match result {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e.to_string() }),
    };
    let _ = writeln!(out, "{final_line}");
    drop(in_flight);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_downloaded_openvaffel_in_a_temporary_place_is_told_to_move() {
        let tmp = std::env::temp_dir().join(format!("ov-untrusted-{}", std::process::id()));
        let app = tmp.join("AppTranslocation/0A1B/d/OpenVaffel.app");
        let helpers = app.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app")).unwrap();
        // Not a downloaded OpenVaffel (no Helper): a stranger, wherever it is.
        assert!(untrusted(&app).to_string().contains("is not an app"));
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        assert_eq!(
            untrusted(&app).to_string(),
            openvaffel_platform::MOVE_TO_APPLICATIONS
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn requests_are_read_into_their_shapes() {
        let r: Request =
            serde_json::from_value(json!({ "op": "restore", "app": "plants", "version": 3 }))
                .unwrap();
        assert!(matches!(&r, Request::Restore { app, version: 3 } if app == "plants"));
        assert_eq!((r.op(), r.app()), ("restore", Some("plants")));
        // A blank key field means "use the saved one".
        let r: Request = serde_json::from_value(
            json!({ "op": "connect", "provider": "anthropic", "model": "m", "key": "  " }),
        )
        .unwrap();
        let Request::Connect { key, .. } = r else {
            panic!()
        };
        assert_eq!(typed_key(key), None);
        // Missing fields and unknown ops are refused before anything runs.
        assert!(
            serde_json::from_value::<Request>(json!({ "op": "restore", "app": "plants" })).is_err()
        );
        assert!(serde_json::from_value::<Request>(json!({ "op": "format_disk" })).is_err());
    }

    #[test]
    fn an_app_may_only_change_or_undo_itself() {
        let me = Caller::App("plants".into());
        assert!(allowed(&me, "change", Some("plants")));
        assert!(allowed(&me, "undo", Some("plants")));
        assert!(!allowed(&me, "change", Some("orders")));
        for op in [
            "make",
            "rename",
            "list",
            "open",
            "settings",
            "settings_set",
            "connect",
        ] {
            assert!(!allowed(&me, op, Some("plants")), "{op}");
        }
        assert!(allowed(&Caller::Manager, "make", None));
        assert!(allowed(&Caller::Owner, "settings_set", None));
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(b64(b""), "");
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
        assert_eq!(b64(b"foobar"), "Zm9vYmFy");
    }
}
