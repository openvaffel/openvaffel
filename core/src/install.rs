//! Install = copy the prebuilt Runner and make the copy this app: its own name,
//! bundle id, executable name and icon. Nothing is compiled per app.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use crate::explore::{MAX_ATTRIBUTES, MAX_DECLARATIONS, MAX_ICON, MAX_VALUE};

use crate::paths;

/// `com.openvaffel.<slug>`: stable for the app's folder, so reinstalling keeps
/// its notification settings and Dock place.
/// `OPENVAFFEL_ID_PREFIX` keeps a test setup's apps apart from the real ones
/// (Launch Services knows apps by this id).
pub fn bundle_id(app_id: &str) -> String {
    let prefix = openvaffel_platform::names::var("ID_PREFIX")
        .unwrap_or_else(|_| openvaffel_platform::names::ID_PREFIX.into());
    format!("{prefix}{app_id}")
}

/// The id for this app's copy at `dest`. A copy installed before the rename
/// (`app.openas.<slug>`) keeps its id when the app is installed again (a
/// reinstall, a new name, a new install folder), so it keeps its
/// notification settings and Dock place; every new copy gets `bundle_id`.
/// The old copy is found at `dest` or where the app's app.json says.
fn id_for(dest: &Path, folder: &Path, app_id: &str) -> String {
    let recorded = crate::make::read_info(folder)
        .ok()
        .and_then(|i| i.installed);
    [Some(dest.to_path_buf()), recorded]
        .into_iter()
        .flatten()
        .filter(|copy| owned_by(copy, folder))
        .filter_map(|copy| openvaffel_platform::read_identity(&copy))
        .map(|who| who.id)
        .find(|id| is_old_id_of(id, app_id))
        .unwrap_or_else(|| bundle_id(app_id))
}

/// Whether `id` is the pre-rename id of `app_id` (`app.openas.<slug>`, or
/// `app.openas.<test prefix>.<slug>`).
fn is_old_id_of(id: &str, app_id: &str) -> bool {
    id.strip_prefix(openvaffel_platform::names::OLD_ID_PREFIX)
        .is_some_and(|rest| rest == app_id || rest.ends_with(&format!(".{app_id}")))
}

/// Whether `svg` may be handed to an XML reader at all, within the limits
/// the account server holds icons to (`explore::MAX_ICON` and the rest):
/// at most `MAX_ICON` bytes, no entity declarations, no document type with
/// declarations of its own, at most `MAX_ATTRIBUTES` attributes on any
/// element, `MAX_DECLARATIONS` namespace declarations in all, and values of
/// at most `MAX_VALUE` (pictures and namespaces are measured exactly by
/// `icon_is_inert`). One pass over the text: comments, CDATA and processing
/// instructions are skipped whole, and in a tag each `=` outside quotes
/// starts an attribute. Every parse of an icon is behind this. (The XML
/// reader checks each attribute against the others first, so thousands on
/// one element would take minutes.)
pub fn icon_parsable(svg: &str) -> bool {
    // Entities are declared only so; an icon needs none.
    if svg.len() as u64 > MAX_ICON || svg.contains("<!ENTITY") {
        return false;
    }
    let b = svg.as_bytes();
    let find = |from: usize, end: &str| {
        svg.get(from..)
            .and_then(|rest| rest.find(end))
            .map(|k| from + k + end.len())
    };
    let (mut i, mut declarations) = (0, 0usize);
    while let Some(k) = svg[i..].find('<') {
        let at = i + k;
        let rest = &svg[at..];
        let skipped = if rest.starts_with("<!--") {
            find(at + 4, "-->")
        } else if rest.starts_with("<![CDATA[") {
            find(at + 9, "]]>")
        } else if rest.starts_with("<?") {
            find(at + 2, "?>")
        } else if rest.starts_with("<!") {
            // <!DOCTYPE …>: only without its own declarations ([…]), to
            // its `>`, quoted names taken whole (they may hold a `>`).
            let mut quote = None;
            let mut end = None;
            for (k, c) in rest.bytes().enumerate().skip(2) {
                match quote {
                    Some(q) if c == q => quote = None,
                    Some(_) => {}
                    None => match c {
                        b'"' | b'\'' => quote = Some(c),
                        b'[' => return false,
                        b'>' => {
                            end = Some(at + k + 1);
                            break;
                        }
                        _ => {}
                    },
                }
            }
            end
        } else {
            // An element's tag: to its `>`, quoted values taken whole.
            let (mut j, mut attributes) = (at + 1, 0usize);
            loop {
                let Some(&c) = b.get(j) else { break Some(j) };
                match c {
                    b'"' | b'\'' => {
                        let Some(close) = svg[j + 1..].find(c as char).map(|k| j + 1 + k) else {
                            break None;
                        };
                        let value = &svg[j + 1..close];
                        // Pictures and namespaces are measured by `icon_is_inert`.
                        if value.encode_utf16().count() > MAX_VALUE
                            && !value.starts_with("data:image/")
                            && !is_declaration(name_before(b, at, j))
                        {
                            return false;
                        }
                        j = close + 1;
                    }
                    b'=' => {
                        attributes += 1;
                        if attributes > MAX_ATTRIBUTES {
                            return false;
                        }
                        if is_declaration(name_before(b, at, j)) {
                            declarations += 1;
                            if declarations > MAX_DECLARATIONS {
                                return false;
                            }
                        }
                        j += 1;
                    }
                    b'>' => break Some(j + 1),
                    _ => j += 1,
                }
            }
        };
        let Some(next) = skipped else {
            return false;
        };
        i = next;
    }
    true
}

