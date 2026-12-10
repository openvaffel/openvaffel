//! Updates for a downloaded OpenVaffel (docs/updates.md): finding a newer
//! release on GitHub, trusting it only through a manifest signed with
//! OpenVaffel's update key, downloading it into `<root>/updates/<version>/`,
//! and what is staged there. Installing it is the platform's
//! (`openvaffel_platform::update`).
//!
//! Nothing here trusts a file because of where it is or what a state file
//! says: a staged update is checked again (signature, version, size, hash)
//! every time it is looked at.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
pub use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// OpenVaffel's update key: the public half of a minisign key pair, its
/// `.pub` file as minisign writes it (core/update-key.pub; the release
/// scripts read the same file). The secret half is the owner's alone;
/// docs/updates.md says how it is made. While the file holds no key,
/// OpenVaffel never updates itself. No setting or environment variable
/// replaces it.
const KEY_FILE: &str = include_str!("../update-key.pub");

/// The update key compiled in, if there is one.
pub fn public_key() -> Option<&'static str> {
    key_in(KEY_FILE)
}

/// The key in a minisign `.pub` file: its one line that isn't a comment.
fn key_in(file: &str) -> Option<&str> {
    file.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
}

/// The releases API answer for the latest release that is neither a draft
/// nor a prerelease.
const LATEST: &str = "https://api.github.com/repos/openvaffel/openvaffel/releases/latest";
/// Where every file of a release is downloaded from.
const DOWNLOADS: &str = "https://github.com/openvaffel/openvaffel/releases/download/";
/// The product a manifest must name.
const PRODUCT: &str = "openvaffel";

/// The most a download may be.
pub const MAX_PAYLOAD: u64 = 1 << 30;
const MAX_API: u64 = 4 << 20;
const MAX_MANIFEST: u64 = 64 << 10;
/// An SLH-DSA signature is 7856 bytes, about 10.5 KiB as minisign writes it.
const MAX_SIGNATURE: u64 = 32 << 10;

/// How long after a good check the next one is (about once a day), and
/// after one that failed (no network, say).
pub const CHECK_EVERY: u64 = 20 * 3600;
pub const RETRY_AFTER: u64 = 3600;
/// Restarts that may fail to install one version before the notice sends
/// the person to the website instead.
pub const MAX_ATTEMPTS: u32 = 3;

/// The staged files in a version's folder, beside the download itself.
const MANIFEST_FILE: &str = "manifest.json";
const SIGNATURE_FILE: &str = "manifest.json.minisig2";
/// What a signature file's name ends in, after the signed file's name.
pub const SIGNATURE_EXT: &str = "minisig2";
/// The update's state (`State`), in the updates folder.
const STATE_FILE: &str = "state.json";
/// Held while anything downloads, tidies or installs.
const LOCK_FILE: &str = ".lock";
/// The person's choice, in the data folder (not `settings.json`, whose
/// presence means a model was chosen).
const SETTINGS_FILE: &str = "updates.json";

/// The system an update is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Windows,
}

impl Platform {
    pub fn this() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Mac
        }
    }

    /// As a manifest names it.
    pub fn name(self) -> &'static str {
        match self {
            Platform::Mac => "mac",
            Platform::Windows => "windows",
        }
    }

    /// The release file that is the update: the stapled app, zipped, or
    /// the Setup program.
    pub fn file(self) -> &'static str {
        match self {
            Platform::Mac => "OpenVaffel-mac.zip",
            Platform::Windows => "OpenVaffel-Setup.exe",
        }
    }

    /// The release file holding the manifest; its signature is beside it
    /// with `.minisig2` added (minisign 2's name for an SLH-DSA signature).
    pub fn manifest(self) -> String {
        format!("OpenVaffel-{}.json", self.name())
    }
}

/// What a release says about its update for one platform. Trusted only as
/// `verify_manifest` returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub product: String,
    pub platform: String,
    pub version: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

impl Manifest {
    /// The version, as `verify_manifest` checked it.
    pub fn release(&self) -> Option<Version> {
        release_version(&self.version)
    }
}

/// The version of this program.
pub fn current() -> Option<Version> {
    release_version(env!("CARGO_PKG_VERSION"))
}

/// A release's version from its tag or manifest (`v1.2.3` or `1.2.3`). A
/// prerelease or a version with build metadata is never one.
pub fn release_version(text: &str) -> Option<Version> {
    let v = Version::parse(text.strip_prefix('v').unwrap_or(text)).ok()?;
    (v.pre.is_empty() && v.build.is_empty()).then_some(v)
}

/// The manifest `bytes`, if `signature` is `key`'s signature on exactly
/// these bytes and they describe a newer `platform` release than `current`.
/// The signature is checked before the bytes are read at all.
pub fn verify_manifest(
    key: &str,
    bytes: &[u8],
    signature: &[u8],
    platform: Platform,
    current: &Version,
) -> Result<Manifest> {
    use minisign::KeyAlgorithm::SlhDsa;
    // Post-quantum only: the key and the signature are SLH-DSA (minisign 2),
    // never Ed25519, never the legacy format.
    let key = minisign::PublicKey::from_base64(key)
        .ok()
        .filter(|k| k.algorithm() == SlhDsa)
        .ok_or_else(|| anyhow!("OpenVaffel's update key can't be read"))?;
    let signature = std::str::from_utf8(signature)
        .ok()
        .and_then(|s| minisign::SignatureBox::from_string(s).ok())
        .filter(|s| s.algorithm() == SlhDsa)
        .ok_or_else(|| anyhow!("the update's signature can't be read"))?;
    minisign::verify(
        &key,
        &signature,
        std::io::Cursor::new(bytes),
        true,
        false,
        false,
    )
    .map_err(|_| anyhow!("the update isn't signed with OpenVaffel's update key"))?;
    let m: Manifest = serde_json::from_slice(bytes).context("reading the update's manifest")?;
    if m.product != PRODUCT || m.platform != platform.name() {
        bail!("the update is for {} on {}", m.product, m.platform);
    }
    if m.file != platform.file() {
        bail!("the update names a file it shouldn't ({})", m.file);
    }
    if m.size == 0 || m.size > MAX_PAYLOAD {
        bail!("the update's size can't be right ({} bytes)", m.size);
    }
    if m.sha256.len() != 64
        || !m
            .sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        bail!("the update's hash can't be read");
    }
    let version = m
        .release()
        .ok_or_else(|| anyhow!("the update's version can't be read ({})", m.version))?;
    if version <= *current {
        bail!("the update ({version}) isn't newer than this version ({current})");
    }
    Ok(m)
}

