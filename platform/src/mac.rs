//! macOS: an installed app is `<Name>.app`, a copy of Runner.app with its own
//! Info.plist, executable name and icon, ad-hoc signed.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};

use crate::Identity;

fn run(cmd: &mut Command) -> Result<()> {
    let out = cmd
        .output()
        .with_context(|| format!("running {:?}", cmd.get_program()))?;
    if !out.status.success() {
        bail!(
            "{:?} failed: {}",
            cmd.get_program(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

pub fn default_install_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Applications")
}

/// The same folder before the rename.
pub fn old_default_install_dir() -> PathBuf {
    default_install_dir()
}

pub fn runner_bundle_in(target: &Path) -> PathBuf {
    target.join("Runner.app")
}

/// `<X>.app/Contents/MacOS/<the one program>`: Runner in the prebuilt
/// bundle, the app's own name in an installed copy.
pub fn exe_in(bundle: &Path) -> PathBuf {
    let macos = bundle.join("Contents/MacOS");
    let named = plist::Value::from_file(bundle.join("Contents/Info.plist"))
        .ok()
        .and_then(|v| {
            v.as_dictionary()?
                .get("CFBundleExecutable")?
                .as_string()
                .map(str::to_owned)
        });
    macos.join(named.unwrap_or_else(|| "Runner".into()))
}

/// `<X>.app/Contents/MacOS/<exe>` -> `<X>.app`
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let b = exe.parent()?.parent()?.parent()?;
    (b.extension()? == "app").then(|| b.to_path_buf())
}

pub fn install_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.app"))
}

pub fn is_install(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "app")
}

pub fn make_copy(
    runner: &Path,
    app: &Path,
    who: &Identity,
    icon: &dyn Fn(u32) -> Result<Vec<u8>>,
) -> Result<()> {
    // Built whole beside the old copy, then swapped in, so a failure (a full
    // disk, a signing error) leaves the app as it was.
    let new = crate::staging_path(app, "new");
    let _ = std::fs::remove_dir_all(&new);
    if let Err(e) = build_copy(runner, &new, who, icon).and_then(|()| swap_in(&new, app)) {
        let _ = std::fs::remove_dir_all(&new);
        return Err(e);
    }
    let _ = Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister")
        .arg("-f")
        .arg(app)
        .output();
    Ok(())
}

/// Puts the copy built at `new` in place at `app` in one step: the two are
/// exchanged (renamex_np's RENAME_SWAP), so there's no moment without an
/// app, and the old copy, now at `new`, is removed.
pub(crate) fn swap_in(new: &Path, app: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    if !app.exists() {
        std::fs::rename(new, app)?;
        return Ok(());
    }
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (from, to) = (c(new)?, c(app)?);
    // SAFETY: both are NUL-terminated paths that live across the call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let _ = std::fs::remove_dir_all(new);
    Ok(())
}

/// The copy itself, at `app`, which doesn't exist yet.
fn build_copy(
    runner: &Path,
    app: &Path,
    who: &Identity,
    icon: &dyn Fn(u32) -> Result<Vec<u8>>,
) -> Result<()> {
    run(Command::new("cp").arg("-R").arg(runner).arg(app))?;
    let name = &who.name;
    let info = app.join("Contents/Info.plist");
    let mut dict = plist::Value::from_file(&info)?
        .into_dictionary()
        .ok_or_else(|| anyhow!("Runner Info.plist"))?;
    write_identity(&mut dict, who);
    plist::Value::Dictionary(dict).to_file_xml(&info)?;
    // The process carries the app's own name (Activity Monitor, Force Quit).
    let macos = app.join("Contents/MacOS");
    std::fs::rename(macos.join("Runner"), macos.join(name))?;
    make_icns(icon, &app.join("Contents/Resources/AppIcon.icns"))?;
    unquarantine(app)?;
    run(Command::new("/usr/bin/codesign")
        .arg("--force")
        .arg("--sign")
        .arg("-")
        .arg(app))?;
    Ok(())
}

