//! Sharing an app as one file (`<Name>.vaffel`; `.openas` files shared
//! before the rename open the same way): its code and icon, never
//! its data, permissions or history. Opening the file installs a copy that
//! starts with no permissions and can never get full access; after that it's
//! the receiver's own app, changed by asking like any other (remix).
//!
//! A shared file is someone else's code, so it's unpacked into a temporary
//! folder and checked before anything is installed: only the expected files,
//! no links, no paths outside, and size limits.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::{install, make, paths};

pub(crate) const MAX_BYTES: u64 = 30 << 20;
const MAX_FILES: usize = 2000;
/// What a shared file says about itself.
const MANIFEST: &str = "vaffel.json";
/// The same, in files shared before the rename (`.openas` files): read, never written.
const OLD_MANIFEST: &str = "openas.json";

/// Writes `<Name>.vaffel` into `dir` (or Downloads) and returns its path.
pub fn export(app_folder: &Path, dir: Option<&Path>) -> Result<PathBuf> {
    let info = make::read_info(app_folder)?;
    let stage = std::env::temp_dir().join(format!("openvaffel-share-{}", unique()));
    std::fs::create_dir_all(&stage)?;
    let r = (|| -> Result<PathBuf> {
        copy_tree(&app_folder.join("app"), &stage.join("app"))?;
        if let Ok(svg) = std::fs::read_to_string(app_folder.join("icon.svg")) {
            std::fs::write(stage.join("icon.svg"), svg)?;
        }
        let manifest = json!({ "format": 1, "name": info.name, "made_with": info.model, "shared": make::now() });
        std::fs::write(
            stage.join(MANIFEST),
            serde_json::to_string_pretty(&manifest)?,
        )?;
        let out_dir = dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dirs::download_dir().unwrap_or_else(std::env::temp_dir));
        let safe: String = info
            .name
            .chars()
            .map(|c| if "/:\\".contains(c) { '-' } else { c })
            .collect();
        let mut out = out_dir.join(format!("{safe}.vaffel"));
        let mut n = 2;
        while out.exists() {
            out = out_dir.join(format!("{safe} {n}.vaffel"));
            n += 1;
        }
        zip_dir(&stage, &out).context("couldn't write the shared file")?;
        Ok(out)
    })();
    let _ = std::fs::remove_dir_all(&stage);
    r
}

/// How long an earlier share's file is kept: long enough for a slow
/// AirDrop or upload to finish reading it.
const KEEP_SHARED: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Writes `<Name>.vaffel` for the share sheet into a folder of its own under
/// `sharing` (`names::sharing_dir`), so the file is always called after the
/// app and never piles up in Downloads. Folders older than a day, left by
/// earlier shares, go first.
pub fn export_for_sheet(app_folder: &Path, sharing: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(sharing)?;
    // Only a real folder: never one a link has replaced.
    if !std::fs::symlink_metadata(sharing)?.is_dir() {
        anyhow::bail!("the sharing folder isn't a folder");
    }
    sweep(sharing, KEEP_SHARED, std::time::SystemTime::now());
    // A folder of its own: `create_dir` fails rather than share one.
    let mut tries = 0;
    let dir = loop {
        let dir = sharing.join(unique());
        match std::fs::create_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 100 => tries += 1,
            r => break r.map(|()| dir)?,
        }
    };
    export(app_folder, Some(&dir)).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&dir);
    })
}

/// Removes the share folders (named by `unique`) in `sharing` last changed
/// more than `keep` before `now`; nothing else there. Links are removed,
/// never followed.
fn sweep(sharing: &Path, keep: std::time::Duration, now: std::time::SystemTime) {
    for e in std::fs::read_dir(sharing).into_iter().flatten().flatten() {
        if !is_unique_name(&e.file_name().to_string_lossy()) {
            continue;
        }
        let p = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > keep);
        if !old {
            continue;
        }
        let _ = if meta.is_dir() {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
    }
}