/// The attribute name just before position `end` of a tag starting at
/// `start` (the `=` or the value's opening quote), spaces around it skipped.
fn name_before(b: &[u8], start: usize, end: usize) -> &[u8] {
    let mut k = end;
    // Back over the `=` and spaces, when called at the quote.
    while k > start && (b[k - 1].is_ascii_whitespace() || b[k - 1] == b'=') {
        k -= 1;
    }
    let stop = k;
    while k > start && !b[k - 1].is_ascii_whitespace() && !matches!(b[k - 1], b'<' | b'"' | b'\'') {
        k -= 1;
    }
    &b[k..stop]
}

/// Whether an attribute name declares a namespace (`xmlns`, `xmlns:x`).
fn is_declaration(name: &[u8]) -> bool {
    name == b"xmlns" || name.starts_with(b"xmlns:")
}

/// The icon as macOS draws app icons: the artwork inside the system's rounded
/// shape (a superellipse, 824 of 1024 points, centred) with a soft shadow,
/// so every app sits in the Dock like any other Mac app. The model draws
/// square artwork edge to edge; the shape is ours.
pub fn shaped(svg: &str, px: u32) -> Result<resvg::tiny_skia::Pixmap> {
    use resvg::tiny_skia::{FillRule, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Transform};
    if !icon_parsable(svg) {
        bail!("the icon is too big to draw");
    }
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default())
        .context("reading the icon")?;
    let u = px as f32 / 1024.0;
    let c = px as f32;
    let body = 824.0 * u;
    let size = tree.size();
    // Where the artwork actually draws: an icon that already has its own
    // margins or shape is fitted by what it draws, not by its canvas.
    let mut probe = Pixmap::new(256, 256).ok_or_else(|| anyhow!("pixmap"))?;
    resvg::render(
        &tree,
        Transform::from_scale(256.0 / size.width(), 256.0 / size.height()),
        &mut probe.as_mut(),
    );
    let (mut x0, mut y0, mut x1, mut y1) = (256u32, 256u32, 0u32, 0u32);
    for (i, p) in probe.pixels().iter().enumerate() {
        if p.alpha() > 24 {
            let (x, y) = (i as u32 % 256, i as u32 / 256);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    if x1 <= x0 || y1 <= y0 {
        (x0, y0, x1, y1) = (0, 0, 256, 256);
    }
    let side = (x1 - x0).max(y1 - y0) as f32 / 256.0;
    let (cx, cy) = ((x0 + x1) as f32 / 512.0, (y0 + y1) as f32 / 512.0);
    // Scale so the drawn part (as a square around its centre) fills the body.
    let k = body / (side * size.width().max(size.height()));
    let mut art = Pixmap::new(px, px).ok_or_else(|| anyhow!("pixmap"))?;
    resvg::render(
        &tree,
        Transform::from_scale(k, k).post_translate(
            c / 2.0 - cx * size.width() * k,
            c / 2.0 - cy * size.height() * k,
        ),
        &mut art.as_mut(),
    );
    // The shape: |x|^n + |y|^n = 1 with n = 5, close to Apple's continuous corners.
    let shape = |cx: f32, cy: f32, half: f32| {
        let mut pb = PathBuilder::new();
        let n = 5.0f32;
        for i in 0..=360 {
            let t = (i as f32).to_radians();
            let (c, s) = (t.cos(), t.sin());
            let x = cx + half * c.signum() * c.abs().powf(2.0 / n);
            let y = cy + half * s.signum() * s.abs().powf(2.0 / n);
            if i == 0 {
                pb.move_to(x, y)
            } else {
                pb.line_to(x, y)
            }
        }
        pb.close();
        pb.finish().unwrap()
    };
    let mut out = Pixmap::new(px, px).ok_or_else(|| anyhow!("pixmap"))?;
    // A soft shadow below, built from widening, faint copies of the shape.
    for i in 0..(if px >= 64 { 8 } else { 0 }) {
        let mut p = Paint::default();
        p.set_color_rgba8(0, 0, 0, 6);
        p.anti_alias = true;
        let path = shape(
            c / 2.0,
            c / 2.0 + 8.0 * u,
            body / 2.0 + (i as f32 * 1.5 - 4.0) * u,
        );
        out.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
    let mut mask = Mask::new(px, px).ok_or_else(|| anyhow!("mask"))?;
    mask.fill_path(
        &shape(c / 2.0, c / 2.0, body / 2.0),
        FillRule::Winding,
        true,
        Transform::identity(),
    );
    out.draw_pixmap(
        0,
        0,
        art.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        Some(&mask),
    );
    Ok(out)
}

/// A plain icon when the model gave none or one that won't draw.
pub fn fallback_icon(seed: &str) -> String {
    let h = seed
        .bytes()
        .fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32))
        % 360;
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><rect width="1024" height="1024" fill="hsl({h},45%,42%)"/><circle cx="512" cy="512" r="200" fill="none" stroke="#fff" stroke-width="64"/></svg>"##
    )
}

