use super::*;

// ---- Commands --------------------------------------------------------------

pub struct Tray(pub Mutex<Option<TrayIcon>>);

/// Only an app's own page: the "app" webview, or the whole window when there's
/// no column. Never OpenVaffel's own window or the column.
pub(crate) fn only_app(webview: &tauri::Webview, me: &App) -> Result<(), String> {
    if !me.manager && (webview.label() == "app" || webview.label() == "main") {
        Ok(())
    } else {
        Err("not allowed".into())
    }
}

pub(crate) fn folder_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.into())
}

#[tauri::command]
pub fn perm_has(name: String, webview: tauri::Webview, who: State<Who>) -> Result<Value, String> {
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    if name == "internet" {
        return Ok(json!(online(&me)));
    }
    if me.check.is_some() || me.making {
        return Ok(json!(false));
    }
    // A grant for an earlier version counts as not granted; asking again
    // explains that the app changed.
    Ok(json!(state(&me.folder, &name) == Grant::Yes))
}

/// Asks the person, in native dialogs: one for the plain powers together, and
/// one for a folder (which they pick). Runs off the main thread (async), so
/// the dialogs can block.
#[tauri::command]
pub async fn perm_request(
    names: Vec<String>,
    why: Option<String>,
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<Value, String> {
    let who = app.state::<Who>();
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    let mut out = serde_json::Map::new();
    // A draft tried in OpenVaffel gets the internet when it asks, so the person
    // can judge the real thing; the installed app asks them at first launch.
    if me.making && me.check.is_none() && names.iter().any(|n| n == "internet") {
        let mark = preview_mark(&me.folder);
        if !mark.exists() {
            let _ = std::fs::write(&mark, "");
            reload(&webview, true);
        }
        out.insert("internet".into(), json!(true));
    }
    if me.check.is_some() || me.making {
        for n in names
            .iter()
            .filter(|n| *n != "internet" || me.check.is_some())
        {
            out.insert(n.clone(), json!(false));
        }
        return Ok(Value::Object(out));
    }
    // One question at a time: the others wait their turn without holding a
    // thread (an open dialog does).
    static ASKING: tauri::async_runtime::Mutex<()> = tauri::async_runtime::Mutex::const_new(());
    let _asking = ASKING.lock().await;
    let folder = me.folder.clone();
    // Asked once per launch: a "Don't Allow" stands until the app is opened
    // again (or changed), so a loop can't keep putting the question back.
    let names: Vec<String> = names
        .into_iter()
        .filter(|n| {
            let now = if n == "internet" {
                net_state(&folder)
            } else {
                state(&folder, n)
            };
            let no = now != Grant::Yes && refused(&folder, n);
            if no {
                out.insert(n.clone(), json!(false));
            }
            !no
        })
        .collect();
    // An Explore app asks only for what its listing declares; anything else is
    // refused without asking.
    let names: Vec<String> = match super::declared(&folder) {
        Some(allowed) => names
            .into_iter()
            .filter(|n| {
                let ok = allowed.contains(n);
                if !ok {
                    out.insert(n.clone(), json!(false));
                }
                ok
            })
            .collect(),
        None => names,
    };
    let why = app_says(&me.name, &why.unwrap_or_default());
    let mut plain = vec![];
    for n in &names {
        match KNOWN.iter().find(|(k, _)| k == n) {
            None => {
                out.insert(n.clone(), json!(false));
            }
            Some(("folder", _)) | Some(("full", _)) => {}
            Some(("internet", _)) if net_state(&folder) == Grant::Yes => {
                out.insert(n.clone(), json!(true));
            }
            Some(("internet", _)) => plain.push(n.clone()),
            Some((k, _)) if state(&folder, k) == Grant::Yes => {
                out.insert(n.clone(), json!(true));
            }
            Some(_) => plain.push(n.clone()),
        }
    }
    // Full access is never asked together with anything else.
    if names.iter().any(|n| n == "full") {
        // Like Claude: only apps you made yourself can have full access. A
        // shared app (someone else's code) never gets it, and isn't asked.
        let shared = std::fs::read_to_string(folder.join("app.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["shared"].as_bool())
            .unwrap_or(false);
        let yes =
            !shared && (state(&folder, "full") == Grant::Yes || ask_full(&app, &me, &folder, &why));
        out.insert("full".into(), json!(yes));
    }
    if names.iter().any(|n| n == "folder") {
        let got = ask_folder(&app, &me, &folder, &why)?;
        out.insert("folder".into(), json!(got.is_some()));
        if let Some(name) = got {
            out.insert("folderName".into(), json!(name));
        }
    }
    let win = app.get_window("main");
    if !plain.is_empty() {
        let list: Vec<String> = plain
            .iter()
            .map(|n| format!("• {}", KNOWN.iter().find(|(k, _)| k == n).unwrap().1))
            .collect();
        let changed = plain.iter().any(|n| {
            if n == "internet" {
                net_state(&folder) == Grant::Stale
            } else {
                state(&folder, n) == Grant::Stale
            }
        });
        let mut text = list.join("\n");
        if !why.is_empty() {
            text = format!("{text}\n\n{why}");
        }
        if changed {
            text = format!(
                "{text}\n\nYou allowed this before. The app has changed since, so it asks again."
            );
        }
        let asked = version_key(&folder);
        let mut d = app
            .dialog()
            .message(text)
            .title(format!("{} would like to:", me.name))
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Allow".into(),
                "Don't Allow".into(),
            ));
        if let Some(w) = &win {
            d = d.parent(w);
        }
        let yes = match d.blocking_show_with_result() {
            MessageDialogResult::Ok | MessageDialogResult::Yes => true,
            MessageDialogResult::Custom(s) => s == "Allow",
            _ => false,
        };
        if !yes {
            for n in &plain {
                refuse(&folder, &asked, n);
            }
        }
        // The answer is about the code that asked: a change saved or tried
        // while the dialog was open asks for itself.
        let yes = yes && version_key(&folder) == asked;
        let set: Vec<(&str, Value)> = plain
            .iter()
            .filter(|n| *n != "internet")
            .map(|n| (n.as_str(), json!(yes)))
            .collect();
        if yes && !set.is_empty() {
            grant(&folder, &set)?;
        }
        for n in &plain {
            out.insert(n.clone(), json!(yes));
        }
        // The internet takes a fresh page under the new content policy.
        if plain.iter().any(|n| n == "internet") {
            set_net(&folder, yes)?;
            if yes {
                apply(&app, true);
            }
        }
    }
    Ok(Value::Object(out))
}

/// The strongest ask: its own dialog that says plainly what it means.
pub(crate) fn ask_full(app: &AppHandle, me: &App, folder: &Path, why: &str) -> bool {
    let asked = version_key(folder);
    let text = full_text(&me.name, why, state(folder, "full") == Grant::Stale);
    let mut d = app
        .dialog()
        .message(text)
        .title(format!("Give {} full access to this computer?", me.name))
        .kind(tauri_plugin_dialog::MessageDialogKind::Warning)
        // "Don't Allow" is the default (Return), so full access always takes a deliberate click.
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Don't Allow".into(),
            "Allow Full Access".into(),
        ));
    if let Some(w) = app.get_window("main") {
        d = d.parent(&w);
    }
    let r = d.blocking_show_with_result();
    eprintln!("full access dialog: {r:?}");
    let allowed = matches!(r, MessageDialogResult::Custom(ref s) if s == "Allow Full Access");
    if !allowed {
        refuse(folder, &asked, "full");
    }
    let yes = allowed && version_key(folder) == asked;
    if yes {
        let _ = grant(folder, &[("full", json!(true))]);
    }
    yes
}

