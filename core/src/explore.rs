//! Explore: apps anyone can install, listed in one catalog
//! (`docs/explore-catalog.md`). OpenVaffel reads the catalog, and installs a
//! listed app only if its file matches the catalog's hash, through the same
//! checks as any shared file (`share::open`). The installed app records
//! where it came from (`Origin`), taken from the catalog, never from the
//! file, and may ask only for the permissions its listing declares.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{make, share};

/// Where the catalog lives. `OPENVAFFEL_EXPLORE` may name another `https://`
/// address or a local folder holding an `index.json` (to try a catalog
/// before it is published).
pub const CATALOG: &str = "https://openvaffel.com/gallery/index.json";

/// The newest catalog format this version understands.
pub const FORMAT: u64 = 1;

/// The permissions a listing may declare (the Runner's `powers::KNOWN`,
/// without full access, which a shared app never gets).
pub const POWERS: &[&str] = &[
    "internet",
    "folder",
    "notifications",
    "menu-bar",
    "shortcuts",
    "overlay",
];

/// The largest app file Explore lists: the most its host (Cloudflare,
/// 25 MiB a file) serves, under what a shared file may be (`share::MAX_BYTES`).
pub const MAX_FILE: u64 = 25 << 20;

const MAX_INDEX: u64 = 2 << 20;

/// One app in the catalog.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub tagline: String,
    #[serde(default)]
    pub description: String,
    pub category: String,
    pub maker: String,
    pub licence: String,
    pub version: u64,
    pub published: String,
    pub powers: Vec<String>,
    pub file: String,
    pub sha256: String,
    pub size: u64,
    pub icon: String,
    pub screenshot: String,
}

/// Where an installed app came from, as the catalog listed it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Origin {
    pub id: String,
    pub version: u64,
    pub sha256: String,
    /// The only permissions the app may ask for while its code is `code`.
    pub powers: Vec<String>,
    /// The app's version key when it was installed (`platform::version_key`):
    /// once the person changes the app, it is theirs and the list no longer
    /// binds it (it still never gets full access).
    pub code: String,
}

impl Entry {
    /// Whether the listing is well formed; a reader skips any that isn't.
    pub fn valid(&self) -> bool {
        let text = |s: &str, max: usize| {
            !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control)
        };
        let id_ok = valid_id(&self.id);
        let hash_ok = self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        id_ok
            && hash_ok
            && text(&self.name, 60)
            && text(&self.tagline, 100)
            && (self.description.is_empty() || text(&self.description, 1000))
            && text(&self.category, 30)
            && text(&self.maker, 60)
            && text(&self.licence, 40)
            && text(&self.published, 40)
            && self.version >= 1
            && self.size > 0
            && self.size <= MAX_FILE
            && self.powers.iter().all(|p| POWERS.contains(&p.as_str()))
            && [&self.file, &self.icon, &self.screenshot]
                .iter()
                .all(|p| relative(p))
    }
}

/// A path inside the catalog: plain names joined by `/`, nothing above it.
fn relative(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 200
        && p.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

/// The catalog's listings: those well formed, the first of any repeated id.
pub fn parse(bytes: &[u8]) -> Result<Vec<Entry>> {
    let v: Value = serde_json::from_slice(bytes).context("The Gallery's list isn't readable")?;
    let format = v.get("format").and_then(Value::as_u64).unwrap_or(0);
    if format == 0 {
        bail!("The Gallery's list isn't readable");
    }
    if format > FORMAT {
        bail!("The Gallery needs a newer OpenVaffel: update it to see what's there");
    }
    let mut out: Vec<Entry> = vec![];
    for a in v
        .get("apps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Ok(e) = serde_json::from_value::<Entry>(a.clone()) {
            if e.valid() && !out.iter().any(|o| o.id == e.id) {
                out.push(e);
            }
        }
    }
    Ok(out)
}

/// Where the catalog is read from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// The `index.json` address; its files are beside it.
    Web(String),
    /// A folder holding `index.json` and its files.
    Folder(PathBuf),
}

impl Source {
    pub fn current() -> Result<Self> {
        match openvaffel_platform::names::var("EXPLORE") {
            Ok(s) if s.starts_with("https://") => Ok(Source::Web(s)),
            Ok(s) if s.contains("://") => bail!("The Gallery's address must start with https://"),
            Ok(s) => Ok(Source::Folder(PathBuf::from(s))),
            Err(_) => Ok(Source::Web(CATALOG.into())),
        }
    }

    /// The address or path of a file the catalog names (`rel` is checked).
    pub fn locate(&self, rel: &str) -> Result<String> {
        if rel != "index.json" && !relative(rel) {
            bail!("The Gallery named a file outside itself");
        }
        Ok(match self {
            Source::Web(index) => {
                let base = index.rsplit_once('/').map_or(index.as_str(), |(b, _)| b);
                format!("{base}/{rel}")
            }
            Source::Folder(dir) => dir.join(rel).to_string_lossy().into_owned(),
        })
    }

    /// A file's bytes, at most `max` of them.
    fn get(&self, rel: &str, max: u64) -> Result<Vec<u8>> {
        let at = self.locate(rel)?;
        let mut out = vec![];
        match self {
            Source::Web(_) => {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    // A listed file may be 25 MiB: a slow connection gets time
                    // for it, and one that stops sending ends sooner.
                    .timeout_connect(Some(std::time::Duration::from_secs(20)))
                    .timeout_per_read(Some(std::time::Duration::from_secs(60)))
                    .timeout_global(Some(std::time::Duration::from_secs(900)))
                    // Redirects too: never on to a plain http:// address.
                    .https_only(true)
                    .build()
                    .into();
                let mut res = agent
                    .get(&at)
                    .call()
                    .map_err(|e| anyhow!("couldn't reach the Gallery ({e})"))?;
                res.body_mut()
                    .as_reader()
                    .take(max + 1)
                    .read_to_end(&mut out)?;
            }
            Source::Folder(_) => {
                std::fs::File::open(&at)
                    .with_context(|| format!("The Gallery has no {rel}"))?
                    .take(max + 1)
                    .read_to_end(&mut out)?;
            }
        }
        if out.len() as u64 > max {
            bail!("a file in the Gallery is too big");
        }
        Ok(out)
    }
}

/// How long a fetched catalog is used before it is fetched again.
const FRESH: std::time::Duration = std::time::Duration::from_secs(300);

