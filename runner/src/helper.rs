use crate::*;

#[derive(Default)]
pub(crate) struct Job {
    pub(crate) lines: Vec<String>,
    /// The page as written so far, latest only, and how many times it changed.
    pub(crate) preview: Option<String>,
    pub(crate) preview_n: u64,
    pub(crate) thought: Option<String>,
    pub(crate) done: Option<Value>,
    /// The connection, so Stop can cut it (the Helper then stops the model).
    pub(crate) conn: Option<openvaffel_platform::ipc::Stopper>,
}

/// Shared app files opened with OpenVaffel (Finder, a double-click), waiting
/// for the home window to show them.
#[derive(Default)]
pub(crate) struct Inbox(pub(crate) Mutex<Vec<String>>);

/// The home window takes the shared files that were opened.
#[tauri::command]
pub fn shared_pending(
    webview: tauri::Webview,
    who: State<Who>,
    inbox: State<Inbox>,
) -> Result<Vec<String>, String> {
    let me = who.me(&webview)?;
    if webview.label() != "main" || !me.manager {
        return Err("not allowed".into());
    }
    Ok(std::mem::take(
        &mut *inbox
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    ))
}

#[derive(Default)]
pub(crate) struct Jobs {
    pub(crate) next: AtomicU64,
    pub(crate) all: Mutex<HashMap<u64, Arc<Mutex<Job>>>>,
}

// ---- The Helper, for the change sheet and the manager -----------------------

/// The Helper this process last checked (None: none yet): the pid that
/// answered after the check, whether it turned out right, was replaced, or
/// couldn't be, or `Some(None)` when the system didn't say which process it
/// was. Process wide, so jobs don't check again and again; held while one
/// checks, so two jobs don't hand over at once.
static CHECKED: Mutex<Option<Option<u32>>> = Mutex::new(None);

/// Whether to make sure the Helper that answers (`answering`) is this
/// OpenVaffel's own before asking it anything. Only OpenVaffel's own window
/// does: a saved app or a making window may carry an older Helper file and
/// must never retire a newer Helper. One that was checked already isn't
/// checked again until a different process answers (it exited, say), so a
/// Helper that can't be replaced isn't asked on every poll. When the system
/// can't say which process answers, that is checked once too.
fn should_check(manager: bool, answering: Option<u32>, checked: Option<Option<u32>>) -> bool {
    manager && checked != Some(answering)
}

/// Starts the Helper (`<helper> serve`) in the background, with this
/// window's settings.
fn start_helper(helper: &Path, env: &[(String, String)]) -> std::io::Result<()> {
    openvaffel_platform::proc::background(&mut std::process::Command::new(helper))
        .arg("serve")
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

/// The Helper to start: the one this app was made with, or, when
/// OpenVaffel has moved since (until it next opens and brings its apps up
/// to date), the one in the OpenVaffel Launch Services knows.
pub(crate) fn helper_path(me: &App) -> Option<PathBuf> {
    let recorded = me.helper.as_deref()?;
    if recorded.exists() {
        return Some(recorded.to_path_buf());
    }
    let prefix = me
        .env
        .iter()
        .find(|(k, _)| k == "OPENVAFFEL_ID_PREFIX")
        .map_or(openvaffel_platform::names::ID_PREFIX, |(_, v)| v.as_str());
    let app = openvaffel_platform::app_with_id(&format!("{prefix}manager"))?;
    Some(openvaffel_platform::shipped_in(&app)?.helper)
}

/// Whether this is a downloaded OpenVaffel running from the disk image or a
/// translocated copy: it then never starts or replaces a Helper.
fn misplaced() -> bool {
    static MISPLACED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MISPLACED.get_or_init(|| {
        openvaffel_platform::shipped().is_some_and(|s| openvaffel_platform::temporary_place(&s.app))
    })
}

/// A connection to the Helper, starting it if nothing answers.
fn connect_or_start(me: &App, root: &Path) -> Result<openvaffel_platform::ipc::Conn, String> {
    use openvaffel_platform::ipc;
    if let Ok(s) = ipc::connect(root) {
        return Ok(s);
    }
    let helper = helper_path(me).ok_or("this app doesn't know where OpenVaffel is")?;
    let helper = helper.as_path();
    start_helper(helper, &me.env)
        .map_err(|e| format!("couldn't start OpenVaffel ({}): {e}", helper.display()))?;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(s) = ipc::connect(root) {
            return Ok(s);
        }
    }
    Err("OpenVaffel didn't start".into())
}

/// For OpenVaffel's own window: the Helper that answers is the one its files
/// are now (an update replaced them while an older Helper kept running), else
/// it hands over to a new one first. Returns the connection to ask on.
fn handed_over(
    me: &App,
    root: &Path,
    stream: openvaffel_platform::ipc::Conn,
) -> Result<openvaffel_platform::ipc::Conn, String> {
    let mut checked = CHECKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !should_check(me.manager, stream.peer_pid(), *checked) {
        return Ok(stream);
    }
    // Let go first, so a Helper stepping aside isn't left waiting on a
    // connection that never asks anything.
    drop(stream);
    if let Some(helper) = helper_path(me) {
        let helper = helper.as_path();
        let start = || start_helper(helper, &me.env);
        let outcome =
            openvaffel_platform::handover::ensure(root, helper, &start, Duration::from_secs(5));
        if let openvaffel_platform::handover::Outcome::StillRunning(why) = outcome {
            // The request still goes to it; it's checked again once a
            // different Helper answers.
            eprintln!("the running Helper wasn't replaced: {why}");
        }
    }
    let fresh = connect_or_start(me, root)?;
    *checked = Some(fresh.peer_pid());
    Ok(fresh)
}

