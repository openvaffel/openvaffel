//! The Helper: one background process that holds the provider settings and
//! the key, makes and changes apps, and answers only callers it can name.
//!
//! Transport: a Unix socket at `<root>/helper.sock`, one JSON request per
//! connection, answered with `{"progress": "..."}` lines and then one final
//! `{"ok": ...}` or `{"error": "..."}` line. Two requests are about the
//! Helper itself and are answered for anyone (see `platform::handover`):
//! `hello` (which program, as it was at startup) and `retire` (step aside).
//!
//! Who's calling (S4): the peer's process id, its executable, and that
//! executable's bundle. A caller is trusted only as
//! - the owner: this same `openvaffel` binary (the command line);
//! - the manager: the "OpenVaffel" copy recorded in `<root>/manager.json`;
//! - an app: an installed copy recorded in some app's `app.json`, whose code
//!   hash still matches the one taken at install. An app may change and undo
//!   only itself.
//!
//! This gives per-app attribution (a usage log; no caps yet); it is not protection from
//! malware running as the same user, which could read the key file directly.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use openvaffel_core::account::{self, Vault};
use openvaffel_core::{explore, gallery, make, manage, model, paths};
use openvaffel_platform::handover::{HelperId, MAX_LINE};
use openvaffel_platform::ipc::{Conn, Listener};
use serde_json::{json, Value};

/// How often a running Helper brings saved apps closed since an update up
/// to date.
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);

const IDLE_EXIT: Duration = Duration::from_secs(600);
/// How often a Helper that stepped aside looks whether it's done.
const DRAIN_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq)]
pub enum Caller {
    Owner,
    Manager,
    App(String),
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn same(a: &Path, b: &Path) -> bool {
    a.canonicalize()
        .ok()
        .zip(b.canonicalize().ok())
        .is_some_and(|(a, b)| a == b)
}

fn trusted_copy(bundle: &Path, recorded: Option<&str>) -> bool {
    recorded.is_some_and(|want| openvaffel_platform::sealed(bundle, want))
}

pub fn manager_record() -> Option<Value> {
    manager_record_in(&paths::root())
}

pub fn manager_record_in(root: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(root.join("manager.json")).ok()?).ok()
}

/// Records `app` as the manager of the setup at `root`: the one copy
/// trusted to make apps, while its code hash is still `cdhash`.
/// `forced`: set up by hand over a downloaded OpenVaffel (`setup --force`),
/// so a downloaded one opening later doesn't take the job back by itself.
pub fn record_manager(root: &Path, app: &Path, cdhash: Option<&str>, forced: bool) -> Result<()> {
    let mut record = json!({ "installed": app, "cdhash": cdhash });
    if forced {
        record["forced"] = json!(true);
    }
    std::fs::write(
        root.join("manager.json"),
        serde_json::to_string_pretty(&record)?,
    )?;
    Ok(())
}

fn identify(conn: &Conn) -> Result<Caller> {
    let exe = conn
        .peer_exe()
        .ok_or_else(|| anyhow!("can't see who is calling"))?;
    if same(&exe, &std::env::current_exe()?) {
        return Ok(Caller::Owner);
    }
    let bundle = openvaffel_platform::bundle_of(&exe)
        .ok_or_else(|| anyhow!("{} is not an OpenVaffel app", exe.display()))?;
    if let Some(m) = manager_record() {
        if m.get("installed")
            .and_then(Value::as_str)
            .is_some_and(|p| same(Path::new(p), &bundle))
            && trusted_copy(&bundle, m.get("cdhash").and_then(Value::as_str))
        {
            return Ok(Caller::Manager);
        }
    }
    for info in make::list()? {
        if info.installed.as_deref().is_some_and(|p| same(p, &bundle))
            && trusted_copy(&bundle, info.cdhash.as_deref())
        {
            return Ok(Caller::App(info.id));
        }
    }
    Err(untrusted(&bundle))
}

/// Why a caller's app isn't trusted: a downloaded OpenVaffel opened from a
/// place it can't stay is told to move; anything else is a stranger.
fn untrusted(bundle: &Path) -> anyhow::Error {
    if openvaffel_platform::shipped_in(bundle).is_some()
        && openvaffel_platform::temporary_place(bundle)
    {
        return anyhow!(openvaffel_platform::MOVE_TO_APPLICATIONS);
    }
    anyhow!(
        "{} is not an app OpenVaffel installed (or it was modified)",
        bundle.display()
    )
}

/// What only OpenVaffel's own window (or the command line) may ask, never
/// an app, not even about itself: a new icon, and Delete.
const MANAGER_ONLY: [&str; 2] = ["set_icon", "delete"];

fn allowed(caller: &Caller, op: &str, app: Option<&str>) -> bool {
    if MANAGER_ONLY.contains(&op) {
        return matches!(caller, Caller::Owner | Caller::Manager);
    }
    match caller {
        Caller::Owner | Caller::Manager => true,
        Caller::App(id) => {
            matches!(
                op,
                "change" | "save_change" | "discard_change" | "undo" | "versions" | "restore"
            ) && app == Some(id.as_str())
        }
    }
}

/// The Explore listing a shared file someone opens is, from the catalog this
/// Helper fetched lately (for the Explore view), never a new request: opening
/// a file doesn't contact Explore. A file from Explore opened when no
/// catalog is at hand installs as a plain shared app (still without full
/// access), not bound to its listing.
fn explore_listing(file: &str) -> Option<explore::Entry> {
    let apps = explore::known()?;
    explore::listed(&apps, std::path::Path::new(file))
}

/// Explore's apps as OpenVaffel's Explore view shows them: each listing
/// with `installed`, and `app`, the id of its newest installed copy here (to
/// open it), or null. `here` is `make::list`, newest first.
fn explore_view(apps: Vec<explore::Entry>, here: &[make::AppInfo]) -> Vec<Value> {
    apps.into_iter()
        .map(|e| {
            let app = here
                .iter()
                .find(|i| i.installed.is_some() && i.explore.as_ref().is_some_and(|p| p.id == e.id))
                .map(|i| i.id.clone());
            let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
            v["installed"] = json!(app.is_some());
            v["app"] = json!(app);
            v
        })
        .collect()
}

/// Opens an installed app with `words` in its change box (none: just
/// opens it). Words for a window that didn't open are taken back, so they
/// don't turn up in it some later day.
fn open_with_words(info: &make::AppInfo, words: &str) -> Result<()> {
    let app = info
        .installed
        .as_ref()
        .ok_or_else(|| anyhow!("not installed"))?;
    explore::leave_words(&info.id, words)?;
    openvaffel_platform::launch(app, false).inspect_err(|_| explore::forget_words(&info.id))
}

/// The settings as OpenVaffel's window shows them: whether a key is set,
/// never the key.
fn settings_view() -> Result<Value> {
    let s = model::settings();
    let signed_in = account::signed_in(&account::Keychain);
    // Whether a key is set, never the key. OpenVaffel's own model
    // has none: it needs a session.
    let providers: Vec<Value> = model::providers()?
        .into_iter()
        .map(|(id, p)| {
            let has_key = if id == account::PROVIDER {
                signed_in
            } else {
                p.key_env
                    .as_ref()
                    .map(|v| model::key_for(&id, v).is_some())
                    .unwrap_or(true)
            };
            json!({ "id": id, "name": p.name, "needs_key": p.key_env.is_some(), "has_key": has_key,
                        "base_url": p.base_url, "kind": p.kind, "key_url": p.key_url })
        })
        .collect();
    let configured = model::configured();
    let ready = configured
        && providers
            .iter()
            .any(|p| p["id"] == json!(s.provider) && p["has_key"] == json!(true));
    Ok(
        json!({ "provider": s.provider, "build_model": s.build_model, "providers": providers, "ready": ready,
                   "first_run": !configured, "monthly_limit": s.monthly_limit,
                   "spent_this_month": openvaffel_core::agent::spent_this_month(), "signed_in": signed_in }),
    )
}