/// A received file, unpacked and checked, not yet installed.
pub struct Received {
    pub dir: PathBuf,
    pub name: String,
    pub made_with: String,
}

impl Drop for Received {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Unpacks a shared file into a temporary folder and checks every entry.
pub fn open(file: &Path) -> Result<Received> {
    if std::fs::metadata(file).context("the shared file")?.len() > MAX_BYTES {
        bail!("This file is too big to be a shared app.");
    }
    let dir = std::env::temp_dir().join(format!("openvaffel-received-{}", unique()));
    std::fs::create_dir_all(&dir)?;
    let received = Received {
        dir: dir.clone(),
        name: String::new(),
        made_with: String::new(),
    };
    unzip(file, &dir)?;
    let (mut bytes, mut files) = (0u64, 0usize);
    check_tree(&dir, &dir, &mut bytes, &mut files)?;
    if bytes > MAX_BYTES * 2 || files > MAX_FILES {
        bail!("This shared app is too big.");
    }
    for e in std::fs::read_dir(&dir)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !matches!(n.as_str(), "app" | "icon.svg" | MANIFEST | OLD_MANIFEST) {
            bail!("This shared app has something unexpected in it ({n}).");
        }
    }
    if !dir.join("app/index.html").is_file() {
        bail!("This shared app has no page to show.");
    }
    // Checked before anything reads it as XML (see `install::icon_parsable`).
    let icon = dir.join("icon.svg");
    if std::fs::metadata(&icon).is_ok_and(|m| m.len() > crate::explore::MAX_ICON) {
        bail!("This shared app's icon is too big.");
    }
    if std::fs::read_to_string(&icon).is_ok_and(|svg| !install::icon_parsable(&svg)) {
        bail!("This shared app's icon can't be read.");
    }
    let m: Value = std::fs::read_to_string(dir.join(MANIFEST))
        .or_else(|_| std::fs::read_to_string(dir.join(OLD_MANIFEST)))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let name: String = m["name"]
        .as_str()
        .unwrap_or("Shared app")
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(60)
        .collect();
    let made_with: String = m["made_with"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(80)
        .collect();
    let mut r = received;
    r.name = if name.is_empty() {
        "Shared app".into()
    } else {
        name
    };
    r.made_with = made_with;
    Ok(r)
}

/// Its files as text, for Show code before installing.
pub fn code(r: &Received) -> Vec<Value> {
    let mut out = vec![];
    let mut stack = vec![r.dir.join("app")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(t) = std::fs::read_to_string(&p) {
                let rel = p
                    .strip_prefix(r.dir.join("app"))
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned();
                out.push(
                    json!({ "name": rel, "text": t.chars().take(400_000).collect::<String>() }),
                );
            }
        }
    }
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    out
}

/// Its icon, or a plain one when it has none, or one too big or too
/// tangled to read (`install::icon_parsable`).
pub fn icon(r: &Received) -> String {
    let path = r.dir.join("icon.svg");
    std::fs::metadata(&path)
        .ok()
        .filter(|m| m.len() <= crate::explore::MAX_ICON)
        .and_then(|_| std::fs::read_to_string(&path).ok())
        .filter(|s| s.contains("<svg") && install::icon_parsable(s))
        .unwrap_or_else(|| install::fallback_icon("shared"))
}

/// Installs a received app under `name`, marked as shared.
pub fn install(r: &Received, name: &str) -> Result<make::AppInfo> {
    let draft = paths::apps().join(format!(".import-{}", unique()));
    std::fs::create_dir_all(&draft)?;
    copy_tree(&r.dir.join("app"), &draft.join("app"))?;
    std::fs::write(draft.join("icon.svg"), icon(r))?;
    std::fs::write(
        draft.join("prompt.txt"),
        format!("Shared with you: {}", r.name),
    )?;
    std::fs::write(
        draft.join("draft.json"),
        json!({ "provider": "shared", "model": r.made_with }).to_string(),
    )?;
    let mut info = make::install_draft(
        &draft,
        if name.trim().is_empty() {
            &r.name
        } else {
            name
        },
    )?;
    info.shared = true;
    make::write_info(&paths::apps().join(&info.id), &info)?;
    Ok(info)
}