/// Powers the person refused this launch, for the code that asked
/// (folder, version, power).
static REFUSED: Mutex<Vec<(PathBuf, String, String)>> = Mutex::new(Vec::new());

pub(crate) fn refused(folder: &Path, name: &str) -> bool {
    let k = (folder.to_path_buf(), version_key(folder), name.to_string());
    REFUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&k)
}

/// The person declined `name` for the code at version `asked` (the
/// version when the question was put).
pub(crate) fn refuse(folder: &Path, asked: &str, name: &str) {
    let k = (folder.to_path_buf(), asked.to_string(), name.to_string());
    let mut r = REFUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !r.contains(&k) {
        r.push(k);
    }
}

/// What the full-access warning says. `why` is the app's own words
/// (`app_says`), set apart from OpenVaffel's.
pub(crate) fn full_text(name: &str, why: &str, changed: bool) -> String {
    let mut text = format!(
        "{name} could run programs, and read, change or delete any of your files, without asking each time. That includes the keys and sign-ins saved on this computer, OpenVaffel's too."
    );
    if !why.is_empty() {
        text = format!("{text}\n\n{why}");
    }
    text = format!("{text}\n\nOnly allow this if you trust what the app does. It asks again after every change to the app.");
    if changed {
        text = format!(
            "{text}\n\nYou allowed this before. The app has changed since, so it asks again."
        );
    }
    text
}

