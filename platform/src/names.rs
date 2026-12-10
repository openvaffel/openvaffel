//! The product's names on disk and in the environment, and what carries over
//! from before the rename (OpenAs). Old names are read, never written: the
//! data folder moves once, old settings variables still work, and copies
//! installed before the rename are still known by their old id.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The data folder's name, in the system's app data folder.
pub const DATA_DIR: &str = "OpenVaffel";
/// The data folder before the rename; moved to `DATA_DIR` once.
pub const OLD_DATA_DIR: &str = "OpenAs";
/// Installed apps' bundle ids (Launch Services, notifications, the taskbar).
pub const ID_PREFIX: &str = "com.openvaffel.";
/// The id prefix of copies installed before the rename.
pub const OLD_ID_PREFIX: &str = "app.openas.";
/// The prebuilt Runner's own id, now and before the rename.
pub const RUNNER_IDS: [&str; 2] = ["com.openvaffel.runner", "app.openas.runner"];

/// The scheme of links that open in OpenVaffel (`openvaffel://explore/…`).
pub const LINK_SCHEME: &str = "openvaffel";
/// Where a link's words wait in an app's folder for its change box (beside
/// `app/`, so they are neither served nor part of the code).
pub const PREFILL_FILE: &str = "prefill.txt";

const ENV_PREFIX: &str = "OPENVAFFEL_";
const OLD_ENV_PREFIX: &str = "OPENAS_";

/// A setting from the environment: `OPENVAFFEL_<name>`, or `OPENAS_<name>`
/// as it was called before the rename.
pub fn env(name: &str) -> Option<String> {
    env_from(name, |k| std::env::var(k).ok())
}

/// `env` in the shape of `std::env::var`, for the places that read settings.
pub fn var(name: &str) -> Result<String, std::env::VarError> {
    env(name).ok_or(std::env::VarError::NotPresent)
}

fn env_from(name: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    get(&format!("{ENV_PREFIX}{name}")).or_else(|| get(&format!("{OLD_ENV_PREFIX}{name}")))
}

/// An environment variable's name as it is spelt now (`OPENAS_ROOT` ->
/// `OPENVAFFEL_ROOT`), for settings carried in copies installed before.
pub fn current_env_name(var: &str) -> String {
    match var.strip_prefix(OLD_ENV_PREFIX) {
        Some(rest) => format!("{ENV_PREFIX}{rest}"),
        None => var.to_string(),
    }
}

/// Whether a bundle id is one OpenVaffel gave, now or before the rename.
pub fn is_our_id(id: &str) -> bool {
    id.starts_with(ID_PREFIX) || id.starts_with(OLD_ID_PREFIX)
}

/// The system's app data folder (Application Support on a Mac, Roaming
/// AppData on Windows).
fn data_base() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Where everything lives: `OPENVAFFEL_ROOT` (or `OPENAS_ROOT`) when set,
/// else the OpenVaffel folder in the app data folder. The first time the
/// default is used, an OpenAs folder from before the rename moves there
/// (see `move_old_root`); a set root is never moved.
pub fn data_root() -> PathBuf {
    if let Some(r) = env("ROOT") {
        return PathBuf::from(r);
    }
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let base = data_base();
        move_old_root(&base.join(OLD_DATA_DIR), &base.join(DATA_DIR))
    })
    .clone()
}

/// Where files for the share sheet are written in a setup's `root`
/// (`<root>/sharing/<one per share>/<Name>.vaffel`): OpenVaffel's own, so
/// the share sheet shows only files from here.
pub fn sharing_dir(root: &Path) -> PathBuf {
    root.join("sharing")
}

/// The manager's own folder in the setup (`<root>/manager`): the OpenVaffel
/// window is an app like the others, kept apart from them.
pub fn manager_folder() -> PathBuf {
    data_root().join("manager")
}

/// Moves the data folder from before the rename (`old`) to `new`, once, and
/// returns the folder to use:
/// - `new` exists (moved before, or both exist): `new`, nothing touched;
/// - only `old` exists: renamed to `new` in one step, with a link left at
///   `old` so copies installed before the rename (which still look there)
///   find their data; one line goes to the log;
/// - the rename fails: `old`, so nothing seems lost (it's tried again next
///   time); creating an empty `new` would hide the data for good;
/// - neither exists: `new` (a first start).
pub fn move_old_root(old: &Path, new: &Path) -> PathBuf {
    if new.symlink_metadata().is_ok() {
        return new.to_path_buf();
    }
    if !old.is_dir() {
        return new.to_path_buf();
    }
    match std::fs::rename(old, new) {
        Ok(()) => {
            eprintln!(
                "Moved your apps and settings from {} to {}",
                old.display(),
                new.display()
            );
            leave_link(old, new);
            new.to_path_buf()
        }
        // Another process moved it at the same moment.
        Err(_) if new.is_dir() => new.to_path_buf(),
        Err(e) => {
            eprintln!(
                "Couldn't move {} to {} ({e}); using it where it is for now",
                old.display(),
                new.display()
            );
            old.to_path_buf()
        }
    }
}