/// Checks that `file` holds exactly the bytes `m` describes (its size and
/// SHA-256), reading at most one byte more than it should have.
pub fn check_payload(file: &mut dyn Read, m: &Manifest) -> Result<()> {
    let mut hash = Sha256::new();
    let n = std::io::copy(&mut file.take(m.size + 1), &mut hash).context("reading the update")?;
    if n != m.size {
        bail!("the update is {n} bytes, not {}", m.size);
    }
    if format!("{:x}", hash.finalize()) != m.sha256 {
        bail!("the update's bytes aren't the ones it was signed with");
    }
    Ok(())
}

/// The version of the release GitHub calls the latest, if its answer reads
/// as one (never a draft or a prerelease).
fn latest_tag(json: &[u8]) -> Option<Version> {
    let r: ApiRelease = serde_json::from_slice(json).ok()?;
    if r.draft || r.prerelease {
        return None;
    }
    release_version(&r.tag_name)
}

/// The files of a newer release, as the releases API lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub tag: Version,
    pub manifest: String,
    pub signature: String,
    pub file: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

/// The update files of the release the API answered with, if it is newer
/// than `current` and has them all for `platform`. Only the signed
/// manifest's version is trusted; the tag only says whether to look.
pub fn read_release(json: &[u8], platform: Platform, current: &Version) -> Result<Option<Found>> {
    let r: ApiRelease = serde_json::from_slice(json).context("reading GitHub's answer")?;
    if r.draft || r.prerelease {
        return Ok(None);
    }
    let Some(tag) = release_version(&r.tag_name).filter(|v| v > current) else {
        return Ok(None);
    };
    // Every address is the one GitHub gives a file of this release; any
    // other, even one the answer names, is never fetched.
    let address = |name: &str| -> Option<String> {
        let want = format!("{DOWNLOADS}{}/{name}", r.tag_name);
        r.assets
            .iter()
            .find(|a| a.name == name)
            .filter(|a| a.browser_download_url == want)
            .map(|_| want)
    };
    let manifest = platform.manifest();
    let (Some(m), Some(s), Some(f)) = (
        address(&manifest),
        address(&format!("{manifest}.{SIGNATURE_EXT}")),
        address(platform.file()),
    ) else {
        return Ok(None);
    };
    Ok(Some(Found {
        tag,
        manifest: m,
        signature: s,
        file: f,
    }))
}

/// How the updater reaches the web (a stand-in in tests).
pub trait Http {
    /// The bytes at `url`; an error past `max` of them.
    fn get(&self, url: &str, max: u64) -> Result<Vec<u8>>;
    /// Writes the bytes at `url` to `to`, at most `max` of them (more is an
    /// error); returns how many.
    fn save(&self, url: &str, to: &mut dyn Write, max: u64) -> Result<u64>;
}

/// GitHub over HTTPS (redirects too: the files come from GitHub's download
/// host), saying only which program asks.
pub struct Web {
    quick: ureq::Agent,
    long: ureq::Agent,
}

impl Default for Web {
    fn default() -> Self {
        let agent = |total: Duration| -> ureq::Agent {
            ureq::Agent::config_builder()
                .https_only(true)
                .timeout_connect(Some(Duration::from_secs(15)))
                .timeout_global(Some(total))
                .user_agent(format!("OpenVaffel/{}", env!("CARGO_PKG_VERSION")))
                .build()
                .into()
        };
        Web {
            quick: agent(Duration::from_secs(30)),
            long: agent(Duration::from_secs(30 * 60)),
        }
    }
}

impl Web {
    fn call(agent: &ureq::Agent, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        agent
            .get(url)
            .header(
                "Accept",
                "application/vnd.github+json, application/octet-stream",
            )
            .call()
            .map_err(|e| anyhow!("couldn't reach GitHub ({e})"))
    }
}

impl Http for Web {
    fn get(&self, url: &str, max: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        Web::call(&self.quick, url)?
            .body_mut()
            .as_reader()
            .take(max + 1)
            .read_to_end(&mut out)?;
        if out.len() as u64 > max {
            bail!("GitHub sent more than expected");
        }
        Ok(out)
    }

    fn save(&self, url: &str, to: &mut dyn Write, max: u64) -> Result<u64> {
        copy_capped(
            &mut Web::call(&self.long, url)?.body_mut().as_reader(),
            to,
            max,
        )
    }
}

/// Copies at most `max` bytes from `from` to `to`; returns how many. More
/// than `max` is a download that isn't the signed one (a `Mismatch`); fewer
/// is for the caller to judge (cut off, tried again later).
fn copy_capped(from: &mut dyn Read, to: &mut dyn Write, max: u64) -> Result<u64> {
    let n = std::io::copy(&mut from.take(max + 1), to)?;
    if n > max {
        return Err(Mismatch("the download is bigger than the signed update".into()).into());
    }
    Ok(n)
}

/// A staged update whose files were just checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Staged {
    pub version: Version,
    pub manifest: Manifest,
    /// The download: the zipped app, or Setup.
    pub payload: PathBuf,
}

/// What happened with one version's restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempts {
    pub count: u32,
    /// Why the last one failed, in a plain line ("" if it hasn't).
    #[serde(default)]
    pub why: String,
}