/// The reason an app gives, as its own words on one line: no line breaks or
/// quotes to make it read like OpenVaffel's text, and short. Empty if none.
pub(crate) fn app_says(name: &str, why: &str) -> String {
    let words: String = why
        .chars()
        .filter(|c| !matches!(c, '“' | '”' | '"') && !openvaffel_platform::hidden_char(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    if words.is_empty() {
        return String::new();
    }
    format!("{name} says: “{words}”")
}

/// Where deleted files go, as the system names it.
const TRASH: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

pub(crate) fn ask_folder(
    app: &AppHandle,
    me: &App,
    folder: &Path,
    why: &str,
) -> Result<Option<String>, String> {
    let asked = version_key(folder);
    // A change being tried offers the saved version's folder again.
    let g = match load(folder) {
        g if g.get("folder").is_some() => g,
        _ => load_saved(folder),
    };
    let win = app.get_window("main");
    // A folder that may no longer be chosen (it holds OpenVaffel's own code)
    // isn't offered again: the person picks another.
    let before = g
        .get("folder")
        .and_then(Value::as_str)
        .filter(|p| !too_wide(&openvaffel_platform::canonical(Path::new(p)), folder))
        .map(str::to_string);
    if let (Some(path), Grant::Yes) = (&before, state(folder, "folder")) {
        return Ok(Some(folder_name(path)));
    }
    if let (Some(path), Grant::Stale) = (&before, state(folder, "folder")) {
        // Changed since: offer the same folder again, or another.
        let mut d = app
            .dialog()
            .message(format!(
                "You let it use “{}” before. The app has changed since, so it asks again.",
                folder_name(path)
            ))
            .title(format!(
                "Let {} use “{}” again?",
                me.name,
                folder_name(path)
            ))
            .buttons(MessageDialogButtons::YesNoCancelCustom(
                "Allow".into(),
                "Choose Another…".into(),
                "Don't Allow".into(),
            ));
        if let Some(w) = &win {
            d = d.parent(w);
        }
        match d.blocking_show_with_result() {
            MessageDialogResult::Yes => {
                grant(folder, &[("folder", json!(path))])?;
                return Ok(Some(folder_name(path)));
            }
            MessageDialogResult::Custom(s) if s == "Allow" => {
                grant(folder, &[("folder", json!(path))])?;
                return Ok(Some(folder_name(path)));
            }
            MessageDialogResult::No => {}
            MessageDialogResult::Custom(s) if s.starts_with("Choose") => {}
            _ => {
                // Declined (not a picker closed or a folder too wide): not
                // asked again this launch.
                refuse(folder, &asked, "folder");
                return Ok(None);
            }
        }
    } else {
        let mut text = format!("It can see, change and move to the {TRASH} what's inside the folder you choose, and nothing else on this computer.");
        if !why.is_empty() {
            text = format!("{why}\n\n{text}");
        }
        let mut d = app
            .dialog()
            .message(text)
            .title(format!("{} would like to use a folder", me.name))
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Choose Folder…".into(),
                "Not Now".into(),
            ));
        if let Some(w) = &win {
            d = d.parent(w);
        }
        match d.blocking_show_with_result() {
            MessageDialogResult::Ok | MessageDialogResult::Yes => {}
            MessageDialogResult::Custom(s) if s.starts_with("Choose") => {}
            _ => {
                // Declined (not a picker closed or a folder too wide): not
                // asked again this launch.
                refuse(folder, &asked, "folder");
                return Ok(None);
            }
        }
    }
    // Starts in Downloads, the folder people most often mean (tests start elsewhere).
    let start = openvaffel_platform::names::var("PICK_START")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join("Downloads"));
    let mut f = app
        .dialog()
        .file()
        .set_title(format!("Choose a folder for {}", me.name))
        .set_directory(start);
    if let Some(w) = &win {
        f = f.set_parent(w);
    }
    let Some(picked) = f.blocking_pick_folder() else {
        return Ok(None);
    };
    let p = picked.into_path().map_err(|e| e.to_string())?;
    let p = p.canonicalize().unwrap_or(p);
    if too_wide(&p, folder) {
        let _ = app
            .dialog()
            .message("That folder covers too much of this computer. Choose a folder inside it.")
            .title("Choose a smaller folder")
            .blocking_show();
        return Ok(None);
    }
    grant(folder, &[("folder", json!(p.to_string_lossy()))])?;
    Ok(Some(folder_name(&p.to_string_lossy())))
}

