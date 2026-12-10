//! Windows: an installed app is a folder `<dir>\<Name>\` holding `<Name>.exe`
//! (a copy of Runner.exe), `openvaffel-app.json` (its identity) and `app.ico`,
//! plus a Start menu shortcut that carries the app's AppUserModelID, so the
//! taskbar shows and groups it as its own program.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use windows::core::{Interface, HSTRING};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, SetCurrentProcessExplicitAppUserModelID, ShellLink};

use crate::Identity;

pub(crate) const IDENTITY_FILE: &str = "openvaffel-app.json";
/// The identity file of copies installed before the rename (read, never written).
const OLD_IDENTITY_FILE: &str = "openas-app.json";
const ICON_FILE: &str = "app.ico";

pub fn default_install_dir() -> PathBuf {
    local_app_data().join("Programs").join("OpenVaffel")
}

pub fn old_default_install_dir() -> PathBuf {
    local_app_data().join("Programs").join("OpenAs")
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("AppData").join("Local"))
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn runner_bundle_in(target: &Path) -> PathBuf {
    target.join("Runner")
}

/// `<X>\<X>.exe`; the prebuilt bundle's is Runner.exe.
pub fn exe_in(bundle: &Path) -> PathBuf {
    let name = bundle
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Runner".into());
    bundle.join(format!("{name}.exe"))
}

/// The folder an exe sits in, when the exe is that folder's own program.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let stem = exe.file_stem()?;
    let ext = exe.extension()?;
    (ext.eq_ignore_ascii_case("exe")
        && dir
            .file_name()
            .is_some_and(|d| d.eq_ignore_ascii_case(stem)))
    .then(|| dir.to_path_buf())
}

pub fn install_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

pub fn is_install(path: &Path) -> bool {
    path.join(IDENTITY_FILE).is_file() || path.join(OLD_IDENTITY_FILE).is_file()
}

pub fn make_copy(
    runner: &Path,
    dest: &Path,
    who: &Identity,
    icon: &dyn Fn(u32) -> Result<Vec<u8>>,
) -> Result<()> {
    let runner_exe = exe_in(runner);
    if !runner_exe.is_file() {
        bail!("no Runner.exe in {}", runner.display());
    }
    // Windows lets an open app's folder be moved, but its files can't be
    // removed, so an open app is never replaced.
    if dest.exists() && app_running(dest) {
        bail!(
            "couldn't replace {} (is the app still open?)",
            dest.display()
        );
    }
    // Built whole beside the old copy, then swapped in, so a failure leaves
    // the app as it was.
    let new = crate::staging_path(dest, "new");
    let _ = std::fs::remove_dir_all(&new);
    if let Err(e) = build_copy(&runner_exe, runner, &new, &exe_in(dest), who, icon)
        .and_then(|()| swap_in(&new, dest))
    {
        let _ = std::fs::remove_dir_all(&new);
        return Err(e);
    }
    let ico = dest.join(ICON_FILE);
    // Only the real setup gets Start menu entries and the file type; a test
    // setup (its own install folder) leaves the person's menu alone.
    if crate::names::env("INSTALL_DIR").is_none() {
        shortcut(&exe_in(dest), &ico, &who.name, &who.id)?;
        if who.manager {
            let _ = register_handlers(&exe_in(dest), &ico);
        }
    }
    Ok(())
}

/// The copy itself, at `dest`, which doesn't exist yet. Its program takes
/// the name it will have once in place (`program`, named after the app's
/// folder), not the staging folder's.
fn build_copy(
    runner_exe: &Path,
    runner: &Path,
    dest: &Path,
    program: &Path,
    who: &Identity,
    icon: &dyn Fn(u32) -> Result<Vec<u8>>,
) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    // Everything the Runner ships with, its program taking the app's name.
    for e in std::fs::read_dir(runner)? {
        let e = e?;
        if !e.file_type()?.is_file() {
            continue;
        }
        let to = if e.path() == runner_exe {
            dest.join(program.file_name().unwrap_or_default())
        } else {
            dest.join(e.file_name())
        };
        std::fs::copy(e.path(), &to).with_context(|| format!("copying {}", e.path().display()))?;
    }
    std::fs::write(dest.join(IDENTITY_FILE), serde_json::to_vec_pretty(who)?)?;
    std::fs::write(dest.join(ICON_FILE), make_ico(icon)?)?;
    Ok(())
}

