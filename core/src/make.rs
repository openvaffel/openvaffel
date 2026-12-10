//! Making and changing apps: ask the model, take the file out of its reply,
//! load-check it, and give the model one chance to fix what broke.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{check, extract, install, paths};

const FORMAT: &str = include_str!("../prompts/format.md");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub model: String,
    pub created: u64,
    #[serde(default)]
    pub installed: Option<PathBuf>,
    /// The installed copy's code hash; the Helper trusts only this exact copy.
    #[serde(default)]
    pub cdhash: Option<String>,
    /// What the installed copy was made from (`install::copy_key`); an
    /// update brings copies whose key differs up to date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    /// Came from someone else as a shared file: it can never get full access.
    #[serde(default)]
    pub shared: bool,
    /// Installed from Explore: which listing, as the catalog said
    /// (`explore::Origin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explore: Option<crate::explore::Origin>,
}

impl AppInfo {
    /// Records the copy just installed at `app`: where it is, its code hash
    /// and what it was made from.
    pub fn set_installed(&mut self, app: PathBuf) {
        self.cdhash = install::cdhash(&app);
        self.runner = install::copy_key();
        self.installed = Some(app);
    }
}

pub struct Spend {
    pub cost: f64,
    pub tokens: u64,
    /// Some provider didn't report a cost, so `cost` is a lower bound.
    pub cost_unknown: bool,
}

impl Spend {
    pub fn zero() -> Self {
        Spend {
            cost: 0.0,
            tokens: 0,
            cost_unknown: false,
        }
    }
}

/// What a long job tells the person while it runs, and how they stop it.
pub struct Events<'a> {
    /// A short line about what is happening now.
    pub say: &'a dyn Fn(&str),
    /// The page as written so far (to show without running it).
    pub preview: &'a dyn Fn(&str),
    /// True once the person pressed Stop (or went away).
    pub stopped: &'a dyn Fn() -> bool,
    /// The end of the model's reasoning so far, while it thinks.
    pub thought: &'a dyn Fn(&str),
}

fn no_preview(_: &str) {}
fn never() -> bool {
    false
}

impl<'a> Events<'a> {
    /// Just lines, for the command line.
    pub fn lines(say: &'a dyn Fn(&str)) -> Self {
        Events {
            say,
            preview: &no_preview,
            stopped: &never,
            thought: &no_preview,
        }
    }
}

pub struct Outcome {
    pub info: AppInfo,
    pub folder: PathBuf,
    pub spend: Spend,
    /// Problems still there after the retry. Empty means it passed the check.
    pub problems: Vec<String>,
    /// Something to tell the person even though it worked.
    pub warning: Option<String>,
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The UTC day of a time in seconds, as `YYYY-MM-DD` (civil from days).
pub(crate) fn day_of(t: u64) -> String {
    let z = (t / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y}-{m:02}-{d:02}")
}

fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let s = s
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if s.is_empty() {
        "app".into()
    } else {
        s
    }
}

fn unique_id(name: &str) -> String {
    unique_in(&paths::apps(), name)
}

