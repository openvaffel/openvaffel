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

// ---- The Helper, for the conversation column and the manager ---------------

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

/// What to say when no Helper can be trusted to start.
pub(crate) const OPEN_OPENVAFFEL: &str = "Open OpenVaffel once, then try again.";
/// What the person reads when the Helper couldn't be started or reached: no
/// paths, no system errors (those go to the log).
pub(crate) const NOT_STARTED: &str =
    "OpenVaffel couldn't get ready. Try again in a moment, or quit and reopen it.";
/// What they read when the Helper went away in the middle of a request.
pub(crate) const STOPPED_ANSWERING: &str = "OpenVaffel stopped answering. Try again in a moment.";

/// The same plain words for any failure to talk to the Helper; the details
/// go to the log for whoever looks into it.
fn plain(what: &str, detail: impl std::fmt::Display, say: &'static str) -> String {
    eprintln!("{what}: {detail}");
    say.to_string()
}

/// The Helper to start: the one this app was made with, or, when
/// OpenVaffel has moved since (until it next opens and brings its apps up
/// to date), the one in the OpenVaffel Launch Services knows, if it is
/// signed by the team recorded at install (`moved_helper`). Found once per
/// process, so the folders closed to apps at start (`close_own_code`) are
/// always those of the Helper used.
pub(crate) fn helper_path(me: &App) -> Option<PathBuf> {
    static FOUND: Mutex<Option<(Option<PathBuf>, Option<PathBuf>)>> = Mutex::new(None);
    let mut found = FOUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((recorded, helper)) = found.as_ref() {
        if *recorded == me.helper {
            // The one found at start, while it is still there: any other
            // would be outside the folders closed to apps. If OpenVaffel
            // is open, its Helper answers without being started.
            return helper.clone().filter(|h| h.exists());
        }
    }
    let helper = find_helper(me);
    *found = Some((me.helper.clone(), helper.clone()));
    helper
}

fn find_helper(me: &App) -> Option<PathBuf> {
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
    moved_helper(
        &openvaffel_platform::canonical(&app),
        me.helper_team.as_deref(),
        openvaffel_platform::signing_team,
    )
}

/// The Helper of the OpenVaffel at `app` (found by Launch Services, so
/// anything claiming its id), only if: a team was recorded at install, its
/// Helper is signed by that team, and it isn't somewhere it can't stay
/// (the disk image, a translocated copy) or in the Trash.
fn moved_helper(
    app: &Path,
    recorded_team: Option<&str>,
    team_of: impl Fn(&Path) -> Option<String>,
) -> Option<PathBuf> {
    let team = recorded_team?;
    if in_trash(app) || openvaffel_platform::temporary_place(app) {
        return None;
    }
    let shipped = openvaffel_platform::shipped_in(app)?;
    (team_of(&shipped.helper).as_deref() == Some(team)).then_some(shipped.helper)
}

/// Whether `path` is in a Trash (the home's, or a volume's).
fn in_trash(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c.as_os_str().to_str(), Some(".Trash" | ".Trashes")))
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
    let helper = helper_path(me).ok_or(OPEN_OPENVAFFEL)?;
    let helper = helper.as_path();
    start_helper(helper, &me.env).map_err(|e| {
        plain(
            "couldn't start the Helper",
            format_args!("{}: {e}", helper.display()),
            NOT_STARTED,
        )
    })?;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(s) = ipc::connect(root) {
            return Ok(s);
        }
    }
    eprintln!("the Helper started but never answered");
    Err(NOT_STARTED.into())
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
    writeln!(&stream, "{req}")
        .map_err(|e| plain("couldn't ask the Helper", e, STOPPED_ANSWERING))?;
    job.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .conn = stream.stopper();
    for line in BufReader::new(&stream).lines() {
        let Ok(line) = line else { break };
        let v: Value = serde_json::from_str(&line)
            .map_err(|e| plain("the Helper's answer didn't read", e, STOPPED_ANSWERING))?;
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
            STOPPED_ANSWERING.into()
        },
    )
}

/// What a window may ask the Helper. The conversation column: change only
/// this app, or, over a draft in the manager's window, share the app it was
/// saved as. The manager's own window: anything. An app's page: nothing.
/// Who may ask the Helper for what, by the calling webview's own label (the
/// app page and the column share a window, so the window says nothing).
pub(crate) fn vet(webview: &tauri::Webview, me: &App, mut req: Value) -> Result<Value, String> {
    match webview.label() {
        "talk" if !me.making && req.get("op").and_then(Value::as_str).is_some_and(talk_may) => {
            req["app"] = json!(me.app_id());
            Ok(req)
        }
        "talk"
            if me.making
                && req.get("op").and_then(Value::as_str) == Some("share_export")
                && webview.app_handle().state::<Who>().home.manager =>
        {
            saved_draft_share(me, req)
        }
        "main" if me.manager => Ok(req),
        _ => Err("not allowed".into()),
    }
}

/// What a saved app's own column may ask about its app: its changes and
/// versions, never a new icon or Delete (OpenVaffel's own window only).
fn talk_may(op: &str) -> bool {
    matches!(
        op,
        "change" | "save_change" | "discard_change" | "versions" | "restore" | "undo"
    )
}

/// Share from the bar over a draft once it's saved: always the app it was
/// saved as (in its `.moved` note), never one the page names.
fn saved_draft_share(me: &App, mut req: Value) -> Result<Value, String> {
    let moved = crate::talk::read_json(&me.folder.with_extension("moved"));
    let id = moved["id"]
        .as_str()
        .filter(|i| !i.is_empty())
        .ok_or("save it as an app first")?;
    req["app"] = json!(id);
    Ok(req)
}