pub fn render_png(svg: &str, out: &Path) -> Result<()> {
    shaped(svg, 1024)?.save_png(out)?;
    Ok(())
}

/// A fingerprint of an installed copy (code-directory hash on a Mac, a hash
/// of the folder on Windows): what the Helper checks a caller against, so
/// only the exact copy it installed is trusted.
pub fn cdhash(app: &Path) -> Option<String> {
    openvaffel_platform::seal(app)
}

/// The name an app's bundle gets: no path characters, no invisible or control
/// characters, no leading dot, at most 60 characters.
pub fn clean_name(name: &str) -> String {
    let invisible = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{034F}'
                    | '\u{061C}'
                    | '\u{115F}'
                    | '\u{1160}'
                    | '\u{17B4}'
                    | '\u{17B5}'
                    | '\u{180E}'
                    | '\u{3164}'
                    | '\u{FEFF}'
                    | '\u{FFA0}'
            )
            || ('\u{200B}'..='\u{200F}').contains(&c)
            || ('\u{202A}'..='\u{202E}').contains(&c)
            || ('\u{2060}'..='\u{206F}').contains(&c)
            || ('\u{FE00}'..='\u{FE0F}').contains(&c)
    };
    let n: String = name
        .chars()
        .filter(|&c| !matches!(c, '/' | ':' | '\\') && !invisible(c))
        .take(60)
        .collect();
    let n = n.trim().trim_start_matches('.').trim();
    if n.is_empty() {
        return "New App".into();
    }
    if openvaffel_platform::allowed_name(n) {
        return n.into();
    }
    // Windows refuses more: <>"|?* in names, a trailing dot, CON and friends.
    let n: String = n.chars().filter(|c| !"<>\"|?*".contains(*c)).collect();
    let n = n.trim_end_matches(['.', ' ']).trim();
    if n.is_empty() {
        "New App".into()
    } else if openvaffel_platform::allowed_name(n) {
        n.into()
    } else {
        format!("{n} App")
    }
}

