//! Everything in OpenVaffel that differs between macOS and Windows lives here,
//! behind one set of functions; no other crate checks which system it's on
//! (the Runner's window code aside).
//!
//! - An installed app is a copy of the prebuilt Runner made into that app:
//!   on a Mac `<dir>/<Name>.app`, on Windows `<dir>\<Name>\<Name>.exe` with
//!   `openvaffel-app.json` beside it and a Start menu shortcut.
//! - The Helper listens on a Unix socket (Mac) or a named pipe (Windows) and
//!   names its caller by the caller's program file.
//! - Programs an app runs are stopped with everything they started: a process
//!   group (Mac) or a Job Object (Windows).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as os;

#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as os;

#[cfg(windows)]
pub mod capture;
pub mod gate;
pub mod handover;
pub mod ipc;
pub mod names;
pub mod nets;
pub mod proc;
pub mod update;
pub mod web;

/// What makes a Runner copy a particular app. Written into the copy at
/// install (Info.plist on a Mac, openvaffel-app.json on Windows) and read by the
/// Runner when it starts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    /// The app's folder (`<root>/apps/<id>`).
    pub folder: PathBuf,
    /// The name people see.
    pub name: String,
    /// `com.openvaffel.<id>` (`app.openas.<id>` for a copy installed before
    /// the rename): Launch Services, notifications, the taskbar.
    pub id: String,
    /// The `openvaffel` program that runs the Helper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<PathBuf>,
    /// The Helper's signing team at install, if it had one: a moved
    /// OpenVaffel found again is trusted only if its Helper has the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_team: Option<String>,
    /// The OpenVaffel window itself (may ask the Helper to make apps).
    #[serde(default)]
    pub manager: bool,
    /// A non-default setup (OPENVAFFEL_ROOT, OPENVAFFEL_INSTALL_DIR,
    /// OPENVAFFEL_ID_PREFIX), carried to apps opened without an environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(String, String)>,
}

/// The environment variables a copy carries (see `Identity::env`).
pub const CARRIED_ENV: [&str; 3] = [
    "OPENVAFFEL_ROOT",
    "OPENVAFFEL_INSTALL_DIR",
    "OPENVAFFEL_ID_PREFIX",
];

/// Where installed apps go by default: ~/Applications on a Mac,
/// %LOCALAPPDATA%\Programs\OpenVaffel on Windows.
pub fn default_install_dir() -> PathBuf {
    os::default_install_dir()
}

/// Where apps were installed by default before the rename (on Windows
/// Programs\OpenAs; on a Mac the same ~/Applications).
pub fn old_default_install_dir() -> PathBuf {
    os::old_default_install_dir()
}

/// The prebuilt Runner in a development tree's target folder:
/// `Runner.app` on a Mac, the `Runner` folder (holding Runner.exe) on Windows.
pub fn runner_bundle_in(target: &Path) -> PathBuf {
    os::runner_bundle_in(target)
}

/// The Runner program inside a bundle (or an installed copy).
pub fn exe_in(bundle: &Path) -> PathBuf {
    os::exe_in(bundle)
}

/// The installed copy a program file belongs to, if it is one.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    os::bundle_of(exe)
}

/// Where an app called `name` is installed in `dir`.
pub fn install_path(dir: &Path, name: &str) -> PathBuf {
    os::install_path(dir, name)
}

/// Whether `path` looks like an installed copy (so cleanup only ever removes those).
pub fn is_install(path: &Path) -> bool {
    os::is_install(path)
}

