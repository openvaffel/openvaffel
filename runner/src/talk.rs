use crate::*;

// ---- The conversation column (its own webview, label "talk") -------------------

pub(crate) struct Talk {
    pub(crate) open: std::sync::atomic::AtomicBool,
    /// Words for the column's box, until its page takes them (`talk_state`).
    pub(crate) prefill: Mutex<Option<String>>,
}

/// The words a link left for this app's change box (core's
/// `explore::leave_words`), taken once: the file goes as it is read. None
/// when there are none, or when they aren't plain words. The Helper checked
/// them already; a file is still held to the same rules
/// (`platform::plain_words`, at most 1000 characters).
pub(crate) fn take_prefill(folder: &Path) -> Option<String> {
    let file = folder.join(openvaffel_platform::names::PREFILL_FILE);
    let words = std::fs::read_to_string(&file).ok();
    if words.is_some() {
        let _ = std::fs::remove_file(&file);
    }
    words
        .and_then(|w| openvaffel_platform::plain_words(&w))
        .map(|w| w.chars().take(1000).collect::<String>())
        .filter(|w| !w.is_empty())
}

/// The only page a "talk" webview may show: the column itself, built in.
/// The label is what lets a page ask for the column's commands, so it
/// never goes anywhere else (the app's own page among them).
pub(crate) fn is_talk_page(u: &tauri::Url) -> bool {
    (u.scheme() == "app" || u.host_str() == Some("app.localhost")) && u.path() == "/__oa/talk.html"
}

pub(crate) fn only_talk(webview: &tauri::Webview) -> Result<(), String> {
    if webview.label() == "talk" {
        Ok(())
    } else {
        Err("not allowed".into())
    }
}