/// What makes a Runner copy this app, written into its Info.plist: its
/// names, its folder and setup, and for the manager the shared files
/// and `openvaffel://` links it opens (a downloaded OpenVaffel too:
/// `openvaffel ship` makes it with this).
fn write_identity(dict: &mut plist::Dictionary, who: &Identity) {
    let name = &who.name;
    let s = |v: &str| plist::Value::String(v.to_string());
    dict.insert("CFBundleName".into(), s(name));
    dict.insert("CFBundleDisplayName".into(), s(name));
    // What macOS shows when the app first asks for the camera or microphone
    // (a browser can use both after asking, so every app can).
    dict.insert(
        "NSCameraUsageDescription".into(),
        s(&format!("{name} uses the camera only when you ask it to.")),
    );
    dict.insert(
        "NSMicrophoneUsageDescription".into(),
        s(&format!(
            "{name} uses the microphone only when you ask it to."
        )),
    );
    dict.insert("CFBundleIdentifier".into(), s(&who.id));
    dict.insert("CFBundleExecutable".into(), s(name));
    dict.insert("OAAppFolder".into(), s(&who.folder.to_string_lossy()));
    // Apps opened from Finder get no environment, so a non-default setup
    // (a test root) travels in the bundle and on to the Helper it starts.
    for (var, v) in &who.env {
        if let Some(key) = plist_key(var) {
            dict.insert(key.into(), s(v));
        }
    }
    if let Some(h) = &who.helper {
        dict.insert("OAHelper".into(), s(&h.to_string_lossy()));
    }
    if let Some(t) = &who.helper_team {
        dict.insert("OAHelperTeam".into(), s(t));
    }
    if who.manager {
        dict.insert("OAManager".into(), plist::Value::Boolean(true));
        // OpenVaffel opens shared apps (.vaffel files, and .openas files
        // shared before the rename).
        let mut ty = plist::Dictionary::new();
        ty.insert("UTTypeIdentifier".into(), s("com.openvaffel.shared"));
        ty.insert("UTTypeDescription".into(), s("OpenVaffel shared app"));
        ty.insert(
            "UTTypeConformsTo".into(),
            plist::Value::Array(vec![s("public.data"), s("public.archive")]),
        );
        let mut tags = plist::Dictionary::new();
        tags.insert(
            "public.filename-extension".into(),
            plist::Value::Array(vec![s("vaffel"), s("openas")]),
        );
        ty.insert(
            "UTTypeTagSpecification".into(),
            plist::Value::Dictionary(tags),
        );
        dict.insert(
            "UTExportedTypeDeclarations".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(ty)]),
        );
        let mut doc = plist::Dictionary::new();
        doc.insert("CFBundleTypeName".into(), s("OpenVaffel shared app"));
        doc.insert("CFBundleTypeRole".into(), s("Viewer"));
        doc.insert("LSHandlerRank".into(), s("Owner"));
        doc.insert(
            "LSItemContentTypes".into(),
            plist::Value::Array(vec![s("com.openvaffel.shared")]),
        );
        dict.insert(
            "CFBundleDocumentTypes".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(doc)]),
        );
        // And links from the website (`openvaffel://explore/…`).
        let mut link = plist::Dictionary::new();
        link.insert("CFBundleURLName".into(), s("com.openvaffel.link"));
        link.insert(
            "CFBundleURLSchemes".into(),
            plist::Value::Array(vec![s(crate::names::LINK_SCHEME)]),
        );
        dict.insert(
            "CFBundleURLTypes".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(link)]),
        );
    }
}

fn plist_key(var: &str) -> Option<&'static str> {
    match var {
        "OPENVAFFEL_ROOT" => Some("OARoot"),
        "OPENVAFFEL_INSTALL_DIR" => Some("OAInstallDir"),
        "OPENVAFFEL_ID_PREFIX" => Some("OAIdPrefix"),
        _ => None,
    }
}

/// Renders the icon at every size macOS wants, then packs it.
fn make_icns(icon: &dyn Fn(u32) -> Result<Vec<u8>>, out: &Path) -> Result<()> {
    let set = out.with_extension("iconset");
    let _ = std::fs::remove_dir_all(&set);
    std::fs::create_dir_all(&set)?;
    for s in [16u32, 32, 128, 256, 512] {
        for (scale, suffix) in [(1, ""), (2, "@2x")] {
            // Each size drawn from the artwork itself, so small ones stay sharp.
            std::fs::write(
                set.join(format!("icon_{s}x{s}{suffix}.png")),
                icon(s * scale)?,
            )?;
        }
    }
    run(Command::new("iconutil")
        .arg("-c")
        .arg("icns")
        .arg(&set)
        .arg("-o")
        .arg(out))?;
    let _ = std::fs::remove_dir_all(&set);
    Ok(())
}