/// Makes `dest` a copy of `runner` that is this app. `icon(px)` draws the
/// app's icon as PNG bytes at a size. Replaces `dest` if it exists (the
/// caller has checked it belongs to this app): the new copy is built whole
/// beside it and swapped in, so a failure leaves the old copy as it was.
pub fn make_copy(
    runner: &Path,
    dest: &Path,
    who: &Identity,
    icon: &dyn Fn(u32) -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<()> {
    os::make_copy(runner, dest, who, icon)
}

/// A hidden sibling of `install` (`.<name>.<tag>`), where a new copy is
/// built before it's swapped in (or the old one waits on Windows), so the
/// swap is a rename on the same disk.
fn staging_path(install: &Path, tag: &str) -> PathBuf {
    let name = install
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    install.with_file_name(format!(".{name}.{tag}"))
}

/// Whether the copy at `install` is open now: a running process's program
/// is its program.
pub fn app_running(install: &Path) -> bool {
    os::app_running(install)
}

/// A SHA-256 of a file's bytes, as hex.
pub fn file_sha256(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).ok()?;
    Some(hex(&h.finalize()))
}

/// A SHA-256 of some bytes, as hex.
pub fn sha256(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(data))
}

/// Standard base64, padded (for `data:` addresses and the like).
pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A plain copy of the Runner called "New app" inside `dir`, so the Dock or
/// taskbar shows that rather than "Runner" while an app is being made.
/// Returns the program to start.
pub fn making_copy(runner: &Path, dir: &Path) -> anyhow::Result<PathBuf> {
    os::making_copy(runner, dir)
}

/// The identity written into an installed copy. A copy installed before
/// the rename is read as it is now: its folder where the data moved to
/// (`names::current_folder`) and its carried settings under their new names.
pub fn read_identity(install: &Path) -> Option<Identity> {
    let mut who = os::read_identity(install)?;
    who.folder = names::current_folder(&who.folder);
    for (var, _) in &mut who.env {
        *var = names::current_env_name(var);
    }
    Some(who)
}

/// The identity of the copy this program is (None for the plain Runner).
pub fn own_identity() -> Option<Identity> {
    let exe = std::env::current_exe().ok()?;
    read_identity(&bundle_of(&exe)?)
}

/// A downloaded OpenVaffel, as opposed to one built from source: the app
/// and the Helper and Runner it carries. It is sealed (signed and
/// notarized), so nothing is ever written into it: wherever the person puts
/// it, it is the manager of their own setup (see `read_identity`).
#[derive(Debug, Clone, PartialEq)]
pub struct Shipped {
    pub app: PathBuf,
    pub helper: PathBuf,
    pub runner: PathBuf,
}

/// The downloaded OpenVaffel this program is part of (its window or its
/// Helper), if it is one.
pub fn shipped() -> Option<Shipped> {
    let exe = canonical(&std::env::current_exe().ok()?);
    shipped_in(&bundle_of(&exe)?)
}

/// `app` as a downloaded OpenVaffel, if it is one.
pub fn shipped_in(app: &Path) -> Option<Shipped> {
    os::shipped_in(app)
}

/// The downloaded OpenVaffel `path` is part of, if any: its window, its
/// Helper, or the Runner it carries (whose own bundle is Runner.app, so
/// `shipped` doesn't see it).
pub fn shipped_around(path: &Path) -> Option<Shipped> {
    path.ancestors().find_map(shipped_in)
}

/// The folder beside the program at `exe`, or one above it, that holds a
/// prebuilt Runner only this user can change: an installed OpenVaffel on
/// Windows keeps `Runner` beside openvaffel.exe, and a source build keeps it
/// in target, above target/release/openvaffel. Found from the program, so
/// no build machine's paths are written into it.
pub fn runner_home_of(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .take(2)
        .find(|dir| {
            let runner = runner_bundle_in(dir);
            only_mine(&runner) && only_mine(&exe_in(&runner))
        })
        .map(Path::to_path_buf)
}

/// Whether `app` runs from a place it can't stay: the disk image, or the
/// random read-only copy macOS runs a downloaded app from until it's moved
/// (App Translocation). The Helper's place would change from one open to
/// the next, and apps made then would point at nothing.
pub fn temporary_place(app: &Path) -> bool {
    os::temporary_place(app)
}