pub(crate) fn read_json(p: &Path) -> Value {
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// Whether the panel beside the column shows the app itself: its first file
/// is written and the waiting Vaffel has stepped aside (`who::cooking`). Only
/// then is there code to show or an app to fill the window with.
fn app_shown(folder: &Path) -> bool {
    folder.join("app/index.html").exists() && !crate::who::cooking(folder)
}

/// Everything the column shows, read from the app's own folder.
#[tauri::command]
pub fn talk_state(
    have: Option<u64>,
    webview: tauri::Webview,
    who: State<Who>,
) -> Result<Value, String> {
    only_talk(&webview)?;
    let me = who.me(&webview)?;
    // The earlier rounds go only when they've changed since the page last
    // had them (`have`, the file's size then): they only ever grow.
    let rounds_size = if me.making {
        std::fs::metadata(me.folder.join(ROUNDS)).map_or(0, |m| m.len())
    } else {
        0
    };
    let rounds_new = have != Some(rounds_size);
    let moved = me.folder.with_extension("moved");
    let story: Vec<Value> = std::fs::read_to_string(me.folder.join("story.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    // The draft's icon, for the Save as App card.
    let icon = if me.making {
        std::fs::read(me.folder.join("icon.svg"))
            .ok()
            .map(|b| format!("data:image/svg+xml;base64,{}", powers::b64(&b)))
    } else {
        None
    };
    if me.making {
        crate::who::settle(&me.folder);
    }
    let making = read_json(&me.folder.join("making.json"));
    // A link's words, handed over once.
    let prefill = webview.try_state::<Talk>().and_then(|t| {
        t.prefill
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    });
    Ok(
        json!({ "mode": if me.making { "making" } else { "app" }, "name": me.name, "making": making, "icon": icon,
               "story": story, "moved": moved.exists().then(|| read_json(&moved)),
               "pending": me.folder.join(".pending/app/index.html").exists(),
               "shown": app_shown(&me.folder),
               // Shown in OpenVaffel's own window, which has a way back to Home.
               "home": who.home.manager,
               // What the person first asked for: a build carried on after a
               // stop shows it above "Continue".
               "first": if me.making { std::fs::read_to_string(me.folder.join("prompt.txt")).ok().map(|t| t.trim().to_string()) } else { None },
               // How that first round ended: "done" or "stopped".
               "first_ended": if me.making { std::fs::read_to_string(me.folder.join("first_ended.txt")).ok() } else { None },
               // The rounds before this one, shown whole above it; null when
               // the page has them already.
               "rounds": if !rounds_new { Value::Null } else if me.making { Value::from(rounds(&me.folder)) } else { json!([]) },
               "rounds_size": rounds_size, "prefill": prefill }),
    )
}

#[tauri::command]
pub fn talk_note(text: String, webview: tauri::Webview, who: State<Who>) -> Result<(), String> {
    only_talk(&webview)?;
    let me = who.me(&webview)?;
    use std::io::Write;
    let text: String = text.trim().chars().take(2000).collect();
    if text.is_empty() {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(me.folder.join("notes.jsonl"))
        .map_err(|e| e.to_string())?;
    writeln!(f, "{}", json!({ "text": text })).map_err(|e| e.to_string())
}

/// Save as App (with the name the person gave it, and `share` for Save and
/// Share) or Discard, for a finished draft in the making window. Async, so the install moment's
/// picture of the preview is taken off the main thread, which delivers it.
#[tauri::command]
pub async fn talk_choose(
    save: bool,
    name: String,
    share: bool,
    webview: tauri::Webview,
    app: AppHandle,
    who: State<'_, Who>,
) -> Result<(), String> {
    only_talk(&webview)?;
    let me = who.me(&webview)?;
    if !me.making {
        return Err("not allowed".into());
    }
    if !save {
        // A build that stopped or failed, or one whose waiting process is
        // gone, has nobody to tell: throw the draft away here.
        let waiting =
            crate::who::build_alive(&me.folder, &read_json(&me.folder.join("making.json")));
        if build_ended(&me.folder) || !waiting {
            std::fs::write(
                me.folder.with_extension("moved"),
                json!({ "discarded": true }).to_string(),
            )
            .map_err(|e| e.to_string())?;
            let _ = std::fs::remove_dir_all(&me.folder);
            let _ = std::fs::remove_file(me.folder.with_extension("log"));
            return Ok(());
        }
        return std::fs::write(me.folder.with_extension("discard"), "").map_err(|e| e.to_string());
    }
    let name: String = name.trim().chars().take(60).collect();
    if build_ended(&me.folder) {
        return Err("it didn't finish: continue it first".into());
    }
    // A change was just asked for and hasn't started: Save would skip it.
    if me.folder.join("continue.json").exists() {
        return Err("a change is starting: save it once it's done".into());
    }
    // The draft folder becomes the app's: the new app shares itself once it
    // opens. A plain save takes an earlier mark away.
    crate::share::mark_on_open(&me.folder, share)
        .map_err(|e| format!("it couldn't be readied for sharing ({e})"))?;
    // OpenVaffel's own window shows the app leaving it (install_fx), set up
    // before `.keep` lets the build move the draft's files away.
    if who.home.manager {
        let (a, f) = (app.clone(), me.folder.clone());
        let _ = tauri::async_runtime::spawn_blocking(move || install_fx::begin(&a, &f)).await;
    }
    let kept = keep(&me, name);
    if kept.is_err() {
        install_fx::abort(&app, &me.folder);
        let _ = crate::share::mark_on_open(&me.folder, false);
    }
    kept
}

/// Where a draft keeps the rounds before the current one: each round's
/// making.json as it ended, one per line, oldest first.
const ROUNDS: &str = "rounds.jsonl";

/// Adds the round that just ended to the draft's rounds, once (a second
/// Continue on the same round adds nothing).
fn keep_round(folder: &Path, making: &Value) {
    let Some(started) = making.get("started").filter(|v| !v.is_null()) else {
        return;
    };
    let file = folder.join(ROUNDS);
    let last = std::fs::read_to_string(&file)
        .unwrap_or_default()
        .lines()
        .last()
        .and_then(|l| serde_json::from_str::<Value>(l).ok());
    if last.as_ref().and_then(|l| l.get("started")) == Some(started) {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        let _ = writeln!(f, "{making}");
    }
}

/// The rounds before the current one, oldest first.
fn rounds(folder: &Path) -> Vec<Value> {
    std::fs::read_to_string(folder.join(ROUNDS))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Hands a finished draft to its build to install, under `name`.
fn keep(me: &App, name: String) -> Result<(), String> {
    std::fs::write(me.folder.with_extension("keep"), name).map_err(|e| e.to_string())?;
    // Finished, but the process that waited for this choice is gone (a
    // restart, a crash): start one that picks the choice up and installs.
    if !crate::who::build_alive(&me.folder, &read_json(&me.folder.join("making.json"))) {
        let helper = me
            .helper
            .clone()
            .ok_or("this window doesn't know where OpenVaffel is")?;
        std::process::Command::new(&helper)
            .arg("make-run")
            .arg(&me.folder)
            .envs(me.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("couldn't start OpenVaffel ({}): {e}", helper.display()))?;
    }
    Ok(())
}

/// The draft's build stopped or failed, so no process is working on it.
fn build_ended(folder: &Path) -> bool {
    matches!(
        read_json(&folder.join("making.json"))["phase"].as_str(),
        Some("stopped" | "failed")
    )
}

/// How a draft carries on from the making window.
#[derive(Debug, PartialEq)]
enum Carry {
    /// Its build stopped or failed.
    AfterStop,
    /// It finished early, marked unfinished: finish it.
    Unfinished,
    /// It's done: a change, asked for before saving.
    Change,
}

/// Whether a draft may carry on, and how. A done draft can't while it's being
/// saved or thrown away (`choosing`).
fn carry(making: &Value, choosing: bool) -> Option<Carry> {
    match making["phase"].as_str() {
        Some("stopped" | "failed") => Some(Carry::AfterStop),
        Some("done") if choosing => None,
        Some("done") if making["unfinished"].is_string() => Some(Carry::Unfinished),
        Some("done") => Some(Carry::Change),
        _ => None,
    }
}

/// What the model is told, from the first request, what the person typed now
/// and whether any of the app was written yet.
fn carry_request(how: &Carry, first: &str, note: &str, started: bool) -> Result<String, String> {
    let first = first.trim();
    Ok(match (how, started, note.is_empty()) {
        // The builder already says the app exists; the change is the request.
        (Carry::Change, _, true) => return Err("say what to change".into()),
        (Carry::Change, _, false) => note.to_string(),
        (_, true, true) => format!("It stopped before it was finished. The person first asked for:\n\n{first}\n\nFinish building it."),
        (_, true, false) => format!("It stopped before it was finished. The person first asked for:\n\n{first}\n\nFinish building it. They add: {note}"),
        (_, false, true) => first.to_string(),
        (_, false, false) => format!("{first}\n\n{note}"),
    })
}

/// The mark a build of this release keeps in its draft while it runs: it
/// picks up a change asked for before saving (core/src/agent/draft.rs writes
/// it under the same name).
const TAKES_CHANGES: &str = ".takes-changes";

/// Who picks up a draft carried on.
#[derive(Debug, PartialEq)]
enum Taker {
    /// The build still running, waiting in the draft.
    Waiting,
    /// A new build, started here.
    New,
}

/// Who picks up a draft carried on, from whether its build is `alive` and
/// whether that build waits for a change (`marked`: `TAKES_CHANGES`).
/// A done draft's build from an older OpenVaffel waits for Save as App but
/// never reads a change, so the change would sit there unseen.
fn taker(how: &Carry, alive: bool, marked: bool) -> Result<Taker, &'static str> {
    match (how, alive, marked) {
        (Carry::Change | Carry::Unfinished, true, false) => Err(
            "This draft was made by an older OpenVaffel: save it, then ask for the change in the app.",
        ),
        (_, true, _) => Ok(Taker::Waiting),
        (_, false, _) => Ok(Taker::New),
    }
}

/// Carries on with a draft: after a stop or a failure the build starts again
/// in the same folder, from the files it had written, with the person's note
/// if they gave one; a done draft makes the change asked for before it's
/// saved (the process waiting for Save as App picks it up).
#[tauri::command]
pub fn talk_continue(text: String, webview: tauri::Webview, who: State<Who>) -> Result<(), String> {
    only_talk(&webview)?;
    let me = who.me(&webview)?;
    let making = read_json(&me.folder.join("making.json"));
    let choosing = ["keep", "discard", "moved"]
        .iter()
        .any(|e| me.folder.with_extension(e).exists());
    let how = match carry(&making, choosing) {
        Some(how) if me.making => how,
        _ => return Err("not allowed".into()),
    };
    let first = std::fs::read_to_string(me.folder.join("prompt.txt")).unwrap_or_default();
    let note: String = text.trim().chars().take(2000).collect();
    let started = me.folder.join("app/index.html").exists();
    let request = carry_request(&how, &first, &note, started)?;
    // Settled before anything is written: a refused change leaves no trace.
    let alive = crate::who::build_alive(&me.folder, &making);
    let takes = taker(&how, alive, me.folder.join(TAKES_CHANGES).exists())?;
    let shown = if note.is_empty() {
        "Continue".to_string()
    } else {
        note.clone()
    };
    // The round that just ended stays in the conversation, whole, above the
    // next one.
    keep_round(&me.folder, &making);
    // How the first round ended, for the line under the first request in a
    // window from before rounds were kept; said once.
    let first_ended = me.folder.join("first_ended.txt");
    if !first_ended.exists() {
        let ended = if how == Carry::Change {
            "done"
        } else {
            "stopped"
        };
        std::fs::write(&first_ended, ended).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        me.folder.join("continue.json"),
        json!({ "request": request, "shown": shown }).to_string(),
    )
    .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(me.folder.join("stop"));
    // A done draft's process is still waiting for the choice and reads it.
    if takes == Taker::Waiting {
        return Ok(());
    }
    let helper = me
        .helper
        .clone()
        .ok_or("this window doesn't know where OpenVaffel is")?;
    std::process::Command::new(&helper)
        .arg("make-run")
        .arg(&me.folder)
        .envs(me.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("couldn't start OpenVaffel ({}): {e}", helper.display()))?;
    Ok(())
}

#[tauri::command]
pub fn talk_stop(webview: tauri::Webview, who: State<Who>) -> Result<(), String> {
    only_talk(&webview)?;
    let me = who.me(&webview)?;
    std::fs::write(me.folder.join("stop"), "").map_err(|e| e.to_string())
}

/// The app's files, read only, for "Show code".
#[tauri::command]
pub fn talk_code(webview: tauri::Webview, who: State<Who>) -> Result<Value, String> {
    only_talk(&webview)?;
    let me = who.me(&webview)?;
    // Every file, in folders too; a very long one is cut, and says so.
    const SHOWN: usize = 400_000;
    let files: Vec<Value> = app_files(&me.folder.join("app"))
        .into_iter()
        .map(|(name, p)| {
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            let mut shown: String = text.chars().take(SHOWN).collect();
            if shown.len() < text.len() {
                shown.push_str(&format!(
                    "\n\n(cut here: the file is {} KB, only the first part is shown)",
                    text.len() / 1024
                ));
            }
            json!({ "name": name, "text": shown })
        })
        .collect();
    Ok(json!(files))
}

/// Every file under an app's folder, with its path from there
/// (`js/app.js`), in name order (as the builder's `list` sees them).
fn app_files(app: &Path) -> Vec<(String, std::path::PathBuf)> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, std::path::PathBuf)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = format!("{rel}{}", e.file_name().to_string_lossy());
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                walk(&e.path(), &format!("{name}/"), out);
            } else if kind.is_file() {
                out.push((name, e.path()));
            }
        }
    }
    let mut out = vec![];
    walk(app, "", &mut out);
    out
}