/// Whether a window may follow (poll, stop) jobs: the conversation column and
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

/// After Restart for an update (the Helper has started what installs it):
/// OpenVaffel's own window quits, so the update can replace it. No other
/// window may.
#[tauri::command]
pub fn quit_for_update(
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
) -> Result<(), String> {
    let me = who.me(&webview)?;
    if webview.label() != "main" || !me.manager {
        return Err("not allowed".into());
    }
    app.exit(0);
    Ok(())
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
mod share_tests {
    use super::*;

    #[test]
    fn a_saved_draft_shares_the_app_it_became_and_nothing_else() {
        let root = std::env::temp_dir().join(format!("ov-vet-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("draft-1");
        std::fs::create_dir_all(&folder).unwrap();
        let me = App {
            folder: folder.clone(),
            name: "Tea".into(),
            id: None,
            check: None,
            helper: None,
            helper_team: None,
            manager: false,
            making: true,
            env: vec![],
        };
        let req = json!({ "op": "share_export", "app": "someone-else" });
        // Not saved yet: refused.
        assert!(saved_draft_share(&me, req.clone()).is_err());
        // Discarded: nothing to share.
        let moved = folder.with_extension("moved");
        std::fs::write(&moved, json!({ "discarded": true }).to_string()).unwrap();
        assert!(saved_draft_share(&me, req.clone()).is_err());
        std::fs::write(&moved, json!({ "id": "" }).to_string()).unwrap();
        assert!(saved_draft_share(&me, req.clone()).is_err());
        // Saved: the app it became, whatever the page said.
        std::fs::write(
            &moved,
            json!({ "id": "tea", "app": "/A/Tea.app" }).to_string(),
        )
        .unwrap();
        assert_eq!(
            saved_draft_share(&me, req).unwrap(),
            json!({ "op": "share_export", "app": "tea" })
        );
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod vet_tests {
    use super::talk_may;

    #[test]
    fn an_apps_column_asks_only_about_its_changes() {
        for op in [
            "change",
            "undo",
            "versions",
            "restore",
            "save_change",
            "discard_change",
        ] {
            assert!(talk_may(op), "{op}");
        }
        for op in [
            "delete",
            "set_icon",
            "rename",
            "reveal",
            "share_export",
            "list",
            "open",
        ] {
            assert!(!talk_may(op), "{op}");
        }
    }
}

#[cfg(test)]
mod words_tests {
    use super::{plain, NOT_STARTED, STOPPED_ANSWERING};

    #[test]
    fn a_helper_failure_reads_as_plain_words() {
        let said = plain(
            "x",
            "Connection refused (os error 61) at /tmp/a.sock",
            NOT_STARTED,
        );
        assert_eq!(said, NOT_STARTED);
        for w in [NOT_STARTED, STOPPED_ANSWERING] {
            assert!(w.contains("Try again"), "{w}");
            assert!(
                !w.contains("Helper") && !w.contains('(') && !w.contains('/'),
                "{w}"
            );
            assert!(!w.contains('\u{2014}'), "{w}");
        }
    }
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

/// macOS only: a moved OpenVaffel is found by Launch Services
/// (`app_with_id`) and is an OpenVaffel.app bundle with a signed Helper
/// (`shipped_in`, `signing_team`). Windows has none of these (they answer
/// None there), so `moved_helper` never finds a Helper on it.
#[cfg(all(test, target_os = "macos"))]
mod moved_tests {
    use super::moved_helper;
    use std::path::{Path, PathBuf};

    fn shipped(tag: &str, under: &str) -> (PathBuf, PathBuf) {
        let d = std::env::temp_dir().join(format!("ov-moved-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let app = d.join(under).join("OpenVaffel.app");
        let helpers = app.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app")).unwrap();
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        (d, app)
    }

    /// A moved OpenVaffel's Helper is used only when it is signed by the
    /// team recorded at install; an unsigned one, another team's, or none
    /// recorded all fail.
    #[test]
    fn a_moved_helper_needs_the_team_recorded_at_install() {
        let (d, app) = shipped("team", "Apps");
        let helper = app.join("Contents/Helpers/openvaffel");
        // Only the Helper's signature counts, not the app's.
        let team = |t: Option<&'static str>| {
            let helper = app.join("Contents/Helpers/openvaffel");
            move |p: &Path| (p == helper).then(|| t.map(str::to_string)).flatten()
        };
        assert_eq!(
            moved_helper(&app, Some("TEAM1"), team(Some("TEAM1"))),
            Some(helper)
        );
        assert_eq!(moved_helper(&app, Some("TEAM1"), team(Some("OTHER"))), None);
        assert_eq!(moved_helper(&app, Some("TEAM1"), team(None)), None);
        assert_eq!(moved_helper(&app, None, team(Some("TEAM1"))), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_moved_helper_in_the_trash_is_never_used() {
        let (d, app) = shipped("trash", ".Trash");
        let signed = |_: &Path| Some("TEAM1".to_string());
        assert_eq!(moved_helper(&app, Some("TEAM1"), signed), None);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

#[cfg(test)]
mod trash_tests {
    use super::in_trash;
    use std::path::Path;

    #[test]
    fn a_trash_is_found_by_its_folder_name() {
        assert!(in_trash(Path::new(
            "/Volumes/X/.Trashes/501/OpenVaffel.app"
        )));
        assert!(in_trash(Path::new("/Users/a/.Trash/OpenVaffel.app")));
        assert!(!in_trash(Path::new("/Applications/OpenVaffel.app")));
    }
}
