//! Updating OpenVaffel itself (docs/updates.md), as the Helper does it: the
//! check now and then, what OpenVaffel's window is told, Restart, and
//! `openvaffel update-apply`, the short process that installs.

use std::path::Path;
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Result};
use openvaffel_core::paths;
use openvaffel_core::update::{self, Updater, MAX_ATTEMPTS};
use openvaffel_platform::update::{self as install, Place};
use serde_json::{json, Value};

/// Where the website offers the download, for when updating doesn't work.
pub const DOWNLOAD_PAGE: &str = "https://openvaffel.com";

/// Where this OpenVaffel is, for updates. Found once per process: it runs
/// codesign on a Mac, and a Helper doesn't move.
fn place() -> &'static Place {
    static PLACE: OnceLock<Place> = OnceLock::new();
    PLACE.get_or_init(install::place)
}

/// The updater, if this OpenVaffel updates itself at all (an update key is
/// compiled in, it's the person's own setup, and it's a downloaded one).
fn updater() -> Option<Updater> {
    if *place() == Place::NotUpdated {
        return None;
    }
    Updater::for_this()
}

/// For the Helper's loop: tidies, then checks if it's time (and checks are
/// on), downloading the update when it can be installed here. Never fails:
/// no network or a bad release is a line in the log.
pub fn tick() {
    let Some(u) = updater() else {
        return;
    };
    // Everything under the lock: another Helper, or an install, waits.
    let Ok(Some(_lock)) = u.lock() else {
        return;
    };
    if let Place::Here(here) = place() {
        install::tidy(here);
    }
    u.tidy_locked();
    if !update::auto_checks(&paths::root()) {
        return;
    }
    if !u.state().due(update::now()) {
        return;
    }
    if let Err(e) = check_locked(&u) {
        eprintln!("checking for an update: {e}");
    }
}

/// Asks GitHub now, with the lock held, and notes when and what it found;
/// downloads the update when it can be installed here.
fn check_locked(u: &Updater) -> Result<()> {
    let at = update::now();
    let mut state = u.state();
    state.tried = at;
    let _ = u.save_state(&state);
    let download = matches!(place(), Place::Here(_));
    let newest = u.check(&update::Web::default(), download)?;
    let mut state = u.state();
    state.checked = at;
    state.newest = newest.map(|v| v.to_string());
    let _ = u.save_state(&state);
    Ok(())
}

/// "Check now", from OpenVaffel's window: asks GitHub at once, whether or
/// not the daily check is on, and answers as `status` does.
pub fn check_now() -> Result<Value> {
    let u = updater().ok_or_else(|| anyhow!("This OpenVaffel doesn't update itself."))?;
    let lock = u
        .lock()?
        .ok_or_else(|| anyhow!("OpenVaffel is checking already. Try again in a moment."))?;
    if let Place::Here(here) = place() {
        install::tidy(here);
    }
    u.tidy_locked();
    let checked = check_locked(&u);
    drop(lock);
    if let Err(e) = checked {
        eprintln!("checking for an update: {e:#}");
        bail!("OpenVaffel couldn't check for updates. Try again later.");
    }
    Ok(status())
}

/// What OpenVaffel's window shows about updates:
/// - `updates`: whether this OpenVaffel updates itself (the setting shows);
/// - `auto`: whether it checks by itself;
/// - `ready`: a version that's downloaded and checked, for Restart;
/// - `failed` / `why`: a version that didn't install `MAX_ATTEMPTS` times;
/// - `blocked`: a newer version, and why it can't be installed here;
/// - `setup_failed`: Setup put this version in place, but setting up its
///   window failed (Windows), and why.
pub fn status() -> Value {
    let auto = update::auto_checks(&paths::root());
    let Some(u) = updater() else {
        return json!({ "updates": false, "auto": auto });
    };
    let mut out = json!({ "updates": true, "auto": auto, "page": DOWNLOAD_PAGE });
    if let Some(why) = u.setup_failed() {
        out["setup_failed"] = json!(why);
    }
    let state = u.state();
    match place() {
        Place::Here(_) => {
            if let Some(s) = staged_for_status(&u) {
                let version = s.version.to_string();
                let tried = state.attempts.get(&version).cloned().unwrap_or_default();
                if tried.count >= MAX_ATTEMPTS {
                    out["failed"] = json!(version);
                } else {
                    out["ready"] = json!(version);
                }
                if !tried.why.is_empty() {
                    out["why"] = json!(tried.why);
                }
            }
        }
        Place::Blocked(why) => {
            let newer = state
                .newest
                .as_deref()
                .and_then(update::release_version)
                .filter(|v| *v > u.current);
            if let Some(v) = newer {
                out["blocked"] = json!(why);
                out["version"] = json!(v.to_string());
            }
        }
        Place::NotUpdated => {}
    }
    out
}