/// The settings once `provider`'s key is gone: if it was the one in use,
/// OpenVaffel's own model builds instead (asking to sign in at the next
/// build, if needed). The spending limit stays. Whether it switched.
fn off_removed_key(s: &mut model::Settings, provider: &str) -> bool {
    if s.provider != provider {
        return false;
    }
    s.provider = account::PROVIDER.into();
    s.build_model = account::STANDARD.into();
    true
}

fn yes() -> bool {
    true
}

/// One request to the Helper, as its `op` names it. Unknown fields are
/// ignored; a missing one is an error before anything runs.
#[derive(Debug, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// The step-wise builder: a draft that builds in its own process, shown
    /// in its own window while it's made.
    Make {
        request: String,
        /// Open the separate making window. OpenVaffel's own window sends false:
        /// it shows the draft in place.
        #[serde(default = "yes")]
        window: bool,
    },
    Rename {
        app: String,
        name: String,
    },
    Change {
        app: String,
        request: String,
    },
    /// Keep the edits made since the last save (Save as App), or drop them.
    SaveChange {
        app: String,
    },
    DiscardChange {
        app: String,
    },
    Versions {
        app: String,
    },
    Restore {
        app: String,
        version: u64,
    },
    Undo {
        app: String,
    },
    List,
    Open {
        app: String,
    },
    Settings,
    /// Share…: an app as one file for the share sheet (`share::export_for_sheet`).
    ShareExport {
        app: String,
    },
    /// Show in Finder: the installed app, selected in its folder.
    Reveal {
        app: String,
    },
    /// Change Icon…: the picture at `file` (picked in the system's open
    /// panel) becomes the app's icon (`manage::set_icon`).
    SetIcon {
        app: String,
        file: String,
    },
    /// Delete…: the app is closed, then its copy and its folder (what it
    /// saved, its versions) go to the Bin (`manage::delete`).
    Delete {
        app: String,
    },
    /// Publish to Gallery…: the app's file and listing go for review
    /// (`core::gallery::publish`). Signed out or with no @handle, nothing is
    /// sent: the answer says which.
    Publish {
        app: String,
        name: String,
        tagline: String,
        #[serde(default)]
        description: String,
        category: String,
        licence: String,
    },
    /// Where each app here stands in the Gallery: sent, waiting for review,
    /// or published (only those ever sent).
    MyApps,
    /// A shared file someone sent: what it is, and its code, before installing.
    SharePeek {
        file: String,
    },
    ShareInstall {
        file: String,
        #[serde(default)]
        name: String,
    },
    /// Explore's apps, each with the id of its copy here, if installed.
    ExploreList,
    /// An Explore app's icon (or screenshot) as a `data:` address.
    ExploreImage {
        id: String,
        #[serde(default)]
        screenshot: bool,
    },
    /// Get pressed. `shown`: the listing the sheet showed (installed only
    /// if the server's still is). `prompt`: words from a link, for the
    /// app's change box.
    ExploreInstall {
        id: String,
        shown: account::Shown,
        #[serde(default)]
        prompt: String,
    },
    /// A "Make your own" link from the website (`explore::Link`). A copy
    /// here, unchanged, opens with the link's words in its change box,
    /// unsent; otherwise the answer is the listing, for OpenVaffel to show
    /// with Get. A link alone never installs anything.
    ExploreLink {
        link: String,
    },
    Models {
        provider: String,
        #[serde(default)]
        key: Option<String>,
    },
    Connect {
        provider: String,
        model: String,
        #[serde(default)]
        key: Option<String>,
    },
    SettingsSet {
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        build_model: Option<String>,
    },
    /// Remove a provider's saved key ("Remove key"). If it was the one in
    /// use, OpenVaffel's model builds from then on. Answers the settings,
    /// as `settings` does, and whether it switched.
    KeyRemove {
        provider: String,
    },
    /// The spending limit, in dollars per calendar month (a `per_app` from
    /// an older window is ignored).
    LimitsSet {
        monthly: f64,
    },
    /// The account (`core::account`), for OpenVaffel's window only. Whether
    /// a session is kept here, without asking the server.
    AccountStatus,
    /// Mail a sign-in code.
    SignInStart {
        email: String,
    },
    /// The code: the session is kept in the keychain, never answered.
    SignInVerify {
        email: String,
        code: String,
    },
    /// Which of Google and Apple the server has set up (none if it can't say).
    OauthProviders,
    /// Sign in with Google or Apple: the browser opens; the verifier stays here.
    OauthStart {
        provider: String,
    },
    /// The person gave up waiting for the browser.
    OauthCancel,
    /// An `openvaffel://signin?…` link came: taken only for the sign-in
    /// waiting here, with its state. The session is kept, never answered.
    OauthFinish {
        link: String,
    },
    SetProfile {
        name: String,
        handle: String,
    },
    SignOut,
    /// Who, the plan, and about how many builds are left.
    AccountSummary,
    /// A checkout for Pro, opened in the default browser.
    ProCheckout,
    /// Paddle's customer portal (cancel Pro, change the card, see
    /// invoices), opened in the default browser.
    BillingPortal,
    /// Delete the account on the server, then sign out here. While Pro
    /// still renews the server refuses: answered `{deleted: false,
    /// cancel_pro_first: true}` so the page can say what to do.
    DeleteAccount,
    /// Updates (docs/updates.md), for OpenVaffel's window: what to show.
    UpdateStatus,
    /// Turn the daily check for updates on or off.
    UpdatesSet {
        auto: bool,
    },
    /// Check for an update now (the "Check now" link).
    UpdateCheck,
    /// Restart pressed: install the staged update once the window closes.
    /// Answered in `connection`, which knows the window's process.
    UpdateInstall,
}

impl Request {
    /// The `op` name, for the permission check and the usage log.
    pub fn op(&self) -> &'static str {
        match self {
            Request::Make { .. } => "make",
            Request::Rename { .. } => "rename",
            Request::Change { .. } => "change",
            Request::SaveChange { .. } => "save_change",
            Request::DiscardChange { .. } => "discard_change",
            Request::Versions { .. } => "versions",
            Request::Restore { .. } => "restore",
            Request::Undo { .. } => "undo",
            Request::List => "list",
            Request::Open { .. } => "open",
            Request::Settings => "settings",
            Request::ShareExport { .. } => "share_export",
            Request::Reveal { .. } => "reveal",
            Request::SetIcon { .. } => "set_icon",
            Request::Delete { .. } => "delete",
            Request::Publish { .. } => "publish",
            Request::MyApps => "my_apps",
            Request::SharePeek { .. } => "share_peek",
            Request::ShareInstall { .. } => "share_install",
            Request::ExploreList => "explore_list",
            Request::ExploreImage { .. } => "explore_image",
            Request::ExploreInstall { .. } => "explore_install",
            Request::ExploreLink { .. } => "explore_link",
            Request::Models { .. } => "models",
            Request::Connect { .. } => "connect",
            Request::SettingsSet { .. } => "settings_set",
            Request::KeyRemove { .. } => "key_remove",
            Request::LimitsSet { .. } => "limits_set",
            Request::AccountStatus => "account_status",
            Request::SignInStart { .. } => "sign_in_start",
            Request::SignInVerify { .. } => "sign_in_verify",
            Request::OauthProviders => "oauth_providers",
            Request::OauthStart { .. } => "oauth_start",
            Request::OauthCancel => "oauth_cancel",
            Request::OauthFinish { .. } => "oauth_finish",
            Request::SetProfile { .. } => "set_profile",
            Request::SignOut => "sign_out",
            Request::AccountSummary => "account_summary",
            Request::ProCheckout => "pro_checkout",
            Request::BillingPortal => "billing_portal",
            Request::DeleteAccount => "delete_account",
            Request::UpdateStatus => "update_status",
            Request::UpdatesSet { .. } => "updates_set",
            Request::UpdateCheck => "update_check",
            Request::UpdateInstall => "update_install",
        }
    }

    /// The app it acts on, if any.
    pub fn app(&self) -> Option<&str> {
        match self {
            Request::Rename { app, .. }
            | Request::Change { app, .. }
            | Request::SaveChange { app }
            | Request::DiscardChange { app }
            | Request::Versions { app }
            | Request::Restore { app, .. }
            | Request::Undo { app }
            | Request::Open { app }
            | Request::ShareExport { app }
            | Request::Reveal { app }
            | Request::SetIcon { app, .. }
            | Request::Delete { app }
            | Request::Publish { app, .. } => Some(app),
            _ => None,
        }
    }
}

