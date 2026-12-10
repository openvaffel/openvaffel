//! Looking after a saved app from OpenVaffel's window: a picture of the
//! person's own as its icon (Change Icon…), and Delete…, which moves it to
//! the Trash (the Recycle Bin on Windows) and never deletes it for good.
//!
//! Both act only on a saved app named by its folder in `apps`
//! (`saved_folder`): never a draft, a path, a link or an app's name.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use crate::make::{self, AppInfo};
use crate::{explore, install, paths};

/// The largest picture Change Icon… reads, in bytes.
pub const MAX_PICTURE: u64 = 10 << 20;
/// The most pixels a picture may have across or down: a small file may
/// still unpack to gigabytes.
const MAX_SIDE: u32 = 16_384;
/// The most memory decoding one picture may take.
const MAX_ALLOC: u64 = 512 << 20;
/// The sizes a picture is tried at, largest first, until its icon fits
/// what an icon may be (`explore::MAX_ICON`, as sharing checks it).
const SIDES: [u32; 5] = [512, 384, 256, 192, 128];
/// What an SVG that isn't plain drawing is drawn at before it's kept as a
/// picture.
const DRAWN_AT: u32 = 1024;

pub const NOT_AN_APP: &str = "That app isn't in OpenVaffel any more.";
pub const NOT_A_PICTURE: &str = "Choose a PNG, JPEG or SVG picture.";
pub const TOO_BIG: &str = "That picture is too big. Choose one under 10 MB.";
pub const CANT_READ: &str = "That picture can't be read. Choose another one.";
pub const SVG_TOO_BIG: &str = "That SVG is too big or too complicated for an icon.";
pub const CANT_DRAW: &str = "That picture can't be made into an icon. Choose another one.";

/// Where deleted things go, as the system names it.
pub const BIN: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

/// How long Delete waits for an open app to close.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The folder of the saved app `id` in `apps`: `id` is one plain name
/// (letters, digits, `-` and `_`, so no separators, no `..`, no leading
/// dot, which drafts and staging folders have), the folder is a real
/// folder (not a link) and holds a real app.json.
pub fn saved_folder(apps: &Path, id: &str) -> Result<PathBuf> {
    let plain = plain_id(id);
    let folder = apps.join(id);
    let real = |p: &Path, dir: bool| {
        std::fs::symlink_metadata(p).is_ok_and(|m| if dir { m.is_dir() } else { m.is_file() })
    };
    if !plain || !real(&folder, true) || !real(&folder.join("app.json"), false) {
        bail!(NOT_AN_APP);
    }
    Ok(folder)
}

/// Whether `id` could name a saved app's folder: one plain name, checked
/// before any folder is looked at.
fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The setup's apps folder, for an id that could name an app in it.
fn apps_for(id: &str) -> Result<PathBuf> {
    if !plain_id(id) {
        bail!(NOT_AN_APP);
    }
    Ok(paths::apps())
}

// ---- Change Icon… ----------------------------------------------------------

/// Makes the picture at `file` the icon of the saved app `app`: its Dock
/// and Finder icon (or its Start menu icon on Windows) and the one
/// OpenVaffel shows. Answers the app as it is now.
pub fn set_icon(app: &str, file: &Path) -> Result<AppInfo> {
    let apps = apps_for(app)?;
    // The app first: no picture is read for one that isn't there.
    saved_folder(&apps, app)?;
    let svg = icon_from_file(file)?;
    set_icon_in(&apps, app, &svg, &install::install)
}

/// `set_icon` with the icon made already, `install` making the copy (tests
/// give a stand-in). The copy is made first: if that fails, the app keeps
/// its old icon everywhere. One the person deleted from their apps folder
/// stays deleted; only OpenVaffel's own picture of it changes.
fn set_icon_in(
    apps: &Path,
    id: &str,
    svg: &str,
    install: &dyn Fn(&Path, &str, &str, &str) -> Result<PathBuf>,
) -> Result<AppInfo> {
    let folder = saved_folder(apps, id)?;
    let Some(_held) = make::lock_app(&folder)? else {
        bail!(make::BEING_CHANGED);
    };
    let mut info = make::read_info(&folder)?;
    if let Some(copy) = info.installed.clone().filter(|p| p.exists()) {
        // Windows won't replace an open program's files.
        if cfg!(windows) && openvaffel_platform::app_running(&copy) {
            bail!("Close {} first, then try again.", info.name);
        }
        info = make::reinstall_with(&folder, info, svg, install)?;
    }
    make::write_atomic(&folder.join("icon.svg"), svg)?;
    install::render_png(svg, &folder.join("icon.png"))?;
    Ok(info)
}

