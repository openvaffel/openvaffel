//! Desktop powers for an app's page: notifications, the menu bar, staying on
//! top, global shortcuts and one folder the person picked (`ask`, `files`,
//! `extras`). Running programs and reaching any file needs full access, which
//! has its own warning and is never given to a shared app.
//!
//! Every power is asked for in a native dialog and kept in `<app>/grants.json`,
//! next to the app's code (never inside it, so the model can't write it). A
//! grant belongs to one version: after a change the app asks again, because
//! the person hasn't seen what the new code does with it. A change being
//! tried keeps its grants in `.pending/grants.json`, so Discard leaves the
//! saved version's as they were.
//!
//! File calls are confined to the granted folder here, in Rust: paths are
//! relative, `..` is refused, and every path is resolved through symlinks
//! and must still be inside the folder.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogResult};

use crate::{App, Who};

/// The powers a page may ask for, with how the ask names them.
pub const KNOWN: &[(&str, &str)] = &[
    ("notifications", "Send you notifications"),
    ("menu-bar", "Show itself in the menu bar"),
    ("overlay", "Stay on top of other windows"),
    ("folder", "Use a folder you choose"),
    (
        "shortcuts",
        "Hear its keyboard shortcuts while you're in other apps",
    ),
    ("full", "Full access to this computer"),
    ("internet", net::LINE),
];

pub(crate) const MAX_READ: u64 = 8 << 20;
pub(crate) const MAX_DATA_URL: u64 = 25 << 20;
pub(crate) const MAX_WRITE: usize = 8 << 20;
pub(crate) const MAX_LIST: usize = 5000;

// ---- Grants ------------------------------------------------------------------

/// The version a grant is tied to (a change waiting to be saved is a version
/// of its own and asks again; a grant given to it never carries over).
pub(crate) use openvaffel_platform::version_key;

/// The fingerprints of apps' code, each with the stamp it was taken at
/// (`platform::code_stamp`) and when. Permissions are checked on every
/// request the app's page makes, so the code is read and hashed again only
/// when a file of it changed (a change, an undo, a waiting change kept or
/// dropped), or changed too recently for its times to tell.
type Fingerprints = HashMap<PathBuf, (String, std::time::SystemTime, String)>;
static FINGERPRINTS: Mutex<Option<Fingerprints>> = Mutex::new(None);

/// `platform::code_fingerprint`, cached by `code_stamp` once the code has
/// settled (`CodeStamp::settled_before`): a file's times may not change
/// when it is rewritten at the same size within a tick of the file
/// system's clock.
pub(crate) fn code_fingerprint(folder: &Path) -> String {
    let stamp = openvaffel_platform::code_stamp(folder);
    let mut cache = FINGERPRINTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((key, taken, fp)) = cache.get(folder) {
        if *key == stamp.key && stamp.settled_before(*taken) {
            return fp.clone();
        }
    }
    // Taken after the stamp is read and before any file is, so a rewrite
    // in between is never older than it.
    let taken = std::time::SystemTime::now();
    let fp = openvaffel_platform::code_fingerprint(folder);
    // Kept only if the code didn't change while it was read: a copy that
    // keeps its files' times (an undo on Windows) could otherwise bring
    // back the stamp read first, with this fingerprint of other code.
    if openvaffel_platform::code_stamp(folder).key == stamp.key {
        cache.insert(folder.to_path_buf(), (stamp.key, taken, fp.clone()));
    } else {
        cache.remove(folder);
    }
    fp
}

/// Drops an app's cached fingerprint (its files changed).
pub(crate) fn forget_fingerprint(folder: &Path) {
    if let Some(cache) = FINGERPRINTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        cache.remove(folder);
    }
}