#[tauri::command]
pub fn talk_close(webview: tauri::Webview, app: AppHandle, who: State<Who>) -> Result<(), String> {
    only_talk(&webview)?;
    let me = who.me(&webview)?;
    if !me.making {
        show_talk(&app, false);
    }
    Ok(())
}

/// Lays out the app and the column side by side in the window.
pub(crate) fn layout(app: &AppHandle) {
    if app.state::<Who>().home.manager {
        return who::layout(app);
    }
    let Some(win) = app.get_window("main") else {
        return;
    };
    let (Ok(size), Ok(scale)) = (win.inner_size(), win.scale_factor()) else {
        return;
    };
    let (w, h) = (size.width as f64 / scale, size.height as f64 / scale);
    let open = app
        .try_state::<Talk>()
        .is_some_and(|t| t.open.load(Ordering::SeqCst));
    let tw = if open { TALK_W.min(w * 0.5) } else { 0.0 };
    if let Some(a) = app.get_webview("app") {
        let _ = a.set_bounds(tauri::Rect {
            position: tauri::LogicalPosition::new(0.0, 0.0).into(),
            size: tauri::LogicalSize::new(w - tw, h).into(),
        });
    }
    if let Some(t) = app.get_webview("talk") {
        let _ = t.set_bounds(tauri::Rect {
            position: tauri::LogicalPosition::new(w - tw, 0.0).into(),
            size: tauri::LogicalSize::new(tw.max(1.0), h).into(),
        });
        let _ = if open { t.show() } else { t.hide() };
    }
}