/// The icon (icon.svg's text) for the picture at `file`: a regular file
/// of at most `MAX_PICTURE` bytes.
pub fn icon_from_file(file: &Path) -> Result<String> {
    let meta = std::fs::metadata(file).map_err(|_| anyhow!(CANT_READ))?;
    if !meta.is_file() {
        bail!(NOT_A_PICTURE);
    }
    if meta.len() > MAX_PICTURE {
        bail!(TOO_BIG);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(MAX_PICTURE + 1).read_to_end(&mut bytes))
        .map_err(|_| anyhow!(CANT_READ))?;
    // It grew since it was measured.
    if bytes.len() as u64 > MAX_PICTURE {
        bail!(TOO_BIG);
    }
    icon_from_bytes(&bytes)
}

/// The icon for a picture's bytes. A PNG or JPEG is made square (its
/// middle), small enough to keep, and held in the icon as a picture. An SVG
/// that is plain drawing (`explore::icon_is_inert`) is kept as it is; any
/// other SVG is drawn here once and kept as a picture, so nothing it points
/// to outside itself is ever read. Every icon passes the checks sharing and
/// the Gallery make, and draws, so an install never falls back to a plain
/// icon instead.
pub fn icon_from_bytes(bytes: &[u8]) -> Result<String> {
    let svg = if is_png(bytes) || is_jpeg(bytes) {
        picture_icon(&decode(bytes)?)?
    } else if let Some(text) = svg_text(bytes) {
        svg_icon(text)?
    } else {
        bail!(NOT_A_PICTURE);
    };
    if !explore::icon_is_inert(&svg) || !draws(&svg) {
        bail!(CANT_DRAW);
    }
    Ok(svg)
}

fn is_png(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn is_jpeg(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// An SVG's text: UTF-8 (a byte order mark allowed) starting with a tag,
/// with an `<svg` in it.
fn svg_text(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    (text.trim_start().starts_with('<') && text.contains("<svg")).then_some(text)
}

/// A PNG or JPEG, decoded within limits and turned upright (a phone's
/// photo says which way up it was taken).
fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| anyhow!(CANT_READ))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| anyhow!(CANT_READ))?;
    let upright = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(|_| anyhow!(CANT_READ))?;
    picture.apply_orientation(upright);
    Ok(picture)
}

/// An SVG as an icon: kept when it is plain drawing that draws, else drawn.
fn svg_icon(text: &str) -> Result<String> {
    // Checked before anything reads it as XML (see `install::icon_parsable`).
    if !install::icon_parsable(text) {
        bail!(SVG_TOO_BIG);
    }
    if explore::icon_is_inert(text) && draws(text) {
        return Ok(text.to_string());
    }
    picture_icon(&drawn(text)?)
}

/// An SVG drawn into a square picture, its drawing centred. Pictures it
/// names by path (or any address) are left out, never read.
fn drawn(text: &str) -> Result<image::DynamicImage> {
    use resvg::tiny_skia::{Pixmap, Transform};
    let mut options = resvg::usvg::Options::default();
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = resvg::usvg::Tree::from_str(text, &options).map_err(|_| anyhow!(CANT_DRAW))?;
    let size = tree.size();
    let side = DRAWN_AT as f32;
    let k = side / size.width().max(size.height());
    let mut pixmap = Pixmap::new(DRAWN_AT, DRAWN_AT).ok_or_else(|| anyhow!(CANT_DRAW))?;
    resvg::render(
        &tree,
        Transform::from_scale(k, k).post_translate(
            (side - size.width() * k) / 2.0,
            (side - size.height() * k) / 2.0,
        ),
        &mut pixmap.as_mut(),
    );
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    image::RgbaImage::from_raw(DRAWN_AT, DRAWN_AT, rgba)
        .map(image::DynamicImage::ImageRgba8)
        .ok_or_else(|| anyhow!(CANT_DRAW))
}

