use super::*;

// ---- Paths ---------------------------------------------------------------------

/// OpenVaffel's own code: the downloaded OpenVaffel.app (its window, Helper
/// and Runner), or for a source install the checkout and the target folder
/// the Helper and the Runner every app is copied from are built in. No app
/// may reach it through its folder: a folder inside it, or one that holds it
/// (like ~/Developer, or /Applications), can't be chosen, since moving a
/// folder above it, or adding build settings beside it, would get around any
/// rule on the paths inside. File calls refuse paths inside it under full
/// access too, but full access can run programs, so it isn't a boundary
/// there; shared apps never get it.
static OWN_CODE: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();

/// Called once at start with the Helper this app talks to.
pub fn close_own_code(helper: Option<&Path>) {
    let home = openvaffel_platform::canonical(&dirs::home_dir().unwrap_or_default());
    let exe = std::env::current_exe().unwrap_or_default();
    let own = own_code(&exe, helper, &home);
    if own.is_empty() {
        eprintln!("OpenVaffel's own code wasn't found: folders holding it aren't refused");
    }
    let _ = OWN_CODE.set(own);
}

/// The folders to close for the Runner program at `exe` talking to `helper`:
/// - the downloaded OpenVaffel.app either is part of (the window itself, the
///   Runner it carries, or the Helper an installed app talks to);
/// - otherwise (a source install) the checkout this Runner was built from
///   (saved apps' copies carry the same path), and the one holding the
///   Helper (the nearest folder above it with a Cargo.toml, else the
///   Helper's own folder);
/// - the folder holding the prebuilt Runner beside the Helper (a target
///   folder outside the checkout, or an install folder on Windows), and the
///   prebuilt Runner this program runs from, if it is one.
///
/// Never home or a folder above it, which a stray Cargo.toml could
/// otherwise make.
pub(crate) fn own_code(exe: &Path, helper: Option<&Path>, home: &Path) -> Vec<PathBuf> {
    use openvaffel_platform::{bundle_of, canonical, runner_bundle_in, runner_home_of};
    // Home in the same form as every folder below (on Windows without the
    // `\\?\` prefix `canonicalize` adds), or a home given with it would
    // never match them, and the checks that keep it open would pass it by.
    let home = canonical(home);
    let exe = canonical(exe);
    let helper = helper.map(canonical);
    let shipped: Vec<PathBuf> = std::iter::once(exe.as_path())
        .chain(helper.as_deref())
        .filter_map(|p| openvaffel_platform::shipped_around(p).map(|s| s.app))
        .collect();
    // Where a source build was made; a downloaded one was built elsewhere,
    // so the path means nothing here.
    let built_in = shipped
        .is_empty()
        .then(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".."));
    let helper_checkout = helper
        .as_deref()
        .filter(|h| openvaffel_platform::shipped_around(h).is_none())
        .map(|h| {
            h.ancestors()
                .skip(1)
                .take_while(|d| !home.starts_with(d))
                .find(|d| d.join("Cargo.toml").is_file())
                .or_else(|| h.parent())
                .map_or_else(|| h.to_path_buf(), Path::to_path_buf)
        });
    let runner_home = helper.as_deref().and_then(runner_home_of);
    // The prebuilt Runner itself (a load check runs it as it is).
    let own_runner =
        bundle_of(&exe).filter(|b| b.parent().is_some_and(|dir| runner_bundle_in(dir) == *b));
    let mut out: Vec<PathBuf> = vec![];
    for d in shipped
        .into_iter()
        .chain(built_in)
        .chain(helper_checkout)
        .chain(runner_home)
        .chain(own_runner)
    {
        let d = canonical(&d);
        if !d.exists() || home.starts_with(&d) || d.parent().is_none() {
            continue;
        }
        // Windows: paths resolved by std keep a \\?\ prefix; match both.
        for form in [d.canonicalize().ok(), Some(d)].into_iter().flatten() {
            if !out.contains(&form) {
                out.push(form);
            }
        }
    }
    out
}

fn own() -> &'static [PathBuf] {
    OWN_CODE.get().map(Vec::as_slice).unwrap_or_default()
}

/// Whether `p` (already resolved) is inside OpenVaffel's own code.
pub fn is_own_code(p: &Path) -> bool {
    own().iter().any(|d| p.starts_with(d))
}

/// Whether `p` (already resolved) holds OpenVaffel's own code.
pub fn holds_own_code(p: &Path) -> bool {
    own().iter().any(|d| d.starts_with(p))
}

fn not_own_code(p: PathBuf, rel: &str) -> Result<PathBuf, String> {
    if is_own_code(&p) {
        Err(format!(
            "“{rel}” is part of OpenVaffel itself, so apps can't open it"
        ))
    } else {
        Ok(p)
    }
}

/// Resolves a page's relative path inside `root`. `must_exist` paths are
/// resolved fully; a new path's parent must exist and be inside.
pub fn resolve(root: &Path, rel: &str, must_exist: bool) -> Result<PathBuf, String> {
    if rel.contains('\0') {
        return Err("bad path".into());
    }
    let rel_p = Path::new(rel);
    for c in rel_p.components() {
        match c {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(format!("“{rel}” is outside the folder")),
        }
    }
    let root = root
        .canonicalize()
        .map_err(|_| "the folder is gone".to_string())?;
    let p = root.join(rel_p);
    let inside = |c: &Path| -> Result<(), String> {
        if c.starts_with(&root) {
            Ok(())
        } else {
            Err(format!("“{rel}” is outside the folder"))
        }
    };
    if must_exist || p.symlink_metadata().is_ok() {
        let c = p
            .canonicalize()
            .map_err(|_| format!("“{rel}” doesn't exist"))?;
        inside(&c)?;
        return not_own_code(c, rel);
    }
    let parent = p.parent().ok_or("bad path")?;
    let pc = parent
        .canonicalize()
        .map_err(|_| format!("the folder for “{rel}” doesn't exist"))?;
    inside(&pc)?;
    not_own_code(pc.join(p.file_name().ok_or("bad path")?), rel)
}