/// The catalog last fetched, and when.
static LAST: std::sync::Mutex<Option<(std::time::Instant, Source, Vec<Entry>)>> =
    std::sync::Mutex::new(None);

/// The apps in Explore now (fetched at most every five minutes).
pub fn list() -> Result<(Source, Vec<Entry>)> {
    let source = Source::current()?;
    if let Some((at, s, apps)) = LAST
        .lock()
        .map_err(|_| anyhow!("The Gallery is busy"))?
        .as_ref()
    {
        if *s == source && at.elapsed() < FRESH {
            return Ok((source, apps.clone()));
        }
    }
    let apps = parse(&source.get("index.json", MAX_INDEX)?)?;
    if let Ok(mut last) = LAST.lock() {
        *last = Some((std::time::Instant::now(), source.clone(), apps.clone()));
    }
    Ok((source, apps))
}

/// The catalog only if it was fetched lately: for checking a shared file
/// someone opens, which mustn't wait on, or tell, Explore's server.
pub fn known() -> Option<Vec<Entry>> {
    let source = Source::current().ok()?;
    let last = LAST.lock().ok()?;
    let (at, s, apps) = last.as_ref()?;
    (*s == source && at.elapsed() < FRESH).then(|| apps.clone())
}

/// A listing's icon or screenshot as a `data:` address, for OpenVaffel's own
/// pages (which load nothing from the internet). Icons are SVG, screenshots
/// PNG or JPEG, told by their bytes; anything else is refused.
pub fn image(source: &Source, entry: &Entry, screenshot: bool) -> Result<String> {
    let (rel, max) = if screenshot {
        (&entry.screenshot, 4 << 20)
    } else {
        (&entry.icon, 256 << 10)
    };
    let bytes = source.get(rel, max)?;
    let mime = if screenshot {
        picture_type(&bytes)
    } else {
        std::str::from_utf8(&bytes)
            .is_ok_and(|t| t.contains("<svg"))
            .then_some("image/svg+xml")
    }
    .ok_or_else(|| anyhow!("The Gallery sent a picture that isn't one"))?;
    Ok(format!(
        "data:{mime};base64,{}",
        openvaffel_platform::base64(&bytes)
    ))
}

/// Checks a downloaded file against its listing.
fn verify(entry: &Entry, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 != entry.size || openvaffel_platform::sha256(bytes) != entry.sha256 {
        bail!("this download doesn't match the Gallery's listing, so it wasn't installed");
    }
    Ok(())
}

/// Installs the app `entry` lists: downloads its file from the catalog,
/// checks it against the listing, then installs it like any shared app,
/// recording where it came from. Get goes through `account::get_app`,
/// which asks the account server for the listing first.
pub fn install_listed(entry: &Entry) -> Result<make::AppInfo> {
    install_verified(entry, &download(entry)?, "")
}

/// The file `entry` lists, from the catalog, checked against the listing.
pub fn download(entry: &Entry) -> Result<Vec<u8>> {
    // Read up to the most a listed file may be, so a file of the wrong size
    // is told apart from one too big to be an app (`verify`).
    let bytes = Source::current()?.get(&entry.file, MAX_FILE)?;
    verify(entry, &bytes)?;
    Ok(bytes)
}

/// Installs `bytes`, which must be the file `entry` lists, under `name`
/// (or the listing's name).
pub fn install_verified(entry: &Entry, bytes: &[u8], name: &str) -> Result<make::AppInfo> {
    verify(entry, bytes)?;
    let work = work_dir()?;
    let dir = work.path();
    let file = dir.join(format!("{}.vaffel", entry.id));
    std::fs::write(&file, bytes)?;
    let received = share::open(&file)?;
    let name = if name.trim().is_empty() {
        &entry.name
    } else {
        name
    };
    let mut info = share::install(&received, name)?;
    let _ = std::fs::remove_dir_all(&received.dir);
    let folder = crate::paths::apps().join(&info.id);
    info.explore = Some(Origin {
        id: entry.id.clone(),
        version: entry.version,
        sha256: entry.sha256.clone(),
        powers: entry.powers.clone(),
        code: openvaffel_platform::code_fingerprint(&folder),
    });
    // Without its Origin the app would run without the listing's limits on
    // what it may do: if that can't be written, the app goes again.
    if let Err(e) = make::write_info(&folder, &info) {
        if let Some(app) = &info.installed {
            openvaffel_platform::remove_install(app);
        }
        let _ = std::fs::remove_dir_all(&folder);
        return Err(e.context("couldn't finish adding the app"));
    }
    Ok(info)
}

/// The most a link's words may be, in characters.
pub const MAX_PROMPT: usize = 1000;

/// The most a link may be: its words, each written as `%XX` bytes.
const MAX_LINK: usize = 16 << 10;

/// A "Make your own" link from the website:
/// `openvaffel://explore/<id>?prompt=<words, percent-encoded>` (or
/// `openvaffel://gallery/<id>…`, Explore's new name; the site still sends
/// `explore/` so older versions can open its links). It names a
/// listing and some words, nothing else: the app comes from the catalog,
/// and the words are only written into its change box, never sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub id: String,
    pub prompt: String,
}

impl Link {
    pub fn parse(link: &str) -> Result<Link> {
        let not_ours = || anyhow!("this link isn't one OpenVaffel can open");
        let scheme = openvaffel_platform::names::LINK_SCHEME;
        let rest = ["explore", "gallery"]
            .iter()
            .map(|place| format!("{scheme}://{place}/"))
            .find_map(|prefix| {
                link.get(..prefix.len())
                    .filter(|p| p.eq_ignore_ascii_case(&prefix))
                    .map(|_| &link[prefix.len()..])
            })
            .filter(|r| link.len() <= MAX_LINK && !r.contains('#'))
            .ok_or_else(not_ours)?;
        let (id, query) = rest.split_once('?').unwrap_or((rest, ""));
        let id = id.strip_suffix('/').unwrap_or(id);
        if !valid_id(id) {
            bail!("this link doesn't name an app in the Gallery");
        }
        let mut prompt = None;
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            match pair.split_once('=') {
                Some(("prompt", v)) if prompt.is_none() => {
                    prompt = Some(percent_decode(v).ok_or_else(not_ours)?)
                }
                _ => return Err(not_ours()),
            }
        }
        Ok(Link {
            id: id.to_string(),
            prompt: clean_words(&prompt.unwrap_or_default())?,
        })
    }
}