pub fn making_copy(runner: &Path, dir: &Path) -> Result<PathBuf> {
    let app = dir.join("New app.app");
    std::fs::create_dir_all(dir)?;
    run(Command::new("/usr/bin/ditto").arg(runner).arg(&app))?;
    unquarantine(&app)?;
    let plist = app.join("Contents/Info.plist");
    for cmd in [
        "Set :CFBundleName New app",
        "Set :CFBundleIdentifier com.openvaffel.making",
    ] {
        let _ = Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", cmd])
            .arg(&plist)
            .status();
    }
    let _ = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Add :CFBundleDisplayName string New app"])
        .arg(&plist)
        .stderr(std::process::Stdio::null())
        .status();
    run(Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&app))?;
    Ok(app.join("Contents/MacOS/Runner"))
}

pub fn read_identity(app: &Path) -> Option<Identity> {
    let d = plist::Value::from_file(app.join("Contents/Info.plist"))
        .ok()?
        .into_dictionary()?;
    let s = |k: &str| d.get(k).and_then(|v| v.as_string()).map(str::to_owned);
    let Some(folder) = s("OAAppFolder").filter(|f| !f.is_empty()) else {
        // A downloaded OpenVaffel carries no setup (it is sealed): it manages
        // the person's own, with the Helper inside it.
        let shipped = shipped_in(app)?;
        return Some(Identity {
            folder: crate::names::manager_folder(),
            name: s("CFBundleName").unwrap_or_else(|| "OpenVaffel".into()),
            id: s("CFBundleIdentifier").unwrap_or_default(),
            helper: Some(shipped.helper),
            helper_team: None,
            manager: true,
            env: crate::carried_env(),
        });
    };
    Some(Identity {
        folder: PathBuf::from(folder),
        name: s("CFBundleName").unwrap_or_else(|| "App".into()),
        id: s("CFBundleIdentifier").unwrap_or_default(),
        helper: s("OAHelper").map(PathBuf::from),
        helper_team: s("OAHelperTeam"),
        manager: d
            .get("OAManager")
            .and_then(|v| v.as_boolean())
            .unwrap_or(false),
        env: crate::CARRIED_ENV
            .iter()
            .filter_map(|var| Some((var.to_string(), s(plist_key(var)?)?)))
            .collect(),
    })
}

/// `<X>.app/Contents/Helpers/openvaffel` and `Runner.app` beside it.
pub fn shipped_in(app: &Path) -> Option<crate::Shipped> {
    let helpers = app.join("Contents/Helpers");
    let shipped = crate::Shipped {
        app: app.to_path_buf(),
        helper: helpers.join("openvaffel"),
        runner: helpers.join("Runner.app"),
    };
    (shipped.helper.is_file() && shipped.runner.is_dir()).then_some(shipped)
}