/// A link at the old place to the new one, for copies installed before the
/// rename. Best effort: without it those copies need `openvaffel reinstall`.
fn leave_link(old: &Path, new: &Path) {
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(new, old);
    // A directory junction needs no admin rights (a symbolic link does).
    #[cfg(windows)]
    let _ = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(old)
        .arg(new)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// An app folder recorded before the rename (under the old default data
/// folder), as it is now, once the data has moved. Any other folder, or one
/// whose data hasn't moved, is returned as it is.
pub fn current_folder(folder: &Path) -> PathBuf {
    let base = data_base();
    rebase(folder, &base.join(OLD_DATA_DIR), &base.join(DATA_DIR))
}

fn rebase(folder: &Path, old_root: &Path, new_root: &Path) -> PathBuf {
    match folder.strip_prefix(old_root) {
        Ok(rest) if new_root.is_dir() => new_root.join(rest),
        _ => folder.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ov-names-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_old_folder_moves_once_and_leaves_a_link() {
        let base = tmp("move");
        let (old, new) = (base.join("OpenAs"), base.join("OpenVaffel"));
        std::fs::create_dir_all(old.join("apps/tea/data")).unwrap();
        std::fs::write(old.join("apps/tea/data/store.json"), "{\"n\":3}").unwrap();
        assert_eq!(move_old_root(&old, &new), new);
        assert_eq!(
            std::fs::read_to_string(new.join("apps/tea/data/store.json")).unwrap(),
            "{\"n\":3}"
        );
        // The old place is now only a link to the new one.
        #[cfg(unix)]
        {
            assert!(old.symlink_metadata().unwrap().file_type().is_symlink());
            assert_eq!(std::fs::read_link(&old).unwrap(), new);
            assert!(old.join("apps/tea/data/store.json").is_file());
        }
        // A second start changes nothing.
        assert_eq!(move_old_root(&old, &new), new);
        assert!(new.join("apps/tea").is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn when_both_exist_both_stay_and_the_new_one_is_used() {
        let base = tmp("both");
        let (old, new) = (base.join("OpenAs"), base.join("OpenVaffel"));
        std::fs::create_dir_all(old.join("apps/a")).unwrap();
        std::fs::create_dir_all(new.join("apps/b")).unwrap();
        assert_eq!(move_old_root(&old, &new), new);
        assert!(old.join("apps/a").is_dir());
        assert!(!old.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(new.join("apps/b").is_dir() && !new.join("apps/a").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_first_start_creates_nothing() {
        let base = tmp("fresh");
        let (old, new) = (base.join("OpenAs"), base.join("OpenVaffel"));
        assert_eq!(move_old_root(&old, &new), new);
        assert!(!old.exists() && !new.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_move_keeps_using_the_old_folder() {
        let base = tmp("fail");
        let old = base.join("OpenAs");
        std::fs::create_dir_all(old.join("apps/a")).unwrap();
        // The new place's parent doesn't exist, so the rename fails.
        let new = base.join("missing/OpenVaffel");
        assert_eq!(move_old_root(&old, &new), old);
        assert!(old.join("apps/a").is_dir() && !new.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn old_app_folders_point_at_the_moved_data() {
        let base = tmp("rebase");
        let (old, new) = (base.join("OpenAs"), base.join("OpenVaffel"));
        let recorded = old.join("apps/tea");
        // Not moved yet: the recorded folder stays.
        assert_eq!(rebase(&recorded, &old, &new), recorded);
        std::fs::create_dir_all(new.join("apps/tea")).unwrap();
        assert_eq!(rebase(&recorded, &old, &new), new.join("apps/tea"));
        // A test setup's own root is never touched.
        let other = base.join("elsewhere/apps/tea");
        assert_eq!(rebase(&other, &old, &new), other);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn old_setting_names_still_work_and_new_ones_win() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            env_from("ROOT", vars(&[("OPENAS_ROOT", "/old")])).as_deref(),
            Some("/old")
        );
        assert_eq!(
            env_from(
                "ROOT",
                vars(&[("OPENAS_ROOT", "/old"), ("OPENVAFFEL_ROOT", "/new")])
            )
            .as_deref(),
            Some("/new")
        );
        assert_eq!(env_from("ROOT", vars(&[])), None);
        assert_eq!(current_env_name("OPENAS_ROOT"), "OPENVAFFEL_ROOT");
        assert_eq!(current_env_name("OPENVAFFEL_ROOT"), "OPENVAFFEL_ROOT");
    }

    #[test]
    fn ids_from_before_the_rename_are_ours() {
        assert!(is_our_id("com.openvaffel.tea"));
        assert!(is_our_id("app.openas.tea"));
        assert!(!is_our_id("com.example.tea"));
    }
}