/// `u.staged()` for `status`, which the window asks every two minutes:
/// checked again (signature and the whole file's hash) only when a file in
/// the version folders changed (name, size, time or inode). Restart and
/// installing always check afresh.
fn staged_for_status(u: &Updater) -> Option<update::Staged> {
    type Seen = (Vec<(String, u64, i128, u64)>, Option<update::Staged>);
    static SEEN: std::sync::Mutex<Option<Seen>> = std::sync::Mutex::new(None);
    let now = files_of(&u.dir);
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((files, staged)) = seen.as_ref() {
        if *files == now {
            return staged.clone();
        }
    }
    let staged = u.staged();
    *seen = Some((now, staged.clone()));
    staged
}

/// Every file one level inside `dir`'s folders: its path, size, change time
/// and inode.
fn files_of(dir: &Path) -> Vec<(String, u64, i128, u64)> {
    let mut out = Vec::new();
    for folder in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(folder.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let Ok(m) = std::fs::symlink_metadata(f.path()) else {
                continue;
            };
            let changed = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(-1, |d| d.as_nanos() as i128);
            #[cfg(unix)]
            let ino = std::os::unix::fs::MetadataExt::ino(&m);
            #[cfg(not(unix))]
            let ino = 0;
            out.push((f.path().display().to_string(), m.len(), changed, ino));
        }
    }
    out.sort();
    out
}

/// Turns the daily check on or off.
pub fn set_auto(on: bool) -> Result<Value> {
    update::set_auto_checks(&paths::root(), on)?;
    Ok(status())
}

/// Restart, from OpenVaffel's window (process `window`): checks the staged
/// update and starts `update-apply`, which installs it once the window has
/// closed. The window quits when this answers.
pub fn restart(window: Option<u32>) -> Result<Value> {
    let u = updater().ok_or_else(|| anyhow!("This OpenVaffel doesn't update itself."))?;
    let here = match place() {
        Place::Here(here) => here,
        Place::Blocked(why) => bail!("{why}"),
        Place::NotUpdated => bail!("This OpenVaffel doesn't update itself."),
    };
    let staged = u
        .staged()
        .ok_or_else(|| anyhow!("The update isn't ready yet. Try again later."))?;
    let version = staged.version.to_string();
    if u.state()
        .attempts
        .get(&version)
        .is_some_and(|a| a.count >= MAX_ATTEMPTS)
    {
        bail!("The update didn't install. Get the new version from openvaffel.com.");
    }
    let mut args = vec!["update-apply".to_string()];
    if let Some(pid) = window {
        args.push(pid.to_string());
    }
    // Its own log, beside the update (the Helper's is nowhere), kept short.
    let log_path = u.dir.join("apply.log");
    let long = std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 1 << 20);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!long)
        .truncate(long)
        .open(&log_path)
        .map_err(|_| anyhow!("OpenVaffel couldn't start the update."))?;
    // Responsible for itself on a Mac, not the app that started the Helper.
    install::spawn_installer(&std::env::current_exe()?, &args, log)
        .map_err(|_| anyhow!("OpenVaffel couldn't start the update."))?;
    Ok(json!({ "restarting": true, "version": version, "app": here }))
}