/// When the updater last asked, what it found, and how installing went.
/// Only for when to ask again and what to tell; never a reason to trust a
/// file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The last check that got an answer (seconds since 1970).
    #[serde(default)]
    pub checked: u64,
    /// The last check, answered or not.
    #[serde(default)]
    pub tried: u64,
    /// The newest version a signed manifest named at the last check.
    #[serde(default)]
    pub newest: Option<String>,
    /// Failed installs per version.
    #[serde(default)]
    pub attempts: BTreeMap<String, Attempts>,
    /// The SHA-256 of a signed manifest whose download didn't match it: it
    /// isn't downloaded again (a new manifest is).
    #[serde(default)]
    pub bad: Option<String>,
    /// Setup started for this version (Windows), and when: if this
    /// OpenVaffel is still older a while later, Setup didn't finish.
    #[serde(default)]
    pub installing: Option<Installing>,
    /// `openvaffel setup` failed after Setup put this version in place
    /// (Windows, where Setup runs silently and can't say so itself).
    #[serde(default)]
    pub setup_failed: Option<SetupFailed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupFailed {
    pub version: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installing {
    pub version: String,
    pub at: u64,
}

/// How long Setup gets before an install that didn't happen is a failure.
const SETUP_TIME: u64 = 600;

/// What a person is told when Setup didn't finish.
pub const SETUP_DIDNT_FINISH: &str = "Setup didn't finish.";

impl State {
    /// Whether it's time to ask GitHub again. A time ahead of `now` (the
    /// clock was set back) doesn't stop checks: it's due.
    pub fn due(&self, now: u64) -> bool {
        let since = |t: u64| if t > now { u64::MAX } else { now - t };
        since(self.checked) >= CHECK_EVERY && since(self.tried) >= RETRY_AFTER
    }
}

/// The updates folder of one setup, for this program's version and system.
pub struct Updater {
    pub dir: PathBuf,
    key: String,
    pub current: Version,
    pub platform: Platform,
}

impl Updater {
    pub fn new(dir: PathBuf, key: &str, current: Version, platform: Platform) -> Updater {
        Updater {
            dir,
            key: key.to_string(),
            current,
            platform,
        }
    }

    /// The person's own setup's updater, if this program can be updated at
    /// all: an update key is compiled in, and it's not a test setup.
    pub fn for_this() -> Option<Updater> {
        let key = public_key()?;
        if crate::paths::own_root() {
            return None;
        }
        // Not the roaming profile on Windows: a download is no setting.
        let dir = if cfg!(windows) {
            dirs::data_local_dir()?.join(openvaffel_platform::names::DATA_DIR)
        } else {
            crate::paths::root()
        };
        Some(Updater::new(
            dir.join("updates"),
            key,
            current()?,
            Platform::this(),
        ))
    }

    /// The updates folder, made this user's alone.
    fn make_dir(&self) -> Result<()> {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&self.dir)
            .with_context(|| format!("making {}", self.dir.display()))
    }

    /// The updates folder's lock, or None while another process holds it
    /// (downloading, tidying or installing). Held until dropped.
    pub fn lock(&self) -> Result<Option<File>> {
        self.make_dir()?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(LOCK_FILE))?;
        Ok(f.try_lock().is_ok().then_some(f))
    }

    pub fn state(&self) -> State {
        std::fs::read(self.dir.join(STATE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save_state(&self, state: &State) -> Result<()> {
        self.make_dir()?;
        write_whole(
            &self.dir.join(STATE_FILE),
            serde_json::to_string_pretty(state)?.as_bytes(),
        )
    }

    /// Asks GitHub for a newer release. Returns its version if its manifest
    /// is signed and newer; with `download`, stages it too. The caller
    /// holds `lock`.
    pub fn check(&self, http: &dyn Http, download: bool) -> Result<Option<Version>> {
        let answer = http.get(LATEST, MAX_API)?;
        // A release that was pulled (the latest is older again) isn't
        // installed even if it was downloaded already.
        if let Some(latest) = latest_tag(&answer) {
            self.drop_newer_than(&latest);
        }
        let Some(found) = read_release(&answer, self.platform, &self.current)? else {
            return Ok(None);
        };
        let manifest = http.get(&found.manifest, MAX_MANIFEST)?;
        let signature = http.get(&found.signature, MAX_SIGNATURE)?;
        let m = verify_manifest(
            &self.key,
            &manifest,
            &signature,
            self.platform,
            &self.current,
        )?;
        let version = m
            .release()
            .ok_or_else(|| anyhow!("the update's version can't be read"))?;
        // A signed manifest is only good under its own release's tag.
        if version != found.tag {
            bail!(
                "the update ({version}) is under another release ({})",
                found.tag
            );
        }
        let digest = format!("{:x}", Sha256::digest(&manifest));
        if download && self.state().bad.as_deref() != Some(digest.as_str()) {
            if let Err(e) = self.stage(http, &found.file, &m, &manifest, &signature) {
                if e.is::<Mismatch>() {
                    let mut state = self.state();
                    state.bad = Some(digest);
                    let _ = self.save_state(&state);
                }
                return Err(e);
            }
        }
        Ok(Some(version))
    }

    /// `check`, noting when it was tried (`at`) and, if GitHub answered,
    /// when and what it found. The caller holds `lock`.
    pub fn check_and_note(
        &self,
        http: &dyn Http,
        download: bool,
        at: u64,
    ) -> Result<Option<Version>> {
        let mut state = self.state();
        state.tried = at;
        let _ = self.save_state(&state);
        let newest = self.check(http, download)?;
        let mut state = self.state();
        state.checked = at;
        state.newest = newest.as_ref().map(|v| v.to_string());
        let _ = self.save_state(&state);
        Ok(newest)
    }

    /// Downloads the update `m` describes into its version's folder, where
    /// it's kept only once its size and hash are right.
    fn stage(
        &self,
        http: &dyn Http,
        url: &str,
        m: &Manifest,
        manifest: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        if self.staged_now().is_some_and(|s| s.manifest == *m) {
            return Ok(());
        }
        self.make_dir()?;
        let folder = self.dir.join(&m.version);
        if folder.exists() {
            std::fs::remove_dir_all(&folder)?;
        }
        std::fs::create_dir(&folder)?;
        let part = folder.join(format!("{}.part", m.file));
        let got = (|| -> Result<()> {
            let mut out = File::create(&part)?;
            let n = http.save(url, &mut out, m.size)?;
            out.sync_all()?;
            // Cut off without an error (a connection closed early): not the
            // release's fault, so it's fetched again at the next check.
            if n < m.size {
                bail!("the download ended early ({n} of {} bytes)", m.size);
            }
            check_payload(&mut File::open(&part)?, m)
                .map_err(|e| anyhow::Error::new(Mismatch(e.to_string())))
        })();
        if let Err(e) = got {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(e);
        }
        std::fs::rename(&part, folder.join(&m.file))?;
        std::fs::write(folder.join(SIGNATURE_FILE), signature)?;
        // Last: a folder without its manifest is never staged.
        write_whole(&folder.join(MANIFEST_FILE), manifest)?;
        self.tidy_held(Some(&m.version));
        Ok(())
    }

    /// The newest staged update that checks out now: its manifest signed
    /// with the update key and newer than this version, its file exactly
    /// the one signed.
    pub fn staged(&self) -> Option<Staged> {
        self.staged_now()
    }

    fn staged_now(&self) -> Option<Staged> {
        std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .filter_map(|e| self.load(&e.path()).ok())
            .max_by(|a, b| a.version.cmp(&b.version))
    }

    /// One version's folder, checked from the start.
    fn load(&self, folder: &Path) -> Result<Staged> {
        let manifest = std::fs::read(folder.join(MANIFEST_FILE))?;
        let signature = std::fs::read(folder.join(SIGNATURE_FILE))?;
        let m = verify_manifest(
            &self.key,
            &manifest,
            &signature,
            self.platform,
            &self.current,
        )?;
        if folder.file_name().and_then(|n| n.to_str()) != Some(m.version.as_str()) {
            bail!("the update is in the wrong folder");
        }
        let payload = folder.join(&m.file);
        if !std::fs::symlink_metadata(&payload)?.is_file() {
            bail!("the update isn't a file");
        }
        check_payload(&mut File::open(&payload)?, &m)?;
        Ok(Staged {
            version: m
                .release()
                .ok_or_else(|| anyhow!("the update's version can't be read"))?,
            manifest: m,
            payload,
        })
    }

    /// Removes the staged versions newer than `latest`, GitHub's latest
    /// release. The caller holds the lock.
    fn drop_newer_than(&self, latest: &Version) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.flatten() {
            let newer = e
                .file_name()
                .to_str()
                .and_then(release_version)
                .is_some_and(|v| v > *latest);
            if newer && e.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// Removes every version's folder that isn't a good newer update (an
    /// older one, one installed already, one cut off), and the restarts
    /// counted for versions no longer newer. Skipped while another process
    /// holds the lock.
    pub fn tidy(&self) {
        if let Ok(Some(_lock)) = self.lock() {
            self.tidy_held(None);
        }
    }

    /// `tidy`, for a caller that holds the lock.
    pub fn tidy_locked(&self) {
        self.tidy_held(None);
    }

    /// `tidy`, with the lock held; `keep` is kept unchecked (just staged).
    fn tidy_held(&self, keep: Option<&str>) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let best = self.staged_now().map(|s| s.manifest.version);
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            if !is_dir || Some(name.as_str()) == keep || Some(&name) == best.as_ref() {
                continue;
            }
            let _ = std::fs::remove_dir_all(&path);
        }
        let mut state = self.state();
        let before = state.clone();
        state
            .attempts
            .retain(|v, _| release_version(v).is_some_and(|v| v > self.current));
        if state
            .newest
            .as_deref()
            .and_then(release_version)
            .is_some_and(|v| v <= self.current)
        {
            state.newest = None;
        }
        // Setup started a while ago, and this is still the older version:
        // it didn't finish (its log, setup.log, says why).
        if let Some(i) = state.installing.clone() {
            let newer = release_version(&i.version).is_some_and(|v| v > self.current);
            if !newer {
                state.installing = None;
            } else if now().saturating_sub(i.at) > SETUP_TIME {
                state.installing = None;
                fail(&mut state, &i.version, SETUP_DIDNT_FINISH);
            }
        }
        // A failed setup is told only while that version runs.
        if state
            .setup_failed
            .as_ref()
            .is_some_and(|f| release_version(&f.version) != Some(self.current.clone()))
        {
            state.setup_failed = None;
        }
        if state != before {
            let _ = self.save_state(&state);
        }
    }

    /// How `openvaffel setup` went for this version: a failure is kept to
    /// be told (`setup_failed`), a success forgets it.
    pub fn record_setup(&self, failed: Option<&str>) {
        let mut state = self.state();
        let before = state.setup_failed.clone();
        state.setup_failed = failed.map(|why| SetupFailed {
            version: self.current.to_string(),
            why: why.to_string(),
        });
        if state.setup_failed != before {
            let _ = self.save_state(&state);
        }
    }

    /// Why setting up this version failed, if it did.
    pub fn setup_failed(&self) -> Option<String> {
        self.state()
            .setup_failed
            .filter(|f| release_version(&f.version) == Some(self.current.clone()))
            .map(|f| f.why)
    }

    /// Counts a failed install of `version`, and why. Setup didn't start,
    /// so it isn't waited for (and counted) again.
    pub fn record_failure(&self, version: &str, why: &str) {
        let mut state = self.state();
        state.installing = None;
        fail(&mut state, version, why);
        let _ = self.save_state(&state);
    }

    /// Forgets that Setup was started: it wasn't, after all.
    pub fn clear_installing(&self) {
        let mut state = self.state();
        if state.installing.take().is_some() {
            let _ = self.save_state(&state);
        }
    }

    /// Notes that Setup was started for `version` (Windows).
    pub fn record_installing(&self, version: &str) -> Result<()> {
        let mut state = self.state();
        state.installing = Some(Installing {
            version: version.to_string(),
            at: now(),
        });
        self.save_state(&state)
    }
}

fn fail(state: &mut State, version: &str, why: &str) {
    let a = state.attempts.entry(version.to_string()).or_default();
    a.count += 1;
    a.why = why.to_string();
}

/// A download whose bytes aren't the signed ones.
#[derive(Debug)]
struct Mismatch(String);

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Mismatch {}

/// Seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Writes `path` whole or not at all (a new file, then renamed over it).
fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    // Its own name per process, so two writers never share one.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Whether OpenVaffel checks for updates by itself (on unless turned off).
pub fn auto_checks(root: &Path) -> bool {
    std::fs::read(root.join(SETTINGS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("auto")?.as_bool())
        .unwrap_or(true)
}

pub fn set_auto_checks(root: &Path, on: bool) -> Result<()> {
    std::fs::create_dir_all(root)?;
    write_whole(
        &root.join(SETTINGS_FILE),
        serde_json::json!({ "auto": on }).to_string().as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// A key pair made for this test run only: never a real key.
    struct TestKey {
        public: String,
        kp: minisign::KeyPair,
    }

    impl TestKey {
        /// SLH-DSA, as the real key is.
        fn new() -> TestKey {
            TestKey::of(minisign::KeyAlgorithm::SlhDsa)
        }

        fn of(alg: minisign::KeyAlgorithm) -> TestKey {
            let kp = minisign::KeyPair::generate_unencrypted_keypair(alg).unwrap();
            TestKey {
                public: kp.pk.to_base64(),
                kp,
            }
        }

        fn sign(&self, bytes: &[u8]) -> Vec<u8> {
            minisign::sign(Some(&self.kp.pk), &self.kp.sk, bytes, None, None)
                .unwrap()
                .into_string()
                .into_bytes()
        }
    }

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn manifest_for(version: &str, payload: &[u8]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "product": "openvaffel", "platform": "mac", "version": version,
            "file": "OpenVaffel-mac.zip", "size": payload.len(),
            "sha256": format!("{:x}", Sha256::digest(payload)),
        }))
        .unwrap()
    }

    #[test]
    fn versions_compare_as_semver_and_prereleases_never_count() {
        assert_eq!(release_version("v0.1.10"), Some(v("0.1.10")));
        assert_eq!(release_version("0.2.0"), Some(v("0.2.0")));
        assert!(release_version("v0.1.10").unwrap() > release_version("v0.1.9").unwrap());
        assert!(release_version("v1.0.0").unwrap() > release_version("v0.99.99").unwrap());
        for bad in [
            "v0.2.0-beta.1",
            "0.2.0+build",
            "v0.2",
            "latest",
            "",
            "vv0.1.0",
            " 0.1.0",
        ] {
            assert_eq!(release_version(bad), None, "{bad}");
        }
        assert!(
            current().is_some(),
            "this crate's own version is a release version"
        );
    }

    #[test]
    fn a_signed_newer_manifest_is_trusted() {
        let key = TestKey::new();
        let bytes = manifest_for("0.2.0", b"the app");
        let m = verify_manifest(
            &key.public,
            &bytes,
            &key.sign(&bytes),
            Platform::Mac,
            &v("0.1.0"),
        )
        .unwrap();
        assert_eq!(m.release(), Some(v("0.2.0")));
        assert_eq!(m.size, 7);
    }

    #[test]
    fn a_manifest_signed_with_another_key_is_refused() {
        let (key, other) = (TestKey::new(), TestKey::new());
        let bytes = manifest_for("0.2.0", b"the app");
        let e = verify_manifest(
            &key.public,
            &bytes,
            &other.sign(&bytes),
            Platform::Mac,
            &v("0.1.0"),
        )
        .unwrap_err();
        assert!(e.to_string().contains("isn't signed"), "{e}");
    }

    #[test]
    fn an_ed25519_key_or_signature_is_refused() {
        let ed = TestKey::of(minisign::KeyAlgorithm::Ed25519);
        let bytes = manifest_for("0.2.0", b"the app");
        let sig = ed.sign(&bytes);
        // Signed and checked with the same Ed25519 key: still refused.
        let e = verify_manifest(&ed.public, &bytes, &sig, Platform::Mac, &v("0.1.0")).unwrap_err();
        assert!(e.to_string().contains("key can't be read"), "{e}");
        // An Ed25519 signature against the SLH-DSA key.
        let pq = TestKey::new();
        let e = verify_manifest(&pq.public, &bytes, &sig, Platform::Mac, &v("0.1.0")).unwrap_err();
        assert!(e.to_string().contains("signature can't be read"), "{e}");
    }

    /// Made once by the minisign 2.0.1 command line with throwaway keys (the
    /// secret keys were thrown away), so the crate and the tool releases are
    /// signed with can't drift apart unnoticed.
    #[test]
    fn a_signature_from_the_minisign_command_line_verifies() {
        const PQ: &str = include_str!("../testdata/minisign-2.0.1/pq.pub");
        const ED: &str = include_str!("../testdata/minisign-2.0.1/ed.pub");
        let bytes = include_bytes!("../testdata/minisign-2.0.1/m.json");
        let sig = include_bytes!("../testdata/minisign-2.0.1/m.json.minisig2");
        let ed_sig = include_bytes!("../testdata/minisign-2.0.1/m.json.minisig");
        let pq = key_in(PQ).unwrap();
        let m = verify_manifest(pq, bytes, sig, Platform::Mac, &v("0.1.0")).unwrap();
        assert_eq!(m.version, "0.2.0");
        let mut changed = bytes.to_vec();
        let last = changed.len() - 3;
        changed[last] ^= 1;
        assert!(verify_manifest(pq, &changed, sig, Platform::Mac, &v("0.1.0")).is_err());
        assert!(verify_manifest(pq, bytes, ed_sig, Platform::Mac, &v("0.1.0")).is_err());
        let ed = key_in(ED).unwrap();
        assert!(verify_manifest(ed, bytes, ed_sig, Platform::Mac, &v("0.1.0")).is_err());
    }

    #[test]
    fn a_changed_manifest_or_a_broken_signature_is_refused() {
        let key = TestKey::new();
        let bytes = manifest_for("0.2.0", b"the app");
        let sig = key.sign(&bytes);
        let mut changed = bytes.clone();
        let at = changed.iter().position(|&b| b == b'2').unwrap();
        changed[at] = b'9';
        assert!(verify_manifest(&key.public, &changed, &sig, Platform::Mac, &v("0.1.0")).is_err());
        let mut bad_sig = sig.clone();
        let last = bad_sig.len() - 3;
        bad_sig[last] ^= 1;
        assert!(
            verify_manifest(&key.public, &bytes, &bad_sig, Platform::Mac, &v("0.1.0")).is_err()
        );
        assert!(verify_manifest(&key.public, &bytes, b"", Platform::Mac, &v("0.1.0")).is_err());
        assert!(verify_manifest("not a key", &bytes, &sig, Platform::Mac, &v("0.1.0")).is_err());
    }

    #[test]
    fn a_signed_older_or_equal_version_is_refused() {
        let key = TestKey::new();
        for (version, current) in [
            ("0.1.0", "0.1.0"),
            ("0.1.0", "0.2.0"),
            ("0.3.0-rc.1", "0.2.0"),
        ] {
            let bytes = manifest_for(version, b"x");
            let e = verify_manifest(
                &key.public,
                &bytes,
                &key.sign(&bytes),
                Platform::Mac,
                &v(current),
            );
            assert!(e.is_err(), "{version} over {current}");
        }
    }

    #[test]
    fn a_signed_manifest_for_another_system_or_file_is_refused() {
        let key = TestKey::new();
        let mut m: serde_json::Value =
            serde_json::from_slice(&manifest_for("0.2.0", b"x")).unwrap();
        let try_it = |m: &serde_json::Value| {
            let bytes = serde_json::to_vec(m).unwrap();
            verify_manifest(
                &key.public,
                &bytes,
                &key.sign(&bytes),
                Platform::Mac,
                &v("0.1.0"),
            )
        };
        assert!(try_it(&m).is_ok());
        m["platform"] = "windows".into();
        assert!(try_it(&m).is_err());
        m["platform"] = "mac".into();
        m["file"] = "../../evil.zip".into();
        assert!(try_it(&m).is_err());
        m["file"] = "OpenVaffel-mac.zip".into();
        m["size"] = (MAX_PAYLOAD + 1).into();
        assert!(try_it(&m).is_err());
        m["size"] = 1.into();
        m["sha256"] = "ABC".into();
        assert!(try_it(&m).is_err());
        m["sha256"] = format!("{:x}", Sha256::digest(b"x")).into();
        m["product"] = "other".into();
        assert!(try_it(&m).is_err());
    }

    #[test]
    fn the_payload_must_be_exactly_the_signed_bytes() {
        let bytes = manifest_for("0.2.0", b"the app");
        let m: Manifest = serde_json::from_slice(&bytes).unwrap();
        assert!(check_payload(&mut &b"the app"[..], &m).is_ok());
        assert!(check_payload(&mut &b"the apq"[..], &m).is_err());
        assert!(check_payload(&mut &b"the ap"[..], &m).is_err());
        assert!(check_payload(&mut &b"the app!"[..], &m).is_err());
    }

    fn release_json(tag: &str, names: &[&str], draft: bool, prerelease: bool) -> Vec<u8> {
        let assets: Vec<_> = names
            .iter()
            .map(|n| serde_json::json!({ "name": n, "browser_download_url": format!("{DOWNLOADS}{tag}/{n}") }))
            .collect();
        serde_json::to_vec(&serde_json::json!({ "tag_name": tag, "draft": draft, "prerelease": prerelease, "assets": assets }))
            .unwrap()
    }

    const MAC_FILES: [&str; 4] = [
        "OpenVaffel-mac.dmg",
        "OpenVaffel-mac.zip",
        "OpenVaffel-mac.json",
        "OpenVaffel-mac.json.minisig2",
    ];

    #[test]
    fn a_newer_release_with_its_update_files_is_found() {
        let found = read_release(
            &release_json("v0.2.0", &MAC_FILES, false, false),
            Platform::Mac,
            &v("0.1.0"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(found.tag, v("0.2.0"));
        assert_eq!(found.file, format!("{DOWNLOADS}v0.2.0/OpenVaffel-mac.zip"));
        assert_eq!(
            found.manifest,
            format!("{DOWNLOADS}v0.2.0/OpenVaffel-mac.json")
        );
        assert_eq!(
            found.signature,
            format!("{DOWNLOADS}v0.2.0/OpenVaffel-mac.json.minisig2")
        );
    }

    #[test]
    fn other_releases_are_no_update() {
        let none = |json: Vec<u8>, p: Platform| read_release(&json, p, &v("0.1.0")).unwrap();
        // Not newer, a draft, a prerelease, a prerelease tag.
        assert_eq!(
            none(
                release_json("v0.1.0", &MAC_FILES, false, false),
                Platform::Mac
            ),
            None
        );
        assert_eq!(
            none(
                release_json("v0.0.9", &MAC_FILES, false, false),
                Platform::Mac
            ),
            None
        );
        assert_eq!(
            none(
                release_json("v0.2.0", &MAC_FILES, true, false),
                Platform::Mac
            ),
            None
        );
        assert_eq!(
            none(
                release_json("v0.2.0", &MAC_FILES, false, true),
                Platform::Mac
            ),
            None
        );
        assert_eq!(
            none(
                release_json("v0.2.0-rc.1", &MAC_FILES, false, false),
                Platform::Mac
            ),
            None
        );
        // 0.1.0's release: no update files; and none for Windows here.
        // An Ed25519 signature file (.minisig) is not the update's.
        let old_sig = [
            "OpenVaffel-mac.zip",
            "OpenVaffel-mac.json",
            "OpenVaffel-mac.json.minisig",
        ];
        assert_eq!(
            none(
                release_json("v0.2.0", &old_sig, false, false),
                Platform::Mac
            ),
            None
        );
        let v010 = ["OpenVaffel-mac.dmg", "OpenVaffel-Setup.exe"];
        assert_eq!(
            none(release_json("v0.2.0", &v010, false, false), Platform::Mac),
            None
        );
        assert_eq!(
            none(
                release_json("v0.2.0", &MAC_FILES, false, false),
                Platform::Windows
            ),
            None
        );
        // A file served from anywhere else is never fetched.
        let mut moved: serde_json::Value =
            serde_json::from_slice(&release_json("v0.2.0", &MAC_FILES, false, false)).unwrap();
        moved["assets"][1]["browser_download_url"] =
            "https://example.com/OpenVaffel-mac.zip".into();
        assert_eq!(
            none(serde_json::to_vec(&moved).unwrap(), Platform::Mac),
            None
        );
        assert!(read_release(b"<html>", Platform::Mac, &v("0.1.0")).is_err());
    }

    #[test]
    fn a_check_is_due_once_a_day_and_a_failed_one_after_an_hour() {
        let mut s = State::default();
        assert!(s.due(1_000_000));
        s.tried = 1_000_000;
        assert!(!s.due(1_000_000 + RETRY_AFTER - 1));
        assert!(s.due(1_000_000 + RETRY_AFTER));
        s.checked = 1_000_000;
        assert!(!s.due(1_000_000 + RETRY_AFTER));
        assert!(s.due(1_000_000 + CHECK_EVERY));
        // A clock set back doesn't stop checks until it catches up.
        assert!(s.due(10));
    }

    /// GitHub, as files in memory, counting what is fetched.
    struct FakeGitHub {
        files: HashMap<String, Vec<u8>>,
        fetched: RefCell<Vec<String>>,
    }

    impl Http for FakeGitHub {
        fn get(&self, url: &str, max: u64) -> Result<Vec<u8>> {
            self.fetched.borrow_mut().push(url.to_string());
            let b = self
                .files
                .get(url)
                .cloned()
                .ok_or_else(|| anyhow!("404 {url}"))?;
            if b.len() as u64 > max {
                bail!("too big");
            }
            Ok(b)
        }
        fn save(&self, url: &str, to: &mut dyn Write, max: u64) -> Result<u64> {
            let b = self.get(url, u64::MAX)?;
            copy_capped(&mut b.as_slice(), to, max)
        }
    }

    fn github(key: &TestKey, version: &str, signed: &[u8], served: &[u8]) -> FakeGitHub {
        let tag = format!("v{version}");
        let manifest = manifest_for(version, signed);
        let at = |n: &str| format!("{DOWNLOADS}{tag}/{n}");
        let files = HashMap::from([
            (
                LATEST.to_string(),
                release_json(&tag, &MAC_FILES, false, false),
            ),
            (at("OpenVaffel-mac.json.minisig2"), key.sign(&manifest)),
            (at("OpenVaffel-mac.json"), manifest),
            (at("OpenVaffel-mac.zip"), served.to_vec()),
        ]);
        FakeGitHub {
            files,
            fetched: RefCell::default(),
        }
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ov-update-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_checked_update_is_staged_and_found_again() {
        let key = TestKey::new();
        let dir = temp("stage");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let gh = github(&key, "0.2.0", b"new app", b"new app");
        assert_eq!(u.check(&gh, true).unwrap(), Some(v("0.2.0")));
        let s = u.staged().unwrap();
        assert_eq!(s.version, v("0.2.0"));
        assert_eq!(std::fs::read(&s.payload).unwrap(), b"new app");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        // Checked again: staged already, so nothing is downloaded again.
        gh.fetched.borrow_mut().clear();
        u.check(&gh, true).unwrap();
        assert!(!gh.fetched.borrow().iter().any(|f| f.ends_with(".zip")));
        // Once that version runs, it's no update: tidied away.
        let newer = Updater::new(dir.clone(), &key.public, v("0.2.0"), Platform::Mac);
        assert_eq!(newer.staged(), None);
        newer.tidy();
        assert!(!dir.join("0.2.0").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_without_download_stages_nothing() {
        let key = TestKey::new();
        let dir = temp("look");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let gh = github(&key, "0.2.0", b"new app", b"new app");
        assert_eq!(u.check(&gh, false).unwrap(), Some(v("0.2.0")));
        assert!(!gh.fetched.borrow().iter().any(|f| f.ends_with(".zip")));
        assert_eq!(u.staged(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tampered_download_is_never_staged_nor_fetched_again() {
        let key = TestKey::new();
        let dir = temp("tampered");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let gh = github(&key, "0.2.0", b"new app", b"bad app");
        assert!(u.check(&gh, true).is_err());
        assert_eq!(u.staged(), None);
        assert!(!dir.join("0.2.0").exists());
        // The same manifest again: its file isn't downloaded again.
        gh.fetched.borrow_mut().clear();
        assert_eq!(u.check(&gh, true).unwrap(), Some(v("0.2.0")));
        assert!(!gh.fetched.borrow().iter().any(|f| f.ends_with(".zip")));
        // A new manifest (the file fixed) is.
        let fixed = github(&key, "0.2.0", b"good app", b"good app");
        u.check(&fixed, true).unwrap();
        assert!(u.staged().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn zip_fetches(gh: &FakeGitHub) -> usize {
        gh.fetched
            .borrow()
            .iter()
            .filter(|f| f.ends_with(".zip"))
            .count()
    }

    #[test]
    fn a_download_cut_short_is_fetched_again_at_the_next_check() {
        let key = TestKey::new();
        let dir = temp("short");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let gh = github(&key, "0.2.0", b"new app", b"new");
        assert!(u.check(&gh, true).is_err());
        assert_eq!(u.state().bad, None);
        assert!(!dir.join("0.2.0").exists());
        let whole = github(&key, "0.2.0", b"new app", b"new app");
        u.check(&whole, true).unwrap();
        assert_eq!(zip_fetches(&whole), 1);
        assert!(u.staged().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_download_bigger_than_signed_is_never_fetched_again() {
        let key = TestKey::new();
        let dir = temp("big");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let gh = github(&key, "0.2.0", b"new app", b"new app and more");
        assert!(u.check(&gh, true).is_err());
        assert!(u.state().bad.is_some());
        gh.fetched.borrow_mut().clear();
        assert_eq!(u.check(&gh, true).unwrap(), Some(v("0.2.0")));
        assert_eq!(zip_fetches(&gh), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pulled_release_that_was_staged_is_dropped() {
        let key = TestKey::new();
        for (tag, latest) in [("back", "0.1.5"), ("current", "0.1.0")] {
            let dir = temp(&format!("pulled-{tag}"));
            let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
            u.check(&github(&key, "0.2.0", b"new app", b"new app"), true)
                .unwrap();
            assert!(u.staged().is_some());
            // The latest release is older again: 0.2.0 was pulled.
            let older = github(&key, latest, b"older app", b"older app");
            let _ = u.check(&older, false);
            assert_eq!(u.staged(), None, "{tag}");
            assert!(!dir.join("0.2.0").exists(), "{tag}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_failed_answer_keeps_what_is_staged() {
        let key = TestKey::new();
        let dir = temp("noanswer");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        u.check(&github(&key, "0.2.0", b"new app", b"new app"), true)
            .unwrap();
        let mut broken = github(&key, "0.2.0", b"new app", b"new app");
        broken.files.insert(LATEST.to_string(), b"<html>".to_vec());
        assert!(u.check(&broken, true).is_err());
        broken.files.remove(LATEST);
        assert!(u.check(&broken, true).is_err());
        assert!(u.staged().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_setup_that_failed_to_start_is_counted_once_with_its_reason() {
        let key = TestKey::new();
        let dir = temp("setupfail");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Windows);
        u.record_installing("0.2.0").unwrap();
        u.record_failure("0.2.0", "starting Setup: access denied");
        assert_eq!(u.state().installing, None);
        // Setup's time running out later doesn't count it again.
        u.tidy();
        let state = u.state();
        assert_eq!(state.attempts["0.2.0"].count, 1);
        assert_eq!(state.attempts["0.2.0"].why, "starting Setup: access denied");
        u.record_installing("0.2.0").unwrap();
        u.clear_installing();
        assert_eq!(u.state().installing, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_notes_when_it_was_tried_and_what_it_found() {
        let key = TestKey::new();
        let dir = temp("note");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let mut gh = github(&key, "0.2.0", b"new app", b"new app");
        gh.files.remove(LATEST);
        assert!(u.check_and_note(&gh, true, 100).is_err());
        let s = u.state();
        assert_eq!((s.tried, s.checked, s.newest), (100, 0, None));
        let gh = github(&key, "0.2.0", b"new app", b"new app");
        assert_eq!(u.check_and_note(&gh, true, 200).unwrap(), Some(v("0.2.0")));
        let s = u.state();
        assert_eq!((s.tried, s.checked), (200, 200));
        assert_eq!(s.newest.as_deref(), Some("0.2.0"));
        assert!(u.staged().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_setup_is_told_while_its_version_runs() {
        let key = TestKey::new();
        let dir = temp("setupwin");
        let u = Updater::new(dir.clone(), &key.public, v("0.2.0"), Platform::Windows);
        u.record_setup(Some("the window is in use"));
        u.tidy();
        assert_eq!(u.setup_failed().as_deref(), Some("the window is in use"));
        // The next version: forgotten.
        let next = Updater::new(dir.clone(), &key.public, v("0.3.0"), Platform::Windows);
        assert_eq!(next.setup_failed(), None);
        next.tidy();
        assert_eq!(u.state().setup_failed, None);
        // A setup that works forgets it too.
        u.record_setup(Some("x"));
        u.record_setup(None);
        assert_eq!(u.setup_failed(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_signed_with_another_key_downloads_nothing() {
        let (key, other) = (TestKey::new(), TestKey::new());
        let dir = temp("otherkey");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let gh = github(&other, "0.2.0", b"new app", b"new app");
        assert!(u.check(&gh, true).is_err());
        assert!(!gh.fetched.borrow().iter().any(|f| f.ends_with(".zip")));
        assert_eq!(u.staged(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_staged_update_changed_on_disk_is_no_longer_staged() {
        let key = TestKey::new();
        let dir = temp("changed");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        u.check(&github(&key, "0.2.0", b"new app", b"new app"), true)
            .unwrap();
        let s = u.staged().unwrap();
        std::fs::write(&s.payload, b"new apq").unwrap();
        assert_eq!(u.staged(), None);
        // A manifest moved to another version's folder isn't either.
        std::fs::write(&s.payload, b"new app").unwrap();
        std::fs::rename(dir.join("0.2.0"), dir.join("0.3.0")).unwrap();
        assert_eq!(u.staged(), None);
        u.tidy();
        assert!(!dir.join("0.3.0").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failures_are_counted_per_version_and_forgotten_once_installed() {
        let key = TestKey::new();
        let dir = temp("attempts");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        u.record_failure("0.2.0", "the disk is full");
        u.record_failure("0.2.0", "still full");
        assert_eq!(u.state().attempts["0.2.0"].count, 2);
        assert_eq!(u.state().attempts["0.2.0"].why, "still full");
        let newer = Updater::new(dir.clone(), &key.public, v("0.2.0"), Platform::Mac);
        newer.tidy();
        assert!(newer.state().attempts.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_under_another_releases_tag_is_refused() {
        let key = TestKey::new();
        let dir = temp("tag");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Mac);
        let mut gh = github(&key, "0.2.0", b"new app", b"new app");
        let at = |n: &str| format!("{DOWNLOADS}v0.3.0/{n}");
        let old: Vec<(String, Vec<u8>)> = gh.files.drain().collect();
        for (url, bytes) in old {
            let url = if url == LATEST {
                url
            } else {
                at(url.rsplit('/').next().unwrap())
            };
            gh.files.insert(url, bytes);
        }
        gh.files.insert(
            LATEST.into(),
            release_json("v0.3.0", &MAC_FILES, false, false),
        );
        assert!(u.check(&gh, true).is_err());
        assert_eq!(u.staged(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setup_that_didnt_finish_is_a_failure_once_its_time_is_up() {
        let key = TestKey::new();
        let dir = temp("setup");
        let u = Updater::new(dir.clone(), &key.public, v("0.1.0"), Platform::Windows);
        u.record_installing("0.2.0").unwrap();
        u.tidy();
        assert!(u.state().installing.is_some(), "Setup may still run");
        let mut state = u.state();
        state.installing.as_mut().unwrap().at -= SETUP_TIME + 1;
        u.save_state(&state).unwrap();
        u.tidy();
        let state = u.state();
        assert_eq!(state.installing, None);
        assert_eq!(state.attempts["0.2.0"].count, 1);
        assert_eq!(state.attempts["0.2.0"].why, SETUP_DIDNT_FINISH);
        // Installed: forgotten.
        u.record_installing("0.2.0").unwrap();
        Updater::new(dir.clone(), &key.public, v("0.2.0"), Platform::Windows).tidy();
        assert_eq!(u.state().installing, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn automatic_checks_are_on_until_turned_off() {
        let root = temp("auto");
        assert!(auto_checks(&root));
        set_auto_checks(&root, false).unwrap();
        assert!(!auto_checks(&root));
        assert!(!root.join("settings.json").exists());
        set_auto_checks(&root, true).unwrap();
        assert!(auto_checks(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The real releases API, by hand (it needs the network): GitHub's
    /// answer reads, and a release without update files is no update.
    #[test]
    #[ignore]
    fn githubs_latest_release_reads() {
        let answer = Web::default().get(LATEST, MAX_API).unwrap();
        let r: ApiRelease = serde_json::from_slice(&answer).unwrap();
        assert!(!r.draft && !r.prerelease && release_version(&r.tag_name).is_some());
        let found = read_release(&answer, Platform::Mac, &v("0.0.1")).unwrap();
        if let Some(f) = found {
            assert!(f.file.starts_with(DOWNLOADS));
        }
    }

    #[test]
    fn the_key_file_is_read_as_minisign_writes_it() {
        let key = TestKey::new();
        let file = format!(
            "untrusted comment: minisign public key 1234\n{}\n",
            key.public
        );
        assert_eq!(key_in(&file), Some(key.public.as_str()));
        assert_eq!(key_in("untrusted comment: no key yet\n"), None);
        assert_eq!(key_in(""), None);
        // The one compiled in, once the owner adds it, is a key.
        if let Some(k) = public_key() {
            assert!(
                minisign::PublicKey::from_base64(k)
                    .is_ok_and(|k| k.algorithm() == minisign::KeyAlgorithm::SlhDsa),
                "core/update-key.pub"
            );
        }
    }
}
