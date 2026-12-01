//! Where things live. One root per user; each app is a plain folder in it.
//!
//! <root>/apps/<id>/app.json        name, icon, created, model
//! <root>/apps/<id>/app/index.html  the code (rewritten on each change)
//! <root>/apps/<id>/icon.png        the icon, 1024 px
//! <root>/apps/<id>/data/           what the app saved (never touched by changes)
//! <root>/apps/<id>/history/<n>/    earlier versions of the code, for undo

use std::path::PathBuf;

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
/// on Windows). In development it sits in the workspace's target folder; a
/// release ships it inside OpenVaffel.
pub fn runner_bundle() -> PathBuf {
    if let Ok(r) = openvaffel_platform::names::var("RUNNER") {
        return PathBuf::from(r);
    }
    openvaffel_platform::runner_bundle_in(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target"),
    )
}

/// The Runner program itself, used for the load check.
pub fn runner_exe() -> PathBuf {
    openvaffel_platform::exe_in(&runner_bundle())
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