/// `openvaffel update-apply [<window pid>]`: installs the staged update,
/// then opens OpenVaffel (the new one, or the old one if it failed).
pub fn apply(window: Option<u32>) -> Result<()> {
    // Where it is, found again by this process (the app may have moved).
    let Place::Here(here) = place().clone() else {
        bail!("this OpenVaffel can't be updated where it is");
    };
    let result = updater()
        .ok_or_else(|| anyhow!("this OpenVaffel doesn't update itself"))
        .and_then(|u| apply_locked(&u, &here, window));
    if let Err(e) = &result {
        eprintln!("the update didn't install: {e:#}");
    }
    // The window has quit: it opens again, new or old, whatever happened.
    // On Windows Setup opens it once it's done.
    if cfg!(target_os = "macos") || result.is_err() {
        if let Err(e) = openvaffel_platform::launch(&install::window_of(&here), false) {
            eprintln!("couldn't open OpenVaffel again: {e}");
        }
    }
    result
}

fn apply_locked(u: &Updater, here: &Path, window: Option<u32>) -> Result<()> {
    // A check or a tidy holds the lock for a moment; a download longer.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let _lock = loop {
        if let Some(lock) = u.lock()? {
            break lock;
        }
        if std::time::Instant::now() >= deadline {
            bail!("an update is being fetched or installed already");
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    };
    let staged = u.staged().ok_or_else(|| anyhow!("no update is ready"))?;
    let version = staged.version.to_string();
    if u.state()
        .attempts
        .get(&version)
        .is_some_and(|a| a.count >= MAX_ATTEMPTS)
    {
        bail!("it failed {MAX_ATTEMPTS} times already");
    }
    // A second Restart that waited for the lock: the first installed it.
    if install::installed_version(here).as_deref() == Some(version.as_str()) {
        eprintln!("{version} is installed already");
        return Ok(());
    }
    let manifest = staged.manifest.clone();
    if cfg!(windows) {
        // Setup outlives this process: whether it finished is seen later.
        u.record_installing(&version)?;
    }
    let result = install::install(here, &staged.payload, &version, window, &|f| {
        update::check_payload(f, &manifest)
    });
    match &result {
        // Not a failed install: tried again at the next Restart.
        Err(e) if e.to_string() == install::STILL_OPEN => u.clear_installing(),
        // With its cause ("putting the new OpenVaffel in place: Operation
        // not permitted"), not only the step.
        Err(e) => u.record_failure(&version, &format!("{e:#}")),
        Ok(()) => {}
    }
    result
}

/// `openvaffel update-verify <manifest> <signature> <file>`, for the release
/// scripts: whether a manifest they just signed is signed with the key
/// compiled into this build, is for this build's version, and describes
/// `file`. A release signed with any other key can't go out.
pub fn verify_release(manifest: &Path, signature: &Path, file: &Path) -> Result<()> {
    let key = update::public_key()
        .ok_or_else(|| anyhow!("no update key is compiled in (core/update-key.pub)"))?;
    let bytes = std::fs::read(manifest)?;
    let m: update::Manifest = serde_json::from_slice(&bytes)?;
    let platform = match m.platform.as_str() {
        "mac" => update::Platform::Mac,
        "windows" => update::Platform::Windows,
        other => bail!("no such platform: {other}"),
    };
    let m = update::verify_manifest(
        key,
        &bytes,
        &std::fs::read(signature)?,
        platform,
        &update::Version::new(0, 0, 0),
    )?;
    let own = update::current().ok_or_else(|| anyhow!("this build has no release version"))?;
    if m.release() != Some(own.clone()) {
        bail!("the manifest is for {}, this build is {own}", m.version);
    }
    update::check_payload(&mut std::fs::File::open(file)?, &m)?;
    eprintln!("{} {} is signed with the update key.", m.file, m.version);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::files_of;

    #[test]
    fn a_changed_or_new_file_in_a_version_folder_is_seen() {
        let dir = std::env::temp_dir().join(format!("ov-seen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("0.2.0")).unwrap();
        std::fs::write(dir.join("0.2.0/OpenVaffel-mac.zip"), b"app").unwrap();
        let first = files_of(&dir);
        assert_eq!(first.len(), 1);
        assert_eq!(files_of(&dir), first);
        std::fs::write(dir.join("0.2.0/OpenVaffel-mac.zip"), b"other app").unwrap();
        assert_ne!(files_of(&dir), first);
        let second = files_of(&dir);
        std::fs::write(dir.join("0.2.0/manifest.json"), b"{}").unwrap();
        assert_ne!(files_of(&dir), second);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