/// Runs a request on the Helper, following its progress in `job`. Called on
/// a job's own thread (`start_job`), never the main one: starting or handing
/// over the Helper can take seconds.
pub(crate) fn helper_request(
    me: &App,
    req: &Value,
    job: &Arc<Mutex<Job>>,
) -> Result<Value, String> {
    use std::io::{BufRead, BufReader, Write};
    if misplaced() {
        return Err(openvaffel_platform::MOVE_TO_APPLICATIONS.into());
    }
    let root = root(me);
    let mut stream = connect_or_start(me, &root)?;
    if me.manager {
        stream = handed_over(me, &root, stream)?;
    }
    writeln!(&stream, "{req}").map_err(|e| e.to_string())?;
    job.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .conn = stream.stopper();
    for line in BufReader::new(&stream).lines() {
        let Ok(line) = line else { break };
        let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        if let Some(p) = v.get("progress").and_then(Value::as_str) {
            job.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .lines
                .push(p.to_string());
        } else if let Some(t) = v.get("thought").and_then(Value::as_str) {
            job.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .thought = Some(t.to_string());
        } else if let Some(h) = v.get("preview").and_then(Value::as_str) {
            let mut j = job
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            j.preview = Some(h.to_string());
            j.preview_n += 1;
        } else {
            return Ok(v);
        }
    }
    Err(
        if job
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .conn
            .is_none()
        {
            "Stopped.".into()
        } else {
            "OpenVaffel stopped answering".into()
        },
    )
}

/// What a window may ask the Helper. The change sheet: change only this app.
/// The manager's own window: anything. An app's page: nothing.
/// Who may ask the Helper for what, by the calling webview's own label (the
/// app page and the column share a window, so the window says nothing).
pub(crate) fn vet(webview: &tauri::Webview, me: &App, mut req: Value) -> Result<Value, String> {
    match webview.label() {
        "talk"
            if !me.making
                && matches!(
                    req.get("op").and_then(Value::as_str),
                    Some(
                        "change"
                            | "save_change"
                            | "discard_change"
                            | "versions"
                            | "restore"
                            | "undo"
                    )
                ) =>
        {
            req["app"] = json!(me.app_id());
            Ok(req)
        }
        "main" if me.manager => Ok(req),
        _ => Err("not allowed".into()),
    }
}

/// Whether a window may follow (poll, stop) jobs: OpenVaffel's own sheets and
/// the manager's window. An app's page may not.
pub(crate) fn may_follow(webview: &tauri::Webview, me: &App) -> Result<(), String> {
    match webview.label() {
        "talk" => Ok(()),
        "main" if me.manager => Ok(()),
        _ => Err("not allowed".into()),
    }
}

pub(crate) fn start_job(app: &AppHandle, req: Value) -> u64 {
    let jobs = app.state::<Jobs>();
    let id = jobs.next.fetch_add(1, Ordering::SeqCst) + 1;
    let job = Arc::new(Mutex::new(Job::default()));
    jobs.all
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, job.clone());
    let handle = app.clone();
    std::thread::spawn(move || {
        // The connection is this process's own: the Helper knows OpenVaffel and
        // each app by the process that calls. What a webview may ask was
        // settled by `vet` before the job started.
        let me = handle.state::<Who>().home.clone();
        let done = match helper_request(&me, &req, &job) {
            Ok(v) => v,
            Err(e) => json!({ "error": e }),
        };
        job.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .done = Some(done);
    });
    id
}

#[tauri::command]
pub fn helper_start(
    req: Value,
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
) -> Result<u64, String> {
    let me = who.me(&webview)?;
    let req = vet(&webview, &me, req)?;
    Ok(start_job(&app, req))
}

#[tauri::command]
pub fn helper_poll(
    job: u64,
    seen: Option<u64>,
    webview: tauri::Webview,
    jobs: State<Jobs>,
    who: State<Who>,
) -> Result<Value, String> {
    let seen = seen.unwrap_or(0);
    let me = who.me(&webview)?;
    may_follow(&webview, &me)?;
    let j = jobs
        .all
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&job)
        .cloned()
        .ok_or("no such job")?;
    let j = j.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // The preview only when it's newer than what the window has.
    let preview = (j.preview_n > seen).then(|| j.preview.clone()).flatten();
    // Only the newest line: the window shows one at a time.
    Ok(
        json!({ "line": j.lines.last(), "done": j.done, "preview": preview, "preview_n": j.preview_n, "thought": j.thought }),
    )
}

#[tauri::command]
pub fn helper_stop(
    job: u64,
    webview: tauri::Webview,
    jobs: State<Jobs>,
    who: State<Who>,
) -> Result<(), String> {
    let me = who.me(&webview)?;
    may_follow(&webview, &me)?;
    if let Some(j) = jobs
        .all
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&job)
    {
        if let Some(c) = j
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .conn
            .take()
        {
            c.stop();
        }
    }
    Ok(())
}

#[cfg(test)]
mod check_tests {
    use super::should_check;

    #[test]
    fn the_helper_checked_last_isnt_checked_again() {
        assert!(!should_check(true, Some(42), Some(Some(42))));
    }

    #[test]
    fn a_different_helper_or_the_first_one_is_checked() {
        assert!(should_check(true, Some(43), Some(Some(42))));
        assert!(should_check(true, Some(42), None));
        assert!(should_check(true, None, None));
        assert!(should_check(true, Some(42), Some(None)));
    }

    #[test]
    fn a_helper_the_system_cant_name_is_checked_once() {
        assert!(!should_check(true, None, Some(None)));
    }

    #[test]
    fn only_openvaffels_own_window_checks() {
        assert!(!should_check(false, Some(43), Some(Some(42))));
        assert!(!should_check(false, None, None));
    }
}
