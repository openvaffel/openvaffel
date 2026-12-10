use super::*;

// ---- Making and changing ------------------------------------------------------

/// A new app as a draft (not installed): returns the draft folder.
pub fn new_draft(request: &str, ev: &make::Events) -> Result<(PathBuf, Finished)> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let id = format!(".draft-{nanos}");
    let ws = paths::apps().join(&id);
    std::fs::create_dir_all(ws.join("app"))?;
    std::fs::write(ws.join("prompt.txt"), request)?;
    std::fs::write(
        ws.join("draft.json"),
        json!({ "provider": provider_now(), "model": model() }).to_string(),
    )?;
    let f = run(&ws, &ws, request, &id, ev)?;
    Ok((ws, f))
}

/// A change, made on a copy. The live app only changes when the builder
/// finishes; the old version is kept whole in history/<n>/.
/// Where a change waits to be saved: the app's files as changed, beside the
/// saved ones, until Save as App moves them in or Discard throws them away.
pub fn pending_dir(folder: &Path) -> PathBuf {
    folder.join(".pending")
}

/// Who serves the model that builds now, as `Backend::for_model` picks it:
/// for app.json's `provider`.
fn provider_now() -> String {
    if model().starts_with("claude-") {
        return "anthropic".into();
    }
    if openvaffel_platform::names::var("AGENT_BASE").is_ok() {
        return openvaffel_platform::names::var("AGENT_KEY")
            .unwrap_or_else(|_| "huggingface".into());
    }
    crate::model::settings().provider
}

/// Makes a change as a try-out. The app shows it, but nothing is kept until
/// `save_change`; a second change builds on the first. The app's data is
/// never touched (the builder works on a copy).
pub fn change(app: &str, request: &str, ev: &make::Events) -> Result<(PathBuf, Finished)> {
    let folder = make::find(app)?;
    let Some(_changing) = make::lock_app(&folder)? else {
        bail!("this app is already being changed");
    };
    let pending = pending_dir(&folder);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stage = paths::apps().join(format!(".stage-{app}-{nanos}"));
    // On top of an edit not yet saved, or the saved app.
    let base = if pending.join("app/index.html").exists() {
        pending.join("app")
    } else {
        folder.join("app")
    };
    copy_dir(&base, &stage.join("app"))?;
    for f in ["icon.svg", "permissions.json"] {
        if folder.join(f).exists() {
            std::fs::copy(folder.join(f), stage.join(f))?;
        }
    }
    if folder.join("data").exists() {
        copy_dir(&folder.join("data"), &stage.join("data"))?;
    }
    let job = folder
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let result = run(&stage, &folder, request, &job, ev);
    let f = match result {
        Ok(f) => f,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(e);
        }
    };
    // The new try-out replaces the last one; what was asked accumulates for
    // the version's label.
    let mut asked = std::fs::read_to_string(pending.join("requests.txt")).unwrap_or_default();
    asked.push_str(request.trim());
    asked.push('\n');
    let next = folder.join(format!(".pending-{nanos}"));
    std::fs::create_dir_all(&next)?;
    std::fs::rename(stage.join("app"), next.join("app"))?;
    if stage.join("window.json").exists() {
        std::fs::copy(stage.join("window.json"), next.join("window.json"))?;
    }
    std::fs::write(next.join("requests.txt"), asked)?;
    let _ = std::fs::remove_dir_all(&pending);
    std::fs::rename(&next, &pending)?;
    // The build's log goes with the app, after any earlier builds' logs.
    if let Ok(t) = std::fs::read_to_string(stage.join("agent.jsonl")) {
        use std::io::Write;
        if let Ok(mut o) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join("agent.jsonl"))
        {
            let _ = o.write_all(t.as_bytes());
        }
    }
    let _ = std::fs::remove_dir_all(&stage);
    Ok((folder, f))
}