/// Whether `path` exists, belongs to this user and no one else may change
/// it (a program OpenVaffel runs or copies from must be).
pub fn only_mine(path: &Path) -> bool {
    os::only_mine(path)
}

/// The signing team of a program or app whose signature is intact; None
/// for one signed only on this Mac (or not at all), or broken.
pub fn signing_team(path: &Path) -> Option<String> {
    os::signing_team(path)
}

/// Where the app with bundle id `id` is, as Launch Services knows it (Mac).
pub fn app_with_id(id: &str) -> Option<PathBuf> {
    os::app_with_id(id)
}

/// What a downloaded OpenVaffel says when it runs from the disk image, or
/// from where macOS put it to open it straight after the download.
pub const MOVE_TO_APPLICATIONS: &str =
    "Move OpenVaffel to your Applications folder, then open it again.";

/// The settings of a non-default setup (`CARRIED_ENV`) as this process has
/// them.
pub fn carried_env() -> Vec<(String, String)> {
    CARRIED_ENV
        .iter()
        .filter_map(|var| {
            let name = var.strip_prefix("OPENVAFFEL_")?;
            Some((var.to_string(), names::env(name)?))
        })
        .collect()
}

/// A fingerprint of an installed copy, taken at install: the code-directory
/// hash on a Mac, a SHA-256 of every file in the folder on Windows. The
/// Helper trusts a caller only while its copy still matches.
pub fn seal(install: &Path) -> Option<String> {
    os::seal(install)
}

/// Whether the copy is intact and still matches the recorded seal.
pub fn sealed(install: &Path, recorded: &str) -> bool {
    os::sealed(install, recorded)
}

/// Removes an installed copy and anything install added for it (the Start
/// menu shortcut on Windows).
pub fn remove_install(install: &Path) {
    os::remove_install(install)
}

/// Opens an installed app (or any copy of the Runner). `quiet`: never in
/// front of the person (test runs).
pub fn launch(install: &Path, quiet: bool) -> anyhow::Result<()> {
    os::launch(install, quiet)
}

/// Opens a web page (http or https only; the caller checks) in the
/// person's browser.
pub fn open_url(url: &str) {
    os::open_url(url)
}

/// Shows a file in the Finder / Explorer.
pub fn reveal(path: &Path) {
    os::reveal(path)
}

/// Called first thing by the Runner: on Windows the process takes the app's
/// own taskbar identity (it groups with its shortcut and shows its name).
pub fn adopt_identity(id: &str) {
    os::adopt_identity(id)
}

/// System folders whose insides an app may never be handed (the system,
/// programs, other apps' settings). The home itself and the disk are refused
/// separately, as anything that contains the home is.
pub fn closed_folders(home: &Path) -> Vec<PathBuf> {
    os::closed_folders(home)
}

/// Which version of an app's code is in place: grants, and an Explore app's
/// declared powers, are tied to it. While a change waits to be saved, its
/// code is what runs, so it is a version of its own (`pending-…`); otherwise
/// it is the saved version's time (`version.json`), or `first`.
pub fn version_key(folder: &Path) -> String {
    let pending = folder.join(".pending");
    if pending.join("app/index.html").exists() {
        let made = std::fs::metadata(&pending)
            .and_then(|m| m.created().or_else(|_| m.modified()))
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        return format!("pending-{made}");
    }
    saved_version_key(folder)
}