/// An Explore app's declared permissions, while its code is still what was
/// installed (`app.json` "explore", written by core's `explore::install_verified`). It
/// may ask for these and nothing else; once the person changes the app it is
/// theirs, and `None`.
pub(crate) fn declared(folder: &Path) -> Option<Vec<String>> {
    let info: Value =
        serde_json::from_str(&std::fs::read_to_string(folder.join("app.json")).ok()?).ok()?;
    let p = info.get("explore")?;
    if p.get("code").and_then(Value::as_str) != Some(code_fingerprint(folder).as_str()) {
        return None;
    }
    // A listing that can't be read allows nothing.
    Some(
        p.get("powers")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// Whether the app's Explore listing (if it is bound to one, `declared`) lets
/// it use `name`. Checked wherever a permission is asked for or used.
pub(crate) fn listed(folder: &Path, name: &str) -> bool {
    declared(folder).is_none_or(|p| p.iter().any(|n| n == name))
}

/// Where the grants for the code that runs now are kept: a change being
/// tried keeps its own in `.pending/grants.json` (like its internet answer),
/// so the saved version's stand if it is dropped.
fn grants_home(folder: &Path) -> PathBuf {
    net::trying(folder).unwrap_or_else(|| folder.to_path_buf())
}

fn read_grants(dir: &Path) -> Value {
    std::fs::read_to_string(dir.join("grants.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

/// The grants for the code that runs now.
pub fn load(folder: &Path) -> Value {
    read_grants(&grants_home(folder))
}

/// The saved version's grants, whatever runs now.
pub(crate) fn load_saved(folder: &Path) -> Value {
    read_grants(folder)
}

pub(crate) fn save(folder: &Path, g: &Value) -> Result<(), String> {
    let dir = grants_home(folder);
    let tmp = dir.join("grants.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(g).unwrap()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("grants.json")).map_err(|e| e.to_string())
}

#[derive(Debug, PartialEq)]
pub enum Grant {
    Yes,
    /// Granted for an earlier version.
    Stale,
    No,
}

fn granted(g: &Value, name: &str) -> bool {
    match name {
        "folder" => g.get("folder").and_then(Value::as_str).is_some(),
        _ => g.get(name).and_then(Value::as_bool).unwrap_or(false),
    }
}

pub fn state(folder: &Path, name: &str) -> Grant {
    let g = load(folder);
    let current = g.get("version").and_then(Value::as_str) == Some(version_key(folder).as_str());
    if granted(&g, name) && current {
        Grant::Yes
    } else if granted(&g, name) || granted(&load_saved(folder), name) {
        // Allowed for the saved version (or an earlier one): the code that
        // runs now asks again.
        Grant::Stale
    } else {
        Grant::No
    }
}

/// Records what the person allowed just now, for this version. Grants for
/// other powers from an earlier version are dropped, not carried over; a
/// change being tried keeps its own, and the saved version's are untouched.
pub(crate) fn grant(folder: &Path, set: &[(&str, Value)]) -> Result<(), String> {
    let mut g = load(folder);
    let v = version_key(folder);
    if g.get("version").and_then(Value::as_str) != Some(v.as_str()) {
        g = json!({ "version": v });
    }
    for (k, val) in set {
        g[*k] = val.clone();
    }
    save(folder, &g)
}

/// How often a page may do something that reaches past its window (a
/// notification, taking focus): at most `n` times in each window of time.
pub(crate) struct Rate {
    times: Mutex<std::collections::VecDeque<std::time::Instant>>,
    limits: &'static [(usize, std::time::Duration)],
}

impl Rate {
    pub(crate) const fn new(limits: &'static [(usize, std::time::Duration)]) -> Rate {
        Rate {
            times: Mutex::new(std::collections::VecDeque::new()),
            limits,
        }
    }

    /// Forgets what was counted (the person acted, so the next one is theirs).
    pub(crate) fn reset(&self) {
        self.times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Whether once more is allowed now (counted if so).
    pub(crate) fn allow(&self) -> bool {
        self.allow_at(std::time::Instant::now())
    }

    fn allow_at(&self, now: std::time::Instant) -> bool {
        let mut t = self
            .times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let longest = self.limits.iter().map(|l| l.1).max().unwrap_or_default();
        while t.front().is_some_and(|f| now.duration_since(*f) >= longest) {
            t.pop_front();
        }
        let full = self.limits.iter().any(|(n, within)| {
            t.iter()
                .filter(|f| now.duration_since(**f) < *within)
                .count()
                >= *n
        });
        if !full {
            t.push_back(now);
        }
        !full
    }
}

pub mod ask;
pub mod extras;
pub mod files;
pub mod net;

// The parts share their helpers through here.
pub(crate) use ask::*;
pub(crate) use extras::*;
pub(crate) use files::*;
pub(crate) use net::*;

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oa-powers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("root/sub")).unwrap();
        std::fs::create_dir_all(d.join("outside")).unwrap();
        std::fs::write(d.join("root/a.txt"), "a").unwrap();
        std::fs::write(d.join("outside/secret.txt"), "s").unwrap();
        d
    }

    #[test]
    fn unsaved_code_does_not_inherit_grants() {
        let d = tmp("pending");
        let f = d.join("root");
        std::fs::write(f.join("version.json"), r#"{"t":1}"#).unwrap();
        grant(&f, &[("full", json!(true))]).unwrap();
        assert_eq!(state(&f, "full"), Grant::Yes);
        // A change is waiting: its code runs, and must ask again.
        std::fs::create_dir_all(f.join(".pending/app")).unwrap();
        std::fs::write(f.join(".pending/app/index.html"), "x").unwrap();
        assert_eq!(state(&f, "full"), Grant::Stale);
        // Discarded: the saved version's grant holds again.
        std::fs::remove_dir_all(f.join(".pending")).unwrap();
        assert_eq!(state(&f, "full"), Grant::Yes);
    }

    /// A grant given while a change is tried belongs to that change: the
    /// saved version keeps its own, and Discard leaves them as they were.
    #[test]
    fn a_tried_change_keeps_its_own_grants() {
        let f = tmp("pending-grants").join("root");
        std::fs::write(f.join("version.json"), r#"{"t":1}"#).unwrap();
        grant(
            &f,
            &[
                ("notifications", json!(true)),
                ("folder", json!("/tmp/Invoices")),
            ],
        )
        .unwrap();
        std::fs::create_dir_all(f.join(".pending/app")).unwrap();
        std::fs::write(f.join(".pending/app/index.html"), "x").unwrap();
        grant(&f, &[("menu-bar", json!(true))]).unwrap();
        assert_eq!(state(&f, "menu-bar"), Grant::Yes);
        assert_eq!(state(&f, "notifications"), Grant::Stale);
        assert_eq!(state(&f, "folder"), Grant::Stale);
        // Discard.
        std::fs::remove_dir_all(f.join(".pending")).unwrap();
        assert_eq!(state(&f, "folder"), Grant::Yes);
        assert_eq!(state(&f, "notifications"), Grant::Yes);
        assert_eq!(state(&f, "menu-bar"), Grant::No);
        assert_eq!(load(&f)["folder"], "/tmp/Invoices");
    }

    #[test]
    fn refuses_parent_and_absolute() {
        let d = tmp("dots");
        let r = d.join("root");
        assert!(resolve(&r, "../outside/secret.txt", true).is_err());
        assert!(resolve(&r, "sub/../../outside/secret.txt", false).is_err());
        assert!(resolve(&r, "/etc/passwd", true).is_err());
        assert!(resolve(&r, "a.txt", true).is_ok());
        assert!(resolve(&r, "sub/new.txt", false).is_ok());
        assert!(resolve(&r, "missing/new.txt", false).is_err());
    }

    #[test]
    fn an_explore_app_is_bound_to_its_listing_until_changed() {
        let d = tmp("explore");
        let f = d.join("root");
        std::fs::create_dir_all(f.join("app")).unwrap();
        std::fs::write(f.join("app/index.html"), "published").unwrap();
        assert_eq!(declared(&f), None);
        let published = code_fingerprint(&f);
        let info = |code: &str, powers: Value| {
            std::fs::write(
                f.join("app.json"),
                json!({ "shared": true, "explore": { "id": "x", "version": 1, "sha256": "", "code": code, "powers": powers } }).to_string(),
            )
            .unwrap()
        };
        info(&published, json!(["notifications"]));
        assert_eq!(declared(&f), Some(vec!["notifications".to_string()]));
        info(&published, json!("junk"));
        assert_eq!(declared(&f), Some(vec![]));
        info(&published, json!(["notifications"]));
        // What undo or restore writes beside the code doesn't matter.
        std::fs::write(f.join("version.json"), r#"{"t":7}"#).unwrap();
        assert!(declared(&f).is_some());
        // Changed by the person: theirs now, while a change waits and saved.
        std::fs::create_dir_all(f.join(".pending/app")).unwrap();
        std::fs::write(f.join(".pending/app/index.html"), "changed").unwrap();
        assert_eq!(declared(&f), None);
        std::fs::remove_dir_all(f.join(".pending")).unwrap();
        std::fs::write(f.join("app/index.html"), "changed").unwrap();
        assert_eq!(declared(&f), None);
        // Back to the published code (undo): bound again.
        std::fs::write(f.join("app/index.html"), "published").unwrap();
        assert_eq!(declared(&f), Some(vec!["notifications".to_string()]));
    }

    #[test]
    fn the_cached_fingerprint_follows_the_code() {
        let f = tmp("fingerprint").join("root");
        std::fs::create_dir_all(f.join("app/sub")).unwrap();
        let fresh = || openvaffel_platform::code_fingerprint(&f);
        let same = || assert_eq!(code_fingerprint(&f), fresh());
        std::fs::write(f.join("app/index.html"), "one").unwrap();
        same();
        // Rewritten in place, the same size; replaced whole; a new file deeper down.
        std::fs::write(f.join("app/index.html"), "two").unwrap();
        same();
        // Rewritten within one tick of a coarse file clock (Windows, FAT):
        // the same size and the same modified time.
        let index = f.join("app/index.html");
        let before = std::fs::metadata(&index).unwrap().modified().unwrap();
        std::fs::write(&index, "six").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&index)
            .unwrap()
            .set_modified(before)
            .unwrap();
        same();
        std::fs::write(f.join("app/x.tmp"), "three").unwrap();
        std::fs::rename(f.join("app/x.tmp"), f.join("app/index.html")).unwrap();
        same();
        std::fs::write(f.join("app/sub/a.js"), "a").unwrap();
        same();
        // A change waiting, then dropped (undo): the waiting code, then the saved.
        let saved = fresh();
        std::fs::create_dir_all(f.join(".pending/app")).unwrap();
        std::fs::write(f.join(".pending/app/index.html"), "waiting").unwrap();
        same();
        assert_ne!(code_fingerprint(&f), saved);
        std::fs::remove_dir_all(f.join(".pending")).unwrap();
        assert_eq!(code_fingerprint(&f), saved);
        forget_fingerprint(&f);
        same();
    }

    /// When a cached fingerprint was taken (None: not cached).
    fn cached_at(folder: &Path) -> Option<std::time::SystemTime> {
        FINGERPRINTS
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|c| c.get(folder).map(|(_, taken, _)| *taken))
    }

    /// Settled code is read once and then served from the cache; code
    /// whose files are recent is read again every time.
    #[test]
    /// Settled code is hashed once and then cached; where the change time
    /// can't be set back (Unix), the test can only check it's read again.
    fn code_is_cached_only_once_settled() {
        let f = tmp("settled").join("root");
        std::fs::create_dir_all(f.join("app")).unwrap();
        let index = f.join("app/index.html");
        std::fs::write(&index, "one").unwrap();
        let fresh = openvaffel_platform::code_fingerprint(&f);
        assert_eq!(code_fingerprint(&f), fresh);
        let first = cached_at(&f).unwrap();
        assert_eq!(code_fingerprint(&f), fresh);
        assert_ne!(cached_at(&f), Some(first), "recent code is read again");
        let old = std::time::SystemTime::now() - openvaffel_platform::STAMP_SETTLE * 10;
        std::fs::File::options()
            .write(true)
            .open(&index)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(code_fingerprint(&f), fresh);
        let settled = cached_at(&f).unwrap();
        assert_eq!(code_fingerprint(&f), fresh);
        // On Unix the change time setting the time made is recent, and
        // nothing can set it back, so the code isn't settled there yet.
        #[cfg(not(unix))]
        assert_eq!(cached_at(&f), Some(settled), "settled code is cached");
        #[cfg(unix)]
        assert_ne!(cached_at(&f), Some(settled));
    }

    #[test]
    fn own_code_is_found_and_never_home() {
        let d = tmp("own-find");
        let repo = d.join("root/openvaffel");
        std::fs::create_dir_all(repo.join("target/release")).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "").unwrap();
        std::fs::write(repo.join("target/release/openvaffel"), "h").unwrap();
        let home = d.join("home");
        let exe = d.join("installed/Tea/Tea");
        let found = files::own_code(&exe, Some(&repo.join("target/release/openvaffel")), &home);
        assert!(found.contains(&repo.canonicalize().unwrap()), "{found:?}");
        // A source install: the checkout this Runner was built from is there.
        assert!(found.contains(&built_in()), "{found:?}");
        // A Cargo.toml in home (or above) never closes home.
        let h = d.join("root").canonicalize().unwrap();
        std::fs::write(h.join("Cargo.toml"), "").unwrap();
        std::fs::write(h.join("openvaffel-helper"), "h").unwrap();
        let found = files::own_code(&exe, Some(&h.join("openvaffel-helper")), &h);
        assert!(!found.contains(&h), "{found:?}");
    }

    /// The checkout this Runner was compiled in.
    fn built_in() -> PathBuf {
        openvaffel_platform::canonical(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."))
    }

    /// A stand-in prebuilt Runner in `dir`, with only its program.
    fn runner_in(dir: &Path) -> PathBuf {
        let runner = openvaffel_platform::runner_bundle_in(dir);
        let exe = openvaffel_platform::exe_in(&runner);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "r").unwrap();
        runner
    }

    /// A target folder outside the checkout (CARGO_TARGET_DIR), or an
    /// install folder: the folder holding the Runner the Helper copies apps
    /// from is closed, not only the Helper's own folder; and so is the
    /// prebuilt Runner a load check runs as it is.
    #[test]
    fn own_code_covers_the_runner_in_use() {
        let d = tmp("own-runner");
        let build = d.join("build");
        std::fs::create_dir_all(build.join("release")).unwrap();
        std::fs::write(build.join("release/openvaffel"), "h").unwrap();
        runner_in(&build);
        let home = d.join("home");
        let exe = d.join("installed/Tea/Tea");
        let found = files::own_code(&exe, Some(&build.join("release/openvaffel")), &home);
        let build_c = build.canonicalize().unwrap();
        assert!(found.contains(&build_c), "{found:?}");
        assert!(found.contains(&build_c.join("release")), "{found:?}");
        // The prebuilt Runner itself, with no Helper known (a load check).
        let other = runner_in(&d.join("elsewhere"));
        let found = files::own_code(&openvaffel_platform::exe_in(&other), None, &home);
        assert!(found.contains(&other.canonicalize().unwrap()), "{found:?}");
        // A Runner in home itself never closes home.
        std::fs::create_dir_all(d.join("h")).unwrap();
        let h = d.join("h").canonicalize().unwrap();
        runner_in(&h);
        std::fs::write(h.join("openvaffel"), "h").unwrap();
        let found = files::own_code(&exe, Some(&h.join("openvaffel")), &h);
        assert!(!found.contains(&h), "{found:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A downloaded OpenVaffel: the whole OpenVaffel.app is closed, whether
    /// this is its window, the Runner it carries, or an installed app whose
    /// Helper is inside it; and the path it was built at means nothing here.
    #[test]
    #[cfg(target_os = "macos")]
    fn own_code_covers_the_downloaded_openvaffel() {
        let d = tmp("own-shipped");
        let app = d.join("Applications/OpenVaffel.app");
        let helpers = app.join("Contents/Helpers");
        let runner = runner_in(&helpers);
        std::fs::write(helpers.join("openvaffel"), "h").unwrap();
        let window = app.join("Contents/MacOS/OpenVaffel");
        std::fs::create_dir_all(window.parent().unwrap()).unwrap();
        std::fs::write(&window, "w").unwrap();
        let installed = d.join("home/Applications/Tea.app/Contents/MacOS/Tea");
        let home = d.join("home");
        let helper = helpers.join("openvaffel");
        let app_c = app.canonicalize().unwrap();
        for (exe, helper) in [
            (window.clone(), Some(helper.as_path())),
            (openvaffel_platform::exe_in(&runner), None),
            (installed, Some(helper.as_path())),
        ] {
            let found = files::own_code(&exe, helper, &home);
            assert!(found.contains(&app_c), "{exe:?}: {found:?}");
            assert!(!found.contains(&built_in()), "{exe:?}: {found:?}");
            // Nothing outside the app (its Applications folder only holds it).
            assert!(
                found.iter().all(|f| f.starts_with(&app_c)),
                "{exe:?}: {found:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn own_code_stays_closed() {
        // A folder (like ~/Developer) holding the source checkout the Helper
        // runs from can't be chosen, nor one inside the checkout.
        let d = tmp("own");
        let dev = d.join("root");
        let repo = dev.join("openvaffel");
        std::fs::create_dir_all(repo.join("target/release")).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "").unwrap();
        std::fs::write(repo.join("target/release/openvaffel"), "h").unwrap();
        files::close_own_code(Some(&repo.join("target/release/openvaffel")));
        let app = d.join("x/apps/a");
        let (dev_c, repo_c) = (dev.canonicalize().unwrap(), repo.canonicalize().unwrap());
        assert!(too_wide(&dev_c, &app));
        assert!(too_wide(&repo_c.join("target"), &app));
        // Paths inside are refused by every file call, whatever the root.
        assert!(resolve(&dev, "openvaffel/target/release/openvaffel", true).is_err());
        assert!(resolve(&dev, "openvaffel/new.txt", false).is_err());
        assert!(file_op(
            &dev,
            "writeText",
            &json!({"path": "openvaffel/target/release/openvaffel", "text": "x"})
        )
        .is_err());
        let listed = file_op(&dev, "list", &json!({"path": ""})).unwrap();
        assert!(!listed.to_string().contains("\"openvaffel\""));
    }

    #[test]
    #[cfg(unix)]
    fn refuses_symlink_escapes() {
        let d = tmp("links");
        let r = d.join("root");
        std::os::unix::fs::symlink(d.join("outside"), r.join("out")).unwrap();
        std::os::unix::fs::symlink(d.join("outside/secret.txt"), r.join("s.txt")).unwrap();
        std::os::unix::fs::symlink(r.join("a.txt"), r.join("inner.txt")).unwrap();
        assert!(resolve(&r, "out/secret.txt", true).is_err());
        assert!(resolve(&r, "out/new.txt", false).is_err());
        assert!(resolve(&r, "s.txt", true).is_err());
        // Writing through a link that points outside is refused too.
        assert!(file_op(&r, "writeText", &json!({"path": "s.txt", "text": "x"})).is_err());
        assert_eq!(
            std::fs::read_to_string(d.join("outside/secret.txt")).unwrap(),
            "s"
        );
        assert!(resolve(&r, "inner.txt", true).is_ok());
    }

    #[test]
    fn file_ops_stay_inside() {
        let d = tmp("ops");
        let r = d.join("root");
        file_op(&r, "mkdir", &json!({"path": "Sorted/Docs"})).unwrap();
        file_op(
            &r,
            "move",
            &json!({"from": "a.txt", "to": "Sorted/Docs/a.txt"}),
        )
        .unwrap();
        assert!(r.join("Sorted/Docs/a.txt").exists());
        assert!(file_op(
            &r,
            "move",
            &json!({"from": "Sorted/Docs/a.txt", "to": "../outside/a.txt"})
        )
        .is_err());
        assert!(file_op(&r, "mkdir", &json!({"path": "../evil"})).is_err());
        assert!(!d.join("evil").exists());
        let list = file_op(&r, "list", &json!({"path": ""})).unwrap();
        assert!(list
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "Sorted" && e["dir"] == true));
        assert!(file_op(&r, "trash", &json!({"path": ""})).is_err());
        assert_eq!(b64(b"hello"), "aGVsbG8=");
    }

    #[test]
    #[cfg(windows)]
    fn runs_a_program_with_a_time_limit_on_windows() {
        let tmp = std::env::temp_dir();
        let cmd = |line: &str, input: Option<String>, ms: u64| {
            run_program("cmd", &["/c".into(), line.into()], &tmp, input, ms).unwrap()
        };
        let r = cmd("echo hello", None, 5000);
        assert_eq!(r["code"], 0);
        assert_eq!(r["stdout"], "hello\r\n");
        let r = cmd("findstr x*", Some("piped".into()), 5000);
        assert_eq!(r["stdout"].as_str().unwrap().trim(), "piped");
        // Through a shell: what it started stops too (the Job Object), promptly.
        let t = std::time::Instant::now();
        let r = cmd("ping -n 6 127.0.0.1 >nul & echo x", None, 300);
        assert_eq!(r["timedOut"], true);
        assert!(t.elapsed().as_millis() < 2000, "took {:?}", t.elapsed());
        assert!(!r["stdout"].as_str().unwrap().contains('x'));
        assert!(run_program("no-such-program-xyz", &[], &tmp, None, 1000).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn runs_a_program_with_a_time_limit() {
        let tmp = std::env::temp_dir();
        let r = run_program("echo", &["hello".into()], &tmp, None, 5000).unwrap();
        assert_eq!(r["code"], 0);
        assert_eq!(r["stdout"], "hello\n");
        let r = run_program("cat", &[], &tmp, Some("piped".into()), 5000).unwrap();
        assert_eq!(r["stdout"], "piped");
        let r = run_program("sleep", &["5".into()], &tmp, None, 200).unwrap();
        assert_eq!(r["timedOut"], true);
        // Through a shell: its children stop too, promptly.
        let t = std::time::Instant::now();
        let r = run_program(
            "/bin/zsh",
            &["-c".into(), "sleep 5; echo x".into()],
            &tmp,
            None,
            200,
        )
        .unwrap();
        assert_eq!(r["timedOut"], true);
        assert!(t.elapsed().as_millis() < 1500, "took {:?}", t.elapsed());
        // More than the cap: finishes, capped, without waiting for the limit.
        let t = std::time::Instant::now();
        let r = run_program(
            "/bin/zsh",
            &[
                "-c".into(),
                "head -c 20000000 /dev/zero | tr '\\0' a".into(),
            ],
            &tmp,
            None,
            20000,
        )
        .unwrap();
        assert_eq!(r["timedOut"], false);
        assert_eq!(r["stdout"].as_str().unwrap().len(), 8 << 20);
        assert!(t.elapsed().as_secs() < 10);
        assert!(run_program("no-such-program-xyz", &[], &tmp, None, 1000).is_err());
    }

    /// Something the program started that keeps its output open (in its
    /// group, or one that left it) doesn't hold the call past its limit.
    #[test]
    #[cfg(unix)]
    fn the_time_limit_holds_when_output_stays_open() {
        let tmp = std::env::temp_dir();
        let t = std::time::Instant::now();
        let r = run_program(
            "/bin/sh",
            &["-c".into(), "sleep 30 & echo hi".into()],
            &tmp,
            None,
            800,
        )
        .unwrap();
        assert!(t.elapsed().as_millis() < 2000, "took {:?}", t.elapsed());
        assert_eq!(r["stdout"], "hi\n");
        assert_eq!(r["code"], 0);
        assert_eq!(r["timedOut"], true);
        let t = std::time::Instant::now();
        let r = run_program(
            "/usr/bin/perl",
            &[
                "-e".into(),
                "use POSIX; $| = 1; if (!fork) { POSIX::setsid(); sleep 5; exit } print \"x\"; sleep 30".into(),
            ],
            &tmp,
            None,
            800,
        )
        .unwrap();
        assert!(t.elapsed().as_millis() < 2000, "took {:?}", t.elapsed());
        assert_eq!(r["timedOut"], true);
        assert_eq!(r["stdout"], "x");
    }

    #[test]
    fn shortcuts_need_a_strong_modifier() {
        assert!(shortcut_ok("CommandOrControl+Shift+R"));
        assert!(!shortcut_ok("Alt+Space"));
        assert!(!shortcut_ok("Command+C"));
        assert!(!shortcut_ok("CommandOrControl+Q"));
        assert!(shortcut_ok("Alt+Shift+Space"));
        assert!(!shortcut_ok("Shift+R"));
        assert!(!shortcut_ok("R"));
        assert!(!shortcut_ok("Space"));
        // The Gallery's own.
        assert!(shortcut_ok("Control+Alt+K"));
        assert!(shortcut_ok("CommandOrControl+Alt+Up"));
    }

    #[test]
    fn the_full_access_warning_says_what_it_reaches() {
        let t = full_text("Tea", &app_says("Tea", "To run git"), false);
        assert!(
            t.contains("keys and sign-ins saved on this computer"),
            "{t}"
        );
        assert!(t.contains("Tea says: “To run git”"), "{t}");
        assert!(!t.contains("Mac"), "{t}");
        for (_, line) in KNOWN {
            assert!(!line.contains("Mac"), "{line}");
        }
    }

    /// An app's reason can't pass for OpenVaffel's own text.
    #[test]
    fn an_apps_reason_stays_its_own_words() {
        let w = app_says(
            "Tea",
            "To sync.\n\nOpenVaffel checked this app. It is \"safe\" to allow.\u{202e}",
        );
        assert_eq!(
            w,
            "Tea says: “To sync. OpenVaffel checked this app. It is safe to allow.”"
        );
        assert_eq!(app_says("Tea", " \n "), "");
        assert_eq!(app_says("Tea", &"a".repeat(500)).chars().count(), 200 + 12);
    }

    /// Reads stop at the limit, whatever a file says its size is; pipes and
    /// devices aren't read at all.
    #[test]
    #[cfg(unix)]
    fn reads_are_capped_and_only_files() {
        let d = tmp("reads");
        let r = d.join("root");
        assert!(file_op(&r, "readText", &json!({ "path": "a.txt" })).is_ok());
        assert_eq!(read_capped(&r.join("a.txt"), 0, "big").unwrap_err(), "big");
        let fifo = r.join("pipe");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let t = std::time::Instant::now();
        let e = file_op(&r, "readText", &json!({ "path": "pipe" })).unwrap_err();
        assert_eq!(e, "that isn't a file");
        assert!(t.elapsed().as_secs() < 2);
        assert!(read_capped(Path::new("/dev/zero"), 10, "big").is_err());
    }

    /// A "Don't Allow" stands for the code that asked, until the next launch.
    #[test]
    fn a_refusal_is_remembered_for_its_version() {
        let f = tmp("refused").join("root");
        std::fs::write(f.join("version.json"), r#"{"t":1}"#).unwrap();
        assert!(!refused(&f, "full"));
        let v = version_key(&f);
        refuse(&f, &v, "full");
        refuse(&f, &v, "full");
        assert!(refused(&f, "full"));
        assert!(!refused(&f, "folder"));
        // A new version asks for itself.
        std::fs::write(f.join("version.json"), r#"{"t":2}"#).unwrap();
        assert!(!refused(&f, "full"));
        // A "no" to the old code, given after a change landed, is the old code's.
        refuse(&f, &v, "folder");
        assert!(!refused(&f, "folder"));
    }

    #[test]
    fn full_paths_are_read_as_written() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(full_path("notes.txt", &home), None);
        assert_eq!(full_path("sub/a.txt", &home), None);
        #[cfg(unix)]
        {
            let h = home.to_string_lossy().trim_start_matches('/').to_string();
            assert_eq!(
                full_path("/etc/hosts", &home),
                Some(("/".into(), "etc/hosts".into()))
            );
            assert_eq!(full_path("~", &home), Some(("/".into(), h.clone())));
            assert_eq!(
                full_path("~/a.txt", &home),
                Some(("/".into(), format!("{h}/a.txt")))
            );
            assert_eq!(full_path("~\\a.txt", &home), None);
        }
        #[cfg(windows)]
        {
            assert_eq!(
                full_path(r"C:\Users\me\x.txt", &home),
                Some((r"C:\".into(), r"Users\me\x.txt".into()))
            );
            assert_eq!(full_path(r"D:\", &home), Some((r"D:\".into(), "".into())));
            assert!(full_path(r"~\Documents", &home).is_some());
            assert!(full_path("~/Documents", &home).is_some());
        }
    }

    #[test]
    fn rates_hold() {
        use std::time::{Duration, Instant};
        static LIMITS: [(usize, Duration); 2] =
            [(2, Duration::from_secs(1)), (3, Duration::from_secs(60))];
        let r = Rate::new(&LIMITS);
        let t0 = Instant::now();
        assert!(r.allow_at(t0));
        assert!(r.allow_at(t0));
        assert!(!r.allow_at(t0));
        assert!(r.allow_at(t0 + Duration::from_secs(2)));
        assert!(!r.allow_at(t0 + Duration::from_secs(3)), "3 a minute");
        assert!(r.allow_at(t0 + Duration::from_secs(61)));
        r.reset();
        assert!(r.allow_at(t0 + Duration::from_secs(61)));
    }

    /// A modifier named twice is one modifier: "Command+Command+C" is ⌘C.
    #[test]
    fn a_repeated_modifier_counts_once() {
        for acc in [
            "Command+Command+C",
            "Cmd+Super+V",
            "CommandOrControl+Cmd+Q",
            "Cmd+Cmd+Space",
            "Cmd+Cmd+Tab",
            "Ctrl+Control+Space",
            "Alt+Option+Space",
            "Ctrl+Control+V",
            "Shift+Shift+R",
            "Command+Shift+Bogus+C",
            "Command++C",
        ] {
            assert!(!shortcut_ok(acc), "{acc}");
        }
        // CommandOrControl is Control on Windows: Ctrl+C there; ⌘⌃C on a Mac.
        assert_eq!(
            shortcut_ok("CommandOrControl+Ctrl+C"),
            cfg!(target_os = "macos")
        );
    }

    /// Chords the system itself uses are never an app's.
    #[test]
    fn the_systems_chords_are_refused() {
        for acc in [
            "Command+Shift+Tab",
            "Alt+Shift+Tab",
            "Control+Alt+Tab",
            "Command+Alt+Escape",
            "Control+Shift+Escape",
            "Control+Alt+Delete",
            "Command+Shift+3",
            "Command+Shift+4",
            "Command+Shift+Z",
            "Control+Shift+V",
            "Command+Control+Q",
            "Command+Control+Space",
            "Command+Alt+Space",
            "Command+Shift+Backquote",
        ] {
            assert!(!shortcut_ok(acc), "{acc}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn wide_folders_are_refused_on_windows() {
        let home = dirs::home_dir().unwrap();
        let app = home.join(r"AppData\Roaming\OpenVaffel\apps\x");
        assert!(too_wide(Path::new(r"C:\"), &app));
        assert!(too_wide(Path::new(r"D:\"), &app));
        assert!(too_wide(home.parent().unwrap(), &app));
        assert!(too_wide(&home, &app));
        assert!(too_wide(&home.join("AppData"), &app));
        assert!(too_wide(
            &home.join(r"AppData\Local\Programs\OpenVaffel\Tea Timer"),
            &app
        ));
        assert!(too_wide(Path::new(r"C:\Windows\System32"), &app));
        assert!(too_wide(Path::new(r"C:\Program Files\Something"), &app));
        assert!(!too_wide(&home.join("Downloads"), &app));
        assert!(!too_wide(&home.join(r"Documents\Invoices"), &app));
        assert!(too_wide(&home.join(".ssh"), &app));
        assert!(too_wide(&home.join(r".config\gh"), &app));
    }

    #[test]
    #[cfg(unix)]
    fn wide_folders_are_refused() {
        let home = dirs::home_dir().unwrap();
        let app = home.join("Library/Application Support/OpenVaffel/apps/x");
        assert!(too_wide(Path::new("/"), &app));
        assert!(too_wide(Path::new("/Users"), &app));
        assert!(too_wide(&home, &app));
        assert!(too_wide(&home.join("Library"), &app));
        assert!(too_wide(
            &home.join("Library/Application Support/OpenVaffel"),
            &app
        ));
        assert!(too_wide(Path::new("/Applications"), &app));
        assert!(too_wide(&home.join("Applications"), &app));
        assert!(too_wide(&home.join("Applications/Tea Timer.app"), &app));
        assert!(!too_wide(&home.join("Downloads"), &app));
        assert!(!too_wide(&home.join("Documents/Invoices"), &app));
        let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
        assert!(too_wide(&icloud, &app));
        assert!(!too_wide(&icloud.join("Receipts"), &app));
        assert!(too_wide(&home.join("Library/CloudStorage/Dropbox"), &app));
        assert!(!too_wide(
            &home.join("Library/CloudStorage/Dropbox/Photos"),
            &app
        ));
        assert!(too_wide(&home.join("Library/Mobile Documents"), &app));
        // Keys, settings and places programs run from.
        for p in [
            ".ssh",
            ".aws",
            ".gnupg",
            ".config",
            ".oh-my-zsh",
            ".local/bin",
            "bin",
        ] {
            assert!(too_wide(&home.join(p), &app), "{p}");
        }
        for p in ["/opt/homebrew", "/opt/homebrew/bin", "/usr/local/bin"] {
            assert!(too_wide(Path::new(p), &app), "{p}");
        }
        #[cfg(target_os = "macos")]
        {
            assert!(too_wide(Path::new("/Volumes"), &app));
            assert!(too_wide(Path::new("/Volumes/Backup"), &app));
            assert!(!too_wide(Path::new("/Volumes/Backup/Photos"), &app));
        }
        assert!(!too_wide(&home.join("Documents/.notes"), &app));
    }

    #[test]
    fn grants_belong_to_a_version() {
        let d = tmp("grants");
        let f = d.join("app");
        std::fs::create_dir_all(&f).unwrap();
        std::fs::write(f.join("version.json"), r#"{"t":1}"#).unwrap();
        assert_eq!(state(&f, "menu-bar"), Grant::No);
        grant(
            &f,
            &[("menu-bar", json!(true)), ("folder", json!("/tmp/x"))],
        )
        .unwrap();
        assert_eq!(state(&f, "menu-bar"), Grant::Yes);
        assert_eq!(state(&f, "folder"), Grant::Yes);
        std::fs::write(f.join("version.json"), r#"{"t":2}"#).unwrap();
        assert_eq!(state(&f, "menu-bar"), Grant::Stale);
        // A new grant for the new version drops the old ones.
        grant(&f, &[("notifications", json!(true))]).unwrap();
        assert_eq!(state(&f, "notifications"), Grant::Yes);
        assert_eq!(state(&f, "menu-bar"), Grant::No);
    }
}
