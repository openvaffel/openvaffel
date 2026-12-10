//! Putting a checked update in place (docs/updates.md): where this
//! OpenVaffel can be updated, and installing a staged update there. Mac:
//! the new OpenVaffel.app is unpacked beside the old one, checked, and
//! swapped in with one rename. Windows: Setup runs, silently.
//!
//! What to install is `core::update`'s to decide (a manifest signed with the
//! update key); this only installs a file the caller's `check` accepts.
//! On the Mac the file is checked, then read again by its path to unpack,
//! so it must sit where only this user can write (core keeps it in a 0700
//! folder), and the unpacked app is checked again (its signature) before
//! the swap.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::Result;

/// The Apple developer team that signs the downloaded OpenVaffel.
pub const TEAM: &str = "27TN756V8D";

/// What a person is told when their OpenVaffel can't replace itself.
pub const CANT_UPDATE_HERE: &str =
    "OpenVaffel can't update itself in this folder. Get the new version from openvaffel.com.";

/// What installing says when OpenVaffel's window wouldn't quit (not a failed
/// install: Restart tries again).
pub const STILL_OPEN: &str = "OpenVaffel is still open. Quit it, then try again.";

/// How long the window has to close after Restart.
const WINDOW_WAIT: Duration = Duration::from_secs(20);

/// Whether, and where, this OpenVaffel is updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Not a downloaded OpenVaffel (built from source, or signed only on
    /// this Mac): it never updates itself.
    NotUpdated,
    /// A downloaded one that can't be replaced where it is; why, for the
    /// person.
    Blocked(String),
    /// The installation to update: OpenVaffel.app on a Mac, the install
    /// folder on Windows.
    Here(PathBuf),
}

/// Where the program running now is installed, as far as updates go.
pub fn place() -> Place {
    os::place()
}

/// Installs the update at `payload` (`version`) into `here`, once the
/// window `window` has closed. `check` reads the payload from a file opened
/// here and fails unless its bytes are the signed ones. On success the
/// installation is the new version (Mac) or Setup is running (Windows);
/// on failure it is as it was.
pub fn install(
    here: &Path,
    payload: &Path,
    version: &str,
    window: Option<u32>,
    check: &dyn Fn(&mut File) -> Result<()>,
) -> Result<()> {
    os::install(here, payload, version, window, check)
}

/// The version installed at `here` now, where it can be read (a Mac app's
/// Info.plist); None on Windows.
pub fn installed_version(here: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    return mac::bundle_info(here).map(|(_, v)| v);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = here;
        None
    }
}

/// OpenVaffel's window in the installation `here`: the app itself on a Mac,
/// the copy `openvaffel setup` makes in the install folder on Windows.
pub fn window_of(here: &Path) -> PathBuf {
    if cfg!(windows) {
        here.join("OpenVaffel")
    } else {
        here.to_path_buf()
    }
}

/// Removes what an update that stopped midway left beside `here`.
pub fn tidy(here: &Path) {
    os::tidy(here)
}

/// Starts `cmd` on its own: it outlives this process (and on Windows the
/// job this process may be in), with no console window.
pub fn spawn_detached(cmd: &mut Command) -> std::io::Result<()> {
    os::spawn_detached(cmd)
}

/// Starts the program that installs the update (`exe` with `args`, its
/// output to `log`) on its own, as `spawn_detached` does. On a Mac it is
/// also responsible for itself: macOS asks the responsible process whether
/// it may change apps in Applications (App Management), and the Helper's is
/// whatever app started it, which may be a made app, signed only on this
/// Mac. Started this way the installer answers for itself, with
/// OpenVaffel's own signature.
pub fn spawn_installer(exe: &Path, args: &[String], log: File) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    return mac::spawn_disclaimed(exe, args, log).map(drop);
    #[cfg(not(target_os = "macos"))]
    {
        let mut cmd = Command::new(exe);
        cmd.args(args).stdout(log.try_clone()?).stderr(log);
        spawn_detached(&mut cmd)
    }
}