/// Whether an installed copy belongs to the app kept in `folder`.
pub fn owned_by(app: &Path, folder: &Path) -> bool {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    openvaffel_platform::read_identity(app)
        .is_some_and(|who| who.folder == folder || canon(&who.folder) == canon(folder))
}

/// Where a copy finds the Helper when its menu needs it: this program's.
fn helper() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|exe| paths::helper_exe(&exe))
}

/// What a copy installed now is made from: the Runner's program (its bytes),
/// the Helper it points at and the settings it carries. A copy whose
/// recorded key differs is out of date (an update brought a new Runner, or
/// OpenVaffel now runs from another folder). None when the Runner is missing.
pub fn copy_key() -> Option<String> {
    let runner = openvaffel_platform::file_sha256(&paths::runner_exe().ok()?)?;
    let helper = helper().map(|h| h.to_string_lossy().into_owned());
    let made_from = serde_json::json!({
        "runner": runner,
        "helper": helper,
        "env": openvaffel_platform::carried_env(),
    });
    Some(openvaffel_platform::sha256(
        made_from.to_string().as_bytes(),
    ))
}

pub fn install(folder: &Path, app_id: &str, name: &str, svg: &str) -> Result<PathBuf> {
    install_as(folder, app_id, name, svg, false)
}

/// `manager`: the OpenVaffel window itself (the list and New App), which may
/// ask the Helper to make apps. Every other copy may only change itself.
pub fn install_as(
    folder: &Path,
    app_id: &str,
    name: &str,
    svg: &str,
    manager: bool,
) -> Result<PathBuf> {
    let runner = paths::runner_bundle()?;
    if !runner.exists() {
        bail!(
            "no Runner at {} (build it first: see the README)",
            runner.display()
        );
    }
    let dest_dir = paths::install_dir();
    std::fs::create_dir_all(&dest_dir)?;
    let safe_name = clean_name(name);
    let app = openvaffel_platform::install_path(&dest_dir, &safe_name);
    if app.exists() && !may_replace(&app, folder) {
        bail!("An app called \u{201c}{safe_name}\u{201d} is already installed");
    }
    // The model's icon, or a plain one when it won't draw.
    let svg = if shaped(svg, 64).is_ok() {
        svg.to_string()
    } else {
        fallback_icon(app_id)
    };
    let who = openvaffel_platform::Identity {
        folder: folder.to_path_buf(),
        name: safe_name.clone(),
        id: id_for(&app, folder, app_id),
        helper: helper(),
        helper_team: helper().and_then(|h| openvaffel_platform::signing_team(&h)),
        manager,
        // Apps opened from the Finder get no environment, so a non-default
        // setup (a test root) travels in the copy, on to the Helper it starts.
        env: openvaffel_platform::carried_env(),
    };
    let icon = |px: u32| -> Result<Vec<u8>> { Ok(shaped(&svg, px)?.encode_png()?) };
    openvaffel_platform::make_copy(&runner, &app, &who, &icon)?;
    let _ = render_png(&svg, &folder.join("icon.png"));
    Ok(app)
}

/// Whether installing the app kept in `folder` may replace what is at
/// `app`: only its own copy, never another app of that name, and never a
/// downloaded OpenVaffel (it is sealed, and may be running).
fn may_replace(app: &Path, folder: &Path) -> bool {
    owned_by(app, folder) && openvaffel_platform::shipped_in(app).is_none()
}

/// OpenVaffel.app as it is downloaded, before scripts/release_mac.sh puts
/// the Helper and the Runner inside it and signs it: the manager made from
/// `runner` with no setup written in, as it finds the person's own when it
/// runs.
pub fn ship(runner: &Path, dest: &Path, svg: &str) -> Result<()> {
    let icon = |px: u32| -> Result<Vec<u8>> { Ok(shaped(svg, px)?.encode_png()?) };
    openvaffel_platform::make_copy(runner, dest, &shipped_identity(), &icon)
}