/// Words for a change box, as a link may give them: at most `MAX_PROMPT`
/// characters, one line, nothing hidden (`platform::plain_words`: no
/// control or invisible characters, such as bidi overrides and zero-width
/// ones), and every run of spaces made one, so nothing can sit out of sight
/// past a long gap.
pub fn clean_words(words: &str) -> Result<String> {
    if words.chars().count() > MAX_PROMPT {
        bail!("this link's words are longer than {MAX_PROMPT} characters");
    }
    openvaffel_platform::plain_words(words).ok_or_else(|| {
        anyhow!("this link's words have hidden characters in them, so it wasn't opened")
    })
}

/// `%XX` bytes (exactly two hex digits) and `+` for a space, as a link's
/// query writes them; None if they aren't text.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = b.get(i + 1..i + 3)?;
                if !hex.iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Where a link leads.
#[derive(Debug)]
pub enum Followed {
    /// A copy here, still the published code: it opens with the words.
    Open(make::AppInfo),
    /// No such copy: the listing, for the person to look at and Get.
    /// Nothing is installed by a link alone.
    Offer(Entry),
}

/// Follows a link (see `Followed`). The catalog is read only when there is
/// no copy here, so a copy opens even when Explore can't be reached.
pub fn follow(link: &Link) -> Result<Followed> {
    decide(
        link,
        &make::list()?,
        &crate::paths::apps(),
        || Ok(list()?.1),
    )
}

/// `follow`, given the apps here (`make::list`, newest first), their folder,
/// and a way to read the catalog.
fn decide(
    link: &Link,
    here: &[make::AppInfo],
    apps_dir: &Path,
    listings: impl FnOnce() -> Result<Vec<Entry>>,
) -> Result<Followed> {
    let copy = here.iter().find(|i| {
        i.installed.as_deref().is_some_and(Path::exists)
            && i.explore.as_ref().is_some_and(|o| {
                o.id == link.id
                    && o.code == openvaffel_platform::code_fingerprint(&apps_dir.join(&i.id))
            })
    });
    if let Some(info) = copy {
        return Ok(Followed::Open(info.clone()));
    }
    listings()?
        .into_iter()
        .find(|e| e.id == link.id)
        .map(Followed::Offer)
        .ok_or_else(|| anyhow!("The Gallery has no app called {}", link.id))
}

/// Puts `words` in app `app_id`'s change box: they wait in its folder
/// (`names::PREFILL_FILE`, beside `app/`, so neither served nor part of the
/// code) until its window takes them. No words, no file.
pub fn leave_words(app_id: &str, words: &str) -> Result<()> {
    let file = words_file(app_id);
    if words.is_empty() {
        let _ = std::fs::remove_file(file);
        return Ok(());
    }
    make::write_atomic(&file, words)
}

/// Takes back words left for an app whose window couldn't be opened.
pub fn forget_words(app_id: &str) {
    let _ = std::fs::remove_file(words_file(app_id));
}

fn words_file(app_id: &str) -> PathBuf {
    crate::paths::apps()
        .join(app_id)
        .join(openvaffel_platform::names::PREFILL_FILE)
}

/// What the owner says about an app when putting it in a catalog.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    pub id: String,
    /// The permissions to list, when the code's can't be read (`powers_in`).
    pub powers: Option<Vec<String>>,
    pub tagline: String,
    pub description: String,
    pub category: String,
    pub maker: String,
    pub licence: String,
}

/// The permissions an app's code asks for, in the order of `POWERS`: the
/// names in each `permissions.request([...])` call, which must be a literal
/// list of quoted names (anything else can't be read safely, so it is an
/// error: the owner then gives `powers` by hand). Full access is left out,
/// since a shared app never gets it.
pub fn powers_in(code: &str) -> Result<Vec<String>> {
    let mut asked = Vec::new();
    for (i, m) in code.match_indices("permissions.request") {
        // A call, `request([...])`, or one through a helper,
        // `call("permissions.request", [...])`. Anything else is a mention
        // (`typeof app.permissions.request`), not an ask.
        let after = code[i + m.len()..].trim_start();
        let args = match after.strip_prefix('(') {
            Some(a) => a,
            None => match ['"', '\'', '`']
                .iter()
                .find_map(|q| after.strip_prefix(*q))
                .map(str::trim_start)
                .and_then(|a| a.strip_prefix(','))
            {
                Some(a) => a,
                None => continue,
            },
        };
        let list = Some(args.trim_start())
            .and_then(|r| r.strip_prefix('['))
            .and_then(|r| r.find(']').map(|end| &r[..end]))
            .ok_or_else(|| anyhow!("a permissions.request call doesn't list its permissions as [\"name\", ...]; give powers= by hand"))?;
        for item in list.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            let name = ['"', '\'', '`']
                .iter()
                .find_map(|q| item.strip_prefix(*q).and_then(|t| t.strip_suffix(*q)))
                .ok_or_else(|| anyhow!("a permissions.request call names a permission that isn't a quoted name ({item}); give powers= by hand"))?;
            if name == "full" {
                continue;
            }
            if !POWERS.contains(&name) {
                bail!("the code asks for an unknown permission \"{name}\"");
            }
            asked.push(name.to_string());
        }
    }
    Ok(POWERS
        .iter()
        .filter(|p| asked.iter().any(|a| a == *p))
        .map(|p| p.to_string())
        .collect())
}