/// Waits up to `wait` for process `pid` to end; whether it has.
fn wait_for_exit(pid: u32, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while crate::process_alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

#[cfg(target_os = "macos")]
use mac as os;
#[cfg(windows)]
use win as os;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use anyhow::{anyhow, bail, Context};

    pub fn place() -> Place {
        let Some(shipped) = crate::shipped() else {
            return Place::NotUpdated;
        };
        place_of(&shipped.app, crate::temporary_place, |app| {
            crate::signing_team(app).as_deref() == Some(TEAM)
        })
    }

    pub(super) fn place_of(
        app: &Path,
        temporary: impl Fn(&Path) -> bool,
        ours: impl Fn(&Path) -> bool,
    ) -> Place {
        if temporary(app) {
            return Place::Blocked(crate::MOVE_TO_APPLICATIONS.into());
        }
        // One signed only on this Mac (a test build) never replaces itself
        // with the downloaded one.
        if !ours(app) {
            return Place::NotUpdated;
        }
        if !can_replace(app) {
            return Place::Blocked(CANT_UPDATE_HERE.into());
        }
        Place::Here(app.to_path_buf())
    }

    /// Whether this user can swap `app` for another folder and remove the
    /// old one: it's a folder of theirs (not a link), in a folder they may
    /// write to.
    pub(super) fn can_replace(app: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::MetadataExt;
        let Some(parent) = app.parent() else {
            return false;
        };
        // SAFETY: getuid has no preconditions.
        let me = unsafe { libc::getuid() };
        let mine = std::fs::symlink_metadata(app).is_ok_and(|m| m.is_dir() && m.uid() == me);
        let Ok(dir) = std::ffi::CString::new(parent.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: a NUL-terminated path that lives across the call.
        let writable = unsafe { libc::access(dir.as_ptr(), libc::W_OK) } == 0;
        mine && writable
    }

    /// Code signed by OpenVaffel's developer (a Developer ID certificate
    /// from Apple for `TEAM`), intact, nested code included.
    pub(super) fn developer_signed(path: &Path) -> bool {
        let requirement = format!(
            "=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
             and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
             and certificate leaf[subject.OU] = \"{TEAM}\""
        );
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict", "-R"])
            .arg(requirement)
            .arg(path)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// The bundle id and short version an app's Info.plist gives.
    pub(super) fn bundle_info(app: &Path) -> Option<(String, String)> {
        let d = plist::Value::from_file(app.join("Contents/Info.plist"))
            .ok()?
            .into_dictionary()?;
        let s = |k: &str| d.get(k)?.as_string().map(str::to_owned);
        Some((s("CFBundleIdentifier")?, s("CFBundleShortVersionString")?))
    }

    /// Beside the app, on its volume: the new app checked and ready to
    /// swap in (the old one after the swap), and where the zip is unpacked.
    fn beside(app: &Path) -> (PathBuf, PathBuf) {
        (
            crate::staging_path(app, "update"),
            crate::staging_path(app, "unpack"),
        )
    }

    pub fn tidy(app: &Path) {
        let (new, unpack) = beside(app);
        for p in [new, unpack] {
            if std::fs::symlink_metadata(&p).is_ok() {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }

    pub fn install(
        app: &Path,
        payload: &Path,
        version: &str,
        window: Option<u32>,
        check: &dyn Fn(&mut File) -> Result<()>,
    ) -> Result<()> {
        install_at(app, payload, version, check, &developer_signed, &|| {
            if let Some(pid) = window {
                wait_for_exit(pid, WINDOW_WAIT);
            }
            // Any other window of this OpenVaffel, asked the usual way.
            match crate::quit_app(app, Duration::from_secs(10)) {
                crate::Quit::Refused => bail!(STILL_OPEN),
                _ => Ok(()),
            }
        })
    }

    /// `install`, with the signature check and the wait for the window
    /// given (stand-ins in tests).
    pub(super) fn install_at(
        app: &Path,
        payload: &Path,
        version: &str,
        check: &dyn Fn(&mut File) -> Result<()>,
        signed: &dyn Fn(&Path) -> bool,
        closed: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let (new, unpack) = beside(app);
        tidy(app);
        let ready = unpack_checked(app, payload, version, check, signed, &unpack, &new);
        let _ = std::fs::remove_dir_all(&unpack);
        let swapped = ready.and_then(|()| {
            closed()?;
            // One step: at every moment a whole app is at `app`, the old
            // one or the new one. The old one ends at `new` and is removed.
            crate::os::swap_in(&new, app).context("putting the new OpenVaffel in place")
        });
        if swapped.is_err() {
            let _ = std::fs::remove_dir_all(&new);
        }
        swapped?;
        // Tests swap fake apps in temporary folders: none of them is told
        // to Launch Services.
        if cfg!(test) {
            return Ok(());
        }
        let _ = Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister")
            .arg("-f")
            .arg(app)
            .output();
        Ok(())
    }

    /// Unpacks the zip at `payload` into `unpack` and, once the app in it
    /// checks out, moves it to `new`.
    fn unpack_checked(
        app: &Path,
        payload: &Path,
        version: &str,
        check: &dyn Fn(&mut File) -> Result<()>,
        signed: &dyn Fn(&Path) -> bool,
        unpack: &Path,
        new: &Path,
    ) -> Result<()> {
        check(&mut File::open(payload)?)?;
        let mut b = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(unpack)
            .with_context(|| format!("making {}", unpack.display()))?;
        let out = Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(payload)
            .arg(unpack)
            .output()
            .context("unpacking the update")?;
        if !out.status.success() {
            bail!(
                "unpacking the update failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        // Exactly one app, nothing else.
        let entries: Vec<_> = std::fs::read_dir(unpack)?.flatten().collect();
        let [entry] = entries.as_slice() else {
            bail!("the update holds {} things, not one app", entries.len());
        };
        let got = entry.path();
        let is_app = got.extension().is_some_and(|e| e == "app")
            && entry.file_type().is_ok_and(|t| t.is_dir());
        if !is_app {
            bail!("the update isn't an app");
        }
        check_new(&got, app, version, signed)?;
        std::fs::rename(&got, new).context("moving the new OpenVaffel beside the old one")?;
        Ok(())
    }

    /// The unpacked app at `got` is a downloaded OpenVaffel of `version`,
    /// the same app as `old`, signed by OpenVaffel's developer throughout.
    fn check_new(
        got: &Path,
        old: &Path,
        version: &str,
        signed: &dyn Fn(&Path) -> bool,
    ) -> Result<()> {
        let shipped =
            crate::shipped_in(got).ok_or_else(|| anyhow!("the update isn't OpenVaffel"))?;
        for part in [got, &shipped.helper, &shipped.runner] {
            if !signed(part) {
                bail!("the update isn't signed by OpenVaffel's developer");
            }
        }
        let (id, got_version) =
            bundle_info(got).ok_or_else(|| anyhow!("the update's Info.plist can't be read"))?;
        if got_version != version {
            bail!("the update is version {got_version}, not {version}");
        }
        if bundle_info(old).is_some_and(|(old_id, _)| old_id != id) {
            bail!("the update is another app ({id})");
        }
        Ok(())
    }

    /// `spawn_installer` on a Mac: posix_spawn in a process group of its
    /// own, stdin from /dev/null, stdout and stderr to `log`, and, where
    /// macOS has it (10.14 and later), the attribute that makes the new
    /// process responsible for itself. Without it, it starts as before.
    pub(super) fn spawn_disclaimed(exe: &Path, args: &[String], log: File) -> std::io::Result<u32> {
        use std::ffi::CString;
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        let cstr = |b: &[u8]| {
            CString::new(b).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
        };
        let path = cstr(exe.as_os_str().as_bytes())?;
        let mut argv_owned = vec![path.clone()];
        for a in args {
            argv_owned.push(cstr(a.as_bytes())?);
        }
        let mut argv: Vec<*mut libc::c_char> =
            argv_owned.iter().map(|a| a.as_ptr() as *mut _).collect();
        argv.push(std::ptr::null_mut());
        let null = cstr(b"/dev/null")?;
        let check = |r: libc::c_int| {
            if r == 0 {
                Ok(())
            } else {
                Err(std::io::Error::from_raw_os_error(r))
            }
        };
        extern "C" {
            fn _NSGetEnviron() -> *mut *const *mut libc::c_char;
        }
        // SAFETY: the attribute and file-action objects are initialised
        // before use and destroyed after; every pointer handed over (path,
        // argv, the environment) lives across posix_spawn.
        unsafe {
            let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
            check(libc::posix_spawnattr_init(&mut attr))?;
            let mut actions: libc::posix_spawn_file_actions_t = std::mem::zeroed();
            if let Err(e) = check(libc::posix_spawn_file_actions_init(&mut actions)) {
                libc::posix_spawnattr_destroy(&mut attr);
                return Err(e);
            }
            let result = (|| {
                check(libc::posix_spawnattr_setflags(
                    &mut attr,
                    libc::POSIX_SPAWN_SETPGROUP as libc::c_short,
                ))?;
                check(libc::posix_spawnattr_setpgroup(&mut attr, 0))?;
                if let Some(disclaim) = disclaim_fn() {
                    check(disclaim(&mut attr, 1))?;
                }
                check(libc::posix_spawn_file_actions_addopen(
                    &mut actions,
                    0,
                    null.as_ptr(),
                    libc::O_RDONLY,
                    0,
                ))?;
                for fd in [1, 2] {
                    check(libc::posix_spawn_file_actions_adddup2(
                        &mut actions,
                        log.as_raw_fd(),
                        fd,
                    ))?;
                }
                let mut pid: libc::pid_t = 0;
                check(libc::posix_spawn(
                    &mut pid,
                    path.as_ptr(),
                    &actions,
                    &attr,
                    argv.as_ptr(),
                    *_NSGetEnviron(),
                ))?;
                Ok(pid as u32)
            })();
            libc::posix_spawn_file_actions_destroy(&mut actions);
            libc::posix_spawnattr_destroy(&mut attr);
            result
        }
    }

    type Disclaim = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int;

    /// `responsibility_spawnattrs_setdisclaim` (private, in libSystem since
    /// 10.14), looked up when it runs, so a Mac without it starts the
    /// installer as before.
    fn disclaim_fn() -> Option<Disclaim> {
        // SAFETY: a NUL-terminated name; RTLD_DEFAULT searches what's loaded.
        let f = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"responsibility_spawnattrs_setdisclaim".as_ptr(),
            )
        };
        // SAFETY: the symbol has this signature where it exists.
        (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut libc::c_void, Disclaim>(f) })
    }

    pub fn spawn_detached(cmd: &mut Command) -> std::io::Result<()> {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
            .stdin(std::process::Stdio::null())
            .spawn()
            .map(drop)
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use anyhow::Context;

    /// An install made by Setup: this program is the Helper in
    /// `%LOCALAPPDATA%\Programs\OpenVaffel`, beside Setup's uninstaller. A
    /// build from source (install.ps1) runs from its own `target` folder.
    pub fn place() -> Place {
        let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(crate::canonical(&exe).parent()?.to_path_buf()))
        else {
            return Place::NotUpdated;
        };
        if crate::canonical(&dir) != crate::canonical(&crate::default_install_dir())
            || !dir.join("unins000.exe").is_file()
        {
            return Place::NotUpdated;
        }
        Place::Here(dir)
    }

    pub fn tidy(_here: &Path) {}

    pub fn install(
        _here: &Path,
        payload: &Path,
        _version: &str,
        window: Option<u32>,
        check: &dyn Fn(&mut File) -> Result<()>,
    ) -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only: no one can change or replace Setup between
        // the check and its start (the handle is held until then).
        const FILE_SHARE_READ: u32 = 1;
        // Like the Mac: Setup never starts while the window is still open.
        if let Some(pid) = window {
            if !wait_for_exit(pid, WINDOW_WAIT) {
                anyhow::bail!(STILL_OPEN);
            }
        }
        let mut held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(payload)
            .with_context(|| format!("opening {}", payload.display()))?;
        check(&mut held)?;
        let log = payload.with_file_name("setup.log");
        let mut setup = Command::new(payload);
        setup
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        setup.args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCANCEL",
            "/SP-",
        ]);
        setup.arg(format!("/LOG={}", log.display()));
        spawn_detached(&mut setup).context("starting Setup")?;
        drop(held);
        Ok(())
    }

    pub fn spawn_detached(cmd: &mut Command) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        cmd.stdin(std::process::Stdio::null());
        // Out of this process's job if it's in one that allows it; a job
        // that doesn't refuses the flag, and the program starts inside it.
        match cmd
            .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
        {
            Ok(_) => Ok(()),
            Err(_) => cmd
                .creation_flags(flags)
                .spawn()
                .map(drop)
                .or_else(|_| cmd.creation_flags(CREATE_NO_WINDOW).spawn().map(drop)),
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::mac::{bundle_info, can_replace, developer_signed, install_at, place_of};
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ov-swap-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        crate::canonical(&d)
    }

    /// A stand-in downloaded OpenVaffel.app of `version` (unsigned).
    fn fake_app(at: &Path, version: &str, marker: &str) {
        let helpers = at.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app/Contents")).unwrap();
        std::fs::write(helpers.join("openvaffel"), marker).unwrap();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
            <key>CFBundleIdentifier</key><string>com.example.ovtest.manager</string>
            <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"#
        );
        std::fs::write(at.join("Contents/Info.plist"), plist).unwrap();
    }

    /// The zip a release carries: `ditto -c -k --keepParent` of the app.
    fn zip_of(app: &Path, out: &Path) {
        let ok = Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(app)
            .arg(out)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }

    fn marker(app: &Path) -> String {
        std::fs::read_to_string(app.join("Contents/Helpers/openvaffel")).unwrap()
    }

    struct Setup {
        dir: PathBuf,
        app: PathBuf,
        zip: PathBuf,
    }

    fn setup(tag: &str, new_version: &str) -> Setup {
        let dir = temp(tag);
        let app = dir.join("Applications/OpenVaffel.app");
        fake_app(&app, "0.1.0", "old");
        let build = dir.join("build/OpenVaffel.app");
        fake_app(&build, new_version, "new");
        let zip = dir.join("OpenVaffel-mac.zip");
        zip_of(&build, &zip);
        Setup { dir, app, zip }
    }

    fn accept(_: &mut File) -> Result<()> {
        Ok(())
    }

    fn leftovers(app: &Path) -> Vec<String> {
        std::fs::read_dir(app.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != "OpenVaffel.app")
            .collect()
    }

    #[test]
    fn the_installer_is_responsible_for_itself() {
        use super::mac::spawn_disclaimed;
        type Responsible = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;
        // SAFETY: a NUL-terminated name; RTLD_DEFAULT searches what's loaded.
        let f = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"responsibility_get_pid_responsible_for_pid".as_ptr(),
            )
        };
        assert!(!f.is_null(), "this macOS can't say who is responsible");
        // SAFETY: the symbol has this signature where it exists.
        let responsible = unsafe { std::mem::transmute::<*mut libc::c_void, Responsible>(f) };
        let dir = temp("disclaim");
        let log = File::create(dir.join("log")).unwrap();
        let args = [
            "-c".to_string(),
            "echo out; echo err >&2; sleep 5".to_string(),
        ];
        let pid = spawn_disclaimed(Path::new("/bin/sh"), &args, log).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        // SAFETY: plain calls on a pid this test started.
        let (who, group) = unsafe { (responsible(pid as _), libc::getpgid(pid as _)) };
        unsafe {
            libc::kill(pid as _, libc::SIGKILL);
            libc::waitpid(pid as _, std::ptr::null_mut(), 0);
        }
        assert_eq!(who, pid as libc::pid_t, "responsible for itself");
        assert_eq!(group, pid as libc::pid_t, "a process group of its own");
        let out = std::fs::read_to_string(dir.join("log")).unwrap();
        assert!(out.contains("out") && out.contains("err"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_replaces_the_whole_app_in_place() {
        let s = setup("ok", "0.2.0");
        install_at(&s.app, &s.zip, "0.2.0", &accept, &|_| true, &|| Ok(())).unwrap();
        assert_eq!(marker(&s.app), "new");
        assert_eq!(bundle_info(&s.app).unwrap().1, "0.2.0");
        assert_eq!(installed_version(&s.app).as_deref(), Some("0.2.0"));
        assert!(leftovers(&s.app).is_empty(), "{:?}", leftovers(&s.app));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn a_failed_check_leaves_the_old_app_as_it_was() {
        type Case<'a> = (
            &'a str,
            &'a str,
            &'a dyn Fn(&mut File) -> Result<()>,
            &'a dyn Fn(&Path) -> bool,
        );
        let refuse = |_: &mut File| -> Result<()> { anyhow::bail!("tampered") };
        let cases: [Case; 4] = [
            // The bytes aren't the signed ones; not the developer's
            // signature; another version than the manifest's.
            ("bytes", "0.2.0", &refuse, &|_| true),
            ("unsigned", "0.2.0", &accept, &|_| false),
            ("helper", "0.2.0", &accept, &|p| !p.ends_with("openvaffel")),
            ("version", "0.3.0", &accept, &|_| true),
        ];
        for (tag, version, check, signed) in cases {
            let s = setup(tag, "0.2.0");
            assert!(
                install_at(&s.app, &s.zip, version, check, signed, &|| Ok(())).is_err(),
                "{tag}"
            );
            assert_eq!(marker(&s.app), "old", "{tag}");
            assert!(
                leftovers(&s.app).is_empty(),
                "{tag}: {:?}",
                leftovers(&s.app)
            );
            let _ = std::fs::remove_dir_all(&s.dir);
        }
    }

    #[test]
    fn a_window_that_wont_close_stops_the_swap() {
        let s = setup("open", "0.2.0");
        let r = install_at(&s.app, &s.zip, "0.2.0", &accept, &|_| true, &|| {
            anyhow::bail!("still open")
        });
        assert!(r.is_err());
        assert_eq!(marker(&s.app), "old");
        assert!(leftovers(&s.app).is_empty());
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn a_zip_with_more_than_one_app_or_another_app_is_refused() {
        let s = setup("two", "0.2.0");
        let build = s.dir.join("build2");
        fake_app(&build.join("A.app"), "0.2.0", "a");
        fake_app(&build.join("B.app"), "0.2.0", "b");
        let zip = s.dir.join("two.zip");
        assert!(Command::new("/usr/bin/ditto")
            .args(["-c", "-k"])
            .arg(&build)
            .arg(&zip)
            .status()
            .unwrap()
            .success());
        assert!(install_at(&s.app, &zip, "0.2.0", &accept, &|_| true, &|| Ok(())).is_err());
        // Another bundle id.
        let other = s.dir.join("other/OpenVaffel.app");
        fake_app(&other, "0.2.0", "other");
        let plist = std::fs::read_to_string(other.join("Contents/Info.plist"))
            .unwrap()
            .replace("com.example.ovtest.manager", "com.example.other");
        std::fs::write(other.join("Contents/Info.plist"), plist).unwrap();
        let zip2 = s.dir.join("other.zip");
        zip_of(&other, &zip2);
        assert!(install_at(&s.app, &zip2, "0.2.0", &accept, &|_| true, &|| Ok(())).is_err());
        assert_eq!(marker(&s.app), "old");
        assert!(leftovers(&s.app).is_empty());
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn what_a_crash_left_beside_the_app_is_cleared_first() {
        let s = setup("crash", "0.2.0");
        let (new, unpack) = (
            crate::staging_path(&s.app, "update"),
            crate::staging_path(&s.app, "unpack"),
        );
        fake_app(&new, "9.9.9", "stale");
        std::fs::create_dir_all(unpack.join("junk")).unwrap();
        install_at(&s.app, &s.zip, "0.2.0", &accept, &|_| true, &|| Ok(())).unwrap();
        assert_eq!(marker(&s.app), "new");
        assert!(leftovers(&s.app).is_empty());
        // And `tidy` alone, as the Helper does when it starts.
        std::fs::create_dir_all(unpack.join("junk")).unwrap();
        tidy(&s.app);
        assert!(leftovers(&s.app).is_empty());
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn only_a_downloaded_openvaffel_in_a_place_it_can_replace_updates() {
        let s = setup("place", "0.2.0");
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        assert_eq!(place_of(&s.app, no, yes), Place::Here(s.app.clone()));
        assert!(matches!(place_of(&s.app, yes, yes), Place::Blocked(_)));
        assert_eq!(place_of(&s.app, no, no), Place::NotUpdated);
        // A folder this user can't write to.
        let parent = s.app.parent().unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(
            place_of(&s.app, no, yes),
            Place::Blocked(CANT_UPDATE_HERE.into())
        );
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A link to an app isn't replaced through the link.
        let link = s.dir.join("Applications/Link.app");
        std::os::unix::fs::symlink(&s.app, &link).unwrap();
        assert!(!can_replace(&link));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[test]
    fn apple_signed_code_isnt_openvaffels_and_unsigned_code_isnt_either() {
        assert!(!developer_signed(Path::new(
            "/System/Applications/Calculator.app"
        )));
        let s = setup("signed", "0.2.0");
        assert!(!developer_signed(&s.app));
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    /// The real thing, by hand: `OPENVAFFEL_TEST_SIGNED_APP=/path/OpenVaffel.app`
    /// (a downloaded release, never the one in use) passes the developer check.
    #[test]
    #[ignore]
    fn a_downloaded_release_passes_the_developer_check() {
        let app = std::env::var("OPENVAFFEL_TEST_SIGNED_APP").unwrap();
        let app = Path::new(&app);
        let shipped = crate::shipped_in(app).unwrap();
        assert!(developer_signed(app));
        assert!(developer_signed(&shipped.helper));
        assert!(developer_signed(&shipped.runner));
    }
}