/// Save as App after edits: the try-out becomes the app's new version. The
/// version before it is kept, so Undo and Versions can go back.
pub fn save_change(app: &str) -> Result<()> {
    let folder = make::find(app)?;
    let _held = make::lock_to_edit(&folder)?;
    let pending = pending_dir(&folder);
    if !pending.join("app/index.html").exists() {
        bail!("there are no edits to save");
    }
    let tried_online = make::net_tried(&folder);
    make::snapshot(&folder)?;
    let old = folder.join(".app-old");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(folder.join("app"), &old)?;
    std::fs::rename(pending.join("app"), folder.join("app"))?;
    let _ = std::fs::remove_dir_all(&old);
    let asked = std::fs::read_to_string(pending.join("requests.txt")).unwrap_or_default();
    let label = asked
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    make::set_label(&folder, if label.is_empty() { "Changes" } else { &label })?;
    if pending.join("window.json").exists() {
        std::fs::copy(pending.join("window.json"), folder.join("window.json"))?;
    }
    std::fs::remove_dir_all(&pending)?;
    make::net_follow_save(&folder, tried_online)?;
    Ok(())
}

/// Discard after edits: back to the saved app, as if they never happened.
pub fn discard_change(app: &str) -> Result<()> {
    let folder = make::find(app)?;
    let _held = make::lock_to_edit(&folder)?;
    let pending = pending_dir(&folder);
    if pending.exists() {
        std::fs::remove_dir_all(&pending)?;
    }
    Ok(())
}

pub(super) fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()))?;
        } else {
            std::fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

// ---- A build that runs on its own --------------------------------------------

/// A fresh draft folder for a request (nothing runs yet).
pub fn prepare_draft(request: &str) -> Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let ws = paths::apps().join(format!(".draft-{nanos}"));
    std::fs::create_dir_all(ws.join("app"))?;
    std::fs::write(ws.join("prompt.txt"), request)?;
    std::fs::write(
        ws.join("draft.json"),
        json!({ "provider": provider_now(), "model": model() }).to_string(),
    )?;
    let _ = Live::new(&ws, request, "new");
    Ok(ws)
}

/// What the person chose for a finished draft.
pub(super) enum Choice {
    Save(String),
    Discard,
    /// The person asked for a change before saving (`continue.json`).
    Change,
}