pub(crate) fn entry(root: &Path, p: &Path) -> Value {
    let m = std::fs::metadata(p).ok();
    let rel = p
        .strip_prefix(root)
        .map(|r| r.to_string_lossy().into_owned())
        .unwrap_or_default();
    let time = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
    };
    json!({
        "name": p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        "path": rel,
        "dir": m.as_ref().is_some_and(|m| m.is_dir()),
        "size": m.as_ref().map(|m| m.len()).unwrap_or(0),
        "modified": m.as_ref().and_then(|m| time(m.modified())),
        "created": m.as_ref().and_then(|m| time(m.created())),
        "ext": p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
    })
}

pub(crate) fn mime_of(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("txt" | "md") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// The reverse of `b64`: None if it isn't base64.
pub(crate) fn unb64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let s = s.trim_end_matches('=').as_bytes();
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for c in s.chunks(4) {
        let mut n = 0u32;
        for (i, &b) in c.iter().enumerate() {
            n |= val(b)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if c.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if c.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// A file's bytes, at most `max`: only an ordinary file (a pipe or a
/// device has no real size and may never end), and never more than `max`
/// even if it grows while it is read.
pub(crate) fn read_capped(p: &Path, max: u64, too_big: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    // Asked before opening: opening a pipe waits for someone to write to it.
    if !std::fs::metadata(p).map_err(|e| e.to_string())?.is_file() {
        return Err("that isn't a file".into());
    }
    let f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let meta = f.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("that isn't a file".into());
    }
    if meta.len() > max {
        return Err(too_big.into());
    }
    let mut b = Vec::with_capacity(meta.len() as usize);
    f.take(max + 1)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if b.len() as u64 > max {
        return Err(too_big.into());
    }
    Ok(b)
}

/// One file operation inside `root`.
pub fn file_op(root: &Path, op: &str, a: &Value) -> Result<Value, String> {
    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("");
    match op {
        "list" => {
            let dir = resolve(root, s("path"), true)?;
            let root_c = root.canonicalize().map_err(|e| e.to_string())?;
            let mut out = vec![];
            for e in std::fs::read_dir(&dir)
                .map_err(|e| e.to_string())?
                .flatten()
            {
                let name = e.file_name();
                if name.to_string_lossy().starts_with('.') {
                    continue;
                }
                // A link that leads outside the folder isn't shown at all.
                // Nor is OpenVaffel's own code.
                if !e
                    .path()
                    .canonicalize()
                    .is_ok_and(|c| c.starts_with(&root_c) && !is_own_code(&c))
                {
                    continue;
                }
                out.push(entry(&root_c, &e.path()));
                if out.len() >= MAX_LIST {
                    break;
                }
            }
            Ok(json!(out))
        }
        "stat" => {
            let p = resolve(root, s("path"), true)?;
            Ok(entry(&root.canonicalize().map_err(|e| e.to_string())?, &p))
        }
        "readText" => {
            let p = resolve(root, s("path"), true)?;
            let b = read_capped(&p, MAX_READ, "that file is too big to read as text")?;
            Ok(json!(String::from_utf8_lossy(&b)))
        }
        "readDataURL" => {
            let p = resolve(root, s("path"), true)?;
            let b = read_capped(&p, MAX_DATA_URL, "that file is too big")?;
            Ok(json!(format!("data:{};base64,{}", mime_of(&p), b64(&b))))
        }
        "writeText" => {
            let text = s("text");
            if text.len() > MAX_WRITE {
                return Err("too much to write at once".into());
            }
            let p = resolve(root, s("path"), false)?;
            if p.is_dir() {
                return Err("that's a folder".into());
            }
            std::fs::write(&p, text).map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "mkdir" => {
            // One level at a time, so every parent is checked.
            let rel = s("path");
            let mut cur = PathBuf::new();
            for c in Path::new(rel).components() {
                cur.push(c);
                let p = resolve(root, &cur.to_string_lossy(), false)?;
                if !p.exists() {
                    std::fs::create_dir(&p).map_err(|e| e.to_string())?;
                }
            }
            Ok(json!(true))
        }
        "move" | "copy" => {
            let from = resolve(root, s("from"), true)?;
            let to = resolve(root, s("to"), false)?;
            if to.symlink_metadata().is_ok() {
                return Err(format!("“{}” already exists", s("to")));
            }
            if op == "move" {
                std::fs::rename(&from, &to).map_err(|e| e.to_string())?;
            } else {
                if from.is_dir() {
                    return Err("only files can be copied".into());
                }
                std::fs::copy(&from, &to).map_err(|e| e.to_string())?;
            }
            Ok(json!(true))
        }
        "trash" => {
            let p = resolve(root, s("path"), true)?;
            if p == root.canonicalize().map_err(|e| e.to_string())? {
                return Err("the folder itself can't be trashed".into());
            }
            trash::delete(&p).map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "reveal" => {
            let p = resolve(root, s("path"), true)?;
            openvaffel_platform::reveal(&p);
            Ok(json!(true))
        }
        _ => Err(format!("unknown file call “{op}”")),
    }
}

#[cfg(test)]
mod b64_tests {
    #[test]
    fn base64_round_trips() {
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(super::unb64(&super::b64(&bytes)).unwrap(), bytes);
        }
        assert_eq!(super::unb64("aGk=").unwrap(), b"hi");
        assert!(super::unb64("a*b=").is_none());
        assert!(super::unb64("abcde").is_none());
    }
}