/// The downloaded OpenVaffel's identity: the manager, with no folder, no
/// Helper and no settings (it finds them where it runs).
fn shipped_identity() -> openvaffel_platform::Identity {
    openvaffel_platform::Identity {
        name: "OpenVaffel".into(),
        id: bundle_id("manager"),
        manager: true,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An icon too big, or with too many attributes on one element, is
    /// refused at once, before any XML reader sees it (one with 20,000
    /// attributes took minutes to read); an ordinary one still draws.
    #[test]
    fn a_huge_icon_is_refused_at_once() {
        let attrs = |n: usize| (0..n).map(|i| format!(" a{i}=\"x>y\"")).collect::<String>();
        let many = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\"{}/>",
            attrs(20_000)
        );
        assert!((many.len() as u64) < MAX_ICON);
        let big = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><!--{}--></svg>",
            "x".repeat(MAX_ICON as usize)
        );
        let start = std::time::Instant::now();
        for svg in [&many, &big] {
            assert!(!icon_parsable(svg));
            assert!(shaped(svg, 64).is_err());
            assert!(!crate::explore::icon_is_inert(svg));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        // Many attributes spread over many elements are fine.
        let spread = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1024 1024\">{}</svg>",
            "<rect x=\"1\" y=\"1\" width=\"9\" height=\"9\"/>".repeat(500)
        );
        assert!(icon_parsable(&spread));
        assert!(shaped(&spread, 64).is_ok());
        // The server's limits: 64 attributes on an element (the namespace
        // one counted), 16 namespace declarations, values of 16 KiB.
        let svg_ns = "xmlns=\"http://www.w3.org/2000/svg\"";
        assert!(icon_parsable(&format!("<svg {svg_ns}{}/>", attrs(63))));
        assert!(!icon_parsable(&format!("<svg {svg_ns}{}/>", attrs(64))));
        let ns = |n: usize| {
            (0..n)
                .map(|i| format!(" xmlns:n{i} = 'u{i}'"))
                .collect::<String>()
        };
        assert!(icon_parsable(&format!("<svg {svg_ns}{}/>", ns(15))));
        assert!(!icon_parsable(&format!(
            "<svg><g {svg_ns}{}/></svg>",
            ns(16)
        )));
        let value = |n: usize| format!("<svg {svg_ns}><path d=\"{}\"/></svg>", "M".repeat(n));
        assert!(icon_parsable(&value(MAX_VALUE)));
        assert!(!icon_parsable(&value(MAX_VALUE + 1)));
        assert!(!crate::explore::icon_is_inert(&value(MAX_VALUE + 1)));
        // Comments, CDATA and declarations can't hide an element's
        // attributes from the count, and entities aren't read at all.
        for hidden in [
            format!("<!-- ' --><svg{}/><!-- ' -->", attrs(300)),
            format!("<svg><![CDATA[ \" ]]><g{}/><!-- \" --></svg>", attrs(300)),
            format!("<?x ' ?><svg{}/>", attrs(300)),
            "<!DOCTYPE svg [<!ENTITY a \"b\">]><svg/>".to_string(),
            format!(
                "<!DOCTYPE svg SYSTEM \"a>\" [<!ENTITY e \"<g{}/>\">]><svg>&e;</svg>",
                attrs(300).replace('"', "'")
            ),
            "<!DOCTYPE svg SYSTEM \"a>[\"><svg/><!ENTITY e \"x\">".to_string(),
            "<svg><!-- never closed".to_string(),
        ] {
            assert!(!icon_parsable(&hidden), "{hidden}");
        }
        assert!(icon_parsable(
            "<?xml version=\"1.0\"?><!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \
             \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\"><svg><!-- a=b --><g a=\"1\"/></svg>"
        ));
    }

    #[test]
    fn names_lose_path_and_invisible_characters() {
        assert_eq!(clean_name("OpenVaffel:"), "OpenVaffel");
        assert_eq!(clean_name("a/b\\c"), "abc");
        assert_eq!(clean_name("Open\u{200B}Vaffel"), "OpenVaffel");
        assert_eq!(clean_name("  ..hidden "), "hidden");
        assert_eq!(clean_name("/:"), "New App");
        assert_eq!(clean_name(&"x".repeat(80)).len(), 60);
        assert_eq!(clean_name("Tea Timer"), "Tea Timer");
        if cfg!(windows) {
            assert_eq!(clean_name("What?"), "What");
            assert_eq!(clean_name("CON"), "CON App");
            assert_eq!(clean_name("Notes."), "Notes");
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn only_an_apps_own_bundle_is_its_own() {
        let tmp = std::env::temp_dir().join(format!("oa-owned-{}", std::process::id()));
        let app = tmp.join("X.app/Contents");
        std::fs::create_dir_all(&app).unwrap();
        let mut d = plist::Dictionary::new();
        d.insert(
            "OAAppFolder".into(),
            plist::Value::String("/x/apps/mine".into()),
        );
        plist::Value::Dictionary(d)
            .to_file_xml(app.join("Info.plist"))
            .unwrap();
        assert!(owned_by(&tmp.join("X.app"), Path::new("/x/apps/mine")));
        assert!(!owned_by(&tmp.join("X.app"), Path::new("/x/apps/other")));
        // Not an OpenVaffel app at all.
        assert!(!owned_by(&tmp.join("Nope.app"), Path::new("/x/apps/mine")));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An install never replaces a downloaded OpenVaffel, even one that
    /// reads as this setup's manager.
    #[test]
    #[cfg(target_os = "macos")]
    fn an_install_never_replaces_a_downloaded_openvaffel() {
        let tmp = std::env::temp_dir().join(format!("ov-replace-{}", std::process::id()));
        let app = tmp.join("OpenVaffel.app");
        let helpers = app.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app")).unwrap();
        let folder = tmp.join("apps/manager");
        let mut d = plist::Dictionary::new();
        d.insert(
            "OAAppFolder".into(),
            plist::Value::String(folder.to_string_lossy().into_owned()),
        );
        plist::Value::Dictionary(d)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        assert!(may_replace(&app, &folder));
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        assert!(!may_replace(&app, &folder));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn the_downloaded_openvaffel_carries_no_setup() {
        let who = shipped_identity();
        assert!(who.manager);
        assert_eq!(who.name, "OpenVaffel");
        assert!(who.id.ends_with("manager"));
        assert_eq!(who.folder, PathBuf::new());
        assert_eq!((who.helper, who.env), (None, vec![]));
    }

    #[test]
    fn only_an_apps_own_old_id_carries_over() {
        assert!(is_old_id_of("app.openas.tea", "tea"));
        assert!(is_old_id_of("app.openas.dev.tea", "tea"));
        assert!(!is_old_id_of("app.openas.tea", "coffee"));
        assert!(!is_old_id_of("app.openas.greentea", "tea"));
        assert!(!is_old_id_of("com.openvaffel.tea", "tea"));
        assert!(!is_old_id_of("com.example.tea", "tea"));
    }

    /// A copy installed before the rename keeps its id when installed again;
    /// a new copy, or one that belongs to another app, gets the new one.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_copy_from_before_the_rename_keeps_its_id() {
        let tmp = std::env::temp_dir().join(format!("ov-oldid-{}", std::process::id()));
        let app = tmp.join("Tea.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        let folder = tmp.join("apps/tea");
        let mut d = plist::Dictionary::new();
        d.insert(
            "OAAppFolder".into(),
            plist::Value::String(folder.to_string_lossy().into_owned()),
        );
        d.insert(
            "CFBundleIdentifier".into(),
            plist::Value::String("app.openas.tea".into()),
        );
        plist::Value::Dictionary(d)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        assert_eq!(id_for(&app, &folder, "tea"), "app.openas.tea");
        assert_eq!(
            id_for(&app, &tmp.join("apps/other"), "tea"),
            bundle_id("tea")
        );
        assert_eq!(
            id_for(&tmp.join("New.app"), &folder, "tea"),
            bundle_id("tea")
        );
        // A new name: the copy app.json records still lends its id.
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("app.json"),
            serde_json::json!({ "id": "tea", "name": "Tea", "provider": "x", "model": "x",
                "created": 0, "installed": app })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            id_for(&tmp.join("Green Tea.app"), &folder, "tea"),
            "app.openas.tea"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