pub fn temporary_place(app: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if app
        .components()
        .any(|c| c.as_os_str() == "AppTranslocation")
    {
        return true;
    }
    let Ok(path) = std::ffi::CString::new(app.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a NUL-terminated path and a zeroed statfs for the call to fill.
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    let read_only = unsafe { libc::statfs(path.as_ptr(), &mut fs) == 0 }
        && fs.f_flags & libc::MNT_RDONLY as u32 != 0;
    read_only || on_disk_image(app)
}

/// Whether `app` is on a mounted disk image (one mounted writable too).
fn on_disk_image(app: &Path) -> bool {
    if !app.starts_with("/Volumes") {
        return false;
    }
    let Ok(out) = Command::new("/usr/bin/hdiutil")
        .args(["info", "-plist"])
        .output()
    else {
        return false;
    };
    let Ok(info) = plist::Value::from_reader_xml(&out.stdout[..]) else {
        return false;
    };
    let field = |v: &plist::Value, k: &str| v.as_dictionary()?.get(k)?.as_array().cloned();
    field(&info, "images")
        .unwrap_or_default()
        .iter()
        .flat_map(|image| field(image, "system-entities").unwrap_or_default())
        .filter_map(|e| {
            Some(PathBuf::from(
                e.as_dictionary()?.get("mount-point")?.as_string()?,
            ))
        })
        .any(|mount| app.starts_with(mount))
}

/// Copies of a downloaded Runner inherit its quarantine flag; a copy made
/// here by the person's own action is not a download (and macOS would
/// refuse to open it, signed only here).
fn unquarantine(app: &Path) -> Result<()> {
    run(Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(app))
}

pub fn only_mine(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid has no preconditions.
    let me = unsafe { libc::getuid() };
    std::fs::metadata(path).is_ok_and(|m| m.uid() == me && m.mode() & 0o022 == 0)
}

pub fn signing_team(path: &Path) -> Option<String> {
    let intact = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(path)
        .output()
        .is_ok_and(|o| o.status.success());
    if !intact {
        return None;
    }
    let out = Command::new("/usr/bin/codesign")
        .arg("-dvv")
        .arg(path)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .filter(|t| *t != "not set")
        .map(str::to_string)
}

/// The code-directory hash of an installed bundle.
pub fn seal(app: &Path) -> Option<String> {
    let out = Command::new("/usr/bin/codesign")
        .arg("-dvvv")
        .arg(app)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .find_map(|l| l.strip_prefix("CDHash=").map(str::to_string))
}

pub fn sealed(app: &Path, recorded: &str) -> bool {
    let verified = Command::new("/usr/bin/codesign")
        .arg("--verify")
        .arg(app)
        .output()
        .is_ok_and(|o| o.status.success());
    verified && seal(app).as_deref() == Some(recorded)
}

pub fn remove_install(app: &Path) {
    let _ = std::fs::remove_dir_all(app);
}

pub fn launch(app: &Path, quiet: bool) -> Result<()> {
    Command::new("/usr/bin/open")
        .args(if quiet { &["-g"][..] } else { &[][..] })
        .arg(app)
        .status()?;
    Ok(())
}

pub fn open_url(url: &str) {
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
}

pub fn reveal(path: &Path) {
    let _ = Command::new("/usr/bin/open").arg("-R").arg(path).status();
}

pub fn adopt_identity(_id: &str) {}

/// ~/Library is handled by the Runner (cloud drives inside it are fine).
pub fn closed_folders(home: &Path) -> Vec<PathBuf> {
    [
        "/System",
        "/Library",
        "/private",
        "/usr",
        "/bin",
        "/sbin",
        "/etc",
        "/Applications",
        // Homebrew and other programs on the PATH: a file put there runs.
        "/opt",
    ]
    .iter()
    .map(PathBuf::from)
    .chain([home.join("Applications"), home.join("bin")])
    .collect()
}

pub fn allowed_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', ':', '\\']) && !name.starts_with('.')
}

/// `pid` as the system's pid_t, refusing 0 and anything that wraps negative:
/// kill(2) reads those as "my process group" and "every process I own".
fn pid_t(pid: u32) -> Option<libc::pid_t> {
    libc::pid_t::try_from(pid).ok().filter(|&p| p > 0)
}

pub fn file_fingerprint(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    let mtime = m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128;
    Some(format!(
        "{:x}-{:x}-{:x}-{:x}",
        m.dev(),
        m.ino(),
        m.len(),
        mtime
    ))
}

pub fn process_exe(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let pid = pid_t(pid)?;
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is a live buffer of the length we pass; proc_pidpath
    // writes at most that many bytes and returns how many it wrote.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let n = usize::try_from(n).ok().filter(|&n| n > 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..n])))
}

pub fn process_alive(pid: u32) -> bool {
    let Some(pid) = pid_t(pid) else {
        return false;
    };
    // SAFETY: kill(2) takes no pointers; signal 0 only asks whether the
    // process exists. EPERM: it does, but belongs to someone else.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub fn end_process(pid: u32) -> bool {
    // SAFETY: kill(2) takes no pointers; `pid_t` has refused the values that
    // reach more than one process.
    pid_t(pid).is_some_and(|pid| unsafe { libc::kill(pid, libc::SIGTERM) } == 0)
}

/// Whether a running app's bundle is the copy at `install`, compared as
/// resolved paths, so another copy of the same app never matches.
fn is_copy_at(bundle: &Path, install: &Path) -> bool {
    crate::canonical(bundle) == crate::canonical(install)
}

pub fn app_with_id(id: &str) -> Option<PathBuf> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;

    objc2::rc::autoreleasepool(|_| {
        let url = NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(id))?;
        Some(PathBuf::from(url.path()?.to_string()))
    })
}

