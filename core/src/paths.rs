//! Where things live. One root per user; each app is a plain folder in it.
//!
//! <root>/apps/<id>/app.json        name, icon, created, model
//! <root>/apps/<id>/app/index.html  the code (rewritten on each change)
//! <root>/apps/<id>/icon.png        the icon, 1024 px
//! <root>/apps/<id>/data/           what the app saved (never touched by changes)
//! <root>/apps/<id>/history/<n>/    earlier versions of the code, for undo

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};

/// `OPENVAFFEL_ROOT` when set, else the OpenVaffel folder in the app data
/// folder (where an OpenAs folder from before the rename moves, the first
/// time: see `names::move_old_root`).
pub fn root() -> PathBuf {
    openvaffel_platform::names::data_root()
}

/// Whether this is a separate setup (its own root), not the person's own.
pub fn own_root() -> bool {
    openvaffel_platform::names::env("ROOT").is_some()
}

pub fn apps() -> PathBuf {
    root().join("apps")
}

/// Where installed apps go: ~/Applications on a Mac,
/// %LOCALAPPDATA%\Programs\OpenVaffel on Windows.
pub fn install_dir() -> PathBuf {
    if let Ok(d) = openvaffel_platform::names::var("INSTALL_DIR") {
        return PathBuf::from(d);
    }
    openvaffel_platform::default_install_dir()
}

/// Whether `path` is in a folder installs go to, now or before the rename
/// (on Windows that moved from Programs\OpenAs to Programs\OpenVaffel).
pub fn in_install_dir(path: &std::path::Path) -> bool {
    path.starts_with(install_dir())
        || (openvaffel_platform::names::env("INSTALL_DIR").is_none()
            && path.starts_with(openvaffel_platform::old_default_install_dir()))
}

/// The prebuilt Runner that installs copy (Runner.app, or the Runner folder
/// on Windows): `OPENVAFFEL_RUNNER`, else the one a downloaded OpenVaffel
/// carries in its bundle, else the one beside this program or one folder up
/// (an installed OpenVaffel on Windows keeps `Runner` beside openvaffel.exe;
/// a source build keeps it in target, above target/release/openvaffel).
pub fn runner_bundle() -> Result<PathBuf> {
    if let Ok(r) = openvaffel_platform::names::var("RUNNER") {
        return Ok(PathBuf::from(r));
    }
    let exe = openvaffel_platform::canonical(&std::env::current_exe()?);
    runner_for(&exe)
}

/// The Runner for the program at `exe`.
fn runner_for(exe: &Path) -> Result<PathBuf> {
    runner_checked(exe, openvaffel_platform::signing_team)
}

/// The Runner for the program at `exe`, with `team_of` saying who signed
/// what. One inside a downloaded OpenVaffel signed by a developer (`exe`,
/// else its Helper, has a team) is used only when the Helper and the
/// Runner are both intact and signed by that same team, whoever owns them:
/// an app in /Applications may belong to another account on the Mac. One
/// signed by no developer (ad hoc, a test build), and any other Runner,
/// must belong to this user, as nobody else may change what OpenVaffel
/// copies and runs.
fn runner_checked(exe: &Path, team_of: impl Fn(&Path) -> Option<String>) -> Result<PathBuf> {
    if let Some(shipped) = openvaffel_platform::bundle_of(exe)
        .as_deref()
        .and_then(openvaffel_platform::shipped_in)
    {
        let team = team_of(exe).or_else(|| team_of(&shipped.helper));
        match team {
            Some(team) => {
                for part in [&shipped.helper, &shipped.runner] {
                    if team_of(part).as_deref() != Some(&*team) {
                        bail!(
                            "{} isn't signed by OpenVaffel's developer, or it was changed",
                            part.display()
                        );
                    }
                }
            }
            None => {
                let runner_exe = openvaffel_platform::exe_in(&shipped.runner);
                if !openvaffel_platform::only_mine(&shipped.runner)
                    || !openvaffel_platform::only_mine(&runner_exe)
                {
                    bail!(
                        "{} isn't signed by OpenVaffel's developer, and others may change it",
                        shipped.runner.display()
                    );
                }
            }
        }
        return Ok(shipped.runner);
    }
    runner_home_of(exe)
        .map(|dir| openvaffel_platform::runner_bundle_in(&dir))
        .ok_or_else(|| {
            anyhow!(
                "no Runner beside {} (build it with runner/scripts/bundle_mac.sh, \
                 or set OPENVAFFEL_RUNNER)",
                exe.display()
            )
        })
}

/// The Runner program itself, used for the load check.
pub fn runner_exe() -> Result<PathBuf> {
    Ok(openvaffel_platform::exe_in(&runner_bundle()?))
}