/// Puts the copy built at `new` in place at `dest`: the old copy is moved
/// aside, the new one moved in (and the old one back if that fails).
fn swap_in(new: &Path, dest: &Path) -> Result<()> {
    if !dest.exists() {
        std::fs::rename(new, dest)?;
        return Ok(());
    }
    let old = crate::staging_path(dest, "old");
    let _ = std::fs::remove_dir_all(&old);
    if std::fs::rename(dest, &old).is_err() {
        bail!(
            "couldn't replace {} (is the app still open?)",
            dest.display()
        );
    }
    if let Err(e) = std::fs::rename(new, dest) {
        let _ = std::fs::rename(&old, dest);
        return Err(e.into());
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// An .ico holding PNGs at the sizes Windows uses (Vista and later read PNG
/// entries directly).
fn make_ico(icon: &dyn Fn(u32) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 256];
    let pngs = sizes.iter().map(|&s| icon(s)).collect::<Result<Vec<_>>>()?;
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, png) in sizes.iter().zip(&pngs) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        out.extend_from_slice(&[b, b, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        out.extend_from_slice(png);
    }
    Ok(out)
}

fn start_menu() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("AppData").join("Roaming"))
        .join(r"Microsoft\Windows\Start Menu\Programs")
}

fn shortcut_path(name: &str) -> PathBuf {
    start_menu().join(format!("{name}.lnk"))
}

/// The Start menu shortcut: the app's program, icon and AppUserModelID (the
/// id its windows and notifications carry, so the taskbar groups them).
fn shortcut(exe: &Path, ico: &Path, name: &str, id: &str) -> Result<()> {
    // SAFETY: plain COM calls on this thread; every pointer passed is a live
    // HSTRING or a local, and the interfaces are released when dropped.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))?;
        link.SetIconLocation(&HSTRING::from(ico.as_os_str()), 0)?;
        if let Some(dir) = exe.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        let store: IPropertyStore = link.cast()?;
        // PKEY_AppUserModel_ID
        let key = PROPERTYKEY {
            fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
            pid: 5,
        };
        store.SetValue(
            &key,
            &windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(id),
        )?;
        store.Commit()?;
        let file: IPersistFile = link.cast()?;
        let path = shortcut_path(name);
        std::fs::create_dir_all(start_menu())?;
        file.Save(&HSTRING::from(path.as_os_str()), true)?;
    }
    Ok(())
}

/// `.vaffel` files and `openvaffel://` links open with OpenVaffel (per
/// user, no admin rights).
fn register_handlers(exe: &Path, ico: &Path) -> Result<()> {
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    // A named value under `key`; the name "" is the key's default value.
    let set_named = |key: &str, name: &str, value: &str| -> Result<()> {
        let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
        // SAFETY: the key, name and value are NUL-terminated UTF-16 buffers
        // that outlive the call; the byte count matches the buffer.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(name),
                REG_SZ.0,
                Some(v.as_ptr() as *const _),
                (v.len() * 2) as u32,
            )
            .ok()?;
        }
        Ok(())
    };
    let set = |key: &str, value: &str| set_named(key, "", value);
    set(r"Software\Classes\.vaffel", "OpenVaffel.Shared")?;
    // Files shared before the rename open here too.
    set(r"Software\Classes\.openas", "OpenVaffel.Shared")?;
    set(
        r"Software\Classes\OpenVaffel.Shared",
        "OpenVaffel shared app",
    )?;
    set(
        r"Software\Classes\OpenVaffel.Shared\DefaultIcon",
        &ico.to_string_lossy(),
    )?;
    set(
        r"Software\Classes\OpenVaffel.Shared\shell\open\command",
        &format!("\"{}\" \"%1\"", exe.display()),
    )?;
    let scheme = format!(r"Software\Classes\{}", crate::names::LINK_SCHEME);
    set(&scheme, "URL:OpenVaffel link")?;
    set_named(&scheme, "URL Protocol", "")?;
    set(&format!(r"{scheme}\DefaultIcon"), &ico.to_string_lossy())?;
    set(
        &format!(r"{scheme}\shell\open\command"),
        &format!("\"{}\" \"%1\"", exe.display()),
    )?;
    // SAFETY: no item pointers are passed with SHCNE_ASSOCCHANGED.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