/// Share…: the app as one file. On a Mac it's written into the setup's
/// sharing folder (under `root`) for the share sheet, which the window
/// opens with `file`. Windows has no share sheet here yet: the file goes
/// to Downloads and File Explorer shows it (`revealed`).
pub(crate) fn share_export(folder: &Path, root: &Path) -> Result<Value> {
    if cfg!(windows) {
        let file = openvaffel_core::share::export(folder, None)?;
        openvaffel_platform::reveal(&file);
        return Ok(json!({ "file": file, "revealed": true }));
    }
    let sharing = openvaffel_platform::names::sharing_dir(root);
    let file = openvaffel_core::share::export_for_sheet(folder, &sharing)?;
    Ok(json!({ "file": file, "revealed": false }))
}

/// Where the app in `folder` is installed, if it still is.
fn installed_copy(folder: &Path) -> Result<PathBuf> {
    let info = make::read_info(folder)?;
    match info.installed {
        Some(p) if p.exists() => Ok(p),
        _ => bail!("{} isn't installed.", info.name),
    }
}

/// The icon OpenVaffel's window shows for an app, as a `data:` address.
fn icon_url(id: &str) -> Option<String> {
    std::fs::read(paths::apps().join(id).join("icon.png"))
        .ok()
        .map(|b| format!("data:image/png;base64,{}", openvaffel_platform::base64(&b)))
}

/// A key typed into a field: blank means "use the saved one".
fn typed_key(key: Option<String>) -> Option<String> {
    key.map(|k| openvaffel_core::keys::clean(&k))
        .filter(|k| !k.is_empty())
}