/// The folder holding the prebuilt Runner beside this program (see
/// `runner_bundle`). Found from the program, so no build machine's paths
/// are written into it.
pub fn runner_home() -> Option<PathBuf> {
    runner_home_of(&std::env::current_exe().ok()?)
}

/// `exe`'s folder or the one above it, whichever holds a Runner that only
/// this user can change (the Runner finds it the same way, to keep apps
/// out of it).
fn runner_home_of(exe: &Path) -> Option<PathBuf> {
    openvaffel_platform::runner_home_of(exe)
}

/// The `openvaffel` program that serves as the Helper: the one running now when
/// that is it, else the one beside it (the MCP server and the Helper are the
/// same program).
pub fn helper_exe(current: &std::path::Path) -> PathBuf {
    if let Ok(h) = openvaffel_platform::names::var("HELPER") {
        return PathBuf::from(h);
    }
    if current.file_stem().is_some_and(|n| n == "openvaffel") {
        return current.to_path_buf();
    }
    current.with_file_name(format!("openvaffel{}", std::env::consts::EXE_SUFFIX))
}

/// Where the Helper of this setup listens (a socket, or a pipe on Windows).
pub fn socket() -> PathBuf {
    openvaffel_platform::ipc::address(&root())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ov-paths-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A stand-in Runner in `dir` with only its program.
    fn runner_in(dir: &Path) -> PathBuf {
        let runner = openvaffel_platform::runner_bundle_in(dir);
        let exe = openvaffel_platform::exe_in(&runner);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        runner
    }

    /// Beside the program (an install) or one up (a source build), and
    /// nowhere else: not two up, and never a path relative to where it runs.
    #[test]
    fn the_runner_is_found_beside_the_program_or_one_folder_up() {
        let d = scratch("home");
        runner_in(&d.join("install"));
        assert_eq!(
            runner_home_of(&d.join("install/openvaffel")),
            Some(d.join("install"))
        );
        runner_in(&d.join("target"));
        assert_eq!(
            runner_home_of(&d.join("target/release/openvaffel")),
            Some(d.join("target"))
        );
        assert_eq!(runner_home_of(&d.join("target/debug/deps/x")), None);
        assert_eq!(runner_home_of(Path::new("openvaffel")), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A signed downloaded OpenVaffel's Runner is used whoever owns it
    /// (here: one others may change, as stands in for another account's),
    /// but only when the Helper and the Runner are signed by the program's
    /// own team; an unsigned Helper doesn't skip the check.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_downloaded_openvaffels_runner_is_trusted_by_signature_not_owner() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("shipped");
        let helpers = d.join("OpenVaffel.app/Contents/Helpers");
        let runner = runner_in(&helpers);
        let helper = helpers.join("openvaffel");
        std::fs::write(&helper, "").unwrap();
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o777)).unwrap();
        let signed = |unsigned: Option<PathBuf>| {
            move |p: &Path| (Some(p) != unsigned.as_deref()).then(|| "TEAM1".to_string())
        };
        for exe in ["MacOS/OpenVaffel", "Helpers/openvaffel"] {
            let exe = d.join("OpenVaffel.app/Contents").join(exe);
            assert_eq!(runner_checked(&exe, signed(None)).unwrap(), runner);
            assert!(runner_checked(&exe, signed(Some(runner.clone()))).is_err());
        }
        // The window is signed but its Helper isn't: refused, not skipped.
        let window = d.join("OpenVaffel.app/Contents/MacOS/OpenVaffel");
        assert!(runner_checked(&window, signed(Some(helper.clone()))).is_err());
        // Another team's Runner.
        let other = |p: &Path| Some(if p == runner { "OTHER" } else { "TEAM1" }.to_string());
        assert!(runner_checked(&window, other).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Signed by no developer (ad hoc, a test build): its Runner must be
    /// this user's alone, like any other.
    #[test]
    #[cfg(target_os = "macos")]
    fn an_unsigned_downloaded_openvaffels_runner_must_be_mine() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("adhoc");
        let helpers = d.join("OpenVaffel.app/Contents/Helpers");
        let runner = runner_in(&helpers);
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        let window = d.join("OpenVaffel.app/Contents/MacOS/OpenVaffel");
        let unsigned = |_: &Path| None;
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(runner_checked(&window, unsigned).is_err());
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(runner_checked(&window, unsigned).unwrap(), runner);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn without_a_runner_there_is_an_error_not_a_guess() {
        let d = scratch("none");
        let e = runner_for(&d.join("target/release/openvaffel")).unwrap_err();
        assert!(e.to_string().starts_with("no Runner beside"));
    }

    #[test]
    #[cfg(unix)]
    fn a_runner_others_may_change_is_not_used() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("writable");
        let runner = runner_in(&d);
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert_eq!(runner_home_of(&d.join("openvaffel")), None);
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(runner_home_of(&d.join("openvaffel")), Some(d.clone()));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