/// A picture as an icon: its middle, square, at the largest of `SIDES`
/// that fits what an icon may be. A JPEG when every pixel is opaque (a
/// photo is far smaller so), else a PNG.
fn picture_icon(picture: &image::DynamicImage) -> Result<String> {
    for side in SIDES {
        let square = picture.resize_to_fill(side, side, image::imageops::FilterType::Lanczos3);
        let opaque = square.to_rgba8().pixels().all(|p| p[3] == 255);
        let mut bytes = Vec::new();
        let kind = if opaque {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 88)
                .encode_image(&square.to_rgb8())
                .context("making the icon")?;
            "image/jpeg"
        } else {
            square
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .context("making the icon")?;
            "image/png"
        };
        let svg = picture_svg(kind, &bytes);
        if svg.len() as u64 <= explore::MAX_ICON {
            return Ok(svg);
        }
    }
    bail!(CANT_DRAW)
}

/// An icon that is one picture, filling it.
fn picture_svg(kind: &str, bytes: &[u8]) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><image width="1024" height="1024" href="data:{kind};base64,{}"/></svg>"#,
        openvaffel_platform::base64(bytes)
    )
}

/// Whether an icon draws something of its own (installing adds a shadow
/// to anything), and installs as it is.
fn draws(svg: &str) -> bool {
    use resvg::tiny_skia::{Pixmap, Transform};
    let Ok(tree) = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()) else {
        return false;
    };
    let Some(mut probe) = Pixmap::new(64, 64) else {
        return false;
    };
    let size = tree.size();
    resvg::render(
        &tree,
        Transform::from_scale(64.0 / size.width(), 64.0 / size.height()),
        &mut probe.as_mut(),
    );
    probe.pixels().iter().any(|p| p.alpha() > 0) && install::shaped(svg, 64).is_ok()
}

// ---- Delete… --------------------------------------------------------------

/// What Delete asks of the system. Given, so tests never close or move
/// anything real.
pub struct Hands<'a> {
    /// Whether a path is in a folder OpenVaffel installs apps to.
    pub ours: &'a dyn Fn(&Path) -> bool,
    /// Closes the copy at a path if it's open; whether it's closed.
    pub close: &'a dyn Fn(&Path) -> bool,
    /// What install put outside the copy (`platform::install_extras`).
    pub extras: &'a dyn Fn(&Path) -> Vec<PathBuf>,
    /// Moves paths to the Bin (`platform::to_bin`).
    pub bin: &'a dyn Fn(&[PathBuf]) -> Result<()>,
}

/// Deletes the saved app `app`: it's closed if it's open, then its
/// installed copy (with its Start menu shortcut on Windows) and its folder,
/// which holds what it saved and its versions, go to the Bin. Answers the
/// app as it was.
pub fn delete(app: &str) -> Result<AppInfo> {
    delete_in(
        &apps_for(app)?,
        app,
        &Hands {
            ours: &paths::in_install_dir,
            close: &|copy| {
                !openvaffel_platform::app_running(copy)
                    || openvaffel_platform::close_app(copy, CLOSE_WAIT)
            },
            extras: &openvaffel_platform::install_extras,
            bin: &openvaffel_platform::to_bin,
        },
    )
}

fn delete_in(apps: &Path, id: &str, hands: &Hands) -> Result<AppInfo> {
    let folder = saved_folder(apps, id)?;
    let held = make::lock_app(&folder)?.ok_or_else(|| anyhow!(make::BEING_CHANGED))?;
    let info = make::read_info(&folder)?;
    let copy = info
        .installed
        .clone()
        .filter(|copy| copy_of(copy, &folder, hands.ours));
    if let Some(copy) = &copy {
        if !(hands.close)(copy) {
            let then = if cfg!(windows) { "Close" } else { "Quit" };
            bail!("Couldn't close {}. {then} it, then try again.", info.name);
        }
    }
    // The lock is a file in the folder: Windows won't move a folder with a
    // file open in it.
    drop(held);
    // The copy first: if it can't go (Windows: still open), nothing has.
    if let Some(copy) = copy {
        let mut first = (hands.extras)(&copy);
        first.insert(0, copy);
        (hands.bin)(&first).map_err(|e| {
            eprintln!("moving {} to the {BIN}: {e:#}", info.id);
            anyhow!(
                "Couldn't move {} to the {BIN}, so nothing was deleted.",
                info.name
            )
        })?;
    }
    (hands.bin)(&[folder]).map_err(|e| {
        eprintln!("moving {}'s folder to the {BIN}: {e:#}", info.id);
        anyhow!("Couldn't move what {} saved to the {BIN}.", info.name)
    })?;
    Ok(info)
}