/// A folder name in `apps` that no app has yet.
fn unique_in(apps: &Path, name: &str) -> String {
    let base = slug(name);
    let mut id = base.clone();
    let mut n = 2;
    while apps.join(&id).exists() {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

pub fn read_info(folder: &Path) -> Result<AppInfo> {
    Ok(serde_json::from_str(
        &std::fs::read_to_string(folder.join("app.json")).context("app.json")?,
    )?)
}

pub fn write_info(folder: &Path, info: &AppInfo) -> Result<()> {
    std::fs::write(folder.join("app.json"), serde_json::to_string_pretty(info)?)?;
    Ok(())
}

/// The shape of what the app saved, without its values: keys and types, one
/// example item per list. The user's data never goes to the model.
pub fn data_shape(folder: &Path) -> Option<String> {
    // A field name looks like `lastWatered` or `due_date`. Keys that are data
    // themselves (names, dates, ids) are summarised, never sent.
    fn field_like(k: &str) -> bool {
        k.len() <= 32
            && k.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }
    fn shape(v: &Value) -> Value {
        match v {
            Value::Object(m) if m.len() > 12 || !m.keys().all(|k| field_like(k)) => {
                let mut o = serde_json::Map::new();
                if let Some(first) = m.values().next() {
                    o.insert("<key>".into(), shape(first));
                }
                o.insert(
                    "…".into(),
                    Value::String(format!("{} keys like this, written by the app", m.len())),
                );
                Value::Object(o)
            }
            Value::Object(m) => {
                Value::Object(m.iter().map(|(k, v)| (k.clone(), shape(v))).collect())
            }
            Value::Array(a) => match a.first() {
                Some(first) => Value::Array(vec![
                    shape(first),
                    Value::String(format!("... {} items", a.len())),
                ]),
                None => Value::Array(vec![]),
            },
            Value::String(_) => Value::String("string".into()),
            Value::Number(_) => Value::String("number".into()),
            Value::Bool(_) => Value::String("boolean".into()),
            Value::Null => Value::Null,
        }
    }
    let text = std::fs::read_to_string(folder.join("data/store.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    serde_json::to_string_pretty(&shape(&v)).ok()
}

/// A name no other app's .app already has ("Habit Tracker 2"), so installing
/// one app never replaces another. An app's own earlier copy doesn't count.
fn free_name(name: &str, folder: &Path) -> String {
    let taken = |n: &str| {
        let app = openvaffel_platform::install_path(&paths::install_dir(), n);
        app.exists() && !install::owned_by(&app, folder)
    };
    let name = &install::clean_name(name);
    let mut n = name.to_string();
    let mut i = 2;
    while taken(&n) {
        n = format!("{name} {i}");
        i += 1;
    }
    n
}

/// Held while an app's folder and .app name are chosen and taken, so two
/// installs at once (two builds of "Mood Journal") never pick the same one.
/// Released when dropped.
fn install_lock(apps: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(apps)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(apps.join(".install.lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Whether `e` is Windows refusing a file: access denied (5) or a file in
/// use (32). The same numbers mean other things elsewhere, and Windows
/// words its messages in the system's language, so it is told by number.
fn windows_refused(e: &anyhow::Error, windows: bool) -> bool {
    windows
        && e.chain().any(|c| {
            c.downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::raw_os_error)
                .is_some_and(|n| n == 5 || n == 32)
        })
}

/// An install that failed, in words the person can act on.
fn install_failed(e: &anyhow::Error) -> anyhow::Error {
    install_failed_on(e, cfg!(windows))
}

fn install_failed_on(e: &anyhow::Error, windows: bool) -> anyhow::Error {
    let raw = format!("{e:#}");
    let dir = paths::install_dir();
    let why = if raw.contains("Permission denied")
        || raw.contains("Operation not permitted")
        || windows_refused(e, windows)
    {
        "OpenVaffel isn't allowed to write there".to_string()
    } else if raw.contains("No space left") {
        "the disk is full".to_string()
    } else {
        raw.lines().next().unwrap_or("").chars().take(200).collect()
    };
    anyhow!(
        "Couldn't add the app to {}: {why}. Nothing was lost: it's still a draft, ready to save again.",
        dir.display()
    )
}

/// Makes a draft a real app: its own folder, installed, with this name.
/// The copy is made first and the draft becomes the app's folder only once
/// it's in place, so a failed install leaves the draft as it was.
pub fn install_draft(dir: &Path, name: &str) -> Result<AppInfo> {
    install_draft_with(dir, name, &paths::apps(), &install::install)
}

/// `install_draft`, with the step that makes the copy given (tests make
/// it fail).
fn install_draft_with(
    dir: &Path,
    name: &str,
    apps: &Path,
    install: &dyn Fn(&Path, &str, &str, &str) -> Result<PathBuf>,
) -> Result<AppInfo> {
    let name = &install::clean_name(name);
    let made: Value = std::fs::read_to_string(dir.join("draft.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let _held = install_lock(apps)?;
    let id = unique_in(apps, name);
    let folder = apps.join(&id);
    let name = &free_name(name, &folder);
    let svg = std::fs::read_to_string(dir.join("icon.svg"))
        .unwrap_or_else(|_| install::fallback_icon(&id));
    let app = install(&folder, &id, name, &svg).map_err(|e| install_failed(&e))?;
    let s = |k: &str| {
        made.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let mut info = AppInfo {
        id: id.clone(),
        name: name.into(),
        provider: s("provider"),
        model: s("model"),
        created: now(),
        installed: None,
        cdhash: None,
        runner: None,
        shared: false,
        explore: None,
    };
    info.set_installed(app.clone());
    // app.json goes in before the move, so the app's folder is never
    // without it; a move that fails takes the copy back out.
    let moved = write_info(dir, &info).and_then(|()| Ok(move_dir(dir, &folder)?));
    if let Err(e) = moved {
        let _ = std::fs::remove_file(dir.join("app.json"));
        openvaffel_platform::remove_install(&app);
        return Err(install_failed(&e));
    }
    let _ = install::render_png(&svg, &folder.join("icon.png"));
    let _ = std::fs::remove_file(folder.join("draft.json"));
    // Tried online in OpenVaffel; the installed app asks the person itself.
    let _ = std::fs::remove_file(folder.join(".preview-internet"));
    // The build's own mark doesn't go with the app.
    let _ = std::fs::remove_file(folder.join("build.lock"));
    Ok(info)
}

/// Renames a folder. On Windows a file opened in it for a moment (OpenVaffel's
/// window looking at the build's lock, a virus scanner) makes the rename fail
/// for that moment, so it is tried a few more times first.
fn move_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if cfg!(windows) && tries < 10 && matches!(e.raw_os_error(), Some(5 | 32)) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            r => return r,
        }
    }
}

/// Leftovers nobody installed (a crash, a closed window) go after a day. A
/// draft from the step-wise builder (it has making.json) is on OpenVaffel's shelf,
/// finished or not, and stays until the person saves or discards it. A
/// draft's own files beside it (its log, `.moved`) go a day after the draft.
pub fn sweep_drafts() {
    sweep_drafts_in(&paths::apps())
}

fn sweep_drafts_in(apps: &Path) {
    for e in std::fs::read_dir(apps).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d.as_secs() > 86_400);
        if !old {
            continue;
        }
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            let p = e.path();
            if n.starts_with(".draft-") && !p.with_extension("").exists() {
                let _ = std::fs::remove_file(p);
            }
            continue;
        }
        let on_shelf = n.starts_with(".draft-") && e.path().join("making.json").exists();
        if (n.starts_with(".draft-") || n.starts_with(".stage-") || n.starts_with(".new-"))
            && !on_shelf
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// A new name everywhere the app shows: its .app, the Dock, the menu bar.
pub fn rename(app: &str, name: &str) -> Result<AppInfo> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name.contains(':') {
        bail!("Choose a name without / or :");
    }
    let folder = find(app)?;
    let Some(_held) = lock_app(&folder)? else {
        bail!("this app is being changed; try again when it's done");
    };
    let mut info = read_info(&folder)?;
    if info.name == name {
        return Ok(info);
    }
    let _naming = install_lock(&paths::apps())?;
    let name = &free_name(name, &folder);
    let svg = std::fs::read_to_string(folder.join("icon.svg"))
        .unwrap_or_else(|_| install::fallback_icon(&info.id));
    let path = install::install(&folder, &info.id, name, &svg)?;
    if let Some(old) = info
        .installed
        .take()
        .filter(|o| *o != path && openvaffel_platform::is_install(o) && paths::in_install_dir(o))
    {
        openvaffel_platform::remove_install(&old);
    }
    info.name = name.into();
    info.set_installed(path);
    write_info(&folder, &info)?;
    Ok(info)
}

fn history(folder: &Path) -> PathBuf {
    folder.join("history")
}

fn snapshots(folder: &Path) -> Vec<u64> {
    let mut v: Vec<u64> = std::fs::read_dir(history(folder))
        .map(|d| {
            d.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// How many earlier versions an app keeps.
const KEEP_VERSIONS: usize = 20;

/// What made the version that is live now ("The first version", or the
/// request that changed it).
fn current_label(folder: &Path) -> String {
    std::fs::read_to_string(folder.join("version.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("made_by").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "The first version".into())
}

pub fn set_label(folder: &Path, label: &str) -> Result<()> {
    std::fs::write(
        folder.join("version.json"),
        serde_json::json!({ "made_by": label, "t": now() }).to_string(),
    )?;
    Ok(())
}

/// Keeps the current code (for Undo and Versions), what made it, and a copy
/// of the data at that moment (for recovery by hand; going back puts back
/// code only, so nothing entered since is lost).
pub fn snapshot(folder: &Path) -> Result<()> {
    let n = snapshots(folder).last().map(|n| n + 1).unwrap_or(1);
    let dir = history(folder).join(n.to_string());
    std::fs::create_dir_all(&dir)?;
    if multi_file(folder) {
        copy_tree(&folder.join("app"), &dir.join("app"))?;
    } else {
        std::fs::copy(folder.join("app/index.html"), dir.join("index.html"))?;
    }
    let data = folder.join("data/store.json");
    if data.exists() {
        std::fs::copy(data, dir.join("store.json"))?;
    }
    // When the version being kept was made (not when it was replaced).
    let made = std::fs::read_to_string(folder.join("version.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("t").and_then(Value::as_u64))
        .or_else(|| read_info(folder).ok().map(|i| i.created))
        .unwrap_or_else(now);
    std::fs::write(
        dir.join("meta.json"),
        serde_json::json!({ "made_by": current_label(folder), "t": made }).to_string(),
    )?;
    let all = snapshots(folder);
    for old in all.iter().take(all.len().saturating_sub(KEEP_VERSIONS)) {
        let _ = std::fs::remove_dir_all(history(folder).join(old.to_string()));
    }
    Ok(())
}

/// The app's versions, newest first: the live one, then earlier ones.
pub fn versions(app: &str) -> Result<Vec<Value>> {
    let folder = find(app)?;
    let t = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0)
    };
    let mut out = vec![
        serde_json::json!({ "version": 0, "label": current_label(&folder), "t": t(&folder.join("app/index.html")), "live": true }),
    ];
    for n in snapshots(&folder).into_iter().rev() {
        let dir = history(&folder).join(n.to_string());
        let meta: Value = std::fs::read_to_string(dir.join("meta.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let label = meta
            .get("made_by")
            .and_then(Value::as_str)
            .unwrap_or("An earlier version")
            .to_string();
        out.push(serde_json::json!({ "version": n, "label": label, "t": meta.get("t").and_then(Value::as_u64).unwrap_or(t(&dir)), "live": false }));
    }
    Ok(out)
}

/// Goes back to an earlier version. The version left behind is kept too, so
/// this can be undone like any change.
pub fn restore(app: &str, version: u64) -> Result<()> {
    let folder = find(app)?;
    let _held = lock_to_edit(&folder)?;
    let dir = history(&folder).join(version.to_string());
    if !dir.join("app").is_dir() && !dir.join("index.html").exists() {
        bail!("that version is gone");
    }
    let label: String = std::fs::read_to_string(dir.join("meta.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("made_by").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "An earlier version".into());
    // A copy first: keeping the current version prunes the oldest one, which
    // may be the one being restored.
    let aside = history(&folder).join(format!(".restoring-{version}"));
    let _ = std::fs::remove_dir_all(&aside);
    copy_tree(&dir, &aside)?;
    let done = snapshot(&folder).and_then(|_| put_back(&folder, &aside));
    let _ = std::fs::remove_dir_all(&aside);
    done?;
    set_label(
        &folder,
        &format!("Back to: {}", label.trim_start_matches("Back to: ")),
    )
}

/// An app made in steps has several files; one made in one go has index.html only.
fn multi_file(folder: &Path) -> bool {
    std::fs::read_dir(folder.join("app"))
        .map(|d| d.flatten().any(|e| e.file_name() != "index.html"))
        .unwrap_or(false)
}

pub fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_tree(&p, &to.join(e.file_name()))?;
        } else {
            std::fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// Puts a kept version's files back as the live app: a whole folder swapped
/// in at once, or the single page written whole.
fn put_back(folder: &Path, dir: &Path) -> Result<()> {
    if dir.join("app").is_dir() {
        let new = folder.join(".app-new");
        let old = folder.join(".app-old");
        let _ = std::fs::remove_dir_all(&new);
        let _ = std::fs::remove_dir_all(&old);
        copy_tree(&dir.join("app"), &new)?;
        std::fs::rename(folder.join("app"), &old)?;
        std::fs::rename(&new, folder.join("app"))?;
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    } else {
        write_atomic(
            &folder.join("app/index.html"),
            &std::fs::read_to_string(dir.join("index.html"))?,
        )
    }
}

/// Writes a file whole or not at all, so an open window never loads half of it.
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// A private place to try a new version: the new file and a copy of the data,
/// so the load check sees the app's state while the live app (maybe open) is
/// untouched (whether the check may show it: `check::seed`). Removed when
/// dropped, also when a model call fails midway.
struct Stage(PathBuf);

impl Stage {
    fn new(folder: &Path) -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = folder
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = paths::apps().join(format!(".stage-{id}-{nanos}"));
        std::fs::create_dir_all(dir.join("app"))?;
        std::fs::create_dir_all(dir.join("data"))?;
        let data = folder.join("data/store.json");
        if data.exists() {
            std::fs::copy(data, dir.join("data/store.json"))?;
        }
        // Checked under the app's own rules (internet on or off).
        if folder.join("permissions.json").exists() {
            std::fs::copy(
                folder.join("permissions.json"),
                dir.join("permissions.json"),
            )?;
        }
        Ok(Stage(dir))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Puts a checked version live: snapshot first, then swap the file in whole.
/// `label` says what made it (the person's request).
fn go_live(folder: &Path, stage: &Stage, label: &str) -> Result<()> {
    let html = std::fs::read_to_string(stage.0.join("app/index.html"))?;
    snapshot(folder)?;
    write_atomic(&folder.join("app/index.html"), &html)?;
    set_label(folder, label)
}

/// Keys of the saved data (top level).
fn data_keys(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().map(|m| m.keys().cloned().collect()))
        .unwrap_or_default()
}

/// A change that starts saving under new names may leave old entries
/// unread. Only what the app saves as it opens can be seen, so the note
/// says that much and no more.
fn data_warning(folder: &Path, stage: &Stage) -> Option<String> {
    let before = data_keys(&folder.join("data/store.json"));
    if before.is_empty() {
        return None;
    }
    let after: Vec<String> = std::fs::read_to_string(stage.0.join(".store-keys.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())?;
    let new: Vec<&String> = after.iter().filter(|k| !before.contains(k)).collect();
    (!new.is_empty()).then(|| {
        let names = new.iter().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(", ");
        format!("This version started saving under a new name ({names}) when it opened. If something you entered is missing, use Undo Last Change.")
    })
}

pub fn find(app: &str) -> Result<PathBuf> {
    let direct = paths::apps().join(app);
    if direct.join("app.json").exists() {
        return Ok(direct);
    }
    let want = app.to_lowercase();
    for e in std::fs::read_dir(paths::apps())?.flatten() {
        if let Ok(info) = read_info(&e.path()) {
            if info.name.to_lowercase() == want {
                return Ok(e.path());
            }
        }
    }
    bail!("no app called {app}")
}

/// Puts back the version before the last change.
pub fn undo(app: &str) -> Result<PathBuf> {
    let folder = if Path::new(app).join("app.json").exists() {
        PathBuf::from(app)
    } else {
        find(app)?
    };
    let _held = lock_to_edit(&folder)?;
    let last = *snapshots(&folder)
        .last()
        .ok_or_else(|| anyhow!("nothing to undo"))?;
    let dir = history(&folder).join(last.to_string());
    put_back(&folder, &dir)?;
    // The version put back keeps its own name and time.
    let meta = std::fs::read_to_string(dir.join("meta.json")).ok();
    std::fs::remove_dir_all(dir)?;
    match meta {
        Some(m) => std::fs::write(folder.join("version.json"), m)?,
        None => {
            let _ = std::fs::remove_file(folder.join("version.json"));
        }
    }
    Ok(folder)
}

pub fn list() -> Result<Vec<AppInfo>> {
    let mut out = vec![];
    for e in std::fs::read_dir(paths::apps())
        .into_iter()
        .flatten()
        .flatten()
    {
        if let Ok(i) = read_info(&e.path()) {
            out.push(i);
        }
    }
    out.sort_by_key(|i| std::cmp::Reverse(i.created));
    Ok(out)
}

/// The source checks and the load check for whatever is now in `folder/app/`.
pub fn check_folder(folder: &Path) -> Result<Vec<String>> {
    let html = std::fs::read_to_string(folder.join("app/index.html")).unwrap_or_default();
    let mut problems = extract::static_problems(&html);
    if problems.is_empty() {
        // The problems go to a chat client whose model may be anywhere, so
        // the check never shows real saved data (`check::seed`).
        let seed = check::seed(folder, false)?;
        problems.extend(check::run(folder, seed.as_deref())?.problems());
    }
    Ok(problems)
}

/// An app someone else wrote (an MCP client's own model): check it and, if it
/// passes, install it. Nothing is kept when it fails, so the writer can fix
/// and try again.
pub fn create_from(html: &str, svg: Option<&str>, source: &str) -> Result<Outcome> {
    std::fs::create_dir_all(paths::apps())?;
    let tmp = paths::apps().join(format!(".new-{}-{}", now(), std::process::id()));
    std::fs::create_dir_all(tmp.join("app"))?;
    std::fs::write(tmp.join("app/index.html"), html)?;
    let problems = check_folder(&tmp)?;
    let name = extract::title(html).unwrap_or_else(|| "New App".into());
    let mut info = AppInfo {
        id: String::new(),
        name: name.clone(),
        provider: source.into(),
        model: source.into(),
        created: now(),
        installed: None,
        cdhash: None,
        runner: None,
        shared: false,
        explore: None,
    };
    if !problems.is_empty() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Ok(Outcome {
            info,
            folder: PathBuf::new(),
            spend: Spend::zero(),
            problems,
            warning: None,
        });
    }
    let _held = install_lock(&paths::apps())?;
    let id = unique_id(&name);
    let folder = paths::apps().join(&id);
    let name = free_name(&name, &folder);
    info.name = name.clone();
    std::fs::rename(&tmp, &folder)?;
    let svg = svg
        .filter(|s| s.contains("<svg"))
        .map(str::to_string)
        .unwrap_or_else(|| install::fallback_icon(&id));
    std::fs::write(folder.join("icon.svg"), &svg)?;
    let app = install::install(&folder, &id, &name, &svg)?;
    info.id = id;
    info.set_installed(app);
    write_info(&folder, &info)?;
    Ok(Outcome {
        info,
        folder,
        spend: Spend::zero(),
        problems,
        warning: None,
    })
}

/// A new version written by someone else: snapshot, check, and put the old
/// version back if it fails. An open window reloads on success.
pub fn update_from(app: &str, html: &str) -> Result<Outcome> {
    let folder = find(app)?;
    let info = read_info(&folder)?;
    let stage = Stage::new(&folder)?;
    std::fs::write(stage.0.join("app/index.html"), html)?;
    let problems = check_folder(&stage.0)?;
    let mut warning = None;
    if problems.is_empty() {
        warning = data_warning(&folder, &stage);
        go_live(&folder, &stage, "A new version from your chat")?;
    }
    Ok(Outcome {
        info,
        folder,
        spend: Spend::zero(),
        problems,
        warning,
    })
}

pub fn format_spec() -> &'static str {
    FORMAT
}

// ---- The internet switch (read by the Runner, `runner/src/powers/net.rs`) ----

/// The version an answer belongs to: the same functions the Runner uses.
pub use openvaffel_platform::{saved_version_key as saved_key, version_key};

fn read_net(folder: &Path) -> Option<Value> {
    std::fs::read_to_string(folder.join("permissions.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

/// Before saving a change: the person's answer while trying it (kept in
/// `.pending/permissions.json`), if they gave one. It is about this same
/// code, so `net_follow_save` makes it the saved version's.
pub(crate) fn net_tried(folder: &Path) -> Option<bool> {
    read_net(&folder.join(".pending")).and_then(|v| v["network"].as_bool())
}

pub(crate) fn net_follow_save(folder: &Path, tried: Option<bool>) -> Result<()> {
    if let Some(on) = tried {
        std::fs::write(
            folder.join("permissions.json"),
            serde_json::json!({ "network": on, "version": saved_key(folder) }).to_string(),
        )?;
    }
    Ok(())
}

/// Apps used the internet freely before it became a permission. Once per
/// setup, those that weren't switched off keep it, for the version they run
/// now; every app made after starts offline. Old Runner copies read the same
/// `network: true`, so nothing changes for them either.
pub fn migrate_internet() -> Result<()> {
    let done = paths::root().join(".internet-asks");
    if done.exists() {
        return Ok(());
    }
    // A new setup has nothing to carry over, and nothing made later ever is.
    for e in std::fs::read_dir(paths::apps())
        .into_iter()
        .flatten()
        .flatten()
    {
        let folder = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !folder.join("app.json").exists() {
            continue;
        }
        let v = read_net(&folder);
        let legacy = v.as_ref().is_none_or(|v| v.get("version").is_none());
        let on = v
            .as_ref()
            .is_none_or(|v| v["network"] != Value::Bool(false));
        if legacy && on {
            std::fs::write(
                folder.join("permissions.json"),
                serde_json::json!({ "network": true, "version": saved_key(&folder) }).to_string(),
            )?;
        }
    }
    std::fs::create_dir_all(paths::root())?;
    std::fs::write(done, "")?;
    Ok(())
}

/// Copies the current Runner into an app again (after the Runner improves),
/// keeping its name, icon and folder; records the new code hash.
pub fn reinstall(app: &str) -> Result<AppInfo> {
    let folder = find(app)?;
    let Some(_held) = lock_app(&folder)? else {
        bail!("this app is being changed; try again when it's done");
    };
    reinstall_held(&folder)
}

/// `reinstall`, for a caller holding the app's lock.
fn reinstall_held(folder: &Path) -> Result<AppInfo> {
    let info = read_info(folder)?;
    let svg = std::fs::read_to_string(folder.join("icon.svg"))
        .unwrap_or_else(|_| install::fallback_icon(&info.id));
    reinstall_with(folder, info, &svg, &install::install)
}

/// Installs the app kept in `folder` (`info`) again, with `svg` as its
/// icon and `install` making the copy (tests give a stand-in), and records
/// the new copy. For a caller holding the app's lock.
pub(crate) fn reinstall_with(
    folder: &Path,
    mut info: AppInfo,
    svg: &str,
    install: &dyn Fn(&Path, &str, &str, &str) -> Result<PathBuf>,
) -> Result<AppInfo> {
    let folder = folder.to_path_buf();
    let path = install(&folder, &info.id, &info.name, svg)?;
    // A copy in the install folder from before the rename (Windows moved it
    // from Programs\OpenAs) goes once the new one is in place.
    if let Some(old) = info
        .installed
        .take()
        .filter(|o| *o != path && openvaffel_platform::is_install(o) && paths::in_install_dir(o))
    {
        openvaffel_platform::remove_install(&old);
    }
    info.set_installed(path);
    write_info(&folder, &info)?;
    Ok(info)
}

/// Held by whoever changes or reinstalls an app, across processes too
/// (after an update an older Helper may still be finishing a change).
const APP_LOCK: &str = ".change.lock";

/// The app's lock, or None while someone else holds it. Held until the
/// returned file is dropped.
pub(crate) fn lock_app(folder: &Path) -> Result<Option<std::fs::File>> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(APP_LOCK))?;
    // A process another thread is starting can hold a copy of a lock let go
    // a moment ago until it has started; a change holds it for minutes. So
    // the lock is asked for again for a quarter second before it counts as
    // held.
    for _ in 0..10 {
        if lock.try_lock().is_ok() {
            return Ok(Some(lock));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    Ok(None)
}

/// `lock_app` asked once, for going over every app (held: that one is
/// skipped this time).
fn lock_app_now(folder: &Path) -> Result<Option<std::fs::File>> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(APP_LOCK))?;
    Ok(lock.try_lock().is_ok().then_some(lock))
}

/// What Undo, Go back, Keep and Discard say while a change is being made.
pub const BEING_CHANGED: &str =
    "This app is being changed. Wait for it to finish, or stop it first.";

/// The app's lock for Undo, Go back, Keep or Discard. Refused while a change
/// is being made: it started from the version there before, and would bring
/// that back when it finished.
pub(crate) fn lock_to_edit(folder: &Path) -> Result<std::fs::File> {
    lock_app(folder)?.ok_or_else(|| anyhow!(BEING_CHANGED))
}

/// What bringing one app's copy up to date came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refreshed {
    /// Made from the current Runner already (or not installed: nothing to do).
    Current,
    Updated,
    /// Open now: it's brought up to date once it's closed.
    Open,
    /// Being changed now: next time.
    Busy,
    Failed(String),
}

/// Whether an app's copy needs making again: it's installed, still there
/// (one the person deleted stays deleted), and made from something else.
fn stale(info: &AppInfo, key: Option<&str>) -> bool {
    info.installed.as_deref().is_some_and(Path::exists)
        && key.is_some()
        && info.runner.as_deref() != key
}

/// Brings every saved app's copy up to date with this OpenVaffel's Runner,
/// one by one; an open app, or one that fails, doesn't stop the others.
pub fn refresh_all() -> Vec<(String, Refreshed)> {
    let key = install::copy_key();
    let Ok(apps) = list() else {
        return Vec::new();
    };
    apps.into_iter()
        .filter(|info| stale(info, key.as_deref()))
        .map(|info| {
            let outcome = match find(&info.id) {
                Ok(folder) => refresh(&folder, &info),
                Err(e) => Refreshed::Failed(e.to_string()),
            };
            (info.name, outcome)
        })
        .collect()
}

fn refresh(folder: &Path, info: &AppInfo) -> Refreshed {
    if info
        .installed
        .as_deref()
        .is_some_and(openvaffel_platform::app_running)
    {
        return Refreshed::Open;
    }
    match lock_app_now(folder) {
        Ok(Some(_held)) => match reinstall_held(folder) {
            Ok(_) => Refreshed::Updated,
            Err(e) => Refreshed::Failed(e.to_string()),
        },
        Ok(None) => Refreshed::Busy,
        Err(e) => Refreshed::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    /// Runs the test `name` again in a process of its own with `vars` set,
    /// and answers whether this call was the outer one (which then has
    /// nothing more to do). Setting them in this process would change the
    /// data folder for every test running beside it.
    fn alone(name: &str, vars: &[(&str, &std::path::Path)]) -> bool {
        if std::env::var_os("OPENVAFFEL_TEST_ALONE").is_some() {
            // Never on the person's own folders.
            for (k, _) in vars {
                assert!(std::env::var_os(k).is_some(), "{k} isn't set");
            }
            return false;
        }
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args([name, "--exact", "--test-threads=1"])
            .env("OPENVAFFEL_TEST_ALONE", "1");
        for (k, v) in vars {
            c.env(k, v);
        }
        let out = c.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{name}: {said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        true
    }

    use super::{lock_app, stale, AppInfo};

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("oa-make-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn one_change_or_reinstall_at_a_time_per_app() {
        let folder = scratch("lock");
        let held = lock_app(&folder).unwrap();
        assert!(held.is_some());
        assert!(lock_app(&folder).unwrap().is_none());
        drop(held);
        assert!(lock_app(&folder).unwrap().is_some());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn only_an_installed_copy_made_from_something_else_is_stale() {
        let dir = scratch("stale");
        let copy = dir.join("Tea.app");
        std::fs::create_dir_all(&copy).unwrap();
        let app = |installed: Option<&std::path::Path>, runner: Option<&str>| AppInfo {
            id: "tea".into(),
            name: "Tea".into(),
            provider: String::new(),
            model: String::new(),
            created: 0,
            installed: installed.map(std::path::Path::to_path_buf),
            cdhash: None,
            runner: runner.map(str::to_string),
            shared: false,
            explore: None,
        };
        assert!(stale(&app(Some(&copy), Some("old")), Some("new")));
        // Made before copies recorded their key: brought up to date once.
        assert!(stale(&app(Some(&copy), None), Some("new")));
        assert!(!stale(&app(Some(&copy), Some("new")), Some("new")));
        // Not installed, or deleted by the person: left as it is.
        assert!(!stale(&app(None, Some("old")), Some("new")));
        assert!(!stale(
            &app(Some(&dir.join("Gone.app")), Some("old")),
            Some("new")
        ));
        // No Runner to make copies from: nothing is touched.
        assert!(!stale(&app(Some(&copy), Some("old")), None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn versions_are_named_capped_and_reversible() {
        let root = std::env::temp_dir().join("oa-versions");
        if alone(
            "make::tests::versions_are_named_capped_and_reversible",
            &[("OPENVAFFEL_ROOT", &root)],
        ) {
            return;
        }
        // A brand-new setup has nothing to carry over and says so at once,
        // so an app made before the next command is never stamped online.
        let _ = std::fs::remove_dir_all(&root);
        migrate_internet().unwrap();
        assert!(root.join(".internet-asks").exists());
        std::fs::remove_file(root.join(".internet-asks")).unwrap();
        let folder = paths::apps().join("notes");
        std::fs::create_dir_all(folder.join("app")).unwrap();
        let info = AppInfo {
            id: "notes".into(),
            name: "Notes".into(),
            provider: "p".into(),
            model: "m".into(),
            created: 1,
            installed: None,
            cdhash: None,
            runner: None,
            shared: false,
            explore: None,
        };
        write_info(&folder, &info).unwrap();
        let html = |n: usize| format!("<html>v{n}</html>");
        std::fs::write(folder.join("app/index.html"), html(0)).unwrap();
        for n in 1..=22 {
            snapshot(&folder).unwrap();
            write_atomic(&folder.join("app/index.html"), &html(n)).unwrap();
            set_label(&folder, &format!("change {n}")).unwrap();
        }
        let v = versions("notes").unwrap();
        assert_eq!(v.len(), 1 + KEEP_VERSIONS, "live + 20 kept");
        assert_eq!(v[0]["label"], "change 22");
        assert_eq!(v[1]["label"], "change 21");
        // Go back to the version made by "change 10", then undo that.
        let n = v.iter().find(|x| x["label"] == "change 10").unwrap()["version"]
            .as_u64()
            .unwrap();
        restore("notes", n).unwrap();
        assert_eq!(
            std::fs::read_to_string(folder.join("app/index.html")).unwrap(),
            html(10)
        );
        assert_eq!(versions("notes").unwrap()[0]["label"], "Back to: change 10");
        undo("notes").unwrap();
        assert_eq!(
            std::fs::read_to_string(folder.join("app/index.html")).unwrap(),
            html(22)
        );
        assert_eq!(versions("notes").unwrap()[0]["label"], "change 22");
        // The oldest kept version can be restored too, though keeping the
        // current one prunes it from the list.
        let v = versions("notes").unwrap();
        let oldest = v.last().unwrap();
        let (n, label) = (
            oldest["version"].as_u64().unwrap(),
            oldest["label"].as_str().unwrap().to_string(),
        );
        let want = label
            .trim_start_matches("change ")
            .parse::<usize>()
            .map(html)
            .ok();
        restore("notes", n).unwrap();
        if let Some(want) = want {
            assert_eq!(
                std::fs::read_to_string(folder.join("app/index.html")).unwrap(),
                want
            );
        }
        // The internet, once it became a permission: an app from before keeps
        // it for the version it runs; one switched off stays off; later apps
        // aren't touched (this runs once).
        let quiet = paths::apps().join("quiet");
        std::fs::create_dir_all(&quiet).unwrap();
        write_info(
            &quiet,
            &AppInfo {
                id: "quiet".into(),
                ..info.clone()
            },
        )
        .unwrap();
        std::fs::write(quiet.join("permissions.json"), r#"{"network":false}"#).unwrap();
        migrate_internet().unwrap();
        let net = |f: &Path| read_net(f).unwrap_or(Value::Null);
        assert_eq!(net(&folder)["network"], true);
        assert_eq!(
            net(&folder)["version"].as_str(),
            Some(saved_key(&folder).as_str())
        );
        assert_eq!(net(&quiet)["network"], false);
        let later = paths::apps().join("later");
        std::fs::create_dir_all(&later).unwrap();
        write_info(
            &later,
            &AppInfo {
                id: "later".into(),
                ..info.clone()
            },
        )
        .unwrap();
        migrate_internet().unwrap();
        assert!(read_net(&later).is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_yes_given_to_a_tried_change_goes_with_it_when_saved() {
        let f = std::env::temp_dir().join(format!("oa-net-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&f);
        std::fs::create_dir_all(f.join(".pending/app")).unwrap();
        std::fs::write(f.join(".pending/app/index.html"), "x").unwrap();
        std::fs::write(f.join("version.json"), r#"{"t":1}"#).unwrap();
        // Allowed for the saved version only: the change asks again later.
        std::fs::write(
            f.join("permissions.json"),
            r#"{"network":true,"version":"1"}"#,
        )
        .unwrap();
        assert_eq!(net_tried(&f), None);
        assert!(version_key(&f).starts_with("pending-"));
        // Allowed while trying it (the Runner writes it beside the change).
        std::fs::write(f.join(".pending/permissions.json"), r#"{"network":true}"#).unwrap();
        let tried = net_tried(&f);
        assert_eq!(tried, Some(true));
        std::fs::remove_dir_all(f.join(".pending")).unwrap();
        std::fs::write(f.join("version.json"), r#"{"t":2}"#).unwrap();
        net_follow_save(&f, tried).unwrap();
        assert_eq!(read_net(&f).unwrap()["version"], "2");
        assert_eq!(read_net(&f).unwrap()["network"], true);
        let _ = std::fs::remove_dir_all(f);
    }

    #[test]
    fn versions_wait_while_a_change_is_made() {
        let f = std::env::temp_dir().join(format!("oa-edit-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&f);
        std::fs::create_dir_all(f.join("app")).unwrap();
        std::fs::create_dir_all(f.join(".pending/app")).unwrap();
        std::fs::create_dir_all(f.join("history/1")).unwrap();
        std::fs::write(f.join("app.json"), "{}").unwrap();
        std::fs::write(f.join("app/index.html"), "v2").unwrap();
        std::fs::write(f.join(".pending/app/index.html"), "v3").unwrap();
        std::fs::write(f.join("history/1/index.html"), "v1").unwrap();
        let app = f.to_str().unwrap();
        {
            let _changing = lock_app(&f).unwrap().unwrap();
            for e in [
                undo(app).map(|_| ()),
                restore(app, 1),
                crate::agent::save_change(app),
                crate::agent::discard_change(app),
            ] {
                assert_eq!(e.unwrap_err().to_string(), BEING_CHANGED);
            }
            let read = |p: &str| std::fs::read_to_string(f.join(p)).unwrap();
            assert_eq!(read("app/index.html"), "v2");
            assert_eq!(read(".pending/app/index.html"), "v3");
            assert_eq!(read("history/1/index.html"), "v1");
        }
        // Once the change is done they work again.
        crate::agent::discard_change(app).unwrap();
        assert!(!f.join(".pending").exists());
        undo(app).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.join("app/index.html")).unwrap(),
            "v1"
        );
        std::fs::remove_dir_all(f).unwrap();
    }

    #[test]
    fn a_new_app_never_takes_another_apps_name() {
        let dir = std::env::temp_dir().join(format!("oa-names-{}", std::process::id()));
        let apps = dir.join("Applications");
        // An installed copy of "Habits" that belongs to /x/apps/habits.
        let habits = openvaffel_platform::install_path(&apps, "Habits");
        #[cfg(target_os = "macos")]
        {
            std::fs::create_dir_all(habits.join("Contents")).unwrap();
            let mut d = plist::Dictionary::new();
            d.insert(
                "OAAppFolder".into(),
                plist::Value::String("/x/apps/habits".into()),
            );
            plist::Value::Dictionary(d)
                .to_file_xml(habits.join("Contents/Info.plist"))
                .unwrap();
        }
        #[cfg(windows)]
        {
            std::fs::create_dir_all(&habits).unwrap();
            std::fs::write(
                habits.join("openvaffel-app.json"),
                r#"{"folder":"/x/apps/habits","name":"Habits","id":"com.openvaffel.habits"}"#,
            )
            .unwrap();
        }
        if alone(
            "make::tests::a_new_app_never_takes_another_apps_name",
            &[("OPENVAFFEL_INSTALL_DIR", &apps)],
        ) {
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        assert_eq!(free_name("Habits", Path::new("/x/apps/other")), "Habits 2");
        assert_eq!(free_name("Habits", Path::new("/x/apps/habits")), "Habits"); // its own copy
        assert_eq!(free_name("Notes", Path::new("/x/apps/other")), "Notes");
        let _ = std::fs::remove_dir_all(dir);
    }

    use super::*;

    #[test]
    fn a_failed_install_leaves_the_draft_as_it_was() {
        let apps = std::env::temp_dir().join(format!("oa-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&apps);
        let draft = apps.join(".draft-1");
        let _ = std::fs::remove_dir_all(&draft);
        std::fs::create_dir_all(draft.join("app")).unwrap();
        std::fs::write(draft.join("app/index.html"), "<title>x</title>").unwrap();
        std::fs::write(draft.join("draft.json"), r#"{"provider":"p","model":"m"}"#).unwrap();
        let name = format!("Install Test {}", std::process::id());
        let refused = |_: &Path, _: &str, _: &str, _: &str| -> Result<PathBuf> {
            bail!("\"cp\" failed: cp: /Applications/.X.app.new: Permission denied")
        };
        let e = install_draft_with(&draft, &name, &apps, &refused)
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("Couldn't add the app to "), "{e}");
        assert!(e.contains("isn't allowed to write there"), "{e}");
        assert!(!e.contains("cp"), "{e}");
        // Still a draft, whole, and no app folder without its app.json.
        assert!(draft.join("app/index.html").exists());
        assert!(draft.join("draft.json").exists());
        assert!(!apps.join(slug(&name)).exists());
        // Saved again, it becomes the app.
        let made = std::cell::RefCell::new(None);
        let ok = |f: &Path, _: &str, _: &str, _: &str| -> Result<PathBuf> {
            *made.borrow_mut() = Some(f.to_path_buf());
            Ok(PathBuf::from("/nowhere/X.app"))
        };
        let info = install_draft_with(&draft, &name, &apps, &ok).unwrap();
        let folder = apps.join(&info.id);
        assert_eq!(made.borrow().as_deref(), Some(folder.as_path()));
        assert!(!draft.exists());
        assert_eq!(read_info(&folder).unwrap().provider, "p");
        std::fs::remove_dir_all(apps).unwrap();
    }

    #[test]
    fn windows_refusing_a_file_is_said_plainly_there_only() {
        for n in [5, 32] {
            let e = anyhow::Error::from(std::io::Error::from_raw_os_error(n)).context("rename");
            let w = install_failed_on(&e, true).to_string();
            assert!(w.contains("isn't allowed to write there"), "{w}");
            // On a Mac these numbers are other errors, said as they are.
            let m = install_failed_on(&e, false).to_string();
            assert!(!m.contains("isn't allowed to write there"), "{m}");
        }
        let e = anyhow::Error::from(std::io::Error::from_raw_os_error(2));
        assert!(!install_failed_on(&e, true)
            .to_string()
            .contains("isn't allowed"));
    }

    #[test]
    fn the_sweep_takes_a_drafts_old_files_once_the_draft_is_gone() {
        let apps = std::env::temp_dir().join(format!("oa-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&apps);
        std::fs::create_dir_all(apps.join(".draft-2")).unwrap();
        std::fs::write(apps.join(".draft-2/making.json"), "{}").unwrap();
        for f in [
            ".draft-1.log",
            ".draft-1.moved",
            ".draft-2.log",
            ".draft-3.log",
        ] {
            std::fs::write(apps.join(f), "").unwrap();
        }
        let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(90_000);
        for f in [".draft-1.log", ".draft-1.moved", ".draft-2.log"] {
            let f = std::fs::File::options()
                .write(true)
                .open(apps.join(f))
                .unwrap();
            f.set_modified(day_ago).unwrap();
        }
        sweep_drafts_in(&apps);
        // Old and its draft gone: swept.
        assert!(!apps.join(".draft-1.log").exists());
        assert!(!apps.join(".draft-1.moved").exists());
        // Its draft still there, or new: kept.
        assert!(apps.join(".draft-2.log").exists());
        assert!(apps.join(".draft-2/making.json").exists());
        assert!(apps.join(".draft-3.log").exists());
        std::fs::remove_dir_all(apps).unwrap();
    }

    #[test]
    fn shape_hides_values() {
        let dir = std::env::temp_dir().join(format!("oa-shape-{}", now()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(
            dir.join("data/store.json"),
            r#"{"orders":[{"text":"3 loaves for Mia","done":false}],"n":3}"#,
        )
        .unwrap();
        let s = data_shape(&dir).unwrap();
        assert!(!s.contains("Mia"));
        assert!(s.contains("\"text\": \"string\"") && s.contains("1 items"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Bakery Orders!"), "bakery-orders");
        assert_eq!(slug("✨"), "app");
    }
}