/// A fingerprint of the code that runs (the waiting change's, if any): every
/// file under `app/` by its path and bytes. Unlike `version_key`, the same
/// code always gives the same fingerprint, whatever undo or restore wrote
/// beside it, so an Explore app stays bound to its listing exactly while its
/// code is the published code. Empty if there is no code.
pub fn code_fingerprint(folder: &Path) -> String {
    use sha2::{Digest, Sha256};
    let (root, files) = code_files(folder);
    if files.is_empty() {
        return String::new();
    }
    let mut h = Sha256::new();
    for f in files {
        let bytes = std::fs::read(&f).unwrap_or_default();
        h.update(code_rel(&root, &f).as_bytes());
        h.update([0]);
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    hex(&h.finalize())
}

/// A cheap stand-in for `code_fingerprint` to cache it by (`code_stamp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeStamp {
    /// Which code runs (saved or waiting) and every file's path, size and
    /// modified time (on Unix also its inode and change time), read without
    /// opening any file.
    pub key: String,
    /// The latest of those times; `None` when a file's times couldn't be read.
    pub newest: Option<std::time::SystemTime>,
}

/// How long after the newest file time a stamp is trusted. A file's times
/// come from a clock that may tick coarsely (about 16 ms on Windows, a few
/// ms for Linux file systems, 2 s on FAT), so a rewrite of the same size in
/// the same tick keeps every time the same. Only code whose files are all
/// older than this, when its fingerprint was taken, can't have been
/// rewritten unseen since.
pub const STAMP_SETTLE: std::time::Duration = std::time::Duration::from_secs(3);

impl CodeStamp {
    /// Whether a fingerprint taken at `taken` (read after this stamp) still
    /// holds for code with the same stamp: every file's time was at least
    /// `STAMP_SETTLE` before `taken`, so any rewrite since would show in its
    /// time. Code edited just before (or times in the future) is read again.
    pub fn settled_before(&self, taken: std::time::SystemTime) -> bool {
        self.newest.is_some_and(|newest| {
            taken
                .duration_since(newest)
                .is_ok_and(|d| d >= STAMP_SETTLE)
        })
    }
}

/// The stamp of the code that runs: same stamp, same fingerprint, as long
/// as it has settled (`CodeStamp::settled_before`).
pub fn code_stamp(folder: &Path) -> CodeStamp {
    use sha2::{Digest, Sha256};
    use std::time::UNIX_EPOCH;
    let (root, files) = code_files(folder);
    let mut h = Sha256::new();
    h.update(root.to_string_lossy().as_bytes());
    let mut newest = Some(UNIX_EPOCH);
    for f in files {
        let m = std::fs::metadata(&f).ok();
        let modified = m.as_ref().and_then(|m| m.modified().ok());
        newest = newest.zip(modified).map(|(a, b)| a.max(b));
        let nanos = |t: Option<std::time::SystemTime>| {
            t.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos())
        };
        h.update([0]);
        h.update(code_rel(&root, &f).as_bytes());
        h.update([0]);
        h.update(m.as_ref().map_or(u64::MAX, |m| m.len()).to_le_bytes());
        h.update(nanos(modified).to_le_bytes());
        // A file replaced (a new inode) or written at all (its change
        // time, which nothing can set back) shows here too.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let changed = m.as_ref().and_then(|m| {
                let secs = u64::try_from(m.ctime()).ok()?;
                let nanos = u32::try_from(m.ctime_nsec()).ok()?;
                Some(UNIX_EPOCH + std::time::Duration::new(secs, nanos))
            });
            newest = newest.zip(changed).map(|(a, b)| a.max(b));
            h.update(m.as_ref().map_or(0, MetadataExt::ino).to_le_bytes());
            h.update(nanos(changed).to_le_bytes());
        }
    }
    CodeStamp {
        key: hex(&h.finalize()),
        newest,
    }
}

/// The code that runs (the waiting change's, if any): its folder, and every
/// file under it, sorted.
fn code_files(folder: &Path) -> (PathBuf, Vec<PathBuf>) {
    let pending = folder.join(".pending/app");
    let root = if pending.join("index.html").exists() {
        pending
    } else {
        folder.join("app")
    };
    let mut files = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                files.push(e.path());
            }
        }
    }
    files.sort();
    (root, files)
}