/// Waits for Save as App (with the name the person chose), Discard, or a
/// change asked for before saving. Only the person's choice saves: a
/// finished draft whose window is gone stays a draft, waiting on
/// OpenVaffel's shelf as "Ready to save".
pub(super) fn wait_for_choice(ws: &Path, name: &str) -> Choice {
    let (keep, discard) = (ws.with_extension("keep"), ws.with_extension("discard"));
    loop {
        if let Ok(n) = std::fs::read_to_string(&keep) {
            let _ = std::fs::remove_file(&keep);
            let n = n.trim();
            return Choice::Save(if n.is_empty() {
                name.to_string()
            } else {
                n.chars().take(60).collect()
            });
        }
        if discard.exists() {
            let _ = std::fs::remove_file(&discard);
            return Choice::Discard;
        }
        // Left in place: the build that makes the change reads it.
        if ws.join(CONTINUE).exists() {
            return Choice::Change;
        }
        // Gone from disk: nothing to save. Otherwise it waits, however long,
        // for the person to choose: closing a window or quitting OpenVaffel is
        // never a Save. Its tile on OpenVaffel's shelf opens it again.
        if !ws.is_dir() {
            return Choice::Discard;
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
}

/// Says, while it's there, that the build process in the draft picks up a
/// change asked for before saving (`continue.json`). One from an older
/// OpenVaffel waits for the choice without reading it, so the window
/// (runner/src/talk.rs, under the same name) asks for a save first there.
/// Held for the whole life of the process, so there's no moment (between
/// finishing and waiting, say) when a build of this release looks older.
const TAKES_CHANGES: &str = ".takes-changes";

/// The mark for as long as the build process runs, removed however it ends
/// (a crash leaves it, but then no build is alive and the window starts one).
struct TakesChanges(PathBuf);

impl TakesChanges {
    fn new(ws: &Path) -> Self {
        let mark = ws.join(TAKES_CHANGES);
        // A draft gone from disk takes no mark; the build sees it gone.
        let _ = std::fs::write(&mark, "");
        Self(mark)
    }
}

impl Drop for TakesChanges {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What to do next when a build carries on (after a stop, a failure, or a
/// change asked for before saving), written by the window:
/// `{"request": for the model, "shown": for the person}`.
const CONTINUE: &str = "continue.json";

/// Builds a prepared draft, waits for Save as App (or Discard) in the making
/// window, then installs it and opens the finished app. Runs as its own
/// process (`openvaffel make-run <draft>`), so closing the making window doesn't
/// stop it. When it's installed (or discarded), `<draft>.moved` says so, so
/// the making window can step aside. OPENVAFFEL_AUTO_KEEP saves without asking
/// (scripts and tests).
pub fn make_run(ws: &Path) -> Result<()> {
    // Held for as long as this build runs. The system lets go of it however
    // the process ends (crash, kill, restart), so OpenVaffel can tell a build
    // that's working from one that died without saying so.
    let alive = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(ws.join(BUILD_LOCK))?;
    alive.lock()?;
    let mut alive = Some(alive);
    let _takes_changes = TakesChanges::new(ws);
    let id = ws
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A change to the finished draft was cut off (a crash, a restart): the
    // draft goes back to how it was before it.
    if ws.join(BEFORE).is_dir() {
        restore_before(ws, "failed")?;
    }
    let made: Value = std::fs::read_to_string(ws.join("making.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let name = if made["phase"] == "done" && ws.join("app/index.html").exists() {
        // Finished already, but the process that waited for the choice is
        // gone (a restart, a crash): wait for the choice again, no rebuild,
        // unless a change was asked for meanwhile.
        let name = made["name"].as_str().unwrap_or("New App").to_string();
        if ws.join(CONTINUE).exists() {
            change_draft(ws, name, |ws| Ok(build_once(ws, &id, false)?.name))?
        } else {
            name
        }
    } else {
        // The first build, or one carried on after a stop: a new app.
        build_once(ws, &id, true)?.name
    };
    keep_or_discard(ws, &id, name, &mut alive)
}

/// One run of the builder in the draft: the request in `continue.json` when
/// carrying on, otherwise the first one. `new_app`: still making it, not
/// changing it once finished.
fn build_once(ws: &Path, id: &str, new_app: bool) -> Result<Finished> {
    let cont = ws.join(CONTINUE);
    let (request, shown) = match std::fs::read_to_string(&cont) {
        Ok(t) => {
            let _ = std::fs::remove_file(&cont);
            let v: Value = serde_json::from_str(&t)?;
            let r = v["request"].as_str().unwrap_or_default().to_string();
            let s = v["shown"].as_str().unwrap_or(&r).to_string();
            (r, s)
        }
        Err(_) => {
            let r = std::fs::read_to_string(ws.join("prompt.txt"))?;
            (r.clone(), r)
        }
    };
    let say = |s: &str| eprintln!("{s}");
    super::turn::run_shown(
        ws,
        ws,
        &request,
        &shown,
        id,
        new_app,
        &make::Events::lines(&say),
    )
}

/// A change to a finished draft, asked for before saving. The draft builds in
/// place, so its files are kept first (in `.before`): if the change stops or
/// fails, they go back and the draft is ready to save as it was. `run` makes
/// the change and returns the draft's new name.
fn change_draft(
    ws: &Path,
    name: String,
    run: impl FnOnce(&Path) -> Result<String>,
) -> Result<String> {
    let before = ws.join(BEFORE);
    if before.exists() {
        std::fs::remove_dir_all(&before)?;
    }
    std::fs::create_dir_all(&before)?;
    for k in KEPT {
        let p = ws.join(k);
        if p.is_dir() {
            copy_dir(&p, &before.join(k))?;
        } else if p.exists() {
            std::fs::copy(&p, before.join(k))?;
        }
    }
    match run(ws) {
        Ok(new_name) => {
            std::fs::remove_dir_all(&before)?;
            Ok(new_name)
        }
        Err(e) => {
            let stopped = e.to_string().starts_with("Stopped");
            restore_before(ws, if stopped { "stopped" } else { "failed" })?;
            Ok(name)
        }
    }
}

/// Where a finished draft's files wait while a change is made to it.
const BEFORE: &str = ".before";
/// What a change to a finished draft can touch.
const KEPT: [&str; 3] = ["app", "icon.svg", "making.json"];

/// Puts a finished draft's kept files back after a change that didn't finish
/// (`why`: "stopped" or "failed"), so the window shows it ready to save as it
/// was, and says why.
fn restore_before(ws: &Path, why: &str) -> Result<()> {
    let before = ws.join(BEFORE);
    // The window reads making.json as it changes: swap it in whole.
    let kept = before.join("making.json");
    if let Ok(t) = std::fs::read_to_string(&kept) {
        let mut m: Value = serde_json::from_str(&t)?;
        m["reverted"] = json!(why);
        std::fs::write(&kept, m.to_string())?;
    }
    for k in KEPT {
        let (from, to) = (before.join(k), ws.join(k));
        if !from.exists() {
            continue;
        }
        if to.is_dir() {
            std::fs::remove_dir_all(&to)?;
        }
        std::fs::rename(&from, &to)?;
    }
    std::fs::remove_dir_all(&before)?;
    Ok(())
}

/// Waits for the person's choice on a finished draft, then installs it (and
/// opens it) or throws it away. A change asked for meanwhile is made first,
/// and then it waits again.
fn keep_or_discard(
    ws: &Path,
    id: &str,
    mut name: String,
    alive: &mut Option<std::fs::File>,
) -> Result<()> {
    let auto = openvaffel_platform::names::var("AUTO_KEEP").is_ok();
    let info = loop {
        let chosen = if auto {
            name.clone()
        } else {
            match wait_for_choice(ws, &name) {
                Choice::Save(n) => n,
                Choice::Change => {
                    name = change_draft(ws, name, |ws| Ok(build_once(ws, id, false)?.name))?;
                    continue;
                }
                Choice::Discard => {
                    std::fs::write(
                        ws.with_extension("moved"),
                        json!({ "discarded": true }).to_string(),
                    )?;
                    let _ = std::fs::remove_dir_all(ws);
                    let _ = std::fs::remove_file(make_log(ws));
                    return Ok(());
                }
            }
        };
        // The draft becomes the app's folder: the mark doesn't go with it.
        let _ = std::fs::remove_file(ws.join(TAKES_CHANGES));
        save_failed(ws, None);
        // Windows won't move a folder with a file open in it: the build's
        // lock lets go for the move, and is taken again if it fails.
        if cfg!(windows) {
            alive.take();
        }
        let installed = make::install_draft(ws, &chosen);
        if installed.is_err() && alive.is_none() {
            if let Ok(f) = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(ws.join(BUILD_LOCK))
            {
                if f.lock().is_ok() {
                    *alive = Some(f);
                }
            }
        }
        match installed {
            Ok(info) => break info,
            // Nothing moved: the draft waits, as it was, for another try,
            // and the window says what went wrong.
            Err(e) if !auto && ws.join("app").is_dir() => {
                let _ = std::fs::write(ws.join(TAKES_CHANGES), "");
                save_failed(ws, Some(&e.to_string()));
                eprintln!("{e}");
            }
            Err(e) => return Err(e),
        }
    };
    let app = info.installed.clone().unwrap_or_default();
    std::fs::write(
        ws.with_extension("moved"),
        json!({ "id": info.id, "app": app }).to_string(),
    )?;
    // The build went well: its log goes with the draft. (Still open as this
    // process's output; Windows lets it go once the process ends, and the
    // sweep takes any that stays.)
    let _ = std::fs::remove_file(make_log(ws));
    if !app.as_os_str().is_empty() {
        // A test run never brings a window in front of the person.
        let quiet = openvaffel_platform::names::var("QUIET_WINDOW").is_ok();
        let _ = openvaffel_platform::launch(&app, quiet);
    }
    Ok(())
}

/// Tells the making window that Save as App didn't work, and why
/// (`save_error` in making.json, with the time it happened), or with None
/// that a new try has started.
fn save_failed(ws: &Path, why: Option<&str>) {
    let path = ws.join("making.json");
    let Some(mut m) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
    else {
        return;
    };
    match why {
        Some(why) => {
            let ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            m["save_error"] = json!({ "text": why, "t": now(), "ms": ms });
        }
        None if m.get("save_error").is_none() => return,
        None => {
            m.as_object_mut().map(|o| o.remove("save_error"));
        }
    }
    // The window reads making.json as it changes: swap it in whole.
    let tmp = ws.join(".making.tmp");
    if std::fs::write(&tmp, m.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// A copy of the Runner named "New app", so the Dock and the app switcher
/// show that rather than "Runner" while an app is being made. It sits beside
/// the draft and old ones are cleared on the next make. Falls back to the
/// plain Runner if anything fails.
pub(super) fn making_window(ws: &Path) -> Result<PathBuf> {
    let Some(apps) = ws.parent() else {
        return paths::runner_exe();
    };
    if let Ok(rd) = std::fs::read_dir(apps) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|a| a.as_secs() > 6 * 3600);
            if let Some(draft) = n.strip_prefix(".window-") {
                if !apps.join(draft).exists() || old {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }
    let dir = apps.join(format!(
        ".window-{}",
        ws.file_name().unwrap_or_default().to_string_lossy()
    ));
    let runner = paths::runner_bundle()?;
    Ok(openvaffel_platform::making_copy(&runner, &dir)
        .unwrap_or_else(|_| openvaffel_platform::exe_in(&runner)))
}

/// Where a build's output goes: beside its draft, never in it, since
/// Windows won't move a folder with a file open in it (the build writes
/// here until it ends). Taken away when the draft is saved or discarded;
/// `make::sweep_drafts` takes any left over.
pub(crate) fn make_log(ws: &Path) -> PathBuf {
    ws.with_extension("log")
}

/// The lock a running build holds in its draft folder (runner/src/who.rs
/// reads it under the same name).
const BUILD_LOCK: &str = "build.lock";

/// Starts making an app: the build in its own process, and (with `window`)
/// the making window beside it. Returns the draft folder.
/// `window`: open the making window too. OpenVaffel's own window shows the draft
/// itself and passes false; the command line and other callers pass true.
pub fn start_make(request: &str, openvaffel: &Path, window: bool) -> Result<PathBuf> {
    let ws = prepare_draft(request)?;
    let log = std::fs::File::create(make_log(&ws))?;
    openvaffel_platform::proc::background(&mut Command::new(openvaffel))
        .arg("make-run")
        .arg(&ws)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    if !window {
        return Ok(ws);
    }
    Command::new(making_window(&ws)?)
        .arg("--app")
        .arg(&ws)
        .arg("--making")
        .env("OPENVAFFEL_HELPER", openvaffel)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(ws)
}

#[cfg(test)]
mod choice_tests {
    use super::{
        change_draft, save_failed, wait_for_choice, Choice, TakesChanges, BEFORE, CONTINUE,
        TAKES_CHANGES,
    };

    /// A folder of its own for each test (the clock alone can repeat when
    /// tests start together).
    fn draft() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("ov-choice-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_builds_log_sits_beside_the_draft_not_in_it() {
        let ws = std::path::Path::new("/apps/.draft-12");
        let log = super::make_log(ws);
        assert!(!log.starts_with(ws));
        assert_eq!(log, std::path::Path::new("/apps/.draft-12.log"));
    }

    #[test]
    fn a_change_asked_for_before_saving_is_picked_up_and_left_for_the_build() {
        let ws = draft();
        std::fs::write(ws.join(CONTINUE), "{}").unwrap();
        assert!(matches!(wait_for_choice(&ws, "Clock"), Choice::Change));
        assert!(ws.join(CONTINUE).exists());
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn save_comes_before_a_change_and_keeps_the_chosen_name() {
        let ws = draft();
        std::fs::write(ws.join(CONTINUE), "{}").unwrap();
        std::fs::write(ws.with_extension("keep"), " My Clock ").unwrap();
        assert!(matches!(wait_for_choice(&ws, "Clock"), Choice::Save(n) if n == "My Clock"));
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn the_mark_lasts_as_long_as_its_holder() {
        let ws = draft();
        let mark = ws.join(TAKES_CHANGES);
        {
            let _held = TakesChanges::new(&ws);
            assert!(mark.exists());
        }
        assert!(!mark.exists());
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn a_failed_save_is_told_to_the_window_until_the_next_try() {
        let ws = draft();
        std::fs::write(ws.join("making.json"), r#"{"phase":"done","name":"Clock"}"#).unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(ws.join("making.json")).unwrap()).unwrap()
        };
        save_failed(&ws, Some("Couldn't add the app"));
        let m = read();
        assert_eq!(m["save_error"]["text"], "Couldn't add the app");
        assert!(m["save_error"]["t"].as_u64().is_some());
        assert!(m["save_error"]["ms"].as_u64().is_some());
        assert_eq!(
            (m["phase"].as_str(), m["name"].as_str()),
            (Some("done"), Some("Clock"))
        );
        save_failed(&ws, None);
        assert!(read().get("save_error").is_none());
        assert_eq!(read()["phase"], "done");
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn a_draft_gone_from_disk_is_discarded() {
        let ws = draft();
        std::fs::remove_dir_all(&ws).unwrap();
        assert!(matches!(wait_for_choice(&ws, "Clock"), Choice::Discard));
    }

    #[test]
    fn a_change_that_fails_leaves_the_draft_ready_to_save_as_it_was() {
        let ws = draft();
        std::fs::create_dir_all(ws.join("app")).unwrap();
        std::fs::write(ws.join("app/index.html"), "the clock").unwrap();
        std::fs::write(ws.join("icon.svg"), "<svg/>").unwrap();
        std::fs::write(ws.join("making.json"), r#"{"phase":"done","name":"Clock"}"#).unwrap();
        // The change gets halfway (files rewritten, a new file, the status
        // says it failed) and then fails.
        let name = change_draft(&ws, "Clock".into(), |ws| {
            std::fs::write(ws.join("app/index.html"), "half a timer").unwrap();
            std::fs::write(ws.join("app/timer.js"), "//").unwrap();
            std::fs::write(ws.join("icon.svg"), "<svg id=new/>").unwrap();
            std::fs::write(ws.join("making.json"), r#"{"phase":"failed"}"#).unwrap();
            anyhow::bail!("the model declined this request")
        })
        .unwrap();
        assert_eq!(name, "Clock");
        let read = |p: &str| std::fs::read_to_string(ws.join(p)).unwrap();
        assert_eq!(read("app/index.html"), "the clock");
        assert!(!ws.join("app/timer.js").exists());
        assert_eq!(read("icon.svg"), "<svg/>");
        let m: serde_json::Value = serde_json::from_str(&read("making.json")).unwrap();
        assert_eq!(
            (m["phase"].as_str(), m["reverted"].as_str()),
            (Some("done"), Some("failed"))
        );
        assert!(!ws.join(BEFORE).exists());
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn a_stopped_change_says_so_and_a_finished_one_keeps_its_work() {
        let ws = draft();
        std::fs::create_dir_all(ws.join("app")).unwrap();
        std::fs::write(ws.join("app/index.html"), "the clock").unwrap();
        std::fs::write(ws.join("making.json"), r#"{"phase":"done"}"#).unwrap();
        change_draft(&ws, "Clock".into(), |_| anyhow::bail!("Stopped.")).unwrap();
        let m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(ws.join("making.json")).unwrap())
                .unwrap();
        assert_eq!(m["reverted"], "stopped");
        let name = change_draft(&ws, "Clock".into(), |ws| {
            std::fs::write(ws.join("app/index.html"), "a clock with seconds").unwrap();
            Ok("Seconds Clock".into())
        })
        .unwrap();
        assert_eq!(name, "Seconds Clock");
        assert_eq!(
            std::fs::read_to_string(ws.join("app/index.html")).unwrap(),
            "a clock with seconds"
        );
        assert!(!ws.join(BEFORE).exists());
        std::fs::remove_dir_all(&ws).unwrap();
    }
}