/// Puts the app in `folder` into the catalog folder `catalog`, as a new
/// version if its id is already there: its file (code and icon, never data),
/// its icon, a screenshot taken with no saved data, and its listing in
/// `index.json`. Returns the listing.
pub fn publish(folder: &Path, catalog: &Path, l: &Listing, shot: Option<&Path>) -> Result<Entry> {
    if !valid_id(&l.id) {
        bail!("the id must be lowercase letters, digits and -, at most 40 characters");
    }
    // A screenshot the owner gives (PNG or JPEG, at most 4 MB) is used in
    // place of the one taken here.
    let given = shot
        .map(|p| -> Result<(Vec<u8>, &str)> {
            let b = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
            let ext = match picture_type(&b) {
                Some("image/png") => "png",
                Some(_) => "jpg",
                None => bail!("the screenshot must be a PNG or JPEG file"),
            };
            if b.len() > 4 << 20 {
                bail!("the screenshot must be at most 4 MB");
            }
            Ok((b, ext))
        })
        .transpose()?;
    let ext = given.as_ref().map_or("png", |g| g.1);
    let info = make::read_info(folder)?;
    let index_path = catalog.join("index.json");
    // A new catalog only where there is none; one that can't be read is
    // never started over.
    let mut index: Value = match std::fs::read(&index_path) {
        Ok(b) => serde_json::from_slice(&b).context("the catalog's index.json isn't readable")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            serde_json::json!({ "format": FORMAT, "apps": [] })
        }
        Err(e) => return Err(e).context("reading the catalog's index.json"),
    };
    parse(&serde_json::to_vec(&index)?)?;
    if !index["apps"].is_array() {
        bail!("the catalog's index.json has no app list");
    }
    // A new version never reuses a number: not one the list has (even in a
    // listing a reader would skip), nor one whose file is already there.
    let out = catalog.join("apps").join(&l.id);
    let version = previous_version(&index, &l.id)?.max(newest_file(&out)) + 1;
    let work = work_dir()?;
    let dir = work.path();
    let file = share::export(folder, Some(dir))?;
    let bytes = std::fs::read(&file)?;
    if bytes.len() as u64 > MAX_FILE {
        bail!(
            "this app's file is {} MB; the Gallery takes at most 25 MB",
            bytes.len() >> 20
        );
    }
    let received = share::open(&file)?;
    let code: String = share::code(&received)
        .iter()
        .filter_map(|f| f["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let icon = share::icon(&received);
    let rel = |name: &str| format!("apps/{}/{name}", l.id);
    let entry = Entry {
        id: l.id.clone(),
        name: info.name.clone(),
        tagline: l.tagline.clone(),
        description: l.description.clone(),
        category: l.category.clone(),
        maker: l.maker.clone(),
        licence: l.licence.clone(),
        version,
        published: make::day_of(make::now()),
        powers: match &l.powers {
            Some(p) => p.clone(),
            None => powers_in(&code)?,
        },
        file: rel(&format!("{version}.vaffel")),
        sha256: openvaffel_platform::sha256(&bytes),
        size: bytes.len() as u64,
        icon: rel("icon.svg"),
        screenshot: rel(&format!("{version}.{ext}")),
    };
    if !icon_is_inert(&icon) {
        bail!(
            "the app's icon has scripts or outside links in it; the Gallery takes plain drawings only"
        );
    }
    if !entry.valid() {
        bail!("this listing isn't valid: check the id (lowercase letters, digits, -) and the lengths in docs/explore-catalog.md");
    }
    let picture = match &given {
        Some((b, _)) => b.clone(),
        None => {
            let shot = dir.join("shot.png");
            screenshot(&received.dir.join("app"), &shot)?;
            std::fs::read(&shot)?
        }
    };
    let _ = std::fs::remove_dir_all(&received.dir);
    std::fs::create_dir_all(&out)?;
    // A version's files are written once, never over others.
    let new_file = |name: String, bytes: &[u8]| -> Result<()> {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out.join(&name))
            .with_context(|| format!("{name} is already in the catalog"))?
            .write_all(bytes)?;
        Ok(())
    };
    let names = [format!("{version}.vaffel"), format!("{version}.{ext}")];
    if let Some(there) = names.iter().find(|n| out.join(n).exists()) {
        bail!("{there} is already in the catalog");
    }
    new_file(format!("{version}.vaffel"), &bytes)?;
    new_file(format!("{version}.{ext}"), &picture)?;
    // The icon is the app's, not a version's: the newest one shows.
    std::fs::write(out.join("icon.svg"), icon)?;
    let apps = index["apps"]
        .as_array_mut()
        .ok_or_else(|| anyhow!("the catalog's index.json has no app list"))?;
    // A new version keeps its app's place; a new app goes last. The order
    // is the catalog owner's (the first app is the one featured).
    let value = serde_json::to_value(&entry)?;
    match apps.iter().position(|a| a["id"] == serde_json::json!(l.id)) {
        Some(at) => apps[at] = value,
        None => apps.push(value),
    }
    index["format"] = serde_json::json!(FORMAT);
    index["updated"] = serde_json::json!(make::day_of(make::now()));
    let tmp = index_path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&index)?)?;
    std::fs::rename(&tmp, &index_path)?;
    Ok(entry)
}

/// The highest `N` of the `N.vaffel` files in an app's catalog folder (0 for
/// none).
fn newest_file(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".vaffel")?
                .parse::<u64>()
                .ok()
        })
        .max()
        .unwrap_or(0)
}

/// The newest version `index` lists for `id` (0 for none), whether or not
/// the listing is otherwise valid; an error if one of its versions can't be
/// read, rather than a guess.
fn previous_version(index: &Value, id: &str) -> Result<u64> {
    let mut newest = 0;
    for a in index["apps"].as_array().into_iter().flatten() {
        if a["id"] == serde_json::json!(id) {
            let v = a["version"].as_u64().ok_or_else(|| {
                anyhow!("the catalog lists {id} with a version that isn't a whole number; fix index.json first")
            })?;
            newest = newest.max(v);
        }
    }
    Ok(newest)
}

/// A 1200×800 screenshot of the app in `app_dir` with an empty store, by the
/// Runner's screenshot check (`--snap`; its last argument is the seed).
pub fn screenshot(app_dir: &Path, out: &Path) -> Result<()> {
    let seed = out.with_file_name("seed.json");
    std::fs::write(&seed, "{}")?;
    let status = std::process::Command::new(crate::paths::runner_exe()?)
        .arg("--snap")
        .arg(app_dir)
        .arg(out)
        .args(["1200", "800", "", "light"])
        .arg(&seed)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .context("starting the Runner for the screenshot")?;
    if !status.success() || !out.is_file() {
        bail!("the screenshot couldn't be taken");
    }
    Ok(())
}

/// A listing id: lowercase letters, digits and `-`, at most 40, not starting
/// with `-`. It names folders and web addresses, so nothing else is allowed.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
}

/// A private, unguessable work folder, removed when dropped.
fn work_dir() -> Result<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix("openvaffel-explore-")
        .tempdir()?)
}

/// The elements an icon may use: shapes, groups, paint servers, clipping,
/// masking, patterns, a few filter primitives, and `image` holding an
/// embedded picture (see `icon_is_inert`). Nothing that runs, loads or
/// links (no `script`, `style`, `a`, `use`, `foreignObject`, `feImage`,
/// `animate`, `set`).
pub const ICON_ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "title",
    "desc",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "mask",
    "pattern",
    "filter",
    "feGaussianBlur",
    "feDropShadow",
    "feOffset",
    "feFlood",
    "feMerge",
    "feMergeNode",
    "feBlend",
    "feComposite",
    "feColorMatrix",
    "image",
];