/// A name `unique` makes: `<digits>-<digits>`.
fn is_unique_name(n: &str) -> bool {
    n.split_once('-').is_some_and(|(a, b)| {
        !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
    })
}

/// `<pid>-<nanos>`, the nanos at least one more than the last one this
/// process gave, so two never repeat even with a coarse or wrong clock.
fn unique() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX - 1));
    let mut last = LAST.load(Ordering::Acquire);
    let n = loop {
        let n = now.max(last.saturating_add(1));
        match LAST.compare_exchange_weak(last, n, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break n,
            Err(seen) => last = seen,
        }
    };
    format!("{}-{n}", std::process::id())
}

/// A zip of the folder's contents (paths relative to it, `/` between
/// parts), the layout `ditto -c -k` wrote before.
fn zip_dir(dir: &Path, out: &Path) -> Result<()> {
    use std::io::Write;
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut z = zip::ZipWriter::new(std::fs::File::create(out)?);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&d)?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p
                .strip_prefix(dir)?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let meta = std::fs::symlink_metadata(&p)?;
            if meta.is_dir() {
                z.add_directory(format!("{rel}/"), opts)?;
                stack.push(p);
            } else if meta.is_file() {
                z.start_file(rel, opts)?;
                z.write_all(&std::fs::read(&p)?)?;
            }
        }
    }
    z.finish()?;
    Ok(())
}

/// Unpacks a shared file. Every entry must stay inside `dir` (no absolute
/// paths, no `..`), links are refused, and what comes out is capped, so a
/// small file can't unpack into a huge one.
fn unzip(file: &Path, dir: &Path) -> Result<()> {
    use std::io::Read;
    let bad = || anyhow::anyhow!("This isn't a shared app OpenVaffel can open.");
    let mut z = zip::ZipArchive::new(std::fs::File::open(file)?).map_err(|_| bad())?;
    if z.len() > MAX_FILES * 2 {
        bail!("This shared app is too big.");
    }
    let mut left = MAX_BYTES * 2;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|_| bad())?;
        let Some(rel) = f.enclosed_name() else {
            bail!("This shared app reaches outside itself.");
        };
        if f.is_symlink() {
            bail!("This shared app contains a link, which isn't allowed.");
        }
        let to = dir.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&to)?;
            continue;
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::new();
        (&mut f)
            .take(left + 1)
            .read_to_end(&mut buf)
            .map_err(|_| bad())?;
        if buf.len() as u64 > left {
            bail!("This shared app is too big.");
        }
        left -= buf.len() as u64;
        std::fs::write(&to, buf)?;
    }
    Ok(())
}