/// The running apps whose bundle is the copy at `install`.
fn running_copies(install: &Path) -> Vec<objc2::rc::Retained<objc2_app_kit::NSRunningApplication>> {
    use objc2_app_kit::NSWorkspace;

    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .runningApplications()
            .to_vec()
            .into_iter()
            .filter(|app| {
                app.bundleURL()
                    .and_then(|url| url.path())
                    .is_some_and(|p| is_copy_at(Path::new(&p.to_string()), install))
            })
            .collect()
    })
}

/// Asks the process list, not NSWorkspace: its list of running apps only
/// changes while a run loop runs, and the Helper, which asks again and
/// again, has none.
pub fn app_running(install: &Path) -> bool {
    let program = crate::canonical(&exe_in(install));
    all_pids()
        .into_iter()
        .filter_map(process_exe)
        .any(|exe| crate::canonical(&exe) == program)
}

/// Every process id on the system now.
fn all_pids() -> Vec<u32> {
    // SAFETY: a null buffer asks only for the count.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let Ok(n) = usize::try_from(n) else {
        return Vec::new();
    };
    // Room for processes started since the count.
    let mut pids = vec![0 as libc::pid_t; n + 64];
    let bytes = i32::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(i32::MAX);
    // SAFETY: `pids` is a live buffer of `bytes` bytes; the call writes at
    // most that many and returns how many pids it wrote.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(usize::try_from(got).unwrap_or(0));
    pids.into_iter()
        .filter_map(|p| u32::try_from(p).ok())
        .collect()
}