pub(crate) fn show_talk(app: &AppHandle, open: bool) {
    let was = app
        .try_state::<Talk>()
        .is_some_and(|t| t.open.swap(open, Ordering::SeqCst));
    // The window grows to make room for the column, so the app keeps its size.
    if was != open {
        if let Some(win) = app.get_window("main") {
            if let (Ok(size), Ok(scale)) = (win.inner_size(), win.scale_factor()) {
                let (w, h) = (size.width as f64 / scale, size.height as f64 / scale);
                let mut w = if open {
                    w + TALK_W
                } else {
                    (w - TALK_W).max(400.0)
                };
                // Keep the whole window on screen: slide it left to make room,
                // and if the screen is too narrow, the app gives up the width.
                if open {
                    if let (Ok(Some(mon)), Ok(pos)) = (win.current_monitor(), win.outer_position())
                    {
                        let wa = mon.work_area();
                        let left = wa.position.x as f64 / scale;
                        let right = left + wa.size.width as f64 / scale;
                        let (x, y) = (pos.x as f64 / scale, pos.y as f64 / scale);
                        w = w.min(right - left);
                        if x + w > right {
                            let _ = win.set_position(tauri::LogicalPosition::new(
                                (right - w).max(left),
                                y,
                            ));
                        }
                    }
                }
                let _ = win.set_size(tauri::LogicalSize::new(w, h));
            }
        }
    }
    layout(app);
    if let Some(t) = app.get_webview(if open { "talk" } else { "app" }) {
        let _ = t.set_focus();
    }
}