fn check_tree(root: &Path, d: &Path, bytes: &mut u64, files: &mut usize) -> Result<()> {
    for e in std::fs::read_dir(d)?.flatten() {
        let p = e.path();
        let meta = std::fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() {
            bail!("This shared app contains a link, which isn't allowed.");
        }
        if !p.starts_with(root) {
            bail!("This shared app reaches outside itself.");
        }
        if meta.is_dir() {
            check_tree(root, &p, bytes, files)?;
        } else if meta.is_file() {
            *bytes += meta.len();
            *files += 1;
        } else {
            bail!("This shared app contains something that isn't a file.");
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let p = e.path();
        let meta = std::fs::symlink_metadata(&p)?;
        if meta.is_dir() {
            copy_tree(&p, &to.join(e.file_name()))?;
        } else if meta.is_file() {
            std::fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oa-share-{tag}-{}", unique()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample(d: &Path) {
        std::fs::create_dir_all(d.join("app/img")).unwrap();
        std::fs::write(d.join("app/index.html"), "<h1>hi</h1>").unwrap();
        std::fs::write(d.join("app/img/a.svg"), "<svg/>").unwrap();
        std::fs::write(d.join("icon.svg"), "<svg/>").unwrap();
        std::fs::write(d.join("vaffel.json"), r#"{"format":1,"name":"Tea"}"#).unwrap();
    }

    /// An app folder as `make` keeps one, named `name`.
    fn made(d: &Path, name: &str) {
        std::fs::create_dir_all(d.join("app")).unwrap();
        std::fs::write(d.join("app/index.html"), "<h1>hi</h1>").unwrap();
        std::fs::write(
            d.join("app.json"),
            json!({ "id": "tea", "name": name, "provider": "", "model": "m", "created": 0 })
                .to_string(),
        )
        .unwrap();
    }

    /// Each share gets a folder of its own, so the file is always called
    /// after the app (never "Tea 2"), and it opens as the app.
    #[test]
    fn a_file_for_the_share_sheet_is_named_after_the_app() {
        let (src, sharing) = (tmp("ssrc"), tmp("sharing"));
        made(&src, "Tea: green/black");
        let a = export_for_sheet(&src, &sharing).unwrap();
        let b = export_for_sheet(&src, &sharing).unwrap();
        assert_ne!(a, b);
        for f in [&a, &b] {
            assert_eq!(f.file_name().unwrap(), "Tea- green-black.vaffel");
            assert_eq!(f.parent().unwrap().parent().unwrap(), sharing);
            assert_eq!(open(f).unwrap().name, "Tea: green/black");
        }
        let _ = std::fs::remove_dir_all(src);
        let _ = std::fs::remove_dir_all(sharing);
    }

    /// A share that fails leaves no empty folder behind.
    #[test]
    fn a_failed_share_leaves_nothing() {
        let sharing = tmp("sfail");
        let missing = sharing.join("no-such-app");
        assert!(export_for_sheet(&missing, &sharing).is_err());
        assert_eq!(std::fs::read_dir(&sharing).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(sharing);
    }

    /// Only what's older than the time kept goes; links are removed, and
    /// what they point to stays.
    #[test]
    fn share_folder_names_never_repeat() {
        let names: std::collections::HashSet<_> = (0..1000).map(|_| unique()).collect();
        assert_eq!(names.len(), 1000);
    }

    #[test]
    fn share_folder_names_are_recognised() {
        assert!(is_unique_name(&unique()));
        for n in ["12-34", "1-2"] {
            assert!(is_unique_name(n), "{n}");
        }
        for n in ["a", "12-", "-34", "12-3a", "Documents", "12-34-56", ""] {
            assert!(!is_unique_name(n), "{n}");
        }
    }

    /// A sharing folder that a link has replaced is refused, not written into.
    #[cfg(unix)]
    #[test]
    fn a_linked_sharing_folder_is_refused() {
        let (root, outside) = (tmp("linked"), tmp("linked-out"));
        let sharing = root.join("sharing");
        std::os::unix::fs::symlink(&outside, &sharing).unwrap();
        let app = root.join("app");
        std::fs::create_dir_all(app.join("app")).unwrap();
        assert!(export_for_sheet(&app, &sharing).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[test]
    fn old_shares_are_cleared_and_new_ones_kept() {
        let (sharing, outside) = (tmp("sweep"), tmp("sweep-out"));
        std::fs::create_dir_all(sharing.join("12-34")).unwrap();
        std::fs::write(sharing.join("12-34/Tea.vaffel"), "x").unwrap();
        // Only share folders go: anything else in there stays.
        std::fs::write(sharing.join("notes.txt"), "x").unwrap();
        std::fs::write(outside.join("keep.txt"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, sharing.join("56-78")).unwrap();
        let day = std::time::Duration::from_secs(86_400);
        let now = std::time::SystemTime::now();
        sweep(&sharing, day, now);
        assert!(sharing.join("12-34/Tea.vaffel").exists());
        sweep(&sharing, day, now + day * 2);
        let left: Vec<_> = std::fs::read_dir(&sharing)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["notes.txt"]);
        assert!(outside.join("keep.txt").exists());
        // No folder yet: nothing to do.
        sweep(&sharing.join("none"), day, now);
        let _ = std::fs::remove_dir_all(sharing);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[test]
    fn a_shared_file_round_trips() {
        let (src, out) = (tmp("src"), tmp("out"));
        sample(&src);
        let file = out.join("Tea.vaffel");
        zip_dir(&src, &file).unwrap();
        let r = open(&file).unwrap();
        assert_eq!(r.name, "Tea");
        assert_eq!(
            std::fs::read_to_string(r.dir.join("app/img/a.svg")).unwrap(),
            "<svg/>"
        );
        let _ = std::fs::remove_dir_all(src);
        let _ = std::fs::remove_dir_all(out);
    }

    /// A file shared before the rename (`.openas`, with `openas.json`) opens.
    #[test]
    fn a_file_shared_before_the_rename_opens() {
        let (src, out) = (tmp("osrc"), tmp("oout"));
        sample(&src);
        std::fs::remove_file(src.join("vaffel.json")).unwrap();
        std::fs::write(src.join("openas.json"), r#"{"format":1,"name":"Old Tea"}"#).unwrap();
        let file = out.join("Old Tea.openas");
        zip_dir(&src, &file).unwrap();
        let r = open(&file).unwrap();
        assert_eq!(r.name, "Old Tea");
        assert!(r.dir.join("app/index.html").is_file());
        let _ = std::fs::remove_dir_all(src);
        let _ = std::fs::remove_dir_all(out);
    }

    /// Files shared before the zip change were written by ditto.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_file_written_by_ditto_still_opens() {
        let (src, out) = (tmp("dsrc"), tmp("dout"));
        sample(&src);
        let file = out.join("Tea.vaffel");
        assert!(std::process::Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--norsrc", "--noextattr"])
            .arg(&src)
            .arg(&file)
            .status()
            .unwrap()
            .success());
        let r = open(&file).unwrap();
        assert_eq!(r.name, "Tea");
        assert!(r.dir.join("app/index.html").is_file());
        let _ = std::fs::remove_dir_all(src);
        let _ = std::fs::remove_dir_all(out);
    }

    #[test]
    fn a_file_that_reaches_outside_is_refused() {
        use std::io::Write;
        let out = tmp("evil");
        let file = out.join("Evil.vaffel");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("app/index.html", o).unwrap();
        z.write_all(b"<h1>x</h1>").unwrap();
        z.start_file("../escaped.txt", o).unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
        let e = open(&file).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(e.contains("outside"), "{e}");
        assert!(!out.parent().unwrap().join("escaped.txt").exists());
        let _ = std::fs::remove_dir_all(out);
    }
    /// A shared app whose icon is huge, or has thousands of attributes on
    /// one element, is refused at once instead of hanging the install.
    #[test]
    fn a_shared_app_with_a_huge_icon_is_refused_at_once() {
        let start = std::time::Instant::now();
        let many: String = (0..20_000).map(|i| format!(" a{i}=\"1\"")).collect();
        let big = format!(
            "<svg>{}</svg>",
            "x".repeat(crate::explore::MAX_ICON as usize)
        );
        for (tag, svg, says) in [
            ("many", format!("<svg{many}/>"), "can't be read"),
            ("big", big, "too big"),
        ] {
            let (src, out) = (tmp(tag), tmp(&format!("{tag}out")));
            sample(&src);
            std::fs::write(src.join("icon.svg"), svg).unwrap();
            let file = out.join("Tea.vaffel");
            zip_dir(&src, &file).unwrap();
            let e = open(&file).err().map(|e| e.to_string()).unwrap_or_default();
            assert!(e.contains(says), "{e}");
            let _ = std::fs::remove_dir_all(src);
            let _ = std::fs::remove_dir_all(out);
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