/// Runs one request, telling the window how it goes through `ev`.
pub fn handle(caller: &Caller, req: &Value, ev: &make::Events) -> Result<Value> {
    let say = ev.say;
    let op_name = req.get("op").and_then(Value::as_str).unwrap_or("");
    let req: Request =
        serde_json::from_value(req.clone()).map_err(|e| anyhow!("bad request ({op_name}): {e}"))?;
    let op = req.op();
    if !allowed(caller, op, req.app()) {
        bail!("not allowed: {op}");
    }
    match req {
        Request::Make { request, window } => {
            let ws =
                openvaffel_core::agent::start_make(&request, &std::env::current_exe()?, window)?;
            Ok(json!({ "draft": ws.file_name().map(|f| f.to_string_lossy().into_owned()) }))
        }
        Request::Rename { app, name } => {
            let info = make::rename(&app, &name)?;
            Ok(json!({ "id": info.id, "name": info.name }))
        }
        Request::Change { app, request } => {
            let (_, f) = openvaffel_core::agent::change(&app, &request, ev)?;
            Ok(json!({ "id": app, "problems": [], "summary": f.summary, "pending": true }))
        }
        Request::SaveChange { app } => {
            openvaffel_core::agent::save_change(&app)?;
            Ok(json!({ "saved": true }))
        }
        Request::DiscardChange { app } => {
            openvaffel_core::agent::discard_change(&app)?;
            Ok(json!({ "discarded": true }))
        }
        Request::Versions { app } => Ok(json!({ "versions": make::versions(&app)? })),
        Request::Restore { app, version } => {
            openvaffel_core::agent::discard_change(&app)?;
            make::restore(&app, version)?;
            Ok(json!({ "restored": true }))
        }
        Request::Undo { app } => {
            openvaffel_core::agent::discard_change(&app)?;
            make::undo(&app)?;
            Ok(json!({ "undone": true }))
        }
        Request::List => {
            let apps: Vec<Value> = make::list()?
                .into_iter()
                .map(|i| {
                    json!({ "id": i.id, "name": i.name, "model": i.model, "created": i.created, "installed": i.installed, "icon": icon_url(&i.id) })
                })
                .collect();
            Ok(json!({ "apps": apps }))
        }
        Request::Open { app } => {
            let folder = make::find(&app)?;
            let info = make::read_info(&folder)?;
            let path = info.installed.ok_or_else(|| anyhow!("not installed"))?;
            openvaffel_platform::launch(&path, false)?;
            Ok(json!({ "opened": true }))
        }
        Request::Settings => settings_view(),
        Request::ShareExport { app } => share_export(&make::find(&app)?, &paths::root()),
        Request::Reveal { app } => {
            openvaffel_platform::reveal(&installed_copy(&make::find(&app)?)?);
            Ok(json!({ "revealed": true }))
        }
        Request::SetIcon { app, file } => {
            let info = manage::set_icon(&app, Path::new(&file))?;
            Ok(json!({ "id": info.id, "name": info.name, "icon": icon_url(&info.id) }))
        }
        Request::Delete { app } => {
            let info = manage::delete(&app)?;
            Ok(json!({ "deleted": true, "id": info.id, "name": info.name }))
        }
        Request::Publish {
            app,
            name,
            tagline,
            description,
            category,
            licence,
        } => {
            let folder = manage::saved_folder(&paths::apps(), &app)?;
            let listing = gallery::Listing {
                name,
                tagline,
                description,
                category,
                licence,
            };
            let server = account::Server::current()?;
            Ok(
                match gallery::publish(
                    &server,
                    &account::Keychain,
                    &folder,
                    &listing,
                    explore::screenshot,
                )? {
                    account::Published::NeedsSignIn => json!({ "needs_sign_in": true }),
                    account::Published::NeedsProfile => json!({ "needs_profile": true }),
                    account::Published::Waiting { app: listed, .. } => {
                        json!({ "sent": true, "listing": listed, "status": { "state": "waiting" } })
                    }
                },
            )
        }
        Request::MyApps => {
            let server = account::Server::current()?;
            Ok(
                match gallery::statuses(&server, &account::Keychain, &make::list()?)? {
                    None => json!({ "signed_in": false, "apps": {} }),
                    Some(apps) => json!({ "signed_in": true, "apps": apps }),
                },
            )
        }
        Request::SharePeek { file } => {
            let r = openvaffel_core::share::open(std::path::Path::new(&file))?;
            // A file Explore lists (got from its page) says so, with the
            // listing's maker and permissions, never the file's own claims.
            let listed = explore_listing(&file).map(|e| json!({ "id": e.id, "maker": e.maker, "version": e.version, "powers": e.powers }));
            Ok(
                json!({ "name": r.name, "made_with": r.made_with, "icon": openvaffel_core::share::icon(&r), "files": openvaffel_core::share::code(&r), "explore": listed }),
            )
        }
        Request::ShareInstall { file, name } => {
            // Getting an app needs an account, from a file as from the
            // Gallery: the window signs in, then presses Save again.
            if !account::may_get(&account::Server::current()?, &account::Keychain)? {
                return Ok(json!({ "needs_sign_in": true }));
            }
            let info = match explore_listing(&file) {
                Some(entry) => explore::install_verified(&entry, &std::fs::read(&file)?, &name)?,
                None => {
                    let r = openvaffel_core::share::open(std::path::Path::new(&file))?;
                    openvaffel_core::share::install(&r, &name)?
                }
            };
            if let Some(app) = &info.installed {
                let _ = openvaffel_platform::launch(app, false);
            }
            Ok(json!({ "id": info.id, "name": info.name }))
        }
        Request::ExploreList => {
            let (_, apps) = explore::list()?;
            Ok(json!({ "apps": explore_view(apps, &make::list()?) }))
        }
        Request::ExploreImage { id, screenshot } => {
            let (source, apps) = explore::list()?;
            let e = apps
                .iter()
                .find(|e| e.id == id)
                .ok_or_else(|| anyhow!("The Gallery has no app called {id}"))?;
            Ok(json!({ "src": explore::image(&source, e, screenshot)? }))
        }
        Request::ExploreInstall { id, shown, prompt } => {
            let words = explore::clean_words(&prompt)?;
            let server = account::Server::current()?;
            match account::get_app(
                &server,
                &account::Keychain,
                &id,
                Some(&shown),
                explore::install_listed,
            )? {
                // The window signs in, then presses Get again.
                account::Gate::NeedsSignIn => Ok(json!({ "needs_sign_in": true })),
                // The window shows the listing as it is now, for Get again.
                account::Gate::Changed(entry) => Ok(json!({
                    "changed": explore_view(vec![*entry], &make::list()?).pop(),
                })),
                account::Gate::Done(info) => {
                    // Installed either way; the window may still fail to open.
                    let opened = open_with_words(&info, &words).is_ok();
                    Ok(json!({ "id": info.id, "name": info.name, "opened": opened }))
                }
            }
        }
        Request::ExploreLink { link } => {
            let link = explore::Link::parse(&link)?;
            match explore::follow(&link)? {
                explore::Followed::Open(info) => {
                    open_with_words(&info, &link.prompt)?;
                    Ok(
                        json!({ "opened": true, "id": info.id, "name": info.name, "words": !link.prompt.is_empty() }),
                    )
                }
                explore::Followed::Offer(entry) => Ok(json!({
                    "opened": false,
                    "listing": explore_view(vec![entry], &make::list()?).pop(),
                    "prompt": link.prompt,
                })),
            }
        }
        Request::Models { provider, key } => {
            // The ids a provider offers, with this key (or the saved one); never the key itself.
            if provider == account::PROVIDER {
                // The tiers this account may use.
                return Ok(
                    match account::models(&account::Server::current()?, &account::Keychain)? {
                        Some(m) => json!({ "models": m }),
                        None => json!({ "models": [], "message": account::SIGNED_OUT }),
                    },
                );
            }
            let p = model::providers()?
                .get(&provider)
                .cloned()
                .ok_or_else(|| anyhow!("no provider called {provider}"))?;
            if p.api.as_deref() == Some("anthropic") {
                return Ok(
                    json!({ "models": ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"] }),
                );
            }
            let key = typed_key(key).or_else(|| {
                p.key_env
                    .as_ref()
                    .and_then(|v| model::key_for(&provider, v))
            });
            match openvaffel_core::oai::list_models(&p.base_url, key.as_deref()) {
                Ok(m) => Ok(json!({ "models": m })),
                Err(_) => Ok(
                    json!({ "models": [], "message": format!("Couldn't get {}'s model list.", p.name) }),
                ),
            }
        }
        Request::Connect {
            provider,
            model: model_id,
            key,
        } => {
            // Try the provider with this key (or the saved one) and model;
            // save both only if it answers.
            let model_id = model_id.trim().to_string();
            if provider == account::PROVIDER {
                // No key and no trial request (that would spend a build):
                // signed in, and a tier this account may use.
                let offered = account::models(&account::Server::current()?, &account::Keychain)?;
                let refused = match offered {
                    None => Some(account::SIGNED_OUT),
                    Some(m) if m.contains(&model_id) => None,
                    Some(_) if model_id == account::BEST => Some(account::PRO_ONLY),
                    Some(_) => Some("OpenVaffel doesn't offer that model."),
                };
                if let Some(why) = refused {
                    return Ok(json!({ "connected": false, "message": why }));
                }
                let mut s = model::settings();
                s.provider = provider;
                s.build_model = model_id;
                model::save_settings(&s)?;
                return Ok(json!({ "connected": true }));
            }
            let fresh = typed_key(key);
            let p = model::providers()?
                .get(&provider)
                .cloned()
                .ok_or_else(|| anyhow!("no provider called {provider}"))?;
            let key = fresh.clone().or_else(|| {
                p.key_env
                    .as_ref()
                    .and_then(|v| model::key_for(&provider, v))
            });
            if p.key_env.is_some() && key.is_none() {
                return Ok(
                    json!({ "connected": false, "message": format!("Paste your {} key first.", p.name) }),
                );
            }
            say(&format!("Trying {}…", p.name));
            match model::Client::trial(&provider, key)?.test(&model_id) {
                model::Test::Ok => {
                    if let Some(k) = &fresh {
                        openvaffel_core::keys::set(&provider, k)?;
                    }
                    let mut s = model::settings();
                    s.provider = provider;
                    s.build_model = model_id;
                    model::save_settings(&s)?;
                    Ok(json!({ "connected": true }))
                }
                // `bad_key`: the key itself was refused, not the model or the account.
                model::Test::BadKey(why) => {
                    Ok(json!({ "connected": false, "message": why, "bad_key": true }))
                }
                model::Test::Refused(why) => Ok(json!({ "connected": false, "message": why })),
            }
        }
        Request::SettingsSet {
            provider,
            build_model,
        } => {
            let mut s = model::settings();
            if let Some(p) = provider {
                s.provider = p;
            }
            if let Some(m) = build_model {
                s.build_model = m;
            }
            model::save_settings(&s)?;
            Ok(json!({ "saved": true }))
        }
        Request::KeyRemove { provider } => {
            let p = model::providers()?
                .get(&provider)
                .cloned()
                .filter(|p| provider != account::PROVIDER && p.key_env.is_some())
                .ok_or_else(|| anyhow!("no key to remove for {provider}"))?;
            openvaffel_core::keys::remove(&provider)?;
            // Still there (from the environment, or a test setup reading the
            // person's own item, which it never removes): say so, and keep
            // building with it.
            if p.key_env
                .as_ref()
                .is_some_and(|v| model::key_for(&provider, v).is_some())
            {
                bail!(
                    "{}'s key is still set elsewhere, so it stays in use",
                    p.name
                );
            }
            let mut s = model::settings();
            let switched = model::configured() && off_removed_key(&mut s, &provider);
            if switched {
                model::save_settings(&s)?;
            }
            Ok(json!({ "settings": settings_view()?, "switched": switched }))
        }
        Request::LimitsSet { monthly } => {
            if !(monthly.is_finite() && monthly > 0.0) {
                bail!("the limit must be more than $0");
            }
            let mut s = model::settings();
            s.monthly_limit = monthly;
            model::save_settings(&s)?;
            Ok(json!({ "saved": true }))
        }
        Request::AccountStatus => {
            Ok(json!({ "signed_in": account::signed_in(&account::Keychain) }))
        }
        Request::SignInStart { email } => {
            account::start(&account::Server::current()?, &email)?;
            Ok(json!({ "sent": true }))
        }
        Request::SignInVerify { email, code } => {
            let server = account::Server::current()?;
            let (a, created) = account::verify(&server, &account::Keychain, &email, &code)?;
            let mut v = a.view();
            v["created"] = json!(created);
            Ok(v)
        }
        Request::OauthProviders => Ok(json!({
            "providers": account::oauth_providers(&account::Server::current()?)
        })),
        Request::OauthStart { provider } => {
            let (pending, url) = account::oauth_begin(&account::Server::current()?, &provider)?;
            // One at a time: a new one replaces any still waiting.
            *oauth_waiting() = Some(pending);
            openvaffel_platform::open_url(&url);
            Ok(json!({ "waiting": true }))
        }
        Request::OauthCancel => {
            *oauth_waiting() = None;
            Ok(json!({ "waiting": false }))
        }
        Request::OauthFinish { link } => {
            // A link that isn't one the server makes is ignored like one for
            // another sign-in: any page could fire it, and it must not end
            // the sign-in that is waiting.
            let Ok(back) = account::parse_signin_link(&link) else {
                return Ok(json!({ "ignored": true }));
            };
            let pending = {
                let mut waiting = oauth_waiting();
                match waiting.as_ref() {
                    // None here (this Helper started since, or it ran out): try again.
                    None => return Ok(json!({ "waiting": false })),
                    Some(p) if p.expired() => {
                        *waiting = None;
                        return Ok(json!({ "waiting": false }));
                    }
                    // Some other sign-in's link (any page can fire one): the
                    // one waiting goes on waiting.
                    Some(p) if !p.expects(back.state()) => return Ok(json!({ "ignored": true })),
                    Some(_) => waiting.take().expect("checked above"),
                }
            };
            match back {
                account::Returned::Stopped { error, .. } => Ok(json!({
                    "stopped": error,
                    "message": account::oauth_stopped(pending.provider(), &error),
                })),
                account::Returned::Code { code, .. } => {
                    let server = account::Server::current()?;
                    let (a, created) =
                        account::oauth_redeem(&server, &account::Keychain, pending, &code)?;
                    let mut v = a.view();
                    v["created"] = json!(created);
                    Ok(v)
                }
            }
        }
        Request::SetProfile { name, handle } => {
            let server = account::Server::current()?;
            Ok(account::set_profile(&server, &account::Keychain, &name, &handle)?.view())
        }
        Request::SignOut => {
            let had = account::Keychain.get().is_some();
            let revoked = account::sign_out(&account::Server::current()?, &account::Keychain);
            // Forgotten here either way; said plainly when the server wasn't told.
            let note = (had && !revoked).then_some(account::SIGNED_OUT_HERE);
            Ok(json!({
                "signed_in": account::Keychain.get().is_some(),
                "revoked": revoked,
                "note": note,
            }))
        }
        Request::AccountSummary => {
            let server = account::Server::current()?;
            Ok(match account::summary(&server, &account::Keychain)? {
                Some(a) => a.view(),
                None => json!({ "signed_in": false }),
            })
        }
        Request::ProCheckout => {
            let url = account::checkout(&account::Server::current()?, &account::Keychain)?;
            openvaffel_platform::open_url(&url);
            Ok(json!({ "url": url }))
        }
        Request::BillingPortal => {
            let url = account::billing_portal(&account::Server::current()?, &account::Keychain)?;
            openvaffel_platform::open_url(&url);
            // The link is signed in to the customer's billing: it goes to the browser only.
            Ok(json!({ "opened": true }))
        }
        Request::DeleteAccount => deleted_view(account::delete_account(
            &account::Server::current()?,
            &account::Keychain,
        )),
        Request::UpdateStatus => Ok(crate::update::status()),
        Request::UpdatesSet { auto } => crate::update::set_auto(auto),
        Request::UpdateCheck => crate::update::check_now(),
        Request::UpdateInstall => bail!("update_install is answered by the Helper itself"),
    }
}

/// What deleting the account answers OpenVaffel's window: deleted (signed
/// out here too), or the server's "cancel Pro first" as an answer the page
/// acts on (it offers Manage). Any other failure stays an error to show.
fn deleted_view(r: Result<()>) -> Result<Value> {
    match r {
        Ok(()) => Ok(json!({ "deleted": true, "signed_in": false })),
        Err(e) if account::is_cancel_pro_first(&e) => {
            Ok(json!({ "deleted": false, "cancel_pro_first": true }))
        }
        Err(e) => Err(e),
    }
}

/// The Google or Apple sign-in waiting for the browser, if any: its
/// verifier lives only here, in the Helper's memory.
static OAUTH: Mutex<Option<account::OAuthPending>> = Mutex::new(None);

fn oauth_waiting() -> std::sync::MutexGuard<'static, Option<account::OAuthPending>> {
    OAUTH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What every connection of one running Helper shares.
struct Shared {
    listener: Listener,
    /// What `hello` answers: this program as it was when the Helper started.
    me: HelperId,
    /// When a connection last came or went (seconds), for the idle exit.
    last: AtomicU64,
    /// Connections in flight, counted from the moment one is accepted, so
    /// the Helper can't exit between accepting a caller and counting it.
    busy: AtomicUsize,
    retiring: AtomicBool,
    /// Restart was pressed: what installs the update ends this Helper, so
    /// it starts no more changes.
    updating: AtomicBool,
    /// One change at a time per app.
    locks: Mutex<HashSet<String>>,
}

impl Shared {
    /// Steps aside, once: on a Mac the socket file goes (only if it's still
    /// ours, so a newer Helper's is never removed) and no new caller finds
    /// this Helper; then it exits as soon as nothing is in flight. A Windows
    /// pipe's name can't be handed on while this one holds it, so there it
    /// keeps serving and exits the first time it's idle.
    fn step_aside(self: &Arc<Self>) {
        if self.retiring.swap(true, Ordering::SeqCst) {
            return;
        }
        self.listener.close();
        let me = self.clone();
        // Polled rather than checked here, so callers who connected just
        // before the socket went are still accepted and served.
        std::thread::spawn(move || loop {
            std::thread::sleep(DRAIN_POLL);
            if me.busy.load(Ordering::SeqCst) == 0 {
                std::process::exit(0);
            }
        });
    }
}

/// One connection in flight; it stops counting when dropped, even if its
/// thread panics.
struct InFlight(Arc<Shared>);

impl InFlight {
    fn new(helper: &Arc<Shared>) -> InFlight {
        helper.busy.fetch_add(1, Ordering::SeqCst);
        helper.last.store(now(), Ordering::SeqCst);
        InFlight(helper.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.last.store(now(), Ordering::SeqCst);
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The Helper's own work (bringing apps up to date). It doesn't step aside
/// or exit in the middle of it, but it isn't a use either: an idle Helper
/// still exits on time.
struct OwnWork(Arc<Shared>);

impl OwnWork {
    fn new(helper: &Arc<Shared>) -> OwnWork {
        helper.busy.fetch_add(1, Ordering::SeqCst);
        OwnWork(helper.clone())
    }
}

impl Drop for OwnWork {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Restart, from OpenVaffel's own window: never while this Helper is doing
/// anything else (a change, a refresh, a download), since what installs
/// the update ends it. Once the installer is started, this Helper steps
/// aside, so the new window starts the new one.
fn restart_for_update(helper: &Arc<Shared>, caller: &Caller, stream: &Conn) -> Result<Value> {
    if !matches!(caller, Caller::Manager | Caller::Owner) {
        bail!("not allowed: update_install");
    }
    // No new work from here on. This connection is one; the window's own
    // quick requests (the list, every few seconds) get a moment to finish.
    begin_update(&helper.updating)?;
    let answer = (|| {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while helper.busy.load(Ordering::SeqCst) > 1 {
            if std::time::Instant::now() >= deadline {
                bail!("OpenVaffel is busy. Try again in a moment.");
            }
            std::thread::sleep(DRAIN_POLL);
        }
        crate::update::restart(stream.peer_pid())
    })()
    .inspect_err(|_| helper.updating.store(false, Ordering::SeqCst))?;
    helper.step_aside();
    Ok(answer)
}

/// Raises the updating flag, or fails if a Restart raised it already: the
/// second one leaves the flag (and the first one's install) be.
fn begin_update(updating: &AtomicBool) -> Result<()> {
    if updating.swap(true, Ordering::SeqCst) {
        bail!("OpenVaffel is restarting to update already.");
    }
    Ok(())
}

/// Whether `exe` is the Helper the installed OpenVaffel window names.
fn is_installed_helper(exe: &Path) -> bool {
    manager_record()
        .and_then(|m| m.get("installed")?.as_str().map(PathBuf::from))
        .and_then(|app| openvaffel_platform::read_identity(&app)?.helper)
        .is_some_and(|h| openvaffel_platform::canonical(&h) == openvaffel_platform::canonical(exe))
}

/// The request line, read with a cap (a caller can't make the Helper hold
/// an endless line); None if the caller hung up before sending one, as
/// `Listener::bind` does when it checks whether a Helper runs.
/// How long a caller has to send its request once connected.
const REQUEST_WAIT: Duration = Duration::from_secs(10);

fn read_request(conn: &Conn) -> Result<Option<String>> {
    let mut line = String::new();
    BufReader::new(conn)
        .take(MAX_LINE as u64 + 1)
        .read_line(&mut line)?;
    if line.len() > MAX_LINE {
        bail!("the request is too long");
    }
    Ok((!line.is_empty()).then_some(line))
}

pub fn serve() -> Result<()> {
    // A downloaded OpenVaffel opened from the disk image or a translocated
    // copy never serves: the real Helper keeps running, and its window says
    // to move it.
    let shipped = openvaffel_platform::shipped();
    if shipped
        .as_ref()
        .is_some_and(|s| openvaffel_platform::temporary_place(&s.app))
    {
        bail!(openvaffel_platform::MOVE_TO_APPLICATIONS);
    }
    let listener = match Listener::bind(&paths::root()) {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => bail!("a Helper is already running"),
        r => r.context("opening the Helper's socket")?,
    };
    // Taken once: a rebuild or a reinstall changes the file on disk, not
    // the program this process is running.
    let exe = std::env::current_exe().context("finding the Helper's own program")?;
    let me = HelperId {
        fingerprint: openvaffel_platform::file_fingerprint(&exe).unwrap_or_default(),
        exe,
        pid: std::process::id(),
    };
    // A downloaded OpenVaffel is the manager wherever it is now (moved, or
    // updated in place), before its window's first request is answered.
    if let Some(shipped) = &shipped {
        if let Err(e) = crate::own_shipped(&paths::root(), shipped, false) {
            eprintln!("{e}");
        }
    }
    let helper = Arc::new(Shared {
        listener,
        me,
        last: AtomicU64::new(now()),
        busy: AtomicUsize::new(0),
        retiring: AtomicBool::new(false),
        updating: AtomicBool::new(false),
        locks: Mutex::default(),
    });
    // Aside, so `hello` is answered at once. Then, while it runs, saved apps
    // closed since an update get the new Runner (setup leaves open ones),
    // but only from the Helper the installed OpenVaffel names: one an older
    // app started, or a test build, would point every app at itself.
    {
        let helper = helper.clone();
        std::thread::spawn(move || {
            make::sweep_drafts();
            if !is_installed_helper(&helper.me.exe) {
                return;
            }
            while !helper.retiring.load(Ordering::SeqCst) {
                {
                    let _working = OwnWork::new(&helper);
                    make::refresh_all();
                }
                // Updates to OpenVaffel itself, at most about once a day.
                // Not work the Helper waits for: a download cut off by its
                // exit is tidied away next time.
                crate::update::tick();
                std::thread::sleep(REFRESH_EVERY);
            }
        });
    }
    {
        let helper = helper.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(15));
            if helper.busy.load(Ordering::SeqCst) == 0
                && now().saturating_sub(helper.last.load(Ordering::SeqCst)) > IDLE_EXIT.as_secs()
            {
                helper.step_aside();
                return;
            }
        });
    }
    loop {
        let Ok(stream) = helper.listener.accept() else {
            continue;
        };
        let in_flight = InFlight::new(&helper);
        let helper = helper.clone();
        std::thread::spawn(move || connection(&helper, stream, in_flight));
    }
}

/// Serves one connection: one request, its progress lines, one final line.
fn connection(helper: &Arc<Shared>, stream: Conn, in_flight: InFlight) {
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    // A caller that connects and never asks would hold the Helper busy
    // (no idle exit, no update): its request has REQUEST_WAIT to arrive.
    let read = Arc::new(AtomicBool::new(false));
    if let Some(stop) = stream.stopper() {
        let read = read.clone();
        std::thread::spawn(move || {
            std::thread::sleep(REQUEST_WAIT);
            if !read.load(Ordering::SeqCst) {
                stop.stop();
            }
        });
    }
    let asked = read_request(&stream);
    read.store(true, Ordering::SeqCst);
    let req = match asked {
        Ok(None) => return,
        Ok(Some(line)) => serde_json::from_str::<Value>(&line).context("bad request"),
        Err(e) => Err(e),
    };
    // Who are you, and step aside: answered before asking who's calling, on
    // purpose. Anyone who can reach the socket is this user and could end
    // this process anyway; neither gives them anything else.
    match req.as_ref().ok().and_then(|r| r.get("op")?.as_str()) {
        Some("hello") => {
            let _ = writeln!(out, "{}", json!({ "ok": true, "helper": helper.me }));
            return;
        }
        Some("retire") => {
            let _ = writeln!(out, "{}", json!({ "ok": true }));
            // Asking to step aside isn't work the Helper waits for.
            drop(in_flight);
            helper.step_aside();
            return;
        }
        _ => {}
    }
    // The window going away (closed, or Stop) is noticed on the next
    // line sent, at most a second later, and stops the model call.
    let gone = AtomicBool::new(false);
    let send = |v: Value| {
        if writeln!(&stream, "{v}").is_err() {
            gone.store(true, Ordering::SeqCst);
        }
    };
    let result = (|| -> Result<Value> {
        let caller = identify(&stream)?;
        let req = req?;
        if req.get("op").and_then(Value::as_str) == Some("update_install") {
            return restart_for_update(helper, &caller, &stream);
        }
        let key = req
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let writes = matches!(
            req.get("op").and_then(Value::as_str),
            Some("change" | "undo" | "restore" | "set_icon" | "delete" | "rename" | "publish")
        );
        let locks = || {
            helper
                .locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let starts_work = writes
            || matches!(
                req.get("op").and_then(Value::as_str),
                Some(
                    "make"
                        | "change"
                        | "save_change"
                        | "explore_install"
                        | "share_install"
                        | "publish"
                )
            );
        if starts_work && helper.updating.load(Ordering::SeqCst) {
            bail!("OpenVaffel is restarting to update. Try again in a moment.");
        }
        if writes && !locks().insert(key.clone()) {
            bail!("this app is already being changed");
        }
        // Taken back however `handle` ends, a panic included.
        struct Held<'a>(&'a Mutex<HashSet<String>>, Option<String>);
        impl Drop for Held<'_> {
            fn drop(&mut self) {
                if let Some(k) = self.1.take() {
                    self.0
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&k);
                }
            }
        }
        let _held = Held(&helper.locks, writes.then(|| key.clone()));
        let say = |p: &str| send(json!({ "progress": p }));
        let preview = |h: &str| send(json!({ "preview": h }));
        let stopped = || gone.load(Ordering::SeqCst);
        let thought = |t: &str| send(json!({ "thought": t }));
        handle(
            &caller,
            &req,
            &make::Events {
                say: &say,
                preview: &preview,
                stopped: &stopped,
                thought: &thought,
            },
        )
    })();
    let final_line = match result {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e.to_string() }),
    };
    let _ = writeln!(out, "{final_line}");
    drop(in_flight);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Being told to move is macOS only: App Translocation and the disk
    /// image are where macOS runs a downloaded OpenVaffel.app from. On
    /// Windows nothing is a downloaded OpenVaffel in that sense
    /// (`shipped_in` is None), so every untrusted caller is a stranger.
    #[test]
    fn a_downloaded_openvaffel_in_a_temporary_place_is_told_to_move() {
        let tmp = std::env::temp_dir().join(format!("ov-untrusted-{}", std::process::id()));
        let app = tmp.join("AppTranslocation/0A1B/d/OpenVaffel.app");
        let helpers = app.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app")).unwrap();
        // Not a downloaded OpenVaffel (no Helper): a stranger, wherever it is.
        assert!(untrusted(&app).to_string().contains("is not an app"));
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(
            untrusted(&app).to_string(),
            openvaffel_platform::MOVE_TO_APPLICATIONS
        );
        #[cfg(not(target_os = "macos"))]
        assert!(untrusted(&app).to_string().contains("is not an app"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn requests_are_read_into_their_shapes() {
        let r: Request =
            serde_json::from_value(json!({ "op": "restore", "app": "plants", "version": 3 }))
                .unwrap();
        assert!(matches!(&r, Request::Restore { app, version: 3 } if app == "plants"));
        assert_eq!((r.op(), r.app()), ("restore", Some("plants")));
        // A blank key field means "use the saved one".
        let r: Request = serde_json::from_value(
            json!({ "op": "connect", "provider": "anthropic", "model": "m", "key": "  " }),
        )
        .unwrap();
        let Request::Connect { key, .. } = r else {
            panic!()
        };
        assert_eq!(typed_key(key), None);
        // Spaces and line breaks that came with copying a key are dropped.
        assert_eq!(
            typed_key(Some(" sk-ant-go od\nkey\r\n\t".into())).as_deref(),
            Some("sk-ant-goodkey")
        );
        // A link from the website is read by the Helper, not the window.
        let r: Request = serde_json::from_value(
            json!({ "op": "explore_link", "link": "openvaffel://explore/a" }),
        )
        .unwrap();
        assert_eq!((r.op(), r.app()), ("explore_link", None));
        assert!(!allowed(&Caller::App("a".into()), r.op(), None));
        // Get, with or without a link's words.
        let shown = json!({ "version": 1, "sha256": "ab", "powers": [] });
        let r: Request =
            serde_json::from_value(json!({ "op": "explore_install", "id": "a", "shown": shown }))
                .unwrap();
        assert!(matches!(&r, Request::ExploreInstall { prompt, .. } if prompt.is_empty()));
        // Never without what the sheet showed.
        assert!(
            serde_json::from_value::<Request>(json!({ "op": "explore_install", "id": "a" }))
                .is_err()
        );
        // Missing fields and unknown ops are refused before anything runs.
        assert!(
            serde_json::from_value::<Request>(json!({ "op": "restore", "app": "plants" })).is_err()
        );
        assert!(serde_json::from_value::<Request>(json!({ "op": "format_disk" })).is_err());
    }

    #[test]
    fn the_explore_view_finds_each_listings_installed_copy() {
        let entry = |id: &str| -> explore::Entry {
            serde_json::from_value(json!({ "id": id, "name": id, "tagline": "", "category": "", "maker": "",
                "licence": "MIT", "version": 1, "published": "", "powers": [], "file": "", "sha256": "",
                "size": 0, "icon": "", "screenshot": "" }))
            .unwrap()
        };
        let here = |id: &str, from: &str, installed: bool| -> make::AppInfo {
            serde_json::from_value(
                json!({ "id": id, "name": id, "provider": "", "model": "", "created": 0,
                "installed": installed.then_some("/Applications/x.app"),
                "explore": { "id": from, "version": 1, "sha256": "", "powers": [], "code": "" } }),
            )
            .unwrap()
        };
        // Newest first: the newest installed copy is the one to open; a copy
        // not installed (or from another listing) doesn't count.
        let v = explore_view(
            vec![entry("tally"), entry("oslo-weather")],
            &[
                here("tally-3", "tally", false),
                here("tally-2", "tally", true),
                here("tally", "tally", true),
            ],
        );
        assert_eq!(
            (&v[0]["app"], &v[0]["installed"]),
            (&json!("tally-2"), &json!(true))
        );
        assert_eq!(
            (&v[1]["app"], &v[1]["installed"]),
            (&Value::Null, &json!(false))
        );
        assert_eq!(v[1]["id"], "oslo-weather");
    }

    #[test]
    fn an_app_may_only_change_or_undo_itself() {
        let me = Caller::App("plants".into());
        assert!(allowed(&me, "change", Some("plants")));
        assert!(allowed(&me, "undo", Some("plants")));
        assert!(!allowed(&me, "change", Some("orders")));
        for op in [
            "make",
            "rename",
            "list",
            "open",
            "settings",
            "settings_set",
            "connect",
            "key_remove",
        ] {
            assert!(!allowed(&me, op, Some("plants")), "{op}");
        }
        assert!(allowed(&Caller::Manager, "make", None));
        assert!(allowed(&Caller::Owner, "settings_set", None));
    }

    #[test]
    fn removing_the_key_in_use_switches_to_openvaffel() {
        let mut s = model::Settings {
            provider: "anthropic".into(),
            build_model: "claude-opus-5-5".into(),
            max_tokens: 1000,
            monthly_limit: 20.0,
        };
        // Another key: nothing changes.
        assert!(!off_removed_key(&mut s, "openrouter"));
        assert_eq!(
            (s.provider.as_str(), s.build_model.as_str()),
            ("anthropic", "claude-opus-5-5")
        );
        assert!(off_removed_key(&mut s, "anthropic"));
        assert_eq!(s.provider, account::PROVIDER);
        assert_eq!(s.build_model, account::STANDARD);
        assert_eq!(s.monthly_limit, 20.0);
    }

    #[test]
    fn share_and_reveal_are_requests_only_openvaffels_window_makes() {
        for op in ["share_export", "reveal"] {
            let r: Request = serde_json::from_value(json!({ "op": op, "app": "tea" })).unwrap();
            assert_eq!((r.op(), r.app()), (op, Some("tea")));
            assert!(serde_json::from_value::<Request>(json!({ "op": op })).is_err());
            assert!(allowed(&Caller::Manager, op, Some("tea")));
            // Not even an app sharing itself: that's its own menu's work.
            assert!(!allowed(&Caller::App("tea".into()), op, Some("tea")));
        }
    }

    #[test]
    fn only_openvaffels_window_may_change_an_icon_or_delete() {
        let reqs = [
            json!({ "op": "set_icon", "app": "tea", "file": "/tmp/tea.png" }),
            json!({ "op": "delete", "app": "tea" }),
        ];
        for req in reqs {
            let r: Request = serde_json::from_value(req.clone()).unwrap();
            assert_eq!(
                (r.op(), r.app()),
                (req["op"].as_str().unwrap(), Some("tea"))
            );
            assert!(allowed(&Caller::Manager, r.op(), r.app()), "{req}");
            assert!(allowed(&Caller::Owner, r.op(), r.app()), "{req}");
            // Never an app, not even about itself, nor about another.
            for id in ["tea", "orders"] {
                let app = Caller::App(id.into());
                assert!(!allowed(&app, r.op(), r.app()), "{req} from {id}");
                let say = |_: &str| {};
                let e = handle(&app, &req, &make::Events::lines(&say)).unwrap_err();
                assert_eq!(e.to_string(), format!("not allowed: {}", r.op()));
            }
            // Without the app, refused before anything runs.
            let mut bare = req.clone();
            bare.as_object_mut().unwrap().remove("app");
            assert!(serde_json::from_value::<Request>(bare).is_err(), "{req}");
        }
        assert!(
            serde_json::from_value::<Request>(json!({ "op": "set_icon", "app": "tea" })).is_err()
        );
    }

    #[test]
    fn delete_and_a_new_icon_name_a_saved_app_never_a_path() {
        let say = |_: &str| {};
        for app in [
            "../tea",
            "/Applications/Tea.app",
            ".draft-1",
            "tea/../../x",
            "",
        ] {
            for req in [
                json!({ "op": "delete", "app": app }),
                json!({ "op": "set_icon", "app": app, "file": "/nowhere.png" }),
            ] {
                let e = handle(&Caller::Manager, &req, &make::Events::lines(&say)).unwrap_err();
                assert_eq!(e.to_string(), manage::NOT_AN_APP, "{req}");
            }
        }
    }

    /// An app folder as `make` keeps one, installed at `installed`.
    fn made_app(tag: &str, installed: Option<&Path>) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ov-helper-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(d.join("app")).unwrap();
        std::fs::write(d.join("app/index.html"), "<h1>tea</h1>").unwrap();
        let info = json!({ "id": "tea", "name": "Tea", "provider": "", "model": "m", "created": 0, "installed": installed });
        std::fs::write(d.join("app.json"), info.to_string()).unwrap();
        d
    }

    #[test]
    #[cfg(not(windows))]
    fn share_export_writes_into_the_setups_sharing_folder() {
        let (app, root) = (
            made_app("share", None),
            std::env::temp_dir().join(format!("ov-helper-root-{}", std::process::id())),
        );
        let v = share_export(&app, &root).unwrap();
        let file = PathBuf::from(v["file"].as_str().unwrap());
        assert_eq!(v["revealed"], false);
        assert!(file.starts_with(root.join("sharing")), "{}", file.display());
        assert_eq!(file.file_name().unwrap(), "Tea.vaffel");
        assert!(file.is_file());
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_an_installed_copy_is_shown() {
        let none = made_app("noinst", None);
        let gone = made_app("gone", Some(&none.join("Tea.app")));
        let here = made_app("here", Some(&none.join("app")));
        assert!(installed_copy(&none)
            .unwrap_err()
            .to_string()
            .contains("isn't installed"));
        assert!(installed_copy(&gone).is_err());
        assert_eq!(installed_copy(&here).unwrap(), none.join("app"));
        for d in [none, gone, here] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn publishing_is_a_request_only_openvaffels_window_makes() {
        let publish = json!({ "op": "publish", "app": "tea", "name": "Tea", "tagline": "Steeps",
            "category": "Life", "licence": "MIT" });
        let r: Request = serde_json::from_value(publish.clone()).unwrap();
        assert_eq!((r.op(), r.app()), ("publish", Some("tea")));
        assert!(matches!(&r, Request::Publish { description, .. } if description.is_empty()));
        // Every field but the description is needed.
        for k in ["app", "name", "tagline", "category", "licence"] {
            let mut less = publish.clone();
            less.as_object_mut().unwrap().remove(k);
            assert!(serde_json::from_value::<Request>(less).is_err(), "{k}");
        }
        let mine: Request = serde_json::from_value(json!({ "op": "my_apps" })).unwrap();
        assert_eq!((mine.op(), mine.app()), ("my_apps", None));
        for r in [&r, &mine] {
            assert!(allowed(&Caller::Manager, r.op(), r.app()));
            assert!(allowed(&Caller::Owner, r.op(), r.app()));
            // Not even an app publishing itself.
            assert!(!allowed(&Caller::App("tea".into()), r.op(), r.app()));
            assert!(!allowed(&Caller::App("tea".into()), r.op(), Some("tea")));
        }
        let say = |_: &str| {};
        for req in [publish, json!({ "op": "my_apps" })] {
            let e =
                handle(&Caller::App("tea".into()), &req, &make::Events::lines(&say)).unwrap_err();
            assert_eq!(
                e.to_string(),
                format!("not allowed: {}", req["op"].as_str().unwrap())
            );
        }
    }

    #[test]
    fn key_remove_is_a_request() {
        let r: Request =
            serde_json::from_value(json!({ "op": "key_remove", "provider": "anthropic" })).unwrap();
        assert_eq!(r.op(), "key_remove");
        assert!(serde_json::from_value::<Request>(json!({ "op": "key_remove" })).is_err());
    }

    #[test]
    fn a_sign_in_link_is_taken_only_by_the_sign_in_waiting_for_it() {
        let say = |_: &str| {};
        let finish = |link: String| {
            handle(
                &Caller::Manager,
                &json!({ "op": "oauth_finish", "link": link }),
                &make::Events::lines(&say),
            )
            .unwrap()
        };
        let stopped = |state: &str| format!("openvaffel://signin?error=cancelled&state={state}");
        *oauth_waiting() = None;
        // Nothing waiting: the window is told so.
        assert_eq!(
            finish(stopped("0123456789abcdef")),
            json!({ "waiting": false })
        );
        let server = account::Server::at("https://api.openvaffel.com").unwrap();
        let (pending, url) = account::oauth_begin(&server, "google").unwrap();
        let state = url.rsplit_once("state=").unwrap().1.to_string();
        *oauth_waiting() = Some(pending);
        // Another sign-in's link is ignored, and this one goes on waiting.
        assert_eq!(
            finish(stopped("0123456789abcdef")),
            json!({ "ignored": true })
        );
        assert!(oauth_waiting().is_some());
        // A link that isn't a sign-in link the server makes: ignored too.
        for bad in [
            "openvaffel://explore/x",
            "openvaffel://signin#x",
            "openvaffel://signin?state=short",
        ] {
            assert_eq!(finish(bad.into()), json!({ "ignored": true }), "{bad}");
        }
        assert!(oauth_waiting().is_some());
        // Its own link ends it.
        let v = finish(stopped(&state));
        assert_eq!(v["stopped"], "cancelled");
        assert_eq!(v["message"], "Sign-in was cancelled.");
        assert!(oauth_waiting().is_none());
        // And only once.
        assert_eq!(finish(stopped(&state)), json!({ "waiting": false }));
        // A stop is said for the provider that was asked (no Apple words for Google).
        let (pending, url) = account::oauth_begin(&server, "google").unwrap();
        let state = url.rsplit_once("state=").unwrap().1.to_string();
        *oauth_waiting() = Some(pending);
        let v = finish(format!("openvaffel://signin?error=no_email&state={state}"));
        assert_eq!(v["stopped"], "no_email");
        assert!(v["message"]
            .as_str()
            .unwrap()
            .starts_with("Google didn't share"));
    }

    #[test]
    fn only_openvaffels_window_may_use_the_account() {
        let ops = [
            json!({ "op": "account_status" }),
            json!({ "op": "sign_in_start", "email": "a@b.co" }),
            json!({ "op": "sign_in_verify", "email": "a@b.co", "code": "123456" }),
            json!({ "op": "set_profile", "name": "Ada", "handle": "ada" }),
            json!({ "op": "oauth_providers" }),
            json!({ "op": "oauth_start", "provider": "google" }),
            json!({ "op": "oauth_cancel" }),
            json!({ "op": "oauth_finish", "link": "openvaffel://signin?error=cancelled&state=0123456789abcdef" }),
            json!({ "op": "sign_out" }),
            json!({ "op": "account_summary" }),
            json!({ "op": "pro_checkout" }),
            json!({ "op": "billing_portal" }),
            json!({ "op": "delete_account" }),
            json!({ "op": "update_check" }),
            json!({ "op": "explore_install", "id": "plants", "shown": { "version": 1, "sha256": "ab", "powers": [] } }),
        ];
        let app = Caller::App("plants".into());
        for req in ops {
            let r: Request = serde_json::from_value(req.clone()).unwrap();
            assert_eq!(r.op(), req["op"], "{req}");
            assert!(!allowed(&app, r.op(), r.app()), "{req}");
            assert!(allowed(&Caller::Manager, r.op(), r.app()), "{req}");
            assert!(allowed(&Caller::Owner, r.op(), r.app()), "{req}");
            // Refused before anything runs (no keychain, no server).
            let say = |_: &str| {};
            let e = handle(&app, &req, &make::Events::lines(&say)).unwrap_err();
            assert_eq!(e.to_string(), format!("not allowed: {}", r.op()));
        }
    }

    #[test]
    fn deleting_answers_the_window_deleted_cancel_pro_first_or_the_error() {
        assert_eq!(
            deleted_view(Ok(())).unwrap(),
            json!({ "deleted": true, "signed_in": false })
        );
        let refused = account::Refusal {
            code: account::CANCEL_PRO_FIRST.into(),
            message: "Cancel OpenVaffel Pro first, then delete the account.".into(),
        };
        assert_eq!(
            deleted_view(Err(refused.into())).unwrap(),
            json!({ "deleted": false, "cancel_pro_first": true })
        );
        let down = account::Refusal {
            code: "unreachable".into(),
            message: "Couldn't reach OpenVaffel.".into(),
        };
        assert_eq!(
            deleted_view(Err(down.into())).unwrap_err().to_string(),
            "Couldn't reach OpenVaffel."
        );
    }

    #[test]
    fn a_second_restart_is_refused_and_keeps_the_first_ones_flag() {
        let updating = AtomicBool::new(false);
        begin_update(&updating).unwrap();
        assert!(begin_update(&updating).is_err());
        assert!(updating.load(Ordering::SeqCst));
    }
}