/// A folder that would give more than one folder's worth of access: the disk,
/// your home folder or anything above it, the Library folders, or anything
/// holding OpenVaffel's own data or the installed apps (an app could rewrite
/// its own grants there).
pub fn too_wide(p: &Path, app_folder: &Path) -> bool {
    let canon = |q: &Path| openvaffel_platform::canonical(q);
    // Windows: compare resolved paths throughout (a Mac keeps the path given).
    #[cfg(windows)]
    let p = &canon(p);
    let home = canon(&dirs::home_dir().unwrap_or_default());
    let data_root = canon(
        app_folder
            .parent()
            .and_then(Path::parent)
            .unwrap_or(app_folder),
    );
    let exe = std::env::current_exe().ok().map(|e| canon(&e));
    let bundle = exe.as_deref().and_then(openvaffel_platform::bundle_of);
    // iCloud Drive and cloud-storage folders live in Library: a folder inside
    // one of them is fine; the drive itself is too much.
    let clouds = [
        home.join("Library/Mobile Documents/com~apple~CloudDocs"),
        home.join("Library/CloudStorage"),
    ];
    let in_cloud = clouds.iter().any(|c| {
        p.strip_prefix(c).is_ok_and(|rest| {
            rest.components().count() >= if c.ends_with("CloudStorage") { 2 } else { 1 }
        })
    });
    // Hidden folders in home hold keys and settings (.ssh, .aws, .gnupg,
    // .config) and scripts the shell runs (.oh-my-zsh, .local/bin).
    let hidden_in_home = p
        .strip_prefix(&home)
        .ok()
        .and_then(|rest| rest.components().next())
        .is_some_and(|c| c.as_os_str().to_string_lossy().starts_with('.'));
    let volumes = Path::new("/Volumes");
    home.starts_with(p)
        // A disk itself (D:\ on Windows, / on a Mac, or a Mac's other disks).
        || p.parent().is_none()
        || cfg!(target_os = "macos") && (p == volumes || p.parent() == Some(volumes))
        || hidden_in_home
        || (p.starts_with(home.join("Library")) && !in_cloud)
        || openvaffel_platform::closed_folders(&home)
            .iter()
            .any(|c| p.starts_with(canon(c)))
        // Where this app and its siblings are installed (a setup may use
        // another folder than ~/Applications).
        || bundle
            .as_deref()
            .and_then(Path::parent)
            .is_some_and(|dir| p.starts_with(dir))
        || data_root.starts_with(p)
        || p.starts_with(&data_root)
        // OpenVaffel's own code, or a folder holding it.
        || super::files::is_own_code(p)
        || super::files::holds_own_code(p)
        || bundle
            .as_ref()
            .is_some_and(|b| b.starts_with(p) || p.starts_with(b))
}