fn code_rel(root: &Path, f: &Path) -> String {
    f.strip_prefix(root)
        .unwrap_or(f)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Characters that change how text shows without showing themselves: the
/// Unicode format characters (category Cf), the line and paragraph
/// separators, variation selectors, the combining grapheme joiner, the
/// Mongolian free variation selectors, the Hangul fillers and the braille
/// blank. Words from outside (a link) with any of these are refused.
pub fn hidden_char(c: char) -> bool {
    matches!(c as u32,
        0xAD | 0x34F | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2
        | 0x115F..=0x1160 | 0x180B..=0x180E | 0x200B..=0x200F | 0x2028..=0x202E
        | 0x2060..=0x2064 | 0x2066..=0x206F | 0x2800 | 0x3164 | 0xFE00..=0xFE0F
        | 0xFEFF | 0xFFA0 | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F
        | 0xE0100..=0xE01EF)
}

/// Words from outside as they may be shown and kept: `None` if any
/// character is a control or hidden one (`hidden_char`); otherwise every
/// run of whitespace made one space, so nothing sits out of sight past a
/// long gap.
pub fn plain_words(words: &str) -> Option<String> {
    if words.chars().any(|c| c.is_control() || hidden_char(c)) {
        return None;
    }
    Some(words.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The saved version's key, whether or not a change is waiting.
pub fn saved_version_key(folder: &Path) -> String {
    std::fs::read_to_string(folder.join("version.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("t").map(|t| t.to_string()))
        .unwrap_or_else(|| "first".into())
}

/// Whether an app folder's internet switch is on (`permissions.json`), as
/// last written, whichever version it was given for.
pub fn network_switch(folder: &Path) -> bool {
    std::fs::read_to_string(folder.join("permissions.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("network").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// A path resolved (links, `..`) in the form people and other paths use: on
/// Windows without the `\\?\` prefix canonicalize adds, so it compares
/// with ordinary paths. Falls back to the path itself when it doesn't exist.
pub fn canonical(p: &Path) -> PathBuf {
    let c = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            if rest.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(rest);
            }
        }
    }
    c
}

/// The name an installed copy may have on this system: no path or
/// reserved characters, nothing Windows refuses (CON, a trailing dot).
pub fn allowed_name(name: &str) -> bool {
    os::allowed_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    /// A grey square PNG of `px` pixels (stored deflate, no compressor).
    fn solid_png(px: u32) -> Vec<u8> {
        fn crc(data: &[u8]) -> u32 {
            let mut c = 0xffff_ffffu32;
            for &b in data {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xedb8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc(&body).to_be_bytes());
        }
        let mut raw = Vec::new();
        for _ in 0..px {
            raw.push(0);
            raw.extend(std::iter::repeat_n([128u8, 128, 128, 255], px as usize).flatten());
        }
        let mut z = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
        for (i, b) in blocks.iter().enumerate() {
            z.push((i + 1 == blocks.len()) as u8);
            z.extend_from_slice(&(b.len() as u16).to_le_bytes());
            z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
            z.extend_from_slice(b);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&px.to_be_bytes());
        ihdr.extend_from_slice(&px.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// A stamp is trusted only once every file is `STAMP_SETTLE` older
    /// than the fingerprint taken with it; unreadable or future times never.
    #[test]
    fn a_stamp_is_trusted_only_once_its_files_have_settled() {
        let taken = std::time::SystemTime::now();
        let at = |newest: Option<std::time::SystemTime>| CodeStamp {
            key: String::new(),
            newest,
        };
        let ago = |d: std::time::Duration| Some(taken - d);
        assert!(at(ago(STAMP_SETTLE)).settled_before(taken));
        assert!(at(ago(STAMP_SETTLE * 100)).settled_before(taken));
        assert!(!at(ago(STAMP_SETTLE / 2)).settled_before(taken));
        assert!(!at(Some(taken)).settled_before(taken));
        assert!(!at(Some(taken + STAMP_SETTLE)).settled_before(taken));
        assert!(!at(None).settled_before(taken));
    }

    #[test]
    fn code_stamps_see_files_and_their_times() {
        let d = std::env::temp_dir().join(format!("oa-stamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        // No code: nothing to be newer than.
        assert_eq!(code_stamp(&d).newest, Some(std::time::UNIX_EPOCH));
        let index = d.join("app/index.html");
        std::fs::write(&index, "one").unwrap();
        let first = code_stamp(&d);
        let modified = std::fs::metadata(&index).unwrap().modified().unwrap();
        assert!(first.newest.is_some_and(|n| n >= modified));
        assert!(!first.settled_before(std::time::SystemTime::now()));
        // A file whose time is set well back: settled, and a new stamp.
        let old = std::time::SystemTime::now() - STAMP_SETTLE * 10;
        let file = std::fs::File::options().write(true).open(&index).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        let back = code_stamp(&d);
        assert_ne!(back.key, first.key);
        #[cfg(not(unix))]
        assert!(back.settled_before(std::time::SystemTime::now()));
        std::fs::write(d.join("app/more.js"), "x").unwrap();
        assert_ne!(code_stamp(&d).key, back.key);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_program_belongs_to_its_copy() {
        #[cfg(target_os = "macos")]
        assert_eq!(
            bundle_of(Path::new("/A/Plants.app/Contents/MacOS/Plants")),
            Some(PathBuf::from("/A/Plants.app"))
        );
        #[cfg(windows)]
        {
            assert_eq!(
                bundle_of(Path::new(r"C:\P\Plants\Plants.exe")),
                Some(PathBuf::from(r"C:\P\Plants"))
            );
            assert_eq!(bundle_of(Path::new(r"C:\P\Plants\Other.exe")), None);
        }
        assert_eq!(bundle_of(Path::new("/usr/bin/python3")), None);
    }

    /// Started by `an_install_round_trips_its_identity` as an open app.
    #[test]
    #[ignore]
    fn an_open_app_waits() {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    #[test]
    fn an_install_round_trips_its_identity() {
        let tmp = std::env::temp_dir().join(format!("oa-plat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let target = tmp.join("target");
        let runner = runner_bundle_in(&target);
        // A stand-in Runner: on a Mac a minimal bundle, on Windows a folder.
        #[cfg(target_os = "macos")]
        {
            let c = runner.join("Contents");
            std::fs::create_dir_all(c.join("MacOS")).unwrap();
            std::fs::create_dir_all(c.join("Resources")).unwrap();
            std::fs::copy("/usr/bin/true", c.join("MacOS/Runner")).unwrap();
            let mut d = plist::Dictionary::new();
            d.insert(
                "CFBundleExecutable".into(),
                plist::Value::String("Runner".into()),
            );
            d.insert(
                "CFBundleIdentifier".into(),
                plist::Value::String("com.openvaffel.runner".into()),
            );
            plist::Value::Dictionary(d)
                .to_file_xml(c.join("Info.plist"))
                .unwrap();
        }
        #[cfg(windows)]
        {
            std::fs::create_dir_all(&runner).unwrap();
            std::fs::write(exe_in(&runner), b"MZ stand-in").unwrap();
        }
        std::env::set_var("OPENVAFFEL_INSTALL_DIR", &tmp);
        let who = Identity {
            folder: tmp.join("apps/tea"),
            name: "Tea Timer".into(),
            id: "com.openvaffel.test.tea".into(),
            helper: Some(tmp.join("openvaffel")),
            helper_team: Some("TEAM123456".into()),
            manager: false,
            env: vec![("OPENVAFFEL_ROOT".into(), tmp.to_string_lossy().into_owned())],
        };
        let dest = install_path(&tmp.join("Applications"), &who.name);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let icon = |px: u32| -> anyhow::Result<Vec<u8>> { Ok(solid_png(px)) };
        make_copy(&runner, &dest, &who, &icon).unwrap();
        assert!(is_install(&dest));
        assert!(exe_in(&dest).is_file());
        assert_eq!(read_identity(&dest), Some(who.clone()));
        assert_eq!(bundle_of(&exe_in(&dest)), Some(dest.clone()));
        let s = seal(&dest).unwrap();
        assert!(sealed(&dest, &s));
        // Replaced: built beside it and swapped in, nothing left over.
        let renamed = Identity {
            name: "Tea Timer".into(),
            id: "com.openvaffel.test.tea2".into(),
            ..who.clone()
        };
        make_copy(&runner, &dest, &renamed, &icon).unwrap();
        assert_eq!(read_identity(&dest), Some(renamed.clone()));
        assert!(exe_in(&dest).is_file());
        let leftovers = |dir: &Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
                .count()
        };
        assert_eq!(leftovers(dest.parent().unwrap()), 0);
        // A copy that fails to build leaves the old one as it was.
        let broken = |_: u32| -> anyhow::Result<Vec<u8>> { anyhow::bail!("no icon") };
        assert!(make_copy(&runner, &dest, &who, &broken).is_err());
        assert_eq!(read_identity(&dest), Some(renamed));
        assert_eq!(leftovers(dest.parent().unwrap()), 0);
        let s = seal(&dest).unwrap();
        assert!(sealed(&dest, &s));
        // An open app's copy isn't replaced, and nothing of it is lost. The
        // "app" is this test program, running the test that only waits.
        #[cfg(windows)]
        {
            std::fs::copy(std::env::current_exe().unwrap(), exe_in(&dest)).unwrap();
            let mut open = std::process::Command::new(exe_in(&dest))
                .args(["--exact", "tests::an_open_app_waits", "--ignored"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let t = std::time::Instant::now();
            while !app_running(&dest) && t.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(app_running(&dest));
            let refused = make_copy(&runner, &dest, &who, &icon);
            let _ = open.kill();
            let _ = open.wait();
            assert!(refused.is_err());
            assert!(exe_in(&dest).is_file());
            assert!(read_identity(&dest).is_some());
            assert_eq!(leftovers(dest.parent().unwrap()), 0);
        }
        // Anything added beside the program breaks the seal (on a Mac,
        // codesign --verify refuses extra files in the bundle too).
        #[cfg(windows)]
        {
            std::fs::write(dest.join("extra.dll"), b"x").unwrap();
            assert!(!sealed(&dest, &s));
        }
        remove_install(&dest);
        assert!(!dest.exists());
        std::env::remove_var("OPENVAFFEL_INSTALL_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

// ---- Processes and files, for handing the Helper over --------------------------

/// A file's identity as it is now (device or volume, inode or file index,
/// size, modification time), as a short string; None if it can't be read.
/// A rebuild in place changes the size or the time, a new file the index.
pub fn file_fingerprint(path: &Path) -> Option<String> {
    os::file_fingerprint(path)
}

/// The program file of a running process.
pub fn process_exe(pid: u32) -> Option<PathBuf> {
    os::process_exe(pid)
}

/// Whether a process is still running.
pub fn process_alive(pid: u32) -> bool {
    os::process_alive(pid)
}

/// Ends a process: SIGTERM on a Mac, TerminateProcess on Windows.
pub fn end_process(pid: u32) -> bool {
    os::end_process(pid)
}

/// What asking a running copy to quit came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quit {
    NotRunning,
    Quit,
    /// It said no, or was still running when the wait ran out.
    Refused,
    Unsupported,
}

/// Asks the running copy installed at `install` to quit the normal way and
/// waits up to `wait` for it to be gone. Never touches another copy.
pub fn quit_app(install: &Path, wait: std::time::Duration) -> Quit {
    os::quit_app(install, wait)
}

/// Closes the copy installed at `install` before the app is deleted, and
/// waits up to `wait` for it to be gone; whether it's closed. On a Mac it
/// is asked to quit the normal way (`quit_app`), so it may still say no.
/// Windows has no normal way to ask another program's window, so there its
/// processes are ended: what it saved goes to the Recycle Bin with it.
pub fn close_app(install: &Path, wait: std::time::Duration) -> bool {
    os::close_app(install, wait)
}

/// What install put outside the copy at `install`, which goes with it when
/// the app is deleted: its Start menu shortcut on Windows (only the real
/// setup makes one), nothing on a Mac. Read before the copy goes.
pub fn install_extras(install: &Path) -> Vec<PathBuf> {
    os::install_extras(install)
}

/// Moves `paths` to the Trash (the Recycle Bin on Windows), never deleting
/// anything for good. A link is moved itself, never what it points to. On
/// a Mac it asks the file manager, not the Finder: the Helper runs in the
/// background, and asking the Finder would need the person's leave.
pub fn to_bin(paths: &[PathBuf]) -> anyhow::Result<()> {
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut bin = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        bin.set_delete_method(DeleteMethod::NsFileManager);
    }
    bin.delete_all(paths).map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
mod process_tests {
    use super::*;
    use std::time::Duration;

    /// A fresh folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oa-plat-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_fingerprint_holds_until_the_file_changes() {
        let dir = scratch("fingerprint");
        let f = dir.join("OAHelper");
        std::fs::write(&f, b"one").unwrap();
        let first = file_fingerprint(&f).unwrap();
        assert_eq!(file_fingerprint(&f).as_deref(), Some(first.as_str()));
        // A different length, so the test doesn't rest on the clock's grain.
        std::fs::write(&f, b"two, longer").unwrap();
        assert_ne!(file_fingerprint(&f).unwrap(), first);
        assert_eq!(file_fingerprint(&dir.join("missing")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn this_process_is_alive_and_has_its_program() {
        let me = std::process::id();
        assert!(process_alive(me));
        let exe = process_exe(me).unwrap();
        assert_eq!(
            canonical(&exe),
            canonical(&std::env::current_exe().unwrap())
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_ended_child_is_gone() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(process_alive(pid));
        assert!(end_process(pid));
        // Reaped first: a finished child nobody waited for still answers.
        child.wait().unwrap();
        assert!(!process_alive(pid));
    }

    #[test]
    fn no_process_is_pid_zero() {
        assert!(!process_alive(0));
        assert!(!end_process(0));
        assert_eq!(process_exe(0), None);
    }

    #[test]
    fn the_lifecycle_lock_waits_for_its_holder() {
        let root = scratch("lock");
        let held = ipc::lifecycle_lock(&root).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let r = root.clone();
        let t = std::thread::spawn(move || {
            let second = ipc::lifecycle_lock(&r).unwrap();
            tx.send(()).unwrap();
            drop(second);
        });
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        drop(held);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn both_ends_see_this_process() {
        let root = scratch("peer");
        let listener = ipc::Listener::bind(&root).unwrap();
        let client = ipc::connect(&root).unwrap();
        let server = listener.accept().unwrap();
        let me = Some(std::process::id());
        assert_eq!(client.peer_pid(), me);
        assert_eq!(server.peer_pid(), me);
        assert_eq!(
            client.peer_exe().map(|p| canonical(&p)),
            Some(canonical(&std::env::current_exe().unwrap()))
        );
        listener.close();
        assert!(!ipc::address(&root).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn closing_leaves_a_newer_socket_alone() {
        let root = scratch("close");
        let listener = ipc::Listener::bind(&root).unwrap();
        let addr = ipc::address(&root);
        // A newer Helper's socket, moved over the path, so it is surely
        // another file and not a reused inode.
        let newer = root.join("newer.sock");
        let _other = std::os::unix::net::UnixListener::bind(&newer).unwrap();
        std::fs::rename(&newer, &addr).unwrap();
        listener.close();
        assert!(addr.exists());
        let _ = std::fs::remove_file(&addr);
        let _ = std::fs::remove_dir_all(&root);
    }
}