/// The attributes an icon may use, on any allowed element. No event
/// handlers, no `href`/`xlink:href`, no `style`, and no attribute in a
/// namespace (`xmlns` and `xmlns:xlink` are declarations, not attributes).
pub const ICON_ATTRIBUTES: &[&str] = &[
    "id",
    "class",
    "version",
    "viewBox",
    "preserveAspectRatio",
    "width",
    "height",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "fx",
    "fy",
    "fr",
    "d",
    "points",
    "pathLength",
    "transform",
    "opacity",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "paint-order",
    "vector-effect",
    "shape-rendering",
    "color",
    "display",
    "visibility",
    "clip-path",
    "clip-rule",
    "clipPathUnits",
    "mask",
    "maskUnits",
    "maskContentUnits",
    "offset",
    "stop-color",
    "stop-opacity",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "patternUnits",
    "patternContentUnits",
    "patternTransform",
    "filter",
    "filterUnits",
    "primitiveUnits",
    "in",
    "in2",
    "result",
    "stdDeviation",
    "dx",
    "dy",
    "flood-color",
    "flood-opacity",
    "mode",
    "operator",
    "k1",
    "k2",
    "k3",
    "k4",
    "type",
    "values",
    "color-interpolation-filters",
];

/// The limits the account server holds icons to (its `icon.ts`), the same
/// here: the largest icon.svg, in bytes;
pub const MAX_ICON: u64 = 256 * 1024;
/// attributes on one element, namespace declarations included;
pub const MAX_ATTRIBUTES: usize = 64;
/// namespace declarations in the whole icon;
pub const MAX_DECLARATIONS: usize = 16;
/// and the longest attribute value, in UTF-16 units (an `image`'s embedded
/// picture excepted: it is checked as a whole).
pub const MAX_VALUE: usize = 16 * 1024;

/// Whether an icon is plain drawing. It is served from the website, where an
/// SVG opened by itself could run scripts, so it is checked against an
/// allowlist, not for known dangers:
/// - well-formed XML; no DOCTYPE (so no entities of its own) and no
///   processing instructions (an `<?xml …?>` declaration is fine);
/// - `&` only as `&amp;` `&lt;` `&gt;` `&quot;` `&apos;` (no numeric
///   character references anywhere);
/// - the root is `svg`, and every element is in the SVG namespace and in
///   `ICON_ELEMENTS`;
/// - every attribute is in `ICON_ATTRIBUTES`, except that an `image` has
///   exactly one `href` or `xlink:href`, whose value is
///   `data:image/png;base64,` or `data:image/jpeg;base64,` followed only by
///   base64 characters (`A-Z a-z 0-9 + / =`); any other `href` is refused;
/// - attribute values have no `\` (no CSS escapes), and the only functions
///   in them are those in `ICON_FUNCTIONS` (the name before each `(`,
///   letters and `-`, compared ignoring case);
/// - a value that uses `url(` is exactly `url(#name)`, a reference inside
///   the icon (name: letters, digits, `_` `-` `.`).
pub fn icon_is_inert(svg: &str) -> bool {
    const SVG_NS: &str = "http://www.w3.org/2000/svg";
    const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
    const NAMED: [&str; 5] = ["amp;", "lt;", "gt;", "quot;", "apos;"];
    if !crate::install::icon_parsable(svg) {
        return false;
    }
    if svg
        .match_indices('&')
        .any(|(i, _)| !NAMED.iter().any(|n| svg[i + 1..].starts_with(n)))
    {
        return false;
    }
    let Ok(doc) = roxmltree::Document::parse(svg) else {
        return false;
    };
    doc.root_element().tag_name().name() == "svg"
        && doc.root().descendants().all(|n| match n.node_type() {
            roxmltree::NodeType::Element => {
                let image = n.tag_name().name() == "image";
                let href = |a: &roxmltree::Attribute| {
                    a.name() == "href" && matches!(a.namespace(), None | Some(XLINK_NS))
                };
                n.tag_name().namespace() == Some(SVG_NS)
                    && ICON_ELEMENTS.contains(&n.tag_name().name())
                    && (!image || n.attributes().filter(href).count() == 1)
                    && n.attributes().all(|a| {
                        if image && href(&a) {
                            embedded_picture(a.value())
                        } else {
                            a.namespace().is_none()
                                && ICON_ATTRIBUTES.contains(&a.name())
                                && a.value().encode_utf16().count() <= MAX_VALUE
                                && plain_value(a.value())
                        }
                    })
            }
            roxmltree::NodeType::PI => false,
            _ => true,
        })
}

/// Whether an `image`'s address is a PNG or JPEG picture held in the icon.
fn embedded_picture(href: &str) -> bool {
    ["data:image/png;base64,", "data:image/jpeg;base64,"]
        .iter()
        .find_map(|p| href.strip_prefix(p))
        .is_some_and(|b64| {
            !b64.is_empty()
                && b64
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
        })
}

/// The functions an icon's attribute values may call: a reference inside
/// the icon, colours, and transforms.
pub const ICON_FUNCTIONS: &[&str] = &[
    "url",
    "rgb",
    "rgba",
    "hsl",
    "hsla",
    "translate",
    "rotate",
    "scale",
    "matrix",
    "skewx",
    "skewy",
];

/// Whether an attribute value is plain (see `icon_is_inert`): no escapes,
/// only allowed functions, and `url(` only as `url(#name)`.
fn plain_value(value: &str) -> bool {
    if value.contains('\\') {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    let calls_ok = lower.match_indices('(').all(|(i, _)| {
        let name = lower[..i]
            .rsplit(|c: char| !(c.is_ascii_alphabetic() || c == '-'))
            .next()
            .unwrap_or("");
        ICON_FUNCTIONS.contains(&name)
    });
    calls_ok
        && (!lower.contains("url(")
            || value
                .trim()
                .strip_prefix("url(#")
                .and_then(|r| r.strip_suffix(')'))
                .is_some_and(|name| {
                    !name.is_empty()
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                }))
}

/// A screenshot's type by its first bytes: PNG or JPEG, else none.
fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else {
        None
    }
}