/// Every file call. The folder must be granted for this version.
#[tauri::command]
pub async fn files_op(
    op: String,
    args: Value,
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<Value, String> {
    let who = app.state::<Who>();
    let me = who.me(&webview)?;
    only_app(&webview, &me)?;
    if me.check.is_some() || me.making {
        return Err("no-folder: no folder has been chosen yet".into());
    }
    // With full access, a path may be absolute (/…, C:\…) or start at home (~/…).
    let home = dirs::home_dir().unwrap_or_default();
    if ["path", "from", "to"].iter().any(|k| {
        args.get(k)
            .and_then(Value::as_str)
            .is_some_and(|p| full_path(p, &home).is_some())
    }) {
        need(&me, "full").map_err(|_| "not-allowed: full paths need full access; call app.permissions.request(['full']) from a click, or use a path inside the chosen folder".to_string())?;
        let mut a = args.clone();
        let mut root: Option<PathBuf> = None;
        for k in ["path", "from", "to"] {
            if let Some(p) = args.get(k).and_then(Value::as_str) {
                let (r, rel) = full_path(p, &home).ok_or_else(|| {
                    format!("“{p}” needs to be a full path too, like the other one")
                })?;
                if root.as_ref().is_some_and(|x| *x != r) {
                    return Err("both paths need to be on the same disk".into());
                }
                a[k] = json!(rel);
                root = Some(r);
            }
        }
        let root = root.unwrap_or_else(|| PathBuf::from("/"));
        if op == "folder" {
            return Ok(json!({ "name": root.to_string_lossy() }));
        }
        return file_op(&root, &op, &a);
    }
    let root = match (state(&me.folder, "folder"), load(&me.folder).get("folder").and_then(Value::as_str)) {
        (Grant::Yes, Some(p)) => {
            let p = PathBuf::from(p);
            // Chosen before such folders were refused.
            let c = openvaffel_platform::canonical(&p);
            if super::files::is_own_code(&c) || super::files::holds_own_code(&c) {
                return Err("ask-again: the chosen folder holds OpenVaffel's own code; call app.permissions.request(['folder']) to choose another".into());
            }
            p
        }
        (Grant::Stale, _) => return Err("ask-again: the app changed since the folder was allowed; call app.permissions.request(['folder'])".into()),
        _ => return Err("no-folder: no folder has been chosen yet; call app.permissions.request(['folder']) from a click".into()),
    };
    if op == "folder" {
        return Ok(json!({ "name": folder_name(&root.to_string_lossy()) }));
    }
    file_op(&root, &op, &args)
}

/// A full path an app gives (with full access): absolute, or from home
/// ("~", "~/…", and "~\\…" on Windows). The disk it starts at, and the rest
/// as a path inside it; None for a path inside the chosen folder.
pub(crate) fn full_path(p: &str, home: &Path) -> Option<(PathBuf, String)> {
    let full = if p == "~" {
        home.to_path_buf()
    } else if let Some(r) = p
        .strip_prefix("~/")
        .or_else(|| p.strip_prefix("~\\").filter(|_| cfg!(windows)))
    {
        home.join(r)
    } else if Path::new(p).is_absolute()
        || p.starts_with('/')
        || cfg!(windows) && p.starts_with('\\')
    {
        PathBuf::from(p)
    } else {
        return None;
    };
    let mut root = PathBuf::new();
    let mut rest = PathBuf::new();
    for c in full.components() {
        match c {
            Component::Prefix(_) | Component::RootDir if rest.as_os_str().is_empty() => {
                root.push(c)
            }
            _ => rest.push(c),
        }
    }
    if root.as_os_str().is_empty() {
        return None;
    }
    Some((root, rest.to_string_lossy().into_owned()))
}

pub(crate) fn need(me: &App, name: &str) -> Result<(), String> {
    if !super::listed(&me.folder, name) {
        return Err(format!(
            "not-allowed: this app's Gallery listing doesn't include '{name}'"
        ));
    }
    match state(&me.folder, name) {
        Grant::Yes => Ok(()),
        Grant::Stale => Err(format!("ask-again: call app.permissions.request(['{name}']) again; the app changed since it was allowed")),
        Grant::No => Err(format!("not-allowed: call app.permissions.request(['{name}']) first")),
    }
}

/// Coming forward takes the person's typing from whatever they are doing:
/// now and then, never on a timer (`window.show()`), and always right after
/// they used the app's menu bar item or shortcut (`emit`).
pub(crate) static FOCUS: Rate = Rate::new(&[(1, std::time::Duration::from_secs(10))]);

/// Sends the page an event; each is something the person just did.
pub fn emit(app: &AppHandle, event: &str, data: Value) {
    FOCUS.reset();
    if let Some(w) = app.get_webview("app").or_else(|| app.get_webview("main")) {
        let _ = w.eval(format!(
            "window.__oaEmit && window.__oaEmit({}, {})",
            json!(event),
            data
        ));
    }
}