pub fn making_copy(runner: &Path, dir: &Path) -> Result<PathBuf> {
    let copy = dir.join("New app");
    std::fs::create_dir_all(&copy)?;
    let runner_exe = exe_in(runner);
    for e in std::fs::read_dir(runner)? {
        let e = e?;
        if e.file_type()?.is_file() {
            let to = if e.path() == runner_exe {
                exe_in(&copy)
            } else {
                copy.join(e.file_name())
            };
            std::fs::copy(e.path(), to)?;
        }
    }
    Ok(exe_in(&copy))
}

/// Downloads are Mac-only for now: on Windows OpenVaffel is built from source.
pub fn shipped_in(_app: &Path) -> Option<crate::Shipped> {
    None
}

pub fn temporary_place(_app: &Path) -> bool {
    false
}

pub fn only_mine(path: &Path) -> bool {
    path.exists()
}

pub fn signing_team(_path: &Path) -> Option<String> {
    None
}

pub fn app_with_id(_id: &str) -> Option<PathBuf> {
    None
}

pub fn read_identity(install: &Path) -> Option<Identity> {
    let bytes = std::fs::read(install.join(IDENTITY_FILE))
        .or_else(|_| std::fs::read(install.join(OLD_IDENTITY_FILE)))
        .ok()?;
    let who: Identity = serde_json::from_slice(&bytes).ok()?;
    (!who.folder.as_os_str().is_empty()).then_some(who)
}

/// SHA-256 over every file in the folder (names and contents, in order), so
/// a changed program, identity or a library dropped beside the program all
/// break it. A copy with a subfolder isn't one we made.
pub fn seal(install: &Path) -> Option<String> {
    let mut files: Vec<_> = std::fs::read_dir(install)
        .ok()?
        .map(|e| e.ok())
        .collect::<Option<Vec<_>>>()?;
    files.sort_by_key(|e| e.file_name());
    let mut h = Sha256::new();
    for e in files {
        if !e.file_type().ok()?.is_file() {
            return None;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        h.update((name.len() as u64).to_le_bytes());
        h.update(name.as_bytes());
        let bytes = std::fs::read(e.path()).ok()?;
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Some(
        h.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
    )
}

pub fn sealed(install: &Path, recorded: &str) -> bool {
    !recorded.is_empty() && seal(install).as_deref() == Some(recorded)
}

pub fn remove_install(install: &Path) {
    if let Some(who) = read_identity(install) {
        let lnk = shortcut_path(&who.name);
        if lnk.exists() {
            let _ = std::fs::remove_file(lnk);
        }
    }
    let _ = std::fs::remove_dir_all(install);
}

pub fn launch(install: &Path, _quiet: bool) -> Result<()> {
    let exe = if install.is_dir() {
        exe_in(install)
    } else {
        install.to_path_buf()
    };
    Command::new(&exe)
        .spawn()
        .with_context(|| format!("starting {}", exe.display()))?;
    Ok(())
}

pub fn open_url(url: &str) {
    let _ = Command::new("explorer").arg(url).spawn();
}

pub fn reveal(path: &Path) {
    let _ = Command::new("explorer")
        .arg(format!("/select,{}", path.display()))
        .spawn();
}

pub fn adopt_identity(id: &str) {
    // SAFETY: the HSTRING outlives the call.
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(id));
    }
}

pub fn closed_folders(home: &Path) -> Vec<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut v: Vec<PathBuf> = [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ]
    .iter()
    .filter_map(|k| env(k))
    .collect();
    v.push(home.join("AppData"));
    v.push(default_install_dir());
    v
}

pub fn allowed_name(name: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    !name.is_empty()
        && !name.contains(['/', ':', '\\', '<', '>', '"', '|', '?', '*'])
        && !name.ends_with(['.', ' '])
        && !name.starts_with('.')
        && !RESERVED.contains(&stem.as_str())
        && !name.eq_ignore_ascii_case("Runner")
}

/// An open process handle, closed when dropped.
struct Process(windows::Win32::Foundation::HANDLE);