/// The test's pointer moves, replayed over the app as it's made, in OpenVaffel's
/// own look (an ink dot, never an arrow that could pass for your cursor),
/// with what it's trying in a caption at the bottom.
pub(crate) fn ghost_js(g: &Value) -> String {
    include_str!("../pages/ghost.js").replace("__OPENVAFFEL_GHOST__", &g.to_string())
}

/// Save as App, Save and Share (`share`) or Discard from the conversation
/// (the bar, a build that stopped or failed, the name menu): the same sheet
/// the menu bar opens.
#[tauri::command]
pub fn talk_ask(
    save: bool,
    share: bool,
    webview: tauri::Webview,
    app: tauri::AppHandle,
) -> Result<(), String> {
    only_talk(&webview)?;
    crate::sheet::ask(&app, save, share);
    Ok(())
}

#[cfg(test)]
mod round_tests {
    use super::*;

    #[test]
    fn each_ended_round_is_kept_once_in_order() {
        let dir = std::env::temp_dir().join(format!("oa-rounds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(rounds(&dir).is_empty());
        let one = json!({ "started": 1, "request": "make a clock", "phase": "done" });
        keep_round(&dir, &one);
        // Continue pressed twice on the same round.
        keep_round(&dir, &one);
        keep_round(
            &dir,
            &json!({ "started": 2, "request": "bigger hands", "phase": "stopped" }),
        );
        // A making.json with no round in it adds nothing.
        keep_round(&dir, &json!({}));
        let got: Vec<_> = rounds(&dir).iter().map(|r| r["request"].clone()).collect();
        assert_eq!(got, [json!("make a clock"), json!("bigger hands")]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod code_tests {
    use super::app_files;

    #[test]
    fn show_code_finds_files_in_folders() {
        let dir = std::env::temp_dir().join(format!("ov-code-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("js/lib")).unwrap();
        for f in ["index.html", "js/app.js", "js/lib/x.js"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let names: Vec<String> = app_files(&dir).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["index.html", "js/app.js", "js/lib/x.js"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod shown_tests {
    use super::app_shown;
    use serde_json::json;

    #[test]
    fn the_app_shows_once_its_file_is_written_and_the_first_step_is_done() {
        let dir = std::env::temp_dir().join(format!("ov-shown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        let making =
            |m: serde_json::Value| std::fs::write(dir.join("making.json"), m.to_string()).unwrap();
        // Planning: nothing written yet.
        making(json!({ "phase": "planning", "part": 0 }));
        assert!(!app_shown(&dir));
        // The first file is written, but the first step is still cooking.
        std::fs::write(dir.join("app/index.html"), "<p>hi</p>").unwrap();
        making(json!({ "phase": "building", "part": 1 }));
        assert!(!app_shown(&dir));
        making(json!({ "phase": "building", "part": 2 }));
        assert!(app_shown(&dir));
        making(json!({ "phase": "failed", "part": 1 }));
        assert!(app_shown(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod prefill_tests {
    use super::take_prefill;

    #[test]
    fn a_links_words_are_taken_once() {
        let dir = std::env::temp_dir().join(format!("ov-prefill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(openvaffel_platform::names::PREFILL_FILE);
        assert_eq!(take_prefill(&dir), None);
        std::fs::write(&file, "Add  the\n moon").unwrap();
        assert_eq!(take_prefill(&dir), None);
        assert!(!file.exists());
        std::fs::write(&file, "Add   the moon").unwrap();
        assert_eq!(take_prefill(&dir).as_deref(), Some("Add the moon"));
        assert!(!file.exists());
        assert_eq!(take_prefill(&dir), None);
        std::fs::write(&file, "x".repeat(1500)).unwrap();
        assert_eq!(take_prefill(&dir).map(|w| w.len()), Some(1000));
        std::fs::write(&file, "a\u{200B}b").unwrap();
        assert_eq!(take_prefill(&dir), None);
        std::fs::write(&file, "  ").unwrap();
        assert_eq!(take_prefill(&dir), None);
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod carry_tests {
    use super::{carry, carry_request, taker, Carry, Taker};
    use serde_json::json;

    #[test]
    fn a_done_draft_takes_a_change_unless_its_being_saved() {
        let done = json!({ "phase": "done", "unfinished": null });
        assert_eq!(carry(&done, false), Some(Carry::Change));
        assert_eq!(carry(&done, true), None);
    }

    #[test]
    fn an_unfinished_draft_is_finished_and_a_stopped_one_carries_on() {
        let early = json!({ "phase": "done", "unfinished": "It went a long time without changing anything." });
        assert_eq!(carry(&early, false), Some(Carry::Unfinished));
        assert_eq!(
            carry(&json!({ "phase": "stopped" }), false),
            Some(Carry::AfterStop)
        );
        assert_eq!(
            carry(&json!({ "phase": "failed" }), true),
            Some(Carry::AfterStop)
        );
    }

    #[test]
    fn a_build_still_working_cant_be_carried_on() {
        for phase in ["planning", "building", "checking"] {
            assert_eq!(carry(&json!({ "phase": phase }), false), None);
        }
        assert_eq!(carry(&json!({}), false), None);
    }

    #[test]
    fn a_waiting_build_that_takes_changes_gets_the_change() {
        for how in [Carry::Change, Carry::Unfinished, Carry::AfterStop] {
            assert_eq!(taker(&how, true, true), Ok(Taker::Waiting));
        }
    }

    #[test]
    fn a_waiting_build_from_an_older_openvaffel_is_saved_first() {
        for how in [Carry::Change, Carry::Unfinished] {
            assert!(taker(&how, true, false)
                .unwrap_err()
                .starts_with("This draft was made by an older OpenVaffel"));
        }
    }

    #[test]
    fn a_draft_with_no_build_running_starts_a_new_one() {
        for how in [Carry::Change, Carry::Unfinished, Carry::AfterStop] {
            for marked in [false, true] {
                assert_eq!(taker(&how, false, marked), Ok(Taker::New));
            }
        }
    }

    #[test]
    fn a_change_is_what_the_person_typed_and_needs_words() {
        assert_eq!(
            carry_request(&Carry::Change, "make a clock", "add seconds", true).unwrap(),
            "add seconds"
        );
        assert!(carry_request(&Carry::Change, "make a clock", "", true).is_err());
    }

    #[test]
    fn finishing_repeats_the_first_request() {
        let r = carry_request(&Carry::Unfinished, " make a clock ", "", true).unwrap();
        assert!(r.contains("make a clock") && r.ends_with("Finish building it."));
        assert_eq!(
            carry_request(&Carry::AfterStop, "make a clock", "", false).unwrap(),
            "make a clock"
        );
    }
}

/// The app's error chip (`guard.js`): the conversation column opens with the
/// error written in its box, for the person to send or change. Nothing is
/// sent from here.
#[tauri::command]
pub fn app_error_fix(text: String, webview: tauri::Webview, app: AppHandle) -> Result<(), String> {
    // Only the chip's own words, and not again and again: what lands in the
    // box is sent by the person's next Return.
    static RATE: crate::powers::Rate =
        crate::powers::Rate::new(&[(1, std::time::Duration::from_secs(30))]);
    if webview.label() != "app" {
        return Err("not allowed".into());
    }
    if !text.starts_with("The app hit an error: ") {
        return Ok(());
    }
    if !RATE.allow() {
        show_talk(&app, true);
        return Ok(());
    }
    let text: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(400)
        .collect();
    show_talk(&app, true);
    if let Some(t) = app.get_webview("talk") {
        let text = serde_json::to_string(&text).map_err(|e| e.to_string())?;
        let _ = t.eval(format!("window.__oaPrefill && window.__oaPrefill({text})"));
    }
    Ok(())
}

/// Whether a change to this app is being built right now: its page reloads as
/// files land, half written, so the error chip stays quiet meanwhile.
#[tauri::command]
pub fn app_building(webview: tauri::Webview, who: State<Who>) -> bool {
    webview.label() == "app"
        && who
            .me(&webview)
            .is_ok_and(|me| crate::who::building(&read_json(&me.folder.join("making.json"))))
}