/// Whether `copy` is the app in `folder`'s own installed copy, in a folder
/// OpenVaffel installs to: written plainly (no `..`), a real folder (never
/// a link), made by install for this app, and not a downloaded OpenVaffel.
/// Anything else is left where it is.
fn copy_of(copy: &Path, folder: &Path, ours: &dyn Fn(&Path) -> bool) -> bool {
    copy.is_absolute()
        && copy
            .components()
            .all(|c| !matches!(c, Component::ParentDir | Component::CurDir))
        && std::fs::symlink_metadata(copy).is_ok_and(|m| m.is_dir())
        && openvaffel_platform::is_install(copy)
        && ours(copy)
        && install::owned_by(copy, folder)
        && openvaffel_platform::shipped_in(copy).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ov-manage-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A saved app `id` in `apps`, installed at `installed`.
    fn saved(apps: &Path, id: &str, installed: Option<&Path>) -> PathBuf {
        let folder = apps.join(id);
        std::fs::create_dir_all(folder.join("app")).unwrap();
        std::fs::create_dir_all(folder.join("data")).unwrap();
        std::fs::create_dir_all(folder.join("history/1")).unwrap();
        std::fs::write(folder.join("app/index.html"), "<h1>tea</h1>").unwrap();
        std::fs::write(folder.join("data/store.json"), "{}").unwrap();
        let info = serde_json::json!({ "id": id, "name": "Tea", "provider": "", "model": "m",
            "created": 0, "installed": installed });
        std::fs::write(folder.join("app.json"), info.to_string()).unwrap();
        folder
    }

    /// An installed copy at `copy` that says it is the app in `folder`, as
    /// install writes one on each system.
    fn copy_for(copy: &Path, folder: &Path) {
        if cfg!(windows) {
            std::fs::create_dir_all(copy).unwrap();
            let who = openvaffel_platform::Identity {
                folder: folder.to_path_buf(),
                name: "Tea".into(),
                ..Default::default()
            };
            std::fs::write(
                copy.join("openvaffel-app.json"),
                serde_json::to_vec(&who).unwrap(),
            )
            .unwrap();
        } else {
            std::fs::create_dir_all(copy.join("Contents")).unwrap();
            std::fs::write(
                copy.join("Contents/Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleName</key><string>Tea</string><key>OAAppFolder</key><string>{}</string></dict></plist>"#,
                    folder.display()
                ),
            )
            .unwrap();
        }
    }

    fn copy_name(name: &str) -> String {
        if cfg!(windows) {
            name.into()
        } else {
            format!("{name}.app")
        }
    }

    #[test]
    fn only_a_saved_apps_own_folder_is_named() {
        let d = scratch("ids");
        let apps = d.join("apps");
        let tea = saved(&apps, "tea", None);
        assert_eq!(saved_folder(&apps, "tea").unwrap(), tea);
        // Elsewhere, a path, a draft, a name with spaces: refused.
        saved(&d, "outside", None);
        std::fs::create_dir_all(apps.join(".draft-1")).unwrap();
        std::fs::write(apps.join(".draft-1/app.json"), "{}").unwrap();
        for bad in [
            "",
            "..",
            "../outside",
            "tea/../../outside",
            "/tmp",
            d.join("outside").to_str().unwrap(),
            "tea/app",
            "tea\\app",
            ".draft-1",
            "Tea Timer",
            "tea\0",
            &"a".repeat(101),
        ] {
            let e = saved_folder(&apps, bad).unwrap_err();
            assert_eq!(e.to_string(), NOT_AN_APP, "{bad:?}");
        }
        // A folder without app.json is no app.
        std::fs::create_dir_all(apps.join("empty")).unwrap();
        assert!(saved_folder(&apps, "empty").is_err());
        #[cfg(unix)]
        {
            // Links are never followed: not as the folder, nor as its app.json.
            std::os::unix::fs::symlink(d.join("outside"), apps.join("link")).unwrap();
            assert!(saved_folder(&apps, "link").is_err());
            std::fs::create_dir_all(apps.join("linked-info")).unwrap();
            std::os::unix::fs::symlink(
                d.join("outside/app.json"),
                apps.join("linked-info/app.json"),
            )
            .unwrap();
            assert!(saved_folder(&apps, "linked-info").is_err());
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn png(w: u32, h: u32, mut px: impl FnMut(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(px(x, y)));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        });
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
            .encode_image(&img)
            .unwrap();
        out
    }

    /// The picture an icon holds, decoded.
    fn held_picture(svg: &str) -> image::DynamicImage {
        let b64 = svg
            .split(";base64,")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let bytes = decode_base64(b64);
        image::load_from_memory(&bytes).unwrap()
    }

    fn decode_base64(s: &str) -> Vec<u8> {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let (mut acc, mut bits) = (0u32, 0);
        for c in s.bytes().filter(|&c| c != b'=') {
            acc = acc << 6 | T.iter().position(|&t| t == c).unwrap() as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
        out
    }

    #[test]
    fn a_png_becomes_a_square_picture_in_the_icon() {
        // Wider than tall, see-through along the top: kept as a PNG.
        let wide = png(300, 200, |_, y| {
            if y < 10 {
                [0, 0, 0, 0]
            } else {
                [200, 40, 40, 255]
            }
        });
        let svg = icon_from_bytes(&wide).unwrap();
        assert!(svg.contains("data:image/png;base64,"));
        assert!(explore::icon_is_inert(&svg));
        assert!(draws(&svg));
        assert!(svg.len() as u64 <= explore::MAX_ICON);
        let held = held_picture(&svg);
        assert_eq!((held.width(), held.height()), (512, 512));
    }

    #[test]
    fn a_photo_is_kept_as_a_jpeg_small_enough_to_share() {
        let svg = icon_from_bytes(&jpeg(1600, 900)).unwrap();
        assert!(svg.contains("data:image/jpeg;base64,"));
        assert!(explore::icon_is_inert(&svg) && draws(&svg));
        let held = held_picture(&svg);
        assert_eq!(held.width(), held.height());
        // Noise compresses badly: it's made smaller until it fits.
        let mut seed = 7u32;
        let noise = png(1200, 1200, |_, _| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let b = seed.to_le_bytes();
            [b[0], b[1], b[2], 128 | b[3]]
        });
        let svg = icon_from_bytes(&noise).unwrap();
        assert!(svg.len() as u64 <= explore::MAX_ICON);
        assert!(held_picture(&svg).width() < 512);
    }

    #[test]
    fn plain_drawing_is_kept_as_it_is_and_other_svg_is_drawn() {
        let plain = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#3a7"/></svg>"##;
        assert_eq!(icon_from_bytes(plain.as_bytes()).unwrap(), plain);
        // With a byte order mark, too.
        let bom = format!("\u{feff}{plain}");
        assert!(icon_from_bytes(bom.as_bytes()).is_ok());
        // Styles and another program's namespace: drawn once, kept as a picture.
        let styled = r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" width="40" height="20" inkscape:version="1"><rect width="40" height="20" style="fill:#c33"/></svg>"#;
        assert!(!explore::icon_is_inert(styled));
        let svg = icon_from_bytes(styled.as_bytes()).unwrap();
        assert!(svg.contains("data:image/"));
        assert!(explore::icon_is_inert(&svg) && draws(&svg));
    }

    #[test]
    fn an_svg_never_reads_a_file_it_names() {
        let d = scratch("href");
        let pic = d.join("secret.png");
        std::fs::write(&pic, png(8, 8, |_, _| [255, 0, 0, 255])).unwrap();
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><image width="8" height="8" href="{}"/></svg>"#,
            pic.display()
        );
        // Drawn without the file it names, it draws nothing: refused.
        assert_eq!(
            icon_from_bytes(svg.as_bytes()).unwrap_err().to_string(),
            CANT_DRAW
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn what_isnt_a_picture_that_can_be_an_icon_is_refused() {
        let said = |b: &[u8]| icon_from_bytes(b).unwrap_err().to_string();
        assert_eq!(said(b"hello"), NOT_A_PICTURE);
        assert_eq!(said(b""), NOT_A_PICTURE);
        assert_eq!(said(b"GIF89a\x01\x00\x01\x00"), NOT_A_PICTURE);
        assert_eq!(said(b"<html><p>no svg</p></html>"), NOT_A_PICTURE);
        // Says it's a PNG or a JPEG, isn't one.
        assert_eq!(said(b"\x89PNG\r\n\x1a\nnot really"), CANT_READ);
        assert_eq!(said(&[0xFF, 0xD8, 0xFF, 0, 1, 2]), CANT_READ);
        // Too many pixels across, however small the file.
        let long = png(MAX_SIDE + 1, 1, |_, _| [0, 0, 0, 255]);
        assert!(long.len() < 100_000);
        assert_eq!(said(&long), CANT_READ);
        // Nothing to see.
        assert_eq!(said(&png(32, 32, |_, _| [0, 0, 0, 0])), CANT_DRAW);
        // An SVG too big to be an icon, or one that isn't one.
        let big = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg">{}</svg>"#,
            "<g/>".repeat(70_000)
        );
        assert_eq!(said(big.as_bytes()), SVG_TOO_BIG);
        assert_eq!(said(b"<svg"), CANT_DRAW);
    }

    #[test]
    fn a_huge_file_or_a_folder_is_refused_before_it_is_read() {
        let d = scratch("file");
        let huge = d.join("huge.png");
        let f = std::fs::File::create(&huge).unwrap();
        f.set_len(MAX_PICTURE + 1).unwrap();
        assert_eq!(icon_from_file(&huge).unwrap_err().to_string(), TOO_BIG);
        assert_eq!(icon_from_file(&d).unwrap_err().to_string(), NOT_A_PICTURE);
        assert_eq!(
            icon_from_file(&d.join("missing.png"))
                .unwrap_err()
                .to_string(),
            CANT_READ
        );
        let ok = d.join("ok.png");
        std::fs::write(&ok, png(64, 64, |_, _| [10, 120, 200, 255])).unwrap();
        assert!(icon_from_file(&ok).is_ok());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// An install stand-in: records what it was asked, then fails or puts
    /// a copy where install would.
    struct Installs {
        dir: PathBuf,
        asked: RefCell<Vec<(String, String, String)>>,
        fail: bool,
    }

    impl Installs {
        fn new(dir: PathBuf, fail: bool) -> Self {
            Installs {
                dir,
                asked: RefCell::new(vec![]),
                fail,
            }
        }

        fn install(&self, folder: &Path, id: &str, name: &str, svg: &str) -> Result<PathBuf> {
            self.asked
                .borrow_mut()
                .push((id.into(), name.into(), svg.into()));
            if self.fail {
                bail!("the disk is full");
            }
            let copy = self.dir.join(copy_name(name));
            copy_for(&copy, folder);
            Ok(copy)
        }
    }

    const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><rect width="4" height="4" fill="#c33"/></svg>"##;

    #[test]
    fn a_new_icon_is_installed_then_kept() {
        let d = scratch("icon");
        let (apps, dir) = (d.join("apps"), d.join("Applications"));
        let copy = dir.join(copy_name("Tea"));
        let folder = saved(&apps, "tea", Some(&copy));
        copy_for(&copy, &folder);
        std::fs::write(folder.join("icon.svg"), "<svg old/>").unwrap();
        let ok = Installs::new(dir.clone(), false);
        let info = set_icon_in(&apps, "tea", ICON, &|f, i, n, s| ok.install(f, i, n, s)).unwrap();
        assert_eq!(
            *ok.asked.borrow(),
            vec![("tea".into(), "Tea".into(), ICON.into())]
        );
        assert_eq!(info.installed.as_deref(), Some(copy.as_path()));
        assert_eq!(
            std::fs::read_to_string(folder.join("icon.svg")).unwrap(),
            ICON
        );
        assert!(folder.join("icon.png").is_file());
        assert_eq!(
            make::read_info(&folder).unwrap().installed.as_deref(),
            Some(copy.as_path())
        );
        // An install that fails changes nothing.
        let bad = Installs::new(dir.clone(), true);
        let other = ICON.replace("#c33", "#33c");
        assert!(set_icon_in(&apps, "tea", &other, &|f, i, n, s| bad.install(f, i, n, s)).is_err());
        assert_eq!(
            std::fs::read_to_string(folder.join("icon.svg")).unwrap(),
            ICON
        );
        // While the app is being changed: refused, nothing installed.
        let held = make::lock_app(&folder).unwrap();
        let e =
            set_icon_in(&apps, "tea", &other, &|f, i, n, s| ok.install(f, i, n, s)).unwrap_err();
        assert_eq!(e.to_string(), make::BEING_CHANGED);
        drop(held);
        assert_eq!(ok.asked.borrow().len(), 1);
        // Not an app: refused.
        assert!(set_icon_in(&apps, "../tea", ICON, &|f, i, n, s| ok.install(f, i, n, s)).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_copy_the_person_deleted_stays_deleted() {
        let d = scratch("icon-gone");
        let apps = d.join("apps");
        let folder = saved(&apps, "tea", Some(&d.join("Gone.app")));
        let ok = Installs::new(d.clone(), false);
        set_icon_in(&apps, "tea", ICON, &|f, i, n, s| ok.install(f, i, n, s)).unwrap();
        assert!(ok.asked.borrow().is_empty());
        assert_eq!(
            std::fs::read_to_string(folder.join("icon.svg")).unwrap(),
            ICON
        );
        assert!(folder.join("icon.png").is_file());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Delete's hands, recording what they were asked; nothing is ever
    /// closed or moved.
    struct Watch {
        install_dir: PathBuf,
        closes: bool,
        /// Which call to the Bin fails (1: the first).
        bin_fails: Option<usize>,
        closed: RefCell<Vec<PathBuf>>,
        binned: RefCell<Vec<Vec<PathBuf>>>,
        extra: PathBuf,
    }

    impl Watch {
        fn new(install_dir: &Path) -> Self {
            Watch {
                install_dir: install_dir.to_path_buf(),
                closes: true,
                bin_fails: None,
                closed: RefCell::new(vec![]),
                binned: RefCell::new(vec![]),
                extra: install_dir.join("Tea.lnk"),
            }
        }

        fn delete(&self, apps: &Path, id: &str) -> Result<AppInfo> {
            delete_in(
                apps,
                id,
                &Hands {
                    ours: &|p| p.starts_with(&self.install_dir),
                    close: &|p| {
                        self.closed.borrow_mut().push(p.to_path_buf());
                        self.closes
                    },
                    extras: &|_| vec![self.extra.clone()],
                    bin: &|paths| {
                        self.binned.borrow_mut().push(paths.to_vec());
                        if self.bin_fails == Some(self.binned.borrow().len()) {
                            bail!("the Bin is on a disk that's gone");
                        }
                        Ok(())
                    },
                },
            )
        }
    }

    #[test]
    fn delete_closes_the_app_then_moves_its_copy_and_folder_to_the_bin() {
        let d = scratch("delete");
        let (apps, dir) = (d.join("apps"), d.join("Applications"));
        let copy = dir.join(copy_name("Tea"));
        let folder = saved(&apps, "tea", Some(&copy));
        copy_for(&copy, &folder);
        let w = Watch::new(&dir);
        let info = w.delete(&apps, "tea").unwrap();
        assert_eq!(info.name, "Tea");
        assert_eq!(*w.closed.borrow(), vec![copy.clone()]);
        // The copy and what install put beside it first, then the folder
        // (its data and versions in it).
        assert_eq!(
            *w.binned.borrow(),
            vec![vec![copy.clone(), w.extra.clone()], vec![folder.clone()]]
        );
        // Moved by the Bin alone: nothing was removed here.
        assert!(
            copy.exists()
                && folder.join("data/store.json").exists()
                && folder.join("history/1").exists()
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_app_that_wont_close_is_not_deleted() {
        let d = scratch("delete-open");
        let (apps, dir) = (d.join("apps"), d.join("Applications"));
        let copy = dir.join(copy_name("Tea"));
        let folder = saved(&apps, "tea", Some(&copy));
        copy_for(&copy, &folder);
        let mut w = Watch::new(&dir);
        w.closes = false;
        let e = w.delete(&apps, "tea").unwrap_err().to_string();
        assert!(e.starts_with("Couldn't close Tea. "), "{e}");
        assert!(w.binned.borrow().is_empty());
        // Nor one being changed.
        let w = Watch::new(&dir);
        let held = make::lock_app(&folder).unwrap();
        assert_eq!(
            w.delete(&apps, "tea").unwrap_err().to_string(),
            make::BEING_CHANGED
        );
        drop(held);
        assert!(w.closed.borrow().is_empty() && w.binned.borrow().is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_copy_that_isnt_the_apps_own_is_left_where_it_is() {
        let d = scratch("delete-other");
        let (apps, dir) = (d.join("apps"), d.join("Applications"));
        // Somewhere OpenVaffel doesn't install to.
        let away = d.join("Desktop").join(copy_name("Tea"));
        let folder = saved(&apps, "tea", Some(&away));
        copy_for(&away, &folder);
        let w = Watch::new(&dir);
        w.delete(&apps, "tea").unwrap();
        assert!(w.closed.borrow().is_empty());
        assert_eq!(*w.binned.borrow(), vec![vec![folder.clone()]]);
        // Another app's copy, a path with `..`, or a link: left too.
        let other = dir.join(copy_name("Other"));
        copy_for(&other, &d.join("apps/other"));
        let sneaky = dir.join("x").join("..").join(copy_name("Other"));
        for installed in [other.clone(), sneaky] {
            let folder = saved(&apps, "tea", Some(&installed));
            let w = Watch::new(&dir);
            w.delete(&apps, "tea").unwrap();
            assert_eq!(
                *w.binned.borrow(),
                vec![vec![folder]],
                "{}",
                installed.display()
            );
        }
        #[cfg(unix)]
        {
            let link = dir.join(copy_name("Linked"));
            std::os::unix::fs::symlink(&other, &link).unwrap();
            let folder = saved(&apps, "tea", Some(&link));
            copy_for(&other, &folder);
            let w = Watch::new(&dir);
            w.delete(&apps, "tea").unwrap();
            assert_eq!(*w.binned.borrow(), vec![vec![folder]]);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_bin_that_fails_says_what_was_left() {
        let d = scratch("delete-fail");
        let (apps, dir) = (d.join("apps"), d.join("Applications"));
        let copy = dir.join(copy_name("Tea"));
        let folder = saved(&apps, "tea", Some(&copy));
        copy_for(&copy, &folder);
        let mut w = Watch::new(&dir);
        w.bin_fails = Some(1);
        assert_eq!(
            w.delete(&apps, "tea").unwrap_err().to_string(),
            format!("Couldn't move Tea to the {BIN}, so nothing was deleted.")
        );
        // The folder wasn't touched once the copy couldn't go.
        assert_eq!(w.binned.borrow().len(), 1);
        let mut w = Watch::new(&dir);
        w.bin_fails = Some(2);
        assert_eq!(
            w.delete(&apps, "tea").unwrap_err().to_string(),
            format!("Couldn't move what Tea saved to the {BIN}.")
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn delete_refuses_what_isnt_a_saved_app() {
        let d = scratch("delete-ids");
        let apps = d.join("apps");
        saved(&d, "outside", None);
        std::fs::create_dir_all(apps.join(".draft-2")).unwrap();
        std::fs::write(apps.join(".draft-2/app.json"), "{}").unwrap();
        let w = Watch::new(&d.join("Applications"));
        for bad in ["../outside", ".draft-2", "", "nobody", "/"] {
            assert_eq!(
                w.delete(&apps, bad).unwrap_err().to_string(),
                NOT_AN_APP,
                "{bad}"
            );
        }
        assert!(w.binned.borrow().is_empty() && w.closed.borrow().is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