impl Process {
    /// Pid 0 is the idle process, never one of ours.
    fn open(
        pid: u32,
        access: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS,
    ) -> Option<Process> {
        if pid == 0 {
            return None;
        }
        // SAFETY: takes no pointers; the handle is owned by the result.
        unsafe { windows::Win32::System::Threading::OpenProcess(access, false, pid) }
            .ok()
            .map(Process)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: a handle OpenProcess gave us, closed once.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

pub fn file_fingerprint(path: &Path) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    // std's volume serial and file index are not stable yet, so ask the
    // handle directly.
    let f = std::fs::File::open(path).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is the open file; `info` is a local the call fills.
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.ok()?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    let written = (u64::from(info.ftLastWriteTime.dwHighDateTime) << 32)
        | u64::from(info.ftLastWriteTime.dwLowDateTime);
    Some(format!(
        "{:x}-{index:x}-{size:x}-{written:x}",
        info.dwVolumeSerialNumber
    ))
}

pub fn process_exe(pid: u32) -> Option<PathBuf> {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{
        QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let p = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` and `len` are locals of the sizes passed; the call writes
    // at most `len` characters and sets `len` to how many it wrote.
    unsafe {
        QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(
        &buf[..len as usize],
    )))
}

pub fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::STILL_ACTIVE;
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let Some(p) = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return false;
    };
    let mut code = 0u32;
    // SAFETY: `code` is a local the call writes into.
    unsafe { GetExitCodeProcess(p.0, &mut code) }.is_ok() && code == STILL_ACTIVE.0 as u32
}

pub fn end_process(pid: u32) -> bool {
    use windows::Win32::System::Threading::{TerminateProcess, PROCESS_TERMINATE};
    Process::open(pid, PROCESS_TERMINATE).is_some_and(|p| {
        // SAFETY: takes no pointers; `p` is a handle with terminate rights.
        unsafe { TerminateProcess(p.0, 1) }.is_ok()
    })
}

/// Windows has no "quit the normal way" to ask of another program's window,
/// and nothing needs one: installing over a copy that is open already
/// refuses, because Windows won't replace a running program's file.
pub fn app_running(install: &Path) -> bool {
    let program = crate::canonical(&exe_in(install));
    all_pids()
        .into_iter()
        .filter_map(process_exe)
        .any(|exe| crate::canonical(&exe) == program)
}

/// Every process id on the system now.
fn all_pids() -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: takes no pointers; the handle is owned (and closed) by `snap`.
    let Ok(handle) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let snap = Process(handle);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut pids = Vec::new();
    // SAFETY: `entry` is a live, sized PROCESSENTRY32W the calls fill in.
    let mut more = unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok();
    while more {
        pids.push(entry.th32ProcessID);
        // SAFETY: as above.
        more = unsafe { Process32NextW(snap.0, &mut entry) }.is_ok();
    }
    pids
}

pub fn quit_app(_install: &Path, _wait: std::time::Duration) -> crate::Quit {
    crate::Quit::Unsupported
}

/// Ends every process whose program is the copy's, then waits for them to
/// be gone.
pub fn close_app(install: &Path, wait: std::time::Duration) -> bool {
    let program = crate::canonical(&exe_in(install));
    for pid in all_pids() {
        if process_exe(pid).is_some_and(|exe| crate::canonical(&exe) == program) {
            end_process(pid);
        }
    }
    let deadline = std::time::Instant::now() + wait;
    while app_running(install) {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    true
}

/// The copy's Start menu shortcut, if it has one. Only the real setup
/// makes them (`make_copy`), so a test setup never names the person's own.
pub fn install_extras(install: &Path) -> Vec<PathBuf> {
    if crate::names::env("INSTALL_DIR").is_some() {
        return Vec::new();
    }
    read_identity(install)
        // The name comes from the copy's own file: a plain name only, so the
        // shortcut it names is in the Start menu folder itself.
        .filter(|who| {
            !who.name.is_empty()
                && !who.name.contains(['/', '\\', ':'])
                && who.name != ".."
                && !who.name.starts_with('.')
        })
        .map(|who| shortcut_path(&who.name))
        .filter(|lnk| lnk.parent() == Some(start_menu().as_path()))
        .filter(|lnk| std::fs::symlink_metadata(lnk).is_ok_and(|m| m.is_file()))
        .into_iter()
        .collect()
}