/// The listing a file is, if the catalog lists one with its exact bytes.
pub fn listed(apps: &[Entry], file: &Path) -> Option<Entry> {
    if std::fs::metadata(file).ok()?.len() > MAX_FILE {
        return None;
    }
    let bytes = std::fs::read(file).ok()?;
    let hash = openvaffel_platform::sha256(&bytes);
    apps.iter()
        .find(|e| e.sha256 == hash && e.size == bytes.len() as u64)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry() -> Value {
        json!({
            "id": "habit-grid", "name": "Habit Grid", "tagline": "One square a day.",
            "category": "Productivity", "maker": "OpenVaffel", "licence": "MIT",
            "version": 1, "published": "2026-12-09", "powers": ["notifications"],
            "file": "apps/habit-grid/1.vaffel", "sha256": "a".repeat(64), "size": 100,
            "icon": "apps/habit-grid/icon.svg", "screenshot": "apps/habit-grid/1.png"
        })
    }

    fn with(k: &str, v: Value) -> Value {
        let mut e = entry();
        e[k] = v;
        e
    }

    fn ids(apps: Vec<Value>) -> Vec<String> {
        parse(json!({ "format": 1, "apps": apps }).to_string().as_bytes())
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect()
    }

    #[test]
    fn reads_good_listings_and_skips_bad_ones() {
        assert_eq!(ids(vec![entry()]), ["habit-grid"]);
        for bad in [
            with("id", json!("Habit Grid")),
            with("id", json!("../x")),
            with("id", json!("")),
            with("sha256", json!("A".repeat(64))),
            with("sha256", json!("abc")),
            with("powers", json!(["full"])),
            with("powers", json!(["camera"])),
            with("file", json!("../secret")),
            with("file", json!("/etc/passwd")),
            with("file", json!("https://evil.example/x.vaffel")),
            with("screenshot", json!("apps//x.png")),
            with("name", json!("")),
            with("name", json!("x".repeat(61))),
            with("tagline", json!("line\nbreak")),
            with("version", json!(0)),
            with("size", json!(0)),
            with("size", json!(31u64 << 20)),
        ] {
            assert!(ids(vec![bad.clone()]).is_empty(), "{bad}");
        }
        // The first of a repeated id wins.
        let second = with("name", json!("Other"));
        let apps = parse(
            json!({ "format": 1, "apps": [entry(), second] })
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Habit Grid");
    }

    #[test]
    fn refuses_a_newer_or_missing_format() {
        assert!(parse(br#"{"format":2,"apps":[]}"#).is_err());
        assert!(parse(br#"{"apps":[]}"#).is_err());
        assert!(parse(b"not json").is_err());
        assert!(parse(br#"{"format":1,"apps":[],"later":true}"#)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn files_stay_beside_the_catalog() {
        let web = Source::Web(CATALOG.into());
        assert_eq!(
            web.locate("apps/a/1.vaffel").unwrap(),
            "https://openvaffel.com/gallery/apps/a/1.vaffel"
        );
        assert!(web.locate("../x").is_err());
        assert!(web.locate("apps/../../x").is_err());
    }

    #[test]
    fn finds_the_permissions_code_asks_for() {
        let code = r#"
            const { internet } = await app.permissions.request(["internet"], "To show the weather");
            app.permissions.request(['folder', "notifications"]);
            app.permissions.request([`full`]);
            const note = "the internet is great"; // not an ask
        "#;
        assert_eq!(
            powers_in(code).unwrap(),
            ["internet", "folder", "notifications"]
        );
        assert!(powers_in("app.store.get('internet')").unwrap().is_empty());
        // A list that isn't written out can't be read: an error, not a guess
        // (here a later, unrelated list would have been taken for it).
        assert!(powers_in("app.permissions.request(want); const x = ['internet'];").is_err());
        assert!(powers_in("app.permissions.request(['inter' + 'net'])").is_err());
        assert!(powers_in("app.permissions.request(['camera'])").is_err());
        assert!(powers_in("app.permissions.request(").is_err());
        // Mentions aren't asks; a call through a helper is read.
        assert!(
            powers_in("if (typeof app.permissions.request === 'function') {}")
                .unwrap()
                .is_empty()
        );
        assert!(powers_in("has(\"permissions.request\") && x")
            .unwrap()
            .is_empty());
        assert_eq!(
            powers_in(r#"call("permissions.request", ["menu-bar", "notifications"], why)"#)
                .unwrap(),
            ["notifications", "menu-bar"]
        );
        assert!(powers_in("app.permissions.request(€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€").is_err());
    }

    #[test]
    fn icons_are_plain_drawings() {
        const NS: &str = r#"xmlns="http://www.w3.org/2000/svg""#;
        let svg = |body: &str| format!(r#"<svg {NS} viewBox="0 0 8 8">{body}</svg>"#);
        for good in [
            svg(r#"<rect fill="red" width="1" height="1"/>"#),
            svg(
                r#"<g transform="translate(1 2) rotate(45) scale(2) matrix(1 0 0 1 0 0) skewX(3)"><rect fill="rgba(0,0,0,.5)" stroke="hsl(10 50% 50%)"/></g>"#,
            ),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>{}"#,
                svg("<title>A &amp; B</title>")
            ),
            svg(
                r##"<defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs><circle r="2" fill="url(#g)"/>"##,
            ),
            svg(
                r##"<filter id="s"><feGaussianBlur stdDeviation="2"/></filter><g filter="url(#s)"><path d="M0 0h1"/></g>"##,
            ),
            format!(
                r#"<svg {NS} xmlns:xlink="http://www.w3.org/1999/xlink"><!-- a note --><path d="M0 0"/></svg>"#
            ),
            svg(r#"<image width="8" height="8" href="data:image/png;base64,iVBORw0KGgo="/>"#),
            format!(
                r#"<svg {NS} xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="data:image/jpeg;base64,/9j/4AAQ"/></svg>"#
            ),
        ] {
            assert!(icon_is_inert(&good), "{good}");
        }
        for bad in [
            svg("<script>alert(1)</script>"),
            format!(r#"<svg {NS} onload="alert(1)"/>"#),
            svg(r#"<a href="javascript:alert(1)"><rect/></a>"#),
            svg(r#"<a href="&#106;avascript:alert(1)"><rect/></a>"#),
            svg(r#"<rect fill="&#x72;ed"/>"#),
            svg(r#"<foreignObject><iframe/></foreignObject>"#),
            svg(r#"<image href="data:image/svg+xml;base64,AAAA"/>"#),
            svg(r#"<image href="data:image/png;base64,AA AA"/>"#),
            svg(r#"<image href="https://tracker.example/x.png"/>"#),
            svg(r#"<image/>"#),
            format!(
                r#"<svg {NS} xmlns:xlink="http://www.w3.org/1999/xlink"><image href="data:image/png;base64,AA" xlink:href="data:image/png;base64,AA"/></svg>"#
            ),
            svg(r#"<rect href="data:image/png;base64,AAAA"/>"#),
            svg(r#"<filter id="f"><feImage href="data:image/png;base64,AAAA"/></filter>"#),
            format!(
                r#"<svg {NS} xmlns:xlink="http://www.w3.org/1999/xlink"><path xlink:href="https://x.example/"/></svg>"#
            ),
            svg(r#"<animate attributeName="href" to="javascript:alert(1)"/>"#),
            svg(r#"<set attributeName="fill" to="red"/>"#),
            svg("<use href='https://tracker.example/x.svg#a'/>"),
            svg(r#"<style>rect { fill: url(https://tracker.example/x) }</style>"#),
            svg(r#"<rect style="fill:red"/>"#),
            svg(r#"<rect fill="url(https://tracker.example/x)"/>"#),
            svg(r##"<rect fill="url(#a) url(x)"/>"##),
            svg(r#"<rect ONCLICK="x"/>"#),
            svg(r#"<rect fill="u\72l(https://x.example/a)"/>"#),
            svg(r#"<rect fill="\75rl(https://x.example/a)"/>"#),
            svg(r#"<rect fill="u\rl(https://x.example/a)"/>"#),
            svg(r#"<rect mask="image-set('https://x.example/a' 1x)"/>"#),
            svg(r#"<rect fill="-webkit-image-set(url(#a) 1x)"/>"#),
            svg(r#"<rect fill="(https://x.example/a)"/>"#),
            svg(r#"<rect fill="var(--x)"/>"#),
            svg(r#"<?evil data?><rect/>"#),
            r#"<!DOCTYPE svg [<!ENTITY x "y">]><svg xmlns="http://www.w3.org/2000/svg">&x;</svg>"#
                .into(),
            r#"<svg><rect/></svg>"#.into(),
            format!(r#"<g {NS}><rect/></g>"#),
            svg("<rect>"),
            "no svg here".into(),
        ] {
            assert!(!icon_is_inert(&bad), "{bad}");
        }
    }

    #[test]
    fn a_link_names_a_listing_and_some_words() {
        let ok = |l: &str| Link::parse(l).unwrap();
        assert_eq!(
            ok("openvaffel://explore/tide-clock?prompt=Make%20it%20show+the%20moon%20%E2%98%BE"),
            Link {
                id: "tide-clock".into(),
                prompt: "Make it show the moon ☾".into()
            }
        );
        // No words, a trailing slash, a capitalised scheme: still the app.
        assert_eq!(ok("openvaffel://explore/tide-clock").prompt, "");
        // Explore's new name, Gallery, opens the same.
        assert_eq!(
            ok("openvaffel://gallery/tide-clock?prompt=Hi"),
            ok("openvaffel://explore/tide-clock?prompt=Hi")
        );
        assert_eq!(ok("OpenVaffel://Gallery/tide-clock").id, "tide-clock");
        assert_eq!(
            ok("openvaffel://explore/tide-clock/?prompt=").id,
            "tide-clock"
        );
        assert_eq!(ok("OpenVaffel://Explore/tide-clock").id, "tide-clock");
        // Runs of spaces become one, so nothing hides past a long gap.
        let gap = format!("openvaffel://explore/a?prompt=Hi{}tail", "%20".repeat(800));
        assert_eq!(ok(&gap).prompt, "Hi tail");
        let words = format!(
            "openvaffel://explore/a?prompt={}",
            "%C3%A6".repeat(MAX_PROMPT)
        );
        assert_eq!(ok(&words).prompt.chars().count(), MAX_PROMPT);
        for bad in [
            "",
            "https://openvaffel.com/explore/tide-clock",
            "openvaffel://make/tide-clock?prompt=x",
            "openvaffel://explore/",
            "openvaffel://explore/Tide-Clock",
            "openvaffel://explore/../secret",
            "openvaffel://explore/a/b",
            "openvaffel://explore/-x",
            "openvaffel://explore/tide-clock?prompt=a&prompt=b",
            "openvaffel://explore/tide-clock?prompt=x&file=https://evil.example/x.vaffel",
            "openvaffel://explore/tide-clock?url=https://evil.example/x.vaffel",
            "openvaffel://explore/tide-clock?prompt",
            "openvaffel://explore/tide-clock?prompt=a%0Ab",
            "openvaffel://explore/tide-clock?prompt=a%00",
            "openvaffel://explore/tide-clock?prompt=%FF",
            "openvaffel://explore/tide-clock?prompt=50%",
            "openvaffel://explore/tide-clock?prompt=%zz",
            "openvaffel://explore/tide-clock?prompt=%+1",
            "openvaffel://explore/tide-clock?prompt=%-1",
            "openvaffel://explore/tide-clock?prompt=a#b",
            "openvaffel://explore/tide-clock?prompt=a\tb",
            "openvaffel://explore/tide-clock?prompt=a\u{7f}",
            // Bidi overrides, zero-width and other hidden characters.
            "openvaffel://explore/tide-clock?prompt=a%E2%80%AEb",
            "openvaffel://explore/tide-clock?prompt=a%E2%80%8Bb",
            "openvaffel://explore/tide-clock?prompt=a%E2%81%A6b",
            "openvaffel://explore/tide-clock?prompt=%EF%BB%BFa",
            "openvaffel://explore/tide-clock?prompt=a%E2%80%A8b",
            "openvaffel://explore/tide-clock?prompt=a%C2%ADb",
            "openvaffel://explore/tide-clock?prompt=a%F3%A0%80%81b",
            "openvaffel://explore/tide-clock?prompt=a%EF%B8%8Fb",
            "openvaffel://explore/tide-clock?prompt=a%F3%A0%84%80b",
            "openvaffel://explore/tide-clock?prompt=a%CD%8Fb",
            "openvaffel://explore/tide-clock?prompt=a%E1%A0%8Bb",
            "openvaffel://explore/tide-clock?prompt=a%E1%85%9Fb",
            "openvaffel://explore/tide-clock?prompt=a%E3%85%A4b",
            "openvaffel://explore/tide-clock?prompt=a%EF%BE%A0b",
            "openvaffel://explore/tide-clock?prompt=a%E2%A0%80b",
        ] {
            assert!(Link::parse(bad).is_err(), "{bad}");
        }
        let long = format!(
            "openvaffel://explore/a?prompt={}",
            "x".repeat(MAX_PROMPT + 1)
        );
        assert!(Link::parse(&long).is_err());
        let huge = format!("openvaffel://explore/a?prompt={}", "%20".repeat(MAX_LINK));
        assert!(Link::parse(&huge).is_err());
    }

    #[test]
    fn a_link_opens_an_unchanged_copy_or_offers_the_listing() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path();
        let bundle = apps.join("Tide.app");
        std::fs::create_dir_all(&bundle).unwrap();
        let copy = |id: &str, listing: &str, code: &str| -> make::AppInfo {
            std::fs::create_dir_all(apps.join(id).join("app")).unwrap();
            std::fs::write(apps.join(id).join("app/index.html"), code).unwrap();
            serde_json::from_value(
                json!({ "id": id, "name": id, "provider": "", "model": "", "created": 0,
                "installed": bundle,
                "explore": { "id": listing, "version": 1, "sha256": "", "powers": [],
                    "code": openvaffel_platform::code_fingerprint(&apps.join(id)) } }),
            )
            .unwrap()
        };
        let listing: Entry = serde_json::from_value(entry()).unwrap();
        let link = |id: &str| Link {
            id: id.into(),
            prompt: "x".into(),
        };
        let unchanged = copy("habit-grid", "habit-grid", "<p>1</p>");
        let changed = copy("habit-grid-2", "habit-grid", "<p>1</p>");
        std::fs::write(apps.join("habit-grid-2/app/index.html"), "<p>mine</p>").unwrap();
        let other = copy("tally", "tally", "<p>t</p>");
        let catalog_read = std::cell::Cell::new(false);
        let listings = || {
            catalog_read.set(true);
            Ok(vec![listing.clone()])
        };
        // The unchanged copy opens, even listed after a changed one, and the
        // catalog isn't read for it.
        let here = [changed.clone(), other.clone(), unchanged.clone()];
        let opened = decide(&link("habit-grid"), &here, apps, listings).unwrap();
        assert!(matches!(opened, Followed::Open(i) if i.id == "habit-grid"));
        assert!(!catalog_read.get());
        // Only a changed copy (or none): the listing is offered, nothing installed.
        let offer = || Ok(vec![listing.clone()]);
        for here in [&[changed.clone(), other.clone()][..], &[]] {
            let offered = decide(&link("habit-grid"), here, apps, offer).unwrap();
            assert!(matches!(offered, Followed::Offer(e) if e == listing));
        }
        // A copy whose app was removed from Applications doesn't count.
        std::fs::remove_dir_all(&bundle).unwrap();
        assert!(matches!(
            decide(&link("habit-grid"), &[unchanged], apps, offer).unwrap(),
            Followed::Offer(_)
        ));
        assert!(decide(&link("nope"), &[], apps, offer).is_err());
    }

    #[test]
    fn publishing_adds_versions_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let (app, catalog) = (dir.path().join("app"), dir.path().join("catalog"));
        std::fs::create_dir_all(app.join("app")).unwrap();
        std::fs::write(app.join("app/index.html"), "<h1>Tide</h1>").unwrap();
        std::fs::write(
            app.join("icon.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>"#,
        )
        .unwrap();
        std::fs::write(
            app.join("app.json"),
            json!({ "id": "tide", "name": "Tide Clock", "provider": "", "model": "", "created": 0 })
                .to_string(),
        )
        .unwrap();
        let shot = dir.path().join("shot.png");
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let l = Listing {
            id: "tide-clock".into(),
            powers: Some(vec![]),
            tagline: "The tides.".into(),
            category: "Home".into(),
            maker: "OpenVaffel".into(),
            licence: "MIT".into(),
            ..Default::default()
        };
        let publish = || publish(&app, &catalog, &l, Some(&shot));
        assert_eq!(publish().unwrap().version, 1);
        assert_eq!(publish().unwrap().version, 2);
        let read = || -> Value {
            serde_json::from_slice(&std::fs::read(catalog.join("index.json")).unwrap()).unwrap()
        };
        assert_eq!(read()["apps"].as_array().unwrap().len(), 1);
        // The listing gone from the list, its files still there: the next
        // number follows the files, never 1 again.
        std::fs::write(catalog.join("index.json"), r#"{"format":1,"apps":[]}"#).unwrap();
        assert_eq!(publish().unwrap().version, 3);
        // A version's file already there (put by hand): refused, list untouched.
        std::fs::write(catalog.join("apps/tide-clock/4.png"), b"x").unwrap();
        assert!(publish().is_err());
        assert_eq!(read()["apps"][0]["version"], 3);
        assert!(!catalog.join("apps/tide-clock/4.vaffel").exists());
        // A list that can't be read, or has no app list, is never started over.
        std::fs::write(catalog.join("index.json"), r#"{"format":1}"#).unwrap();
        assert!(publish().is_err());
        std::fs::remove_file(catalog.join("index.json")).unwrap();
        std::fs::create_dir(catalog.join("index.json")).unwrap();
        assert!(publish().is_err());
    }

    #[test]
    fn a_new_version_never_reuses_a_number() {
        let index = json!({ "format": 1, "apps": [
            { "id": "a", "version": 3, "name": "" }, { "id": "b", "version": 9 } ] });
        // Listing "a" is invalid (no fields), yet its version still counts.
        assert_eq!(previous_version(&index, "a").unwrap(), 3);
        assert_eq!(previous_version(&index, "c").unwrap(), 0);
        assert!(
            previous_version(&json!({ "apps": [{ "id": "a", "version": "3" }] }), "a").is_err()
        );
    }

    #[test]
    fn a_file_must_match_its_listing() {
        let bytes = b"some bytes";
        let mut e: Entry = serde_json::from_value(entry()).unwrap();
        e.size = bytes.len() as u64;
        e.sha256 = openvaffel_platform::sha256(bytes);
        assert!(verify(&e, bytes).is_ok());
        assert!(verify(&e, b"some bytez").is_err());
        assert!(verify(&e, b"some bytes!").is_err());
    }
}