pub fn quit_app(install: &Path, wait: std::time::Duration) -> crate::Quit {
    // Asked the way the Dock's Quit asks (terminate), so the app can save
    // and close its windows; no AppleScript, no signal.
    let asked: Vec<(u32, bool)> = running_copies(install)
        .into_iter()
        .filter_map(|app| {
            // Read before asking: a quit app has no pid.
            let pid = u32::try_from(app.processIdentifier()).ok()?;
            Some((pid, app.terminate()))
        })
        .collect();
    if asked.is_empty() {
        return crate::Quit::NotRunning;
    }
    if asked.iter().any(|&(_, agreed)| !agreed) {
        return crate::Quit::Refused;
    }
    // NSRunningApplication's own `terminated` only changes on a run loop,
    // which the command line doesn't have, so ask the system about the pid.
    let deadline = std::time::Instant::now() + wait;
    loop {
        if !asked.iter().any(|&(pid, _)| process_alive(pid)) {
            return crate::Quit::Quit;
        }
        if std::time::Instant::now() >= deadline {
            return crate::Quit::Refused;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Found by the process list, as `app_running` finds it (NSWorkspace's list
/// of running apps doesn't change in the Helper, which has no run loop),
/// then each one asked the way the Dock's Quit asks; never a signal.
pub fn close_app(install: &Path, wait: std::time::Duration) -> bool {
    use objc2_app_kit::NSRunningApplication;
    let program = crate::canonical(&exe_in(install));
    let open: Vec<u32> = all_pids()
        .into_iter()
        .filter(|&pid| process_exe(pid).is_some_and(|exe| crate::canonical(&exe) == program))
        .collect();
    for pid in open.iter().filter_map(|&p| pid_t(p)) {
        objc2::rc::autoreleasepool(|_| {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                app.terminate();
            }
        });
    }
    let deadline = std::time::Instant::now() + wait;
    while open.iter().any(|&pid| process_alive(pid)) {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    true
}

/// A Mac copy is the .app alone.
pub fn install_extras(_install: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_that_isnt_open_is_closed_at_once() {
        let start = std::time::Instant::now();
        assert!(close_app(
            Path::new("/nowhere/Not Open.app"),
            std::time::Duration::from_secs(5)
        ));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert!(install_extras(Path::new("/nowhere/Not Open.app")).is_empty());
    }

    #[test]
    fn launch_services_finds_an_app_by_its_id() {
        assert_eq!(
            app_with_id("com.apple.finder"),
            Some(PathBuf::from("/System/Library/CoreServices/Finder.app"))
        );
        assert_eq!(app_with_id("com.openvaffel.no-such-app"), None);
    }

    #[test]
    fn a_disk_image_or_a_translocated_copy_is_no_place_to_stay() {
        let moved = Path::new("/private/var/folders/x/T/AppTranslocation/0A1B/d/OpenVaffel.app");
        assert!(temporary_place(moved));
        // The sealed system volume is read-only, like a mounted disk image.
        assert!(temporary_place(Path::new("/System")));
        assert!(!temporary_place(Path::new("/Applications")));
        assert!(!temporary_place(&std::env::temp_dir()));
    }

    /// A downloaded OpenVaffel (no setup written in, its Helper and Runner
    /// inside) is the manager of the setup it runs in; the plain Runner and
    /// an app missing its Helper are nobody.
    #[test]
    fn a_downloaded_openvaffel_manages_the_setup_it_runs_in() {
        let tmp = std::env::temp_dir().join(format!("ov-shipped-{}", std::process::id()));
        let app = tmp.join("OpenVaffel.app");
        let helpers = app.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app")).unwrap();
        let mut d = plist::Dictionary::new();
        d.insert("OAAppFolder".into(), plist::Value::String(String::new()));
        d.insert("OAManager".into(), plist::Value::Boolean(true));
        d.insert(
            "CFBundleName".into(),
            plist::Value::String("OpenVaffel".into()),
        );
        plist::Value::Dictionary(d)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        assert_eq!(read_identity(&app), None);
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        let who = read_identity(&app).unwrap();
        assert!(who.manager);
        assert_eq!(who.folder, crate::names::manager_folder());
        assert_eq!(who.helper, Some(helpers.join("openvaffel")));
        assert_eq!(shipped_in(&app).unwrap().runner, helpers.join("Runner.app"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The schemes a written Info.plist opens links for.
    fn link_schemes(d: &plist::Dictionary) -> Vec<String> {
        d.get("CFBundleURLTypes")
            .and_then(plist::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_dictionary()?.get("CFBundleURLSchemes")?.as_array())
            .flatten()
            .filter_map(|s| s.as_string().map(str::to_owned))
            .collect()
    }

    /// `openvaffel ship` makes the downloaded OpenVaffel as the manager with
    /// no setup written in (core's `install::ship`): its Info.plist opens
    /// `openvaffel://` links, and it still reads as the manager of the setup
    /// it runs in. An app's copy opens none.
    #[test]
    fn the_downloaded_openvaffel_opens_links() {
        let shipped = Identity {
            name: "OpenVaffel".into(),
            id: "com.openvaffel.manager".into(),
            manager: true,
            ..Default::default()
        };
        let mut d = plist::Dictionary::new();
        write_identity(&mut d, &shipped);
        assert_eq!(link_schemes(&d), [crate::names::LINK_SCHEME]);
        let tmp = std::env::temp_dir().join(format!("ov-links-{}", std::process::id()));
        let app = tmp.join("OpenVaffel.app");
        let helpers = app.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app")).unwrap();
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        plist::Value::Dictionary(d)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        let who = read_identity(&app).unwrap();
        assert!(who.manager);
        assert_eq!(who.helper, Some(helpers.join("openvaffel")));
        let _ = std::fs::remove_dir_all(&tmp);

        let mut d = plist::Dictionary::new();
        write_identity(
            &mut d,
            &Identity {
                name: "Tea".into(),
                id: "com.openvaffel.tea".into(),
                folder: "/x/apps/tea".into(),
                ..Default::default()
            },
        );
        assert!(link_schemes(&d).is_empty());
    }

    #[test]
    fn a_copy_is_running_while_its_program_is() {
        let dir = std::env::temp_dir().join(format!("oa-running-{}", std::process::id()));
        let app = dir.join("Sleep.app");
        let exe = app.join("Contents/MacOS/Sleep");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::copy("/bin/sleep", &exe).unwrap();
        let mut d = plist::Dictionary::new();
        d.insert(
            "CFBundleExecutable".into(),
            plist::Value::String("Sleep".into()),
        );
        plist::Value::Dictionary(d)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        assert!(!super::app_running(&app));
        let mut child = std::process::Command::new(&exe).arg("30").spawn().unwrap();
        assert!(super::app_running(&app));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!super::app_running(&app));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_copy_at_the_install_path_matches() {
        let dir = std::env::temp_dir().join(format!("oa-plat-{}-copy", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = dir.join("Tea.app");
        let other = dir.join("elsewhere/Tea.app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let link = dir.join("Link.app");
        std::os::unix::fs::symlink(&app, &link).unwrap();
        assert!(is_copy_at(&app, &app));
        assert!(is_copy_at(&link, &app));
        assert!(is_copy_at(&dir.join("elsewhere/../Tea.app"), &app));
        assert!(!is_copy_at(&other, &app));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
