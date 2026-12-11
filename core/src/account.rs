//! OpenVaffel accounts, the app's side. The server is its own project
//! (the account server's README lists every route and error code).
//!
//! No account is needed to make apps with your own key or a model on this
//! computer. One is needed to get apps from Explore, to build with
//! OpenVaffel's model, to publish, and for Pro.
//!
//! Signing in: an email gets a six-digit code, and the code gets a session.
//! Or Google or Apple, in the system browser (`oauth_begin`, `oauth_redeem`).
//! The session is kept in the OS keychain beside the provider keys (`keys`,
//! item `SESSION_ITEM`), never in a file, a log or a page. It is sent only
//! to the account server (`base_url`), as `Authorization: Bearer`. Only
//! `Keychain` reads it (`keys::get_own`); `keys::get`, which hands out
//! provider keys, refuses the item.
//!
//! On a Mac it is written the way provider keys are, through Apple's
//! `security` tool, so for the moment it is being saved it is in that
//! child process's arguments, visible to other programs running as you
//! (which could read the item from the keychain anyway). Not written with
//! the Security framework (SecItemAdd) on purpose: an item OpenVaffel's own
//! program adds is tied to that program's signature, and every build or
//! update would then ask for the keychain password. A session lasts until
//! it is signed out or ends on the server, and signing out ends it there.

use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::explore::Entry;

/// The account server, unless `OPENVAFFEL_ACCOUNT_URL` names another.
pub const DEFAULT_URL: &str = "https://api.openvaffel.com";

/// OpenVaffel's own model in the provider list: its id, and its `api`.
pub const PROVIDER: &str = "openvaffel";
/// The model tiers the server offers: the standard one, and Pro's best.
pub const STANDARD: &str = "openvaffel";
pub const BEST: &str = "openvaffel-best";

/// The keychain item holding the session. `model::providers` takes no
/// provider by this id, so no provider's key can be read from it.
pub const SESSION_ITEM: &str = "account session";

pub const SIGNED_OUT: &str = "Sign in to use OpenVaffel's model.";
const OUT_FREE: &str = "No credits left for now. Get Pro, or use your own key.";
const OUT_PRO: &str = "No credits left. Use your own key until Pro's credits renew.";
const FREE_CAP: &str = "Free use is at today's limit for everyone. Get Pro, or use your own key.";
pub const PRO_ONLY: &str = "The best model comes with Pro.";
/// Pro's builds still going hold the month's room; one ends in minutes.
const PRO_BUSY: &str = "Too many builds at once. Try again in a few minutes.";
const UNAVAILABLE: &str =
    "OpenVaffel's model isn't answering right now. Try again in a moment, or use your own key.";
const UNREACHABLE: &str = "Couldn't reach OpenVaffel. Check your connection and try again.";
const CODE_SHAPE: &str = "The code is the 6 digits in the email.";
const SLOW: &str = "OpenVaffel's server is slow to answer right now.";
/// How long a look (a GET: the account, the models, the sign-in choices)
/// may take: someone is waiting at Build. Sending (sign-in, publish) keeps
/// the minute.
const LOOK_TIMEOUT: Duration = Duration::from_secs(15);
const UNREADABLE: &str = "OpenVaffel's server sent an answer that couldn't be read.";

/// The account server's address: `OPENVAFFEL_ACCOUNT_URL` if set (checked
/// by `valid_base`), else `DEFAULT_URL`.
pub fn base_url() -> Result<String> {
    match openvaffel_platform::names::var("ACCOUNT_URL") {
        Ok(u) => valid_base(&u),
        Err(_) => Ok(DEFAULT_URL.into()),
    }
}

/// An account server address: `https://host[:port]`, or `http://localhost`
/// or `http://127.0.0.1` (with a port) for a server run on this computer.
/// Only the origin: no path, user, query or fragment. Returned without a
/// final `/`.
pub fn valid_base(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let bad = || {
        anyhow!("The account server's address must be https://host, or http://localhost or http://127.0.0.1 for one on this computer.")
    };
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    let (host, port) = match rest.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    let port_ok = port.is_none_or(|p| {
        p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0)
    });
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let ok = port_ok
        && match scheme {
            "https" => host.len() <= 253 && host.split('.').all(label_ok),
            "http" => host == "localhost" || host == "127.0.0.1",
            _ => false,
        };
    ok.then(|| url.to_string()).ok_or_else(bad)
}

/// A refusal from the account server (or not reaching it), with the
/// server's `code` to act on and a message to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    fn new(code: &str, message: &str) -> Self {
        Refusal {
            code: code.into(),
            message: message.into(),
        }
    }

    /// The server's error answer (`{"error": {"code", "message"}}`) in
    /// plain words. Its messages are written to be shown; one that looks
    /// like anything else is replaced.
    fn from_answer(status: u16, answer: &Value) -> Self {
        let code = answer
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or(if status == 401 { "signed_out" } else { "" });
        let message = match code {
            "signed_out" => "Sign in to OpenVaffel to do this.".to_string(),
            _ => said(answer).unwrap_or_else(|| {
                format!("OpenVaffel's server couldn't do that ({status}). Try again in a moment.")
            }),
        };
        Refusal::new(code, &message)
    }
}

/// The server's message, if it is one plain line.
fn said(answer: &Value) -> Option<String> {
    answer
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty() && m.chars().count() <= 300 && !m.chars().any(char::is_control))
        .map(str::to_string)
}

/// Whether `e` is the server saying the session is gone (or there is none).
pub fn is_signed_out(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refusal>()
        .is_some_and(|r| r.code == "signed_out")
}

/// Where the session is kept. The keychain, except in tests.
pub trait Vault {
    fn get(&self) -> Option<String>;
    fn set(&self, session: &str) -> Result<()>;
    fn remove(&self);
    /// Forgets the session `used` once the server said it ended, only if it
    /// is still the one kept, so a sign-in since then stays (one landing
    /// between this check and the removal could still go: the keychain has
    /// no compare-and-delete).
    fn forget(&self, used: &str) {
        if self.get().as_deref() == Some(used) {
            self.remove();
        }
    }
}

/// The OS keychain, under this setup's own service (`keys::get_own`), in
/// the item for the account server in use (`session_item`).
pub struct Keychain;

impl Vault for Keychain {
    fn get(&self) -> Option<String> {
        crate::keys::get_own(&session_item(&base_url().ok()?)).filter(|s| valid_session(s))
    }
    fn set(&self, session: &str) -> Result<()> {
        crate::keys::set(&session_item(&base_url()?), session)
    }
    fn remove(&self) {
        if let Ok(base) = base_url() {
            crate::keys::remove_own(&session_item(&base))
        }
    }
}

/// The keychain item for a session with the server at `base`. Another server
/// (`OPENVAFFEL_ACCOUNT_URL`, a test or one being built) has an item of its
/// own: OpenVaffel's session is never sent to it, and its "signed out" never
/// forgets OpenVaffel's.
pub fn session_item(base: &str) -> String {
    if base == DEFAULT_URL {
        SESSION_ITEM.into()
    } else {
        format!("{SESSION_ITEM} ({base})")
    }
}

/// A session as the server makes them: 32 bytes as lowercase hex. Anything
/// else is never stored or sent (it could carry a header of its own).
fn valid_session(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The account server.
pub struct Server {
    base: String,
    agent: ureq::Agent,
    look_timeout: Duration,
}

impl Server {
    /// The server at `base_url`.
    pub fn current() -> Result<Server> {
        Server::at(&base_url()?)
    }

    pub fn at(base: &str) -> Result<Server> {
        let base = valid_base(base)?;
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .https_only(base.starts_with("https://"))
            // A session never follows a redirect to some other place.
            .max_redirects(0)
            .build()
            .into();
        Ok(Server {
            base,
            agent,
            look_timeout: LOOK_TIMEOUT,
        })
    }

    /// Where OpenVaffel's model answers (OpenAI-compatible).
    pub fn model_base(&self) -> String {
        format!("{}/v1", self.base)
    }

    /// One call: the answer's JSON, or a `Refusal`. A GET is a look, with
    /// the shorter timeout; POST and PUT send `body` (an empty object if
    /// none); DELETE sends none.
    fn call(
        &self,
        method: Method,
        path: &str,
        session: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let auth = session.map(|s| format!("Bearer {s}"));
        let sent = match method {
            Method::Get | Method::Delete => {
                let mut r = if method == Method::Get {
                    self.agent
                        .get(&url)
                        .config()
                        .timeout_global(Some(self.look_timeout))
                        .build()
                } else {
                    self.agent.delete(&url)
                };
                if let Some(a) = &auth {
                    r = r.header("authorization", a);
                }
                r.call()
            }
            Method::Post | Method::Put => {
                let mut r = if method == Method::Put {
                    self.agent.put(&url)
                } else {
                    self.agent.post(&url)
                };
                if let Some(a) = &auth {
                    r = r.header("authorization", a);
                }
                r.send_json(body.unwrap_or_else(|| json!({})))
            }
        };
        let mut res = sent.map_err(|e| match e {
            ureq::Error::Timeout(_) => Refusal::new("unreachable", SLOW),
            _ => Refusal::new("unreachable", UNREACHABLE),
        })?;
        let status = res.status().as_u16();
        let answer: Value = res.body_mut().read_json().unwrap_or(Value::Null);
        if status == 200 {
            return Ok(answer);
        }
        Err(Refusal::from_answer(status, &answer).into())
    }

    fn post(&self, path: &str, session: Option<&str>, body: Value) -> Result<Value> {
        self.call(Method::Post, path, session, Some(body))
    }

    fn get(&self, path: &str, session: Option<&str>) -> Result<Value> {
        self.call(Method::Get, path, session, None)
    }

    /// Sends a `multipart/form-data` body (`Form`) with the session, with
    /// time for a large file: the answer's JSON (200 or 201), or a `Refusal`.
    fn upload(&self, path: &str, session: &str, form: &Form) -> Result<Value> {
        let sent = self
            .agent
            .post(&format!("{}{path}", self.base))
            .config()
            .timeout_global(Some(UPLOAD_TIMEOUT))
            .build()
            .header("authorization", &format!("Bearer {session}"))
            .header(
                "content-type",
                &format!("multipart/form-data; boundary={}", form.boundary),
            )
            .send(&form.body[..]);
        let mut res = sent.map_err(|e| match e {
            ureq::Error::Timeout(_) => Refusal::new("unreachable", SLOW),
            _ => Refusal::new("unreachable", UNREACHABLE),
        })?;
        let status = res.status().as_u16();
        let answer: Value = res.body_mut().read_json().unwrap_or(Value::Null);
        if status == 200 || status == 201 {
            return Ok(answer);
        }
        Err(Refusal::from_answer(status, &answer).into())
    }
}

/// How long sending an app to the Gallery may take: its file is up to 25 MB.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// A `multipart/form-data` body and the boundary between its parts.
struct Form {
    boundary: String,
    body: Vec<u8>,
}

/// One part of a form: a text field, or a file with its name and type.
enum Part<'a> {
    Text(&'a str, &'a str),
    File(&'a str, &'a str, &'a str, &'a [u8]),
}

impl Form {
    /// The parts, in order, between a random boundary that none of them holds.
    fn new(parts: &[Part]) -> Result<Form> {
        let holds = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
        for _ in 0..4 {
            let boundary = format!("openvaffel-{}", random_token(18)?);
            let mark = format!("--{boundary}");
            let clash = parts.iter().any(|p| match p {
                Part::Text(_, v) => v.contains(&mark),
                Part::File(_, _, _, b) => holds(b, mark.as_bytes()),
            });
            if clash {
                continue;
            }
            let mut body = Vec::new();
            for p in parts {
                body.extend_from_slice(format!("{mark}\r\n").as_bytes());
                match p {
                    Part::Text(name, value) => {
                        body.extend_from_slice(
                            format!("content-disposition: form-data; name=\"{name}\"\r\n\r\n")
                                .as_bytes(),
                        );
                        body.extend_from_slice(value.as_bytes());
                    }
                    Part::File(name, file, kind, bytes) => {
                        body.extend_from_slice(
                            format!("content-disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\ncontent-type: {kind}\r\n\r\n")
                                .as_bytes(),
                        );
                        body.extend_from_slice(bytes);
                    }
                }
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(format!("{mark}--\r\n").as_bytes());
            return Ok(Form { boundary, body });
        }
        Err(anyhow!(
            "This computer couldn't make a secure random number."
        ))
    }
}

/// How a call to the account server asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Get,
    Post,
    Put,
    Delete,
}

/// What the app shows of an account (`GET /v1/account`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub email: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub handle: Option<String>,
    /// "free" or "pro".
    pub plan: String,
    #[serde(default)]
    pub past_due: bool,
    /// Pro set to cancel: when it ends (Unix milliseconds); None while it
    /// renews, and on Free.
    #[serde(default)]
    pub cancels_at: Option<i64>,
    pub left: Left,
    /// Pro's builds this period; None on Free, or from a server from
    /// before Pro counted builds.
    #[serde(default)]
    pub pro_builds: Option<ProBuilds>,
    /// What's left to build with, in credits (1 credit is $0.10 of model
    /// cost). None from a server from before credits; a block that can't
    /// be read is None too, so the window falls back to `left`.
    #[serde(default, deserialize_with = "lenient")]
    pub credits: Option<Credits>,
}

/// Credits as the server counts them (`credits` in `GET /v1/account`).
/// Every part may be missing, so none of it is required, and a part that
/// can't be read is None on its own: an odd date never hides what's left.
/// Amounts are numbers that may have a fraction.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Credits {
    /// Usable now, all pools together, rounded down to 0.1.
    #[serde(default, deserialize_with = "part")]
    pub left: Option<f64>,
    /// Of which today's (Free) or this period's (Pro).
    #[serde(default, deserialize_with = "part")]
    pub plan_left: Option<f64>,
    /// Bought credits, which never expire.
    #[serde(default, deserialize_with = "part")]
    pub topup: Option<f64>,
    /// What each day (Free) or paid period (Pro) adds.
    #[serde(default, deserialize_with = "part")]
    pub per: Option<f64>,
    /// "day" (Free) or "month" (Pro).
    #[serde(default, deserialize_with = "part")]
    pub every: Option<String>,
    /// The most that carries over.
    #[serde(default, deserialize_with = "part")]
    pub max: Option<f64>,
    /// When more come (Unix milliseconds): the next UTC midnight on Free,
    /// the end of the paid period on Pro.
    #[serde(default, deserialize_with = "part")]
    pub renews_at: Option<i64>,
    /// About what a new app costs, in credits, by model tier.
    #[serde(default, deserialize_with = "part")]
    pub new_app: Option<NewApp>,
    /// Pro only: whether a build asking for the best model gets it now.
    #[serde(default, deserialize_with = "part")]
    pub best: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NewApp {
    #[serde(default, deserialize_with = "part")]
    pub standard: Option<f64>,
    #[serde(default, deserialize_with = "part")]
    pub best: Option<f64>,
}

impl Credits {
    /// What's left, when the server said a usable number.
    pub fn left(&self) -> Option<f64> {
        self.left.filter(|l| l.is_finite()).map(|l| l.max(0.0))
    }
}

/// One part of the credits block read if it can be, else None.
fn part<'de, D, T>(d: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

/// An optional part read if it can be: anything else is None rather than
/// an account that can't be read.
fn lenient<'de, D, T>(d: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let v = Value::deserialize(d)?;
    // Only an object: serde would read a list as the fields in order.
    Ok(v.is_object()
        .then(|| serde_json::from_value(v).ok())
        .flatten())
}

/// Credits as people read them: one decimal below 10, whole from 10 up,
/// always rounded down (never more than there is); "1 credit" alone is
/// singular.
pub fn credits_words(n: f64) -> String {
    let n = if n.is_finite() { n.max(0.0) } else { 0.0 };
    let shown = if n >= 10.0 {
        format!("{}", (n + 1e-9).floor())
    } else {
        let t = ((n + 1e-9) * 10.0).floor() / 10.0;
        let s = format!("{t:.1}");
        s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
    };
    if shown == "1" {
        "1 credit".into()
    } else {
        format!("{shown} credits")
    }
}

/// Pro's builds as the server counts them. Each part may be missing (null,
/// or an older server), so none of it is required.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProBuilds {
    /// Builds left this period, of `of`.
    #[serde(default)]
    pub left: Option<i64>,
    #[serde(default)]
    pub of: Option<i64>,
    /// Of those, how many may still use the best model, of `best_of`.
    #[serde(default)]
    pub best_left: Option<i64>,
    #[serde(default)]
    pub best_of: Option<i64>,
    /// The model the next build gets (None once none are left).
    #[serde(default)]
    pub next_model: Option<String>,
    /// When the period ends and its builds come back (Unix milliseconds).
    #[serde(default)]
    pub period_end: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Left {
    /// About how many builds what is left makes, give or take.
    pub builds: Builds,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Builds {
    pub low: u64,
    pub high: u64,
}

impl Summary {
    fn pro(&self) -> bool {
        self.plan == "pro"
    }

    /// "4.3 credits left", from a server that counts credits; else (an
    /// older server) "About 2-4 builds left today", or this month on Pro.
    pub fn left_words(&self) -> String {
        if let Some(n) = self.credits.as_ref().and_then(Credits::left) {
            return format!("{} left", credits_words(n));
        }
        let Builds { low, high } = self.left.builds;
        let when = if self.pro() { "this month" } else { "today" };
        match (low, high) {
            (_, 0) => format!("No builds left {when}"),
            (1, 1) => format!("About 1 build left {when}"),
            (l, h) if l == h => format!("About {l} builds left {when}"),
            (l, h) => format!("About {l}-{h} builds left {when}"),
        }
    }

    /// The account as OpenVaffel's window gets it (never the session).
    pub fn view(&self) -> Value {
        json!({ "signed_in": true, "account": self, "left": self.left_words() })
    }
}

fn summary_in(v: Value) -> Result<Summary> {
    serde_json::from_value(v).map_err(|_| anyhow!(UNREADABLE))
}

/// Signed in, from this computer's point of view: a session is kept.
pub fn signed_in(vault: &dyn Vault) -> bool {
    vault.get().is_some()
}

/// Mails a sign-in code to `email`.
pub fn start(server: &Server, email: &str) -> Result<()> {
    server.post("/v1/auth/start", None, json!({ "email": email.trim() }))?;
    Ok(())
}

/// The code was right: the session is kept, and the account comes back,
/// with whether it was made just now.
pub fn verify(
    server: &Server,
    vault: &dyn Vault,
    email: &str,
    code: &str,
) -> Result<(Summary, bool)> {
    // Only the digits ("381 122" pasted); anything else is never sent, as
    // each try sent counts against the few the server allows.
    let code: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(anyhow!(CODE_SHAPE));
    }
    let v = server.post(
        "/v1/auth/verify",
        None,
        json!({ "email": email.trim(), "code": code }),
    )?;
    keep_session(vault, v)
}

/// Runs `f` with the kept session. None when there is none, or when the
/// server says it has ended (it is then forgotten here too).
fn signed<T>(vault: &dyn Vault, f: impl FnOnce(&str) -> Result<T>) -> Result<Option<T>> {
    let Some(session) = vault.get() else {
        return Ok(None);
    };
    match f(&session) {
        Err(e) if is_signed_out(&e) => {
            vault.forget(&session);
            Ok(None)
        }
        r => r.map(Some),
    }
}

fn need_session<T>(r: Result<Option<T>>) -> Result<T> {
    r?.ok_or_else(|| Refusal::new("signed_out", "Sign in to OpenVaffel to do this.").into())
}

/// The account, or None when signed out.
pub fn summary(server: &Server, vault: &dyn Vault) -> Result<Option<Summary>> {
    signed(vault, |s| summary_in(server.get("/v1/account", Some(s))?))
}

/// Whether apps may be got here: getting one, from the Gallery or from a
/// `.vaffel` file someone sent, needs an account the server still knows.
/// Asked of the server each time, so a deleted or ended account can't.
pub fn may_get(server: &Server, vault: &dyn Vault) -> Result<bool> {
    Ok(summary(server, vault)?.is_some())
}

/// Sets the name, and the handle (once).
pub fn set_profile(
    server: &Server,
    vault: &dyn Vault,
    name: &str,
    handle: &str,
) -> Result<Summary> {
    need_session(signed(vault, |s| {
        let body = json!({ "name": name.trim(), "handle": handle.trim().trim_start_matches('@') });
        summary_in(server.call(Method::Put, "/v1/profile", Some(s), Some(body))?)
    }))
}

/// What signing out says when the server couldn't be told.
pub const SIGNED_OUT_HERE: &str = "Signed out on this computer. We couldn't reach OpenVaffel, so this sign-in stays valid there until it ends.";

/// Ends the session on the server and forgets it here, either way.
/// Returns whether the server ended it (false: it couldn't be reached, or
/// there was no session).
pub fn sign_out(server: &Server, vault: &dyn Vault) -> bool {
    let Some(session) = vault.get() else {
        return false;
    };
    let r = server.post("/v1/auth/signout", Some(&session), json!({}));
    vault.remove();
    match r {
        Ok(_) => true,
        Err(e) => is_signed_out(&e),
    }
}

/// The answer's `url`, if it is one to give the browser: `https://`, of a
/// sane length, with no spaces or control characters.
fn browser_url(v: &Value) -> Result<String> {
    v["url"]
        .as_str()
        .filter(|u| {
            u.starts_with("https://")
                && u.len() <= 2000
                && !u.chars().any(|c| c.is_whitespace() || c.is_control())
        })
        .map(str::to_string)
        .ok_or_else(|| anyhow!(UNREADABLE))
}

/// A Paddle checkout for Pro: its `https://` address, for the browser.
pub fn checkout(server: &Server, vault: &dyn Vault) -> Result<String> {
    need_session(signed(vault, |s| {
        browser_url(&server.post("/v1/checkout", Some(s), json!({}))?)
    }))
}

/// Paddle's customer portal for the account (cancel Pro, change the card,
/// see invoices): its `https://` address, for the browser.
pub fn billing_portal(server: &Server, vault: &dyn Vault) -> Result<String> {
    need_session(signed(vault, |s| {
        browser_url(&server.post("/v1/billing/portal", Some(s), json!({}))?)
    }))
}

/// The server's code for an account that can't be deleted while Pro still
/// renews (`DELETE /v1/account`).
pub const CANCEL_PRO_FIRST: &str = "cancel_pro_first";

/// Deletes the account on the server; once it is gone, its session is
/// forgotten here too. A refusal (Pro still renewing: `CANCEL_PRO_FIRST`)
/// or not reaching the server keeps the session: the account is still
/// there.
pub fn delete_account(server: &Server, vault: &dyn Vault) -> Result<()> {
    need_session(signed(vault, |s| {
        server.call(Method::Delete, "/v1/account", Some(s), None)?;
        vault.forget(s);
        Ok(())
    }))
}

/// Whether `e` is the server refusing to delete the account until Pro is
/// cancelled.
pub fn is_cancel_pro_first(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refusal>()
        .is_some_and(|r| r.code == CANCEL_PRO_FIRST)
}

/// The model tiers this account may use, or None when signed out.
pub fn models(server: &Server, vault: &dyn Vault) -> Result<Option<Vec<String>>> {
    signed(vault, |s| {
        let v = server.get("/v1/models", Some(s))?;
        Ok(v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().map(str::to_string))
            .collect())
    })
}

/// Whether the session's account is on Pro (false if that can't be told).
pub fn is_pro(session: &str) -> bool {
    Server::current()
        .and_then(|s| summary_in(s.get("/v1/account", Some(session))?))
        .is_ok_and(|a| a.pro())
}

/// What Explore's sheet showed when Get was pressed: the version, the
/// file's fingerprint and what it asks for.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Shown {
    pub version: u64,
    pub sha256: String,
    pub powers: Vec<String>,
}

impl Shown {
    /// Whether `e` is what was shown: the same version and file, asking for
    /// nothing more.
    fn covers(&self, e: &Entry) -> bool {
        e.version == self.version
            && e.sha256 == self.sha256
            && e.powers.iter().all(|p| self.powers.contains(p))
    }
}

/// Get pressed in Explore: signed out, nothing happens; signed in, the get
/// is recorded with the server, and the listing it answers with is
/// installed by `install`, unless it isn't what the sheet showed (`Changed`:
/// show it again, so the person sees what they'd get).
pub enum Gate<T> {
    NeedsSignIn,
    Changed(Box<Entry>),
    Done(T),
}

pub fn get_app<T>(
    server: &Server,
    vault: &dyn Vault,
    id: &str,
    shown: Option<&Shown>,
    install: impl FnOnce(&Entry) -> Result<T>,
) -> Result<Gate<T>> {
    let mut body = json!({ "id": id });
    if let Some(s) = shown {
        body["version"] = json!(s.version);
        body["sha256"] = json!(s.sha256);
    }
    let got = signed(vault, |s| server.post("/v1/explore/get", Some(s), body))?;
    let Some(got) = got else {
        return Ok(Gate::NeedsSignIn);
    };
    let entry = serde_json::from_value::<Entry>(got["app"].clone())
        .ok()
        .filter(|e| e.valid() && e.id == id)
        .ok_or_else(|| {
            anyhow!("The Gallery sent a listing that isn't valid, so nothing was installed.")
        })?;
    if shown.is_some_and(|s| !s.covers(&entry)) {
        return Ok(Gate::Changed(Box::new(entry)));
    }
    install(&entry).map(Gate::Done)
}

/// An app as the Gallery's review queue takes it (`POST /v1/apps`): its
/// listing, the `.vaffel` that Share makes, its icon and a screenshot.
#[derive(Debug, Clone)]
pub struct Submission {
    /// The listing's id, which stays the maker's for good.
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub description: String,
    pub category: String,
    pub licence: String,
    /// The Gallery app this one was got from, if any.
    pub remixed_from: Option<String>,
    pub file: Vec<u8>,
    pub icon: String,
    /// PNG or JPEG.
    pub screenshot: Vec<u8>,
}

/// What publishing came to. Signed out, or with no name and @handle yet,
/// nothing was sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Published {
    NeedsSignIn,
    NeedsProfile,
    /// Sent: it waits for review. `submission` is the queue's id for it.
    Waiting {
        app: String,
        submission: String,
    },
}

/// Sends `s` for review. The permissions are left to the server, which
/// reads them from the code.
pub fn publish(server: &Server, vault: &dyn Vault, s: &Submission) -> Result<Published> {
    let sha = openvaffel_platform::sha256(&s.file);
    let shot = if s.screenshot.starts_with(&[0xff, 0xd8, 0xff]) {
        ("shot.jpg", "image/jpeg")
    } else {
        ("shot.png", "image/png")
    };
    let mut parts = vec![
        Part::Text("id", &s.id),
        Part::Text("name", &s.name),
        Part::Text("tagline", &s.tagline),
        Part::Text("description", &s.description),
        Part::Text("category", &s.category),
        Part::Text("licence", &s.licence),
        Part::Text("sha256", &sha),
    ];
    if let Some(r) = &s.remixed_from {
        parts.push(Part::Text("remixed_from", r));
    }
    parts.extend([
        Part::File("file", "app.vaffel", "application/octet-stream", &s.file),
        Part::File("icon", "icon.svg", "image/svg+xml", s.icon.as_bytes()),
        Part::File("screenshot", shot.0, shot.1, &s.screenshot),
    ]);
    let form = Form::new(&parts)?;
    match signed(vault, |session| server.upload("/v1/apps", session, &form)) {
        Ok(None) => Ok(Published::NeedsSignIn),
        Ok(Some(v)) => {
            let text = |k: &str| v[k].as_str().map(str::to_string);
            match (text("app"), text("submission")) {
                (Some(app), Some(submission)) => Ok(Published::Waiting { app, submission }),
                _ => Err(anyhow!(UNREADABLE)),
            }
        }
        Err(e)
            if e.downcast_ref::<Refusal>()
                .is_some_and(|r| r.code == "profile_needed") =>
        {
            Ok(Published::NeedsProfile)
        }
        Err(e) => Err(e),
    }
}

/// The account's own Gallery apps and what it sent (`GET /v1/apps/mine`),
/// or None when signed out.
pub fn my_apps(server: &Server, vault: &dyn Vault) -> Result<Option<Value>> {
    signed(vault, |s| server.get("/v1/apps/mine", Some(s)))
}

/// What the builder says when OpenVaffel's model refuses a call. `pro`
/// tells whether the account is on Pro; it is asked only when it matters.
pub fn model_refusal(status: u16, answer: &Value, pro: impl FnOnce() -> bool) -> String {
    let code = answer
        .pointer("/error/code")
        .and_then(Value::as_str)
        .unwrap_or("");
    match (code, status) {
        ("signed_out", _) | (_, 401) => SIGNED_OUT.into(),
        ("out_of_credits", _) => if pro() { OUT_PRO } else { OUT_FREE }.into(),
        ("free_cap", _) => FREE_CAP.into(),
        ("pro_only", _) => PRO_ONLY.into(),
        ("pro_busy", _) => PRO_BUSY.into(),
        ("model_unavailable", _) | (_, 500..=599) => UNAVAILABLE.into(),
        _ => said(answer).unwrap_or_else(|| format!("OpenVaffel's model answered {status}.")),
    }
}

/// A new id for one build or change. Each of its model calls sends it as
/// `OpenVaffel-Build`, so the server can tell a build already going (which
/// may finish past its budget) from a new one. Random, not secret.
pub fn new_build_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Each RandomState is keyed afresh by the system.
    (0..2)
        .map(|i| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(nanos);
            h.write_u32(std::process::id());
            h.write_u8(i);
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// OpenVaffel's model, as it appears in the provider list. Its address
/// there is only shown: calls go to `Server::current`, and the session is
/// never sent anywhere a provider list could point.
pub fn provider() -> crate::model::Provider {
    crate::model::Provider {
        name: "OpenVaffel".into(),
        base_url: base_url().map(|b| format!("{b}/v1")).unwrap_or_default(),
        key_env: None,
        api: Some(PROVIDER.into()),
        kind: Some(PROVIDER.into()),
        key_url: None,
    }
}

// ---- Signing in with Google or Apple ------------------------------------------
//
// The system browser, never a web view (RFC 8252). `oauth_begin` makes a
// random verifier and state, kept only in this process (the Helper), and
// the address to open: the server's `/v1/oauth/<provider>/start` with the
// verifier's S256 challenge. The server signs the person in with the
// provider and sends the browser on to `openvaffel://signin?code=…&state=…`.
// That link reaches OpenVaffel's window like any other; `oauth_finish` takes
// it only when a sign-in is waiting here and the state is that one's, then
// trades the code and the verifier for a session at `/v1/oauth/redeem`.
// Any page can fire such a link: without the verifier its code is no use,
// and a link with some other state is ignored without ending the sign-in
// that is waiting.

/// The providers the app knows, in the order their buttons show.
pub const OAUTH_PROVIDERS: [&str; 2] = ["google", "apple"];

/// How long a sign-in waits for the browser (the server's flow lasts as long).
pub const OAUTH_WAIT: Duration = Duration::from_secs(10 * 60);

/// A sign-in waiting for the browser to come back.
pub struct OAuthPending {
    provider: &'static str,
    verifier: String,
    state: String,
    started: std::time::Instant,
}

impl OAuthPending {
    /// "google" or "apple".
    pub fn provider(&self) -> &'static str {
        self.provider
    }

    /// Whether `link_state` is this sign-in's, and it hasn't run out.
    pub fn expects(&self, link_state: &str) -> bool {
        !self.expired() && same(self.state.as_bytes(), link_state.as_bytes())
    }

    /// Waited too long: the server has forgotten it too.
    pub fn expired(&self) -> bool {
        self.started.elapsed() >= OAUTH_WAIT
    }
}

/// Compared without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// base64url without padding.
fn b64url(bytes: &[u8]) -> String {
    openvaffel_platform::base64(bytes)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

/// `n` random bytes from the system's secure generator, base64url.
fn random_token(n: usize) -> Result<String> {
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf)
        .map_err(|_| anyhow!("This computer couldn't make a secure random number."))?;
    Ok(b64url(&buf))
}

/// The PKCE S256 challenge of a verifier (RFC 7636).
pub fn s256(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    b64url(&Sha256::digest(verifier.as_bytes()))
}

/// The providers the server has set up. Anything going wrong (an older
/// server, no network) means none: email still works.
pub fn oauth_providers(server: &Server) -> Vec<String> {
    let Ok(v) = server.get("/v1/oauth/providers", None) else {
        return vec![];
    };
    OAUTH_PROVIDERS
        .iter()
        .filter(|p| {
            v["providers"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == **p))
        })
        .map(|p| p.to_string())
        .collect()
}

/// A new sign-in with `provider`: what to keep, and the address for the browser.
pub fn oauth_begin(server: &Server, provider: &str) -> Result<(OAuthPending, String)> {
    let Some(provider) = OAUTH_PROVIDERS.iter().copied().find(|p| *p == provider) else {
        return Err(anyhow!("OpenVaffel can't sign in with {provider}."));
    };
    let verifier = random_token(32)?;
    let state = random_token(24)?;
    let url = format!(
        "{}/v1/oauth/{provider}/start?challenge={}&state={state}",
        server.base,
        s256(&verifier)
    );
    let pending = OAuthPending {
        provider,
        verifier,
        state,
        started: std::time::Instant::now(),
    };
    Ok((pending, url))
}

/// What `openvaffel://signin?…` says.
#[derive(Debug, PartialEq)]
pub enum Returned {
    /// Signed in at the provider: the one-time code to redeem.
    Code { code: String, state: String },
    /// Stopped (`cancelled`, `no_email`, …): `oauth_stopped` says it in words.
    Stopped { error: String, state: String },
}

impl Returned {
    pub fn state(&self) -> &str {
        match self {
            Returned::Code { state, .. } | Returned::Stopped { state, .. } => state,
        }
    }
}

/// Why the server may stop a sign-in, as it names them.
const STOPS: [&str; 7] = [
    "cancelled",
    "no_email",
    "unverified_email",
    "use_email",
    "disposable_email",
    "too_many",
    "failed",
];

/// Whether `s` is base64url and `min..=max` long.
fn b64url_len(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Reads a sign-in link: `openvaffel://signin?code=<43>&state=<16-128>`, or
/// `?error=<known>&state=…`. Its values are base64url or known words, so
/// nothing in them is decoded; anything else (a second `code`, a `#`, `%`)
/// is refused. Other names are ignored.
pub fn parse_signin_link(link: &str) -> Result<Returned> {
    let bad = || anyhow!("this sign-in link isn't one OpenVaffel made");
    let scheme = openvaffel_platform::names::LINK_SCHEME;
    // With or without a `/` before the `?` (some systems add one).
    let query = [
        format!("{scheme}://signin?"),
        format!("{scheme}://signin/?"),
    ]
    .iter()
    .find_map(|prefix| {
        link.get(..prefix.len())
            .filter(|p| p.eq_ignore_ascii_case(prefix) && link.len() <= 1024)
            .map(|_| &link[prefix.len()..])
    })
    .ok_or_else(bad)?;
    let (mut code, mut state, mut error) = (None, None, None);
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').ok_or_else(bad)?;
        let slot = match k {
            "code" => &mut code,
            "state" => &mut state,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(v).is_some() {
            return Err(bad());
        }
    }
    let state = state
        .filter(|s| b64url_len(s, 16, 128))
        .ok_or_else(bad)?
        .to_string();
    match (code, error) {
        (Some(c), None) if b64url_len(c, 43, 43) => Ok(Returned::Code {
            code: c.into(),
            state,
        }),
        (None, Some(e)) if STOPS.contains(&e) => Ok(Returned::Stopped {
            error: e.into(),
            state,
        }),
        _ => Err(bad()),
    }
}

/// A stopped sign-in with `provider` ("google" or "apple") in words.
pub fn oauth_stopped(provider: &str, error: &str) -> &'static str {
    match error {
        "cancelled" => "Sign-in was cancelled.",
        "no_email" if provider == "google" => "Google didn't share an email address. Try again, or continue with email.",
        "no_email" => "Apple didn't share an email address. In your Apple Account settings, stop using Sign in with Apple for OpenVaffel, then try again. Or continue with email.",
        "unverified_email" => "Google hasn't verified that email address. Verify it with Google, or continue with email.",
        "use_email" => "This email already has an account. Continue with email to sign in to it.",
        "disposable_email" => "Throwaway email addresses can't make an account. Use one you keep.",
        "too_many" => "Too many tries. Wait a while and try again.",
        _ => "Signing in didn't work. Try again in a moment.",
    }
}

/// The code came back for `pending`: the session is kept, and the account
/// comes back with whether it was made just now. The caller has checked
/// the link's state with `OAuthPending::expects` and taken the sign-in.
pub fn oauth_redeem(
    server: &Server,
    vault: &dyn Vault,
    pending: OAuthPending,
    code: &str,
) -> Result<(Summary, bool)> {
    let v = server.post(
        "/v1/oauth/redeem",
        None,
        json!({ "code": code, "verifier": pending.verifier }),
    )?;
    keep_session(vault, v)
}

/// A sign-in's answer (`{session, created, account}`): the session is kept,
/// never returned.
fn keep_session(vault: &dyn Vault, v: Value) -> Result<(Summary, bool)> {
    let session = v["session"]
        .as_str()
        .filter(|s| valid_session(s))
        .ok_or_else(|| anyhow!(UNREADABLE))?;
    let account = summary_in(v["account"].clone())?;
    vault.set(session)?;
    Ok((account, v["created"].as_bool().unwrap_or(false)))
}

#[cfg(test)]
pub(crate) mod test_server {
    //! A tiny HTTP server for tests: answers each connection with the next
    //! canned answer and reports what it was sent.

    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[derive(Debug, Clone)]
    pub struct Seen {
        pub method: String,
        pub path: String,
        /// Header names in lowercase.
        pub headers: Vec<(String, String)>,
        pub body: String,
        /// The body as it came, byte for byte.
        pub raw: Vec<u8>,
    }

    impl Seen {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }
    }

    /// Serves `answers` (status, content type, body) in order; returns the
    /// base address and what each request was.
    pub fn serve(answers: Vec<(u16, &'static str, String)>) -> (String, mpsc::Receiver<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for (status, kind, body) in answers {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let mut headers = vec![];
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
                    }
                }
                let len: usize = headers
                    .iter()
                    .find(|(k, _)| k == "content-length")
                    .and_then(|(_, v)| v.parse().ok())
                    .unwrap_or(0);
                let mut buf = vec![0; len];
                r.read_exact(&mut buf).unwrap();
                let _ = tx.send(Seen {
                    method,
                    path,
                    headers,
                    body: String::from_utf8_lossy(&buf).into_owned(),
                    raw: buf,
                });
                let mut w = stream;
                let _ = write!(
                    w,
                    "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base, rx)
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::serve;
    use super::*;
    use std::cell::RefCell;

    /// A vault in memory.
    #[derive(Default)]
    struct Memory(RefCell<Option<String>>);

    impl Vault for Memory {
        fn get(&self) -> Option<String> {
            self.0.borrow().clone()
        }
        fn set(&self, s: &str) -> Result<()> {
            *self.0.borrow_mut() = Some(s.into());
            Ok(())
        }
        fn remove(&self) {
            *self.0.borrow_mut() = None;
        }
    }

    const SESSION: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn signed_in_vault() -> Memory {
        Memory(RefCell::new(Some(SESSION.into())))
    }

    fn json_answer(v: Value) -> (u16, &'static str, String) {
        (200, "application/json", v.to_string())
    }

    fn refusal(status: u16, code: &str, message: &str) -> (u16, &'static str, String) {
        (
            status,
            "application/json",
            json!({ "error": { "code": code, "message": message } }).to_string(),
        )
    }

    fn account(handle: Option<&str>) -> Value {
        json!({ "email": "a@b.co", "handle": handle, "name": handle.map(|_| "Ada"), "admin": false, "plan": "free",
                "pro_until": null, "cancels_at": null, "past_due": false,
                "left": { "usd": { "month": 0, "today": 0.2, "starter": 0.6, "total": 0.8 }, "builds": { "low": 4, "high": 5 } } })
    }

    fn listing(id: &str) -> Value {
        json!({ "id": id, "name": "Tally", "tagline": "Counts", "category": "Tools", "maker": "Ada (@ada)",
                "licence": "MIT", "version": 2, "published": "2026-12-01", "powers": [],
                "file": format!("apps/{id}/2.vaffel"), "sha256": "a".repeat(64), "size": 10,
                "icon": format!("apps/{id}/icon.svg"), "screenshot": format!("apps/{id}/shot.png") })
    }

    #[test]
    fn only_https_or_this_computer() {
        for (yes, want) in [
            ("https://api.openvaffel.com", "https://api.openvaffel.com"),
            ("https://api.openvaffel.com/", "https://api.openvaffel.com"),
            ("https://example.org:8443", "https://example.org:8443"),
            ("http://localhost:8787", "http://localhost:8787"),
            ("http://127.0.0.1:8787/", "http://127.0.0.1:8787"),
            ("http://localhost", "http://localhost"),
        ] {
            assert_eq!(valid_base(yes).unwrap(), want, "{yes}");
        }
        for no in [
            "http://api.openvaffel.com",
            "http://localhost.evil.com",
            "http://127.0.0.1.nip.io",
            "http://192.168.1.2:8787",
            "http://[::1]:8787",
            "https://api.openvaffel.com/v1",
            "https://user@api.openvaffel.com",
            "https://api.openvaffel.com?x=1",
            "https://api.openvaffel.com#x",
            "https://api.openvaffel.com:",
            "https://api.openvaffel.com:12ab",
            "https://api.openvaffel.com:0",
            "https://api.openvaffel.com:65536",
            "https://api.openvaffel.com:+443",
            "https://api..openvaffel.com",
            "https://-api.openvaffel.com",
            "https://",
            "HTTPS://api.openvaffel.com",
            "ftp://localhost",
            "api.openvaffel.com",
            "https://evil.com\\@api.openvaffel.com",
        ] {
            assert!(valid_base(no).is_err(), "{no}");
        }
    }

    #[test]
    fn signing_in_keeps_the_session_and_never_returns_it() {
        let (base, seen) = serve(vec![
            json_answer(json!({ "sent": true })),
            json_answer(json!({ "session": SESSION, "created": true, "account": account(None) })),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = Memory::default();
        start(&server, " a@b.co ").unwrap();
        let r = seen.recv().unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str()),
            ("POST", "/v1/auth/start")
        );
        assert_eq!(
            serde_json::from_str::<Value>(&r.body).unwrap(),
            json!({ "email": "a@b.co" })
        );
        let (a, created) = verify(&server, &vault, "a@b.co", "123456").unwrap();
        assert!(created);
        assert_eq!(a.handle, None);
        assert_eq!(vault.get().as_deref(), Some(SESSION));
        // What the window gets has no session in it.
        assert!(!a.view().to_string().contains(SESSION));
        assert_eq!(a.view()["left"], "About 4-5 builds left today");
    }

    /// A code that isn't 6 digits never reaches the server (each try counts there).
    #[test]
    fn only_a_six_digit_code_is_sent() {
        let answer = json!({ "session": SESSION, "created": false, "account": account(None) });
        let (base, seen) = serve(vec![json_answer(answer)]);
        let server = Server::at(&base).unwrap();
        let vault = Memory::default();
        for bad in ["12345", "abcdef", "1234567", "12 34 5", ""] {
            let e = verify(&server, &vault, "a@b.co", bad).unwrap_err();
            assert_eq!(e.to_string(), CODE_SHAPE, "{bad}");
        }
        assert!(seen.try_recv().is_err());
        // Pasted with a space or a dash: the digits are sent.
        verify(&server, &vault, "a@b.co", " 381 122 ").unwrap();
        let r = seen.recv().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&r.body).unwrap()["code"],
            "381122"
        );
    }

    #[test]
    fn a_strange_session_is_never_kept() {
        let (base, _seen) = serve(vec![json_answer(
            json!({ "session": "abc\r\nx-evil: 1", "created": false, "account": account(Some("ada")) }),
        )]);
        let vault = Memory::default();
        assert!(verify(&Server::at(&base).unwrap(), &vault, "a@b.co", "123456").is_err());
        assert_eq!(vault.get(), None);
    }

    #[test]
    fn a_wrong_code_says_so_in_the_servers_words() {
        let (base, _seen) = serve(vec![refusal(
            400,
            "wrong_code",
            "That code isn't right. Check the email and try again.",
        )]);
        let vault = Memory::default();
        let e = verify(&Server::at(&base).unwrap(), &vault, "a@b.co", "000000").unwrap_err();
        let r = e.downcast_ref::<Refusal>().unwrap();
        assert_eq!(r.code, "wrong_code");
        assert_eq!(
            e.to_string(),
            "That code isn't right. Check the email and try again."
        );
        assert_eq!(vault.get(), None);
    }

    #[test]
    fn errors_are_plain_words() {
        // A message that isn't one plain line is replaced.
        let r = Refusal::from_answer(400, &json!({ "error": { "code": "x", "message": "a\nb" } }));
        assert_eq!(
            r.message,
            "OpenVaffel's server couldn't do that (400). Try again in a moment."
        );
        // No body at all, 401: signed out.
        assert_eq!(Refusal::from_answer(401, &Value::Null).code, "signed_out");
        // Not reaching the server.
        let server = Server::at("http://127.0.0.1:1").unwrap();
        let e = start(&server, "a@b.co").unwrap_err();
        assert_eq!(e.to_string(), UNREACHABLE);
    }

    #[test]
    fn the_models_refusals_say_what_to_do() {
        let err = |code: &str| json!({ "error": { "code": code, "message": "provider text" } });
        let never = || panic!("asked about Pro for nothing");
        assert_eq!(model_refusal(401, &err("signed_out"), never), SIGNED_OUT);
        assert_eq!(model_refusal(401, &Value::Null, never), SIGNED_OUT);
        assert_eq!(
            model_refusal(402, &err("out_of_credits"), || false),
            OUT_FREE
        );
        assert_eq!(model_refusal(402, &err("out_of_credits"), || true), OUT_PRO);
        assert_eq!(model_refusal(402, &err("free_cap"), never), FREE_CAP);
        assert!(FREE_CAP.contains("today"));
        assert_eq!(model_refusal(403, &err("pro_only"), never), PRO_ONLY);
        assert_eq!(model_refusal(429, &err("pro_busy"), never), PRO_BUSY);
        assert_eq!(
            model_refusal(502, &err("model_unavailable"), never),
            UNAVAILABLE
        );
        assert_eq!(model_refusal(500, &Value::Null, never), UNAVAILABLE);
        assert_eq!(
            model_refusal(400, &err("bad_request"), never),
            "provider text"
        );
        // No em dashes in anything shown.
        for m in [
            SIGNED_OUT,
            OUT_FREE,
            OUT_PRO,
            FREE_CAP,
            PRO_ONLY,
            PRO_BUSY,
            UNAVAILABLE,
            UNREACHABLE,
            UNREADABLE,
        ] {
            assert!(!m.contains('\u{2014}'), "{m}");
        }
    }

    #[test]
    fn signed_in_calls_send_the_session_and_forget_an_ended_one() {
        let (base, seen) = serve(vec![
            json_answer(account(Some("ada"))),
            refusal(401, "signed_out", "Sign in to OpenVaffel to do this."),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        let a = summary(&server, &vault).unwrap().unwrap();
        assert_eq!(a.handle.as_deref(), Some("ada"));
        let r = seen.recv().unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("GET", "/v1/account"));
        assert_eq!(
            r.header("authorization"),
            Some(format!("Bearer {SESSION}").as_str())
        );
        // The server ended it: signed out here too.
        assert_eq!(summary(&server, &vault).unwrap(), None);
        assert_eq!(vault.get(), None);
        // With no session, nothing is asked.
        assert_eq!(summary(&server, &vault).unwrap(), None);
    }

    #[test]
    fn getting_an_app_needs_an_account_the_server_still_knows() {
        // Signed out: no, and the server isn't asked.
        let (base, seen) = serve(vec![]);
        let server = Server::at(&base).unwrap();
        assert!(!may_get(&server, &Memory::default()).unwrap());
        assert!(seen.try_recv().is_err());
        // Signed in: asked each time; an ended session is a no, and forgotten.
        let (base, seen) = serve(vec![
            json_answer(account(Some("ada"))),
            refusal(401, "signed_out", "Sign in to OpenVaffel to do this."),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        assert!(may_get(&server, &vault).unwrap());
        assert_eq!(seen.recv().unwrap().path, "/v1/account");
        assert!(!may_get(&server, &vault).unwrap());
        assert_eq!(vault.get(), None);
        // The server can't be reached: an error, never a yes.
        let server = Server::at("http://127.0.0.1:9").unwrap();
        assert!(may_get(&server, &signed_in_vault()).is_err());
    }

    /// A session the server ended is forgotten only while it is still the
    /// one kept: a sign-in made meanwhile stays.
    #[test]
    fn an_ended_session_never_takes_a_newer_one_with_it() {
        const NEWER: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let vault = signed_in_vault();
        let r: Result<Option<()>> = signed(&vault, |_| {
            vault.set(NEWER).unwrap();
            Err(Refusal::new("signed_out", "Sign in to OpenVaffel to do this.").into())
        });
        assert_eq!(r.unwrap(), None);
        assert_eq!(vault.get().as_deref(), Some(NEWER));
        vault.forget(SESSION);
        assert_eq!(vault.get().as_deref(), Some(NEWER));
        vault.forget(NEWER);
        assert_eq!(vault.get(), None);
    }

    /// `keys::get` (any provider's key) never hands out the session.
    #[test]
    fn the_session_is_no_providers_key() {
        assert_eq!(crate::keys::get(SESSION_ITEM), None);
        assert_eq!(
            crate::keys::get(&session_item("http://127.0.0.1:8797")),
            None
        );
    }

    /// OpenVaffel's session stays with OpenVaffel's server.
    #[test]
    fn another_server_keeps_its_own_session() {
        assert_eq!(session_item(DEFAULT_URL), SESSION_ITEM);
        assert_eq!(
            session_item(&valid_base("https://api.openvaffel.com/").unwrap()),
            SESSION_ITEM
        );
        let local = session_item(&valid_base("http://127.0.0.1:8797").unwrap());
        assert_eq!(local, "account session (http://127.0.0.1:8797)");
        assert_ne!(session_item("https://staging.example"), SESSION_ITEM);
    }

    #[test]
    fn the_profile_drops_a_leading_at() {
        let (base, seen) = serve(vec![json_answer(account(Some("ada")))]);
        let a = set_profile(
            &Server::at(&base).unwrap(),
            &signed_in_vault(),
            " Ada ",
            "@ada",
        )
        .unwrap();
        assert_eq!(a.name.as_deref(), Some("Ada"));
        let r = seen.recv().unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("PUT", "/v1/profile"));
        assert_eq!(
            serde_json::from_str::<Value>(&r.body).unwrap(),
            json!({ "name": "Ada", "handle": "ada" })
        );
    }

    #[test]
    fn signing_out_ends_the_session_and_forgets_it_even_offline() {
        let (base, seen) = serve(vec![json_answer(json!({ "ok": true }))]);
        let vault = signed_in_vault();
        assert!(sign_out(&Server::at(&base).unwrap(), &vault));
        assert_eq!(seen.recv().unwrap().path, "/v1/auth/signout");
        assert_eq!(vault.get(), None);
        let vault = signed_in_vault();
        assert!(!sign_out(
            &Server::at("http://127.0.0.1:1").unwrap(),
            &vault
        ));
        assert_eq!(vault.get(), None);
    }

    #[test]
    fn checkout_gives_only_an_https_address() {
        let (base, _seen) = serve(vec![
            json_answer(json!({ "url": "https://pay.paddle.io/x?_ptxn=1" })),
            json_answer(json!({ "url": "javascript:alert(1)" })),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        assert_eq!(
            checkout(&server, &vault).unwrap(),
            "https://pay.paddle.io/x?_ptxn=1"
        );
        assert!(checkout(&server, &vault).is_err());
        assert!(checkout(&server, &Memory::default()).is_err());
    }

    #[test]
    fn the_billing_portal_is_asked_with_the_session_and_gives_only_an_https_address() {
        let (base, seen) = serve(vec![
            json_answer(json!({ "url": "https://customer-portal.paddle.com/cpl_1?token=t" })),
            json_answer(json!({ "url": "http://customer-portal.paddle.com/cpl_1" })),
            json_answer(json!({ "url": "https://x.test/a b" })),
            refusal(
                404,
                "no_subscription",
                "This account has no Pro subscription to manage.",
            ),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        assert_eq!(
            billing_portal(&server, &vault).unwrap(),
            "https://customer-portal.paddle.com/cpl_1?token=t"
        );
        let r = seen.recv().unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str()),
            ("POST", "/v1/billing/portal")
        );
        assert_eq!(
            r.header("authorization"),
            Some(format!("Bearer {SESSION}").as_str())
        );
        assert!(billing_portal(&server, &vault).is_err());
        assert!(billing_portal(&server, &vault).is_err());
        let e = billing_portal(&server, &vault).unwrap_err();
        assert_eq!(
            e.to_string(),
            "This account has no Pro subscription to manage."
        );
        // A refusal keeps the session.
        assert_eq!(vault.get().as_deref(), Some(SESSION));
        // Signed out: nothing is asked.
        let e = billing_portal(
            &Server::at("http://127.0.0.1:1").unwrap(),
            &Memory::default(),
        )
        .unwrap_err();
        assert!(is_signed_out(&e));
    }

    #[test]
    fn deleting_the_account_forgets_the_session_only_once_it_is_gone() {
        let (base, seen) = serve(vec![
            refusal(
                409,
                CANCEL_PRO_FIRST,
                "Cancel OpenVaffel Pro first, then delete the account.",
            ),
            (500, "text/plain", "down".into()),
            json_answer(json!({ "ok": true })),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        // Pro still renews: refused, said so, and still signed in.
        let e = delete_account(&server, &vault).unwrap_err();
        assert!(is_cancel_pro_first(&e));
        assert_eq!(vault.get().as_deref(), Some(SESSION));
        let r = seen.recv().unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str()),
            ("DELETE", "/v1/account")
        );
        assert_eq!(
            r.header("authorization"),
            Some(format!("Bearer {SESSION}").as_str())
        );
        assert_eq!(r.body, "");
        // The server failing: not deleted, not that refusal, still signed in.
        let e = delete_account(&server, &vault).unwrap_err();
        assert!(!is_cancel_pro_first(&e));
        assert_eq!(vault.get().as_deref(), Some(SESSION));
        // Deleted: the session goes here too.
        delete_account(&server, &vault).unwrap();
        assert_eq!(vault.get(), None);
    }

    #[test]
    fn deleting_with_the_server_out_of_reach_keeps_the_session() {
        let vault = signed_in_vault();
        let e = delete_account(&Server::at("http://127.0.0.1:1").unwrap(), &vault).unwrap_err();
        assert!(!is_cancel_pro_first(&e));
        assert_eq!(vault.get().as_deref(), Some(SESSION));
    }

    #[test]
    fn deleting_a_session_the_server_already_ended_signs_out_here_and_asks_to_sign_in() {
        let (base, _seen) = serve(vec![refusal(401, "signed_out", "Sign in.")]);
        let vault = signed_in_vault();
        let e = delete_account(&Server::at(&base).unwrap(), &vault).unwrap_err();
        assert!(is_signed_out(&e));
        assert_eq!(vault.get(), None);
        // With no session, nothing is asked.
        let e = delete_account(&Server::at("http://127.0.0.1:1").unwrap(), &vault).unwrap_err();
        assert!(is_signed_out(&e));
    }

    #[test]
    fn the_summary_says_when_a_cancelled_pro_ends() {
        let mut v = account(None);
        assert_eq!(summary_in(v.clone()).unwrap().cancels_at, None);
        v["plan"] = json!("pro");
        v["cancels_at"] = json!(1_767_916_800_000_i64);
        let a = summary_in(v).unwrap();
        assert_eq!(a.cancels_at, Some(1_767_916_800_000));
        assert_eq!(
            a.view()["account"]["cancels_at"],
            json!(1_767_916_800_000_i64)
        );
        // An older server that doesn't send it: None.
        let mut old = account(None);
        old.as_object_mut().unwrap().remove("cancels_at");
        assert_eq!(summary_in(old).unwrap().cancels_at, None);
    }

    #[test]
    fn get_needs_an_account_then_records_the_get_and_installs_its_listing() {
        // Signed out: nothing is asked, nothing installed.
        let server = Server::at("http://127.0.0.1:1").unwrap();
        let r = get_app(
            &server,
            &Memory::default(),
            "tally",
            None,
            |_| -> Result<()> { panic!("installed") },
        )
        .unwrap();
        assert!(matches!(r, Gate::NeedsSignIn));

        let (base, seen) = serve(vec![
            json_answer(
                json!({ "app": listing("tally"), "file_url": "x", "icon_url": "x", "screenshot_url": "x" }),
            ),
            refusal(401, "signed_out", "Sign in to OpenVaffel to do this."),
            json_answer(json!({ "app": listing("other") })),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        let r = get_app(&server, &vault, "tally", None, |e| Ok(e.clone())).unwrap();
        let Gate::Done(e) = r else {
            panic!("not installed")
        };
        assert_eq!((e.id.as_str(), e.version), ("tally", 2));
        let s = seen.recv().unwrap();
        assert_eq!(
            (s.method.as_str(), s.path.as_str()),
            ("POST", "/v1/explore/get")
        );
        assert_eq!(
            s.header("authorization"),
            Some(format!("Bearer {SESSION}").as_str())
        );
        assert_eq!(
            serde_json::from_str::<Value>(&s.body).unwrap(),
            json!({ "id": "tally" })
        );
        // An ended session: sign in again.
        let r = get_app(&server, &vault, "tally", None, |_| -> Result<()> {
            panic!("installed")
        })
        .unwrap();
        assert!(matches!(r, Gate::NeedsSignIn));
        // A listing for another app is never installed.
        let r = get_app(
            &server,
            &signed_in_vault(),
            "tally",
            None,
            |_| -> Result<()> { panic!("installed") },
        );
        assert!(r.is_err());
    }

    /// Get sends what the sheet showed, and installs only that: a newer
    /// version, another file or more powers come back to be shown again.
    #[test]
    fn get_installs_only_what_the_sheet_showed() {
        let answer = |change: &dyn Fn(&mut Value)| {
            let mut app = listing("tally");
            change(&mut app);
            json_answer(json!({ "app": app }))
        };
        let (base, seen) = serve(vec![
            answer(&|_| {}),
            answer(&|a| {
                a["version"] = json!(3);
                a["file"] = json!("apps/tally/3.vaffel");
            }),
            answer(&|a| a["sha256"] = json!("b".repeat(64))),
            answer(&|a| a["powers"] = json!(["internet", "folder"])),
            answer(&|a| a["powers"] = json!(["internet"])),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        let shown = Shown {
            version: 2,
            sha256: "a".repeat(64),
            powers: vec!["internet".into()],
        };
        let get = || get_app(&server, &vault, "tally", Some(&shown), |e| Ok(e.clone())).unwrap();
        assert!(matches!(get(), Gate::Done(_)));
        assert_eq!(
            serde_json::from_str::<Value>(&seen.recv().unwrap().body).unwrap(),
            json!({ "id": "tally", "version": 2, "sha256": "a".repeat(64) })
        );
        for want in [3, 2, 2] {
            let Gate::Changed(e) = get() else {
                panic!("installed a listing that wasn't shown")
            };
            assert_eq!(e.version, want);
        }
        // Fewer powers than shown is still what was shown.
        assert!(matches!(get(), Gate::Done(_)));
    }

    #[test]
    fn builds_left_in_words() {
        let mut a: Summary = serde_json::from_value(account(Some("ada"))).unwrap();
        a.left.builds = Builds { low: 0, high: 0 };
        assert_eq!(a.left_words(), "No builds left today");
        a.left.builds = Builds { low: 1, high: 1 };
        assert_eq!(a.left_words(), "About 1 build left today");
        a.plan = "pro".into();
        a.left.builds = Builds { low: 40, high: 50 };
        assert_eq!(a.left_words(), "About 40-50 builds left this month");
    }

    /// A server that takes the connection and never answers: a look gives
    /// up with plain words instead of a minute's silence.
    #[test]
    fn a_slow_server_is_said_plainly_and_soon() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let held = std::thread::spawn(move || {
            let held: Vec<_> = (0..2).filter_map(|_| listener.accept().ok()).collect();
            std::thread::sleep(Duration::from_secs(2));
            drop(held);
        });
        let mut server = Server::at(&base).unwrap();
        assert_eq!(server.look_timeout, LOOK_TIMEOUT);
        assert!(LOOK_TIMEOUT <= Duration::from_secs(15));
        server.look_timeout = Duration::from_millis(300);
        let vault = signed_in_vault();
        let t = std::time::Instant::now();
        let e = summary(&server, &vault).unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(e.to_string(), SLOW);
        // Still signed in: slow is not signed out.
        assert!(vault.get().is_some());
        assert!(oauth_providers(&server).is_empty());
        held.join().unwrap();
    }

    #[test]
    fn pro_builds_are_read_whole_partly_or_not_at_all() {
        // Free, and a server from before Pro counted builds: none.
        let mut v = account(Some("ada"));
        let a: Summary = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(a.pro_builds, None);
        v["pro_builds"] = Value::Null;
        assert_eq!(summary_in(v.clone()).unwrap().pro_builds, None);
        // Pro, all of it: passed on to the window as it came.
        v["plan"] = json!("pro");
        v["pro_builds"] = json!({ "left": 12, "of": 30, "best_left": 3, "best_of": 5,
            "next_model": "openvaffel-best", "period_end": 1_767_225_600_000u64 });
        let a = summary_in(v.clone()).unwrap();
        let p = a.pro_builds.clone().unwrap();
        assert_eq!(
            (p.left, p.of, p.best_left, p.best_of),
            (Some(12), Some(30), Some(3), Some(5))
        );
        assert_eq!(p.period_end, Some(1_767_225_600_000));
        assert_eq!(a.view()["account"]["pro_builds"]["best_of"], json!(5));
        // Nulls and gaps don't make the account unreadable.
        v["pro_builds"] = json!({ "left": 0, "of": 30, "next_model": null, "period_end": null });
        let p = summary_in(v).unwrap().pro_builds.unwrap();
        assert_eq!((p.left, p.best_left, p.next_model), (Some(0), None, None));
    }

    #[test]
    fn credits_are_read_whole_partly_or_not_at_all() {
        // A server from before credits: none, and the words count builds.
        let mut v = account(Some("ada"));
        let a = summary_in(v.clone()).unwrap();
        assert_eq!(a.credits, None);
        assert_eq!(a.view()["account"]["credits"], Value::Null);
        assert_eq!(a.left_words(), "About 4-5 builds left today");
        v["credits"] = Value::Null;
        assert_eq!(summary_in(v.clone()).unwrap().credits, None);

        // All of it, as the contract has it: passed on to the window as it came.
        v["credits"] = json!({ "left": 4.3, "plan_left": 4.3, "topup": 0, "per": 5, "every": "day",
            "max": 30, "renews_at": 1_797_000_000_000u64, "new_app": { "standard": 5, "best": 20 } });
        let a = summary_in(v.clone()).unwrap();
        let c = a.credits.clone().unwrap();
        assert_eq!(
            (c.left, c.plan_left, c.topup, c.per, c.max),
            (Some(4.3), Some(4.3), Some(0.0), Some(5.0), Some(30.0))
        );
        assert_eq!(c.every.as_deref(), Some("day"));
        assert_eq!(c.renews_at, Some(1_797_000_000_000));
        assert_eq!(c.new_app.as_ref().unwrap().best, Some(20.0));
        assert_eq!(c.best, None);
        assert_eq!(a.view()["account"]["credits"]["left"], json!(4.3));
        assert_eq!(a.view()["account"]["credits"]["per"], json!(5.0));
        assert_eq!(a.view()["left"], "4.3 credits left");

        // Pro, with only some of it: the rest is None.
        v["plan"] = json!("pro");
        v["credits"] = json!({ "left": 82.7, "every": "month", "best": true, "renews_at": null });
        let a = summary_in(v.clone()).unwrap();
        let c = a.credits.clone().unwrap();
        assert_eq!(
            (c.left, c.best, c.per, c.renews_at),
            (Some(82.7), Some(true), None, None)
        );
        assert_eq!(a.left_words(), "82 credits left");

        // Something unreadable in the block never makes the account unreadable:
        // the block goes, and the words fall back to builds.
        for odd in [json!("lots"), json!([1, 2]), json!(7)] {
            v["credits"] = odd.clone();
            let a = summary_in(v.clone()).unwrap_or_else(|_| panic!("{odd}"));
            assert_eq!(a.credits, None, "{odd}");
            assert_eq!(a.left_words(), "About 4-5 builds left this month");
        }
        // One odd part is None on its own; the rest stays.
        v["credits"] = json!({ "left": 12.5, "every": 5, "renews_at": 1.797e12, "per": "100",
            "new_app": { "standard": "five", "best": 20 } });
        let c = summary_in(v.clone()).unwrap().credits.unwrap();
        assert_eq!(
            (c.left, c.every, c.renews_at, c.per),
            (Some(12.5), None, None, None)
        );
        assert_eq!(
            c.new_app.unwrap(),
            NewApp {
                standard: None,
                best: Some(20.0)
            }
        );
        // A left that isn't a number: no count, and the words fall back to builds.
        v["credits"] = json!({ "left": "4.3", "per": 100 });
        let a = summary_in(v.clone()).unwrap();
        assert_eq!(a.credits.as_ref().and_then(Credits::left), None);
        assert_eq!(a.left_words(), "About 4-5 builds left this month");
        // A block without a number left counts as no count.
        v["credits"] = json!({ "per": 100 });
        let a = summary_in(v).unwrap();
        assert_eq!(a.credits.as_ref().and_then(Credits::left), None);
        assert_eq!(a.left_words(), "About 4-5 builds left this month");
    }

    #[test]
    fn credits_in_words() {
        let w = credits_words;
        assert_eq!(w(4.3), "4.3 credits");
        assert_eq!(w(0.3), "0.3 credits");
        assert_eq!(w(1.0), "1 credit");
        assert_eq!(w(1.04), "1 credit");
        assert_eq!(w(5.0), "5 credits");
        assert_eq!(w(0.0), "0 credits");
        // Rounded down, never up: 9.96 isn't 10 yet.
        assert_eq!(w(9.96), "9.9 credits");
        assert_eq!(w(10.0), "10 credits");
        assert_eq!(w(82.7), "82 credits");
        assert_eq!(w(-2.0), "0 credits");
        assert_eq!(w(f64::NAN), "0 credits");
    }

    #[test]
    fn build_ids_are_new_each_time_and_fit_the_header() {
        let (a, b) = (new_build_id(), new_build_id());
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    /// End to end against the account server run locally
    /// (`wrangler dev --local`, sign-in codes in its log), whose catalog
    /// lists `OV_E2E_APP` from the catalog folder in `OPENVAFFEL_EXPLORE`.
    /// Run by hand with `--ignored`, and OV_E2E_URL (http://127.0.0.1:8787),
    /// OV_E2E_EMAIL and OV_E2E_CODE_FILE (the server's log) set.
    #[test]
    #[ignore]
    fn end_to_end_against_a_local_server() {
        let url = std::env::var("OV_E2E_URL").unwrap();
        let email = std::env::var("OV_E2E_EMAIL").unwrap();
        let app = std::env::var("OV_E2E_APP").unwrap();
        let server = Server::at(&url).unwrap();
        let vault = Memory::default();
        start(&server, &email).unwrap();
        // The code, from the server's log.
        let code_file = std::env::var("OV_E2E_CODE_FILE").unwrap();
        let code = (0..100)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(100));
                let log = std::fs::read_to_string(&code_file).unwrap_or_default();
                let at = log.rfind(&format!("sign-in code for {email}: "))?;
                Some(log[at..].split(": ").nth(1)?.get(..6)?.to_string())
            })
            .expect("no code in the log");
        let (a, _) = verify(&server, &vault, &email, &code).unwrap();
        eprintln!("signed in: {a:?}");
        let a = summary(&server, &vault).unwrap().unwrap();
        eprintln!("summary: {} · {}", a.plan, a.left_words());
        assert_eq!(a.email, email);
        let m = models(&server, &vault).unwrap().unwrap();
        eprintln!("models: {m:?}");
        assert!(m.contains(&STANDARD.to_string()));
        // The get is recorded, and the file the server's listing names comes
        // from the catalog (OPENVAFFEL_EXPLORE) and matches it.
        let r = get_app(&server, &vault, &app, None, |e| {
            Ok((e.clone(), crate::explore::download(e)?))
        })
        .unwrap();
        let Gate::Done((e, bytes)) = r else {
            panic!("not got")
        };
        eprintln!(
            "got: {} v{}, {} bytes, checked",
            e.id,
            e.version,
            bytes.len()
        );
        assert_eq!(bytes.len() as u64, e.size);
        // With OV_E2E_MODEL set (the server's provider a stand-in), two
        // calls of one build go through OpenVaffel's model, and are metered.
        if std::env::var("OV_E2E_MODEL").is_ok() {
            let o = crate::oai::Oai::for_account(
                server.model_base(),
                vault.get().unwrap(),
                STANDARD,
                &new_build_id(),
            );
            let body =
                json!({ "model": STANDARD, "messages": [{ "role": "user", "content": "hi" }] });
            for _ in 0..2 {
                let t = o
                    .turn(body.clone(), &mut |_| Ok(()))
                    .map_err(|e| e.to_string())
                    .unwrap();
                assert_eq!(t.content[0]["text"], "ok");
            }
            let after = summary(&server, &vault).unwrap().unwrap();
            eprintln!("after two calls: {}", after.left_words());
        }
        // Signing out ends the session on the server, not only here.
        let kept = Memory(RefCell::new(vault.get()));
        assert!(sign_out(&server, &vault));
        assert_eq!(vault.get(), None);
        assert_eq!(summary(&server, &kept).unwrap(), None);
    }

    // ---- Google and Apple ----

    #[test]
    fn pkce_matches_rfc_7636() {
        assert_eq!(
            s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
    }

    /// The query of the address `oauth_begin` opens.
    fn start_query(url: &str) -> (String, String) {
        let q = url.split_once('?').unwrap().1;
        let get = |k: &str| {
            q.split('&')
                .find_map(|p| p.strip_prefix(&format!("{k}=")))
                .unwrap()
                .to_string()
        };
        (get("challenge"), get("state"))
    }

    #[test]
    fn a_sign_in_starts_with_a_fresh_secret_only_this_app_has() {
        let server = Server::at("https://api.openvaffel.com").unwrap();
        let (p1, u1) = oauth_begin(&server, "google").unwrap();
        let (p2, u2) = oauth_begin(&server, "apple").unwrap();
        assert!(u1.starts_with("https://api.openvaffel.com/v1/oauth/google/start?challenge="));
        assert!(u2.starts_with("https://api.openvaffel.com/v1/oauth/apple/start?challenge="));
        let (c1, s1) = start_query(&u1);
        let (c2, s2) = start_query(&u2);
        // The challenge is the verifier's S256; the verifier itself never leaves.
        assert_eq!(c1, s256(&p1.verifier));
        assert!(!u1.contains(&p1.verifier));
        assert_eq!((p1.verifier.len(), s1.len()), (43, 32));
        assert!(b64url_len(&p1.verifier, 43, 43) && b64url_len(&s1, 32, 32));
        assert_eq!(p1.state, s1);
        assert!(p1.verifier != p2.verifier && s1 != s2 && c1 != c2);
        assert!(oauth_begin(&server, "github").is_err());
        assert!(oauth_begin(&server, "google/../x").is_err());
    }

    #[test]
    fn a_sign_in_takes_only_its_own_state_while_it_waits() {
        let server = Server::at("https://api.openvaffel.com").unwrap();
        let (p, _) = oauth_begin(&server, "google").unwrap();
        let state = p.state.clone();
        assert!(p.expects(&state));
        assert!(!p.expects(&state[1..]));
        assert!(!p.expects(&format!("{}x", &state[..state.len() - 1])));
        assert!(!p.expects(""));
        let old = OAuthPending {
            started: std::time::Instant::now() - OAUTH_WAIT - Duration::from_secs(1),
            ..p
        };
        assert!(!old.expects(&state));
    }

    #[test]
    fn reads_only_the_sign_in_links_the_server_makes() {
        let code = "c".repeat(43);
        let state = "s".repeat(32);
        assert_eq!(
            parse_signin_link(&format!("openvaffel://signin?code={code}&state={state}")).unwrap(),
            Returned::Code {
                code: code.clone(),
                state: state.clone()
            }
        );
        // Order, the scheme's case, and names it doesn't know don't matter.
        assert_eq!(
            parse_signin_link(&format!(
                "OpenVaffel://signin?state={state}&x=1&code={code}"
            ))
            .unwrap(),
            Returned::Code {
                code: code.clone(),
                state: state.clone()
            }
        );
        assert!(
            parse_signin_link(&format!("openvaffel://signin/?code={code}&state={state}")).is_ok()
        );
        let stopped = parse_signin_link(&format!(
            "openvaffel://signin?error=cancelled&state={state}"
        ))
        .unwrap();
        assert_eq!(
            stopped,
            Returned::Stopped {
                error: "cancelled".into(),
                state: state.clone()
            }
        );
        assert_eq!(stopped.state(), state);
        for e in STOPS {
            assert!(
                parse_signin_link(&format!("openvaffel://signin?error={e}&state={state}")).is_ok()
            );
            for p in OAUTH_PROVIDERS {
                assert!(!oauth_stopped(p, e).contains('—'));
            }
        }
        // Each provider is named only for its own sign-in.
        assert!(oauth_stopped("google", "no_email").starts_with("Google "));
        assert!(!oauth_stopped("google", "no_email").contains("Apple"));
        assert!(oauth_stopped("apple", "no_email").starts_with("Apple "));
        for bad in [
            format!("openvaffel://signin?code={code}"),
            format!("openvaffel://signin?state={state}"),
            format!("openvaffel://signin?code={code}&error=failed&state={state}"),
            format!("openvaffel://signin?code={code}&code={code}&state={state}"),
            format!("openvaffel://signin?code={code}&state={state}&state={state}"),
            format!("openvaffel://signin?code={}&state={state}", "c".repeat(42)),
            format!("openvaffel://signin?code={}&state={state}", "c".repeat(44)),
            format!(
                "openvaffel://signin?code={}%41&state={state}",
                "c".repeat(40)
            ),
            format!("openvaffel://signin?code={code}&state={}", "s".repeat(15)),
            format!("openvaffel://signin?code={code}&state={}", "s".repeat(129)),
            format!("openvaffel://signin?code={code}&state={state}#x"),
            format!(
                "openvaffel://signin?code={code}&state={state}&pad={}",
                "p".repeat(1024)
            ),
            format!("openvaffel://signin?error=sure&state={state}"),
            format!("openvaffel://signin?code&state={state}"),
            format!("openvaffel://explore/x?code={code}&state={state}"),
            format!("https://signin?code={code}&state={state}"),
            "openvaffel://signin".into(),
        ] {
            assert!(parse_signin_link(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_code_and_verifier_become_a_kept_session() {
        let (base, seen) = serve(vec![json_answer(
            json!({ "session": SESSION, "created": true, "account": account(None) }),
        )]);
        let server = Server::at(&base).unwrap();
        let vault = Memory::default();
        let (p, _) = oauth_begin(&server, "apple").unwrap();
        let verifier = p.verifier.clone();
        let (a, created) = oauth_redeem(&server, &vault, p, &"c".repeat(43)).unwrap();
        assert!(created);
        assert_eq!(a.email, "a@b.co");
        assert_eq!(vault.get().as_deref(), Some(SESSION));
        assert!(!a.view().to_string().contains(SESSION));
        let r = seen.recv().unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str()),
            ("POST", "/v1/oauth/redeem")
        );
        assert_eq!(r.header("authorization"), None);
        assert_eq!(
            serde_json::from_str::<Value>(&r.body).unwrap(),
            json!({ "code": "c".repeat(43), "verifier": verifier })
        );
    }

    #[test]
    fn a_refused_code_keeps_nothing() {
        let (base, _seen) = serve(vec![
            refusal(
                400,
                "wrong_verifier",
                "That sign-in was started somewhere else. Try again.",
            ),
            json_answer(
                json!({ "session": "abc\r\nx: 1", "created": false, "account": account(None) }),
            ),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = Memory::default();
        let (p, _) = oauth_begin(&server, "google").unwrap();
        let e = oauth_redeem(&server, &vault, p, &"c".repeat(43)).unwrap_err();
        assert_eq!(
            e.to_string(),
            "That sign-in was started somewhere else. Try again."
        );
        let (p, _) = oauth_begin(&server, "google").unwrap();
        assert!(oauth_redeem(&server, &vault, p, &"c".repeat(43)).is_err());
        assert_eq!(vault.get(), None);
    }

    #[test]
    fn the_buttons_are_the_providers_the_server_has_set_up() {
        let (base, _seen) = serve(vec![
            json_answer(json!({ "providers": ["apple", "github", 7] })),
            refusal(401, "signed_out", "Sign in to OpenVaffel to do this."),
            (200, "text/html", "<html>".into()),
        ]);
        let server = Server::at(&base).unwrap();
        assert_eq!(oauth_providers(&server), ["apple"]);
        // An older server (signed-out answer for a route it lacks), or nonsense: email only.
        assert!(oauth_providers(&server).is_empty());
        assert!(oauth_providers(&server).is_empty());
    }

    // ---- Publishing to the Gallery ----

    /// One part of a form: its name, file name and type (files only), and bytes.
    type FormPart = (String, Option<String>, Option<String>, Vec<u8>);

    /// A form's parts as the server's `formData()` reads them.
    fn parts(seen: &test_server::Seen) -> Vec<FormPart> {
        let kind = seen.header("content-type").unwrap();
        let boundary = kind
            .strip_prefix("multipart/form-data; boundary=")
            .expect("a multipart body");
        let mark = format!("--{boundary}");
        let raw = &seen.raw;
        let at = |from: usize, needle: &[u8]| {
            raw[from..]
                .windows(needle.len())
                .position(|w| w == needle)
                .map(|i| i + from)
        };
        let mut out = vec![];
        let mut i = at(0, mark.as_bytes()).unwrap();
        assert_eq!(i, 0, "the body starts with the boundary");
        loop {
            i += mark.len();
            if raw[i..].starts_with(b"--\r\n") {
                assert_eq!(i + 4, raw.len(), "nothing after the last boundary");
                return out;
            }
            assert!(raw[i..].starts_with(b"\r\n"));
            let head_end = at(i, b"\r\n\r\n").unwrap();
            let head = String::from_utf8(raw[i + 2..head_end].to_vec()).unwrap();
            let next = at(head_end, format!("\r\n{mark}").as_bytes()).unwrap();
            let value = |k: &str| {
                head.split(&format!("{k}=\""))
                    .nth(1)
                    .map(|v| v.split('"').next().unwrap().to_string())
            };
            let ty = head
                .lines()
                .find_map(|l| l.strip_prefix("content-type: "))
                .map(str::to_string);
            out.push((
                value(" name").unwrap(),
                value("filename"),
                ty,
                raw[head_end + 4..next].to_vec(),
            ));
            i = next + 2;
        }
    }

    fn submission() -> Submission {
        Submission {
            id: "tally-ada".into(),
            name: "Tally".into(),
            tagline: "Counts things".into(),
            description: "Taps add one. \"Quotes\" stay.".into(),
            category: "Life".into(),
            licence: "MIT".into(),
            remixed_from: None,
            // Bytes that look like a boundary line are only bytes.
            file: b"PK\x03\x04\r\n--openvaffel-x\r\n\x00\xff".to_vec(),
            icon: "<svg xmlns=\"http://www.w3.org/2000/svg\"/>".into(),
            screenshot: b"\x89PNG\r\n\x1a\nrest".to_vec(),
        }
    }

    #[test]
    fn publishing_sends_the_form_the_server_reads() {
        let (base, seen) = serve(vec![(
            201,
            "application/json",
            json!({ "submission": "a".repeat(24), "app": "tally-ada", "status": "pending" })
                .to_string(),
        )]);
        let server = Server::at(&base).unwrap();
        let s = submission();
        let r = publish(&server, &signed_in_vault(), &s).unwrap();
        assert_eq!(
            r,
            Published::Waiting {
                app: "tally-ada".into(),
                submission: "a".repeat(24)
            }
        );
        let req = seen.recv().unwrap();
        assert_eq!(
            (req.method.as_str(), req.path.as_str()),
            ("POST", "/v1/apps")
        );
        assert_eq!(
            req.header("authorization"),
            Some(format!("Bearer {SESSION}").as_str())
        );
        assert_eq!(
            req.header("content-length"),
            Some(req.raw.len().to_string().as_str())
        );
        let got = parts(&req);
        let names: Vec<&str> = got.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "id",
                "name",
                "tagline",
                "description",
                "category",
                "licence",
                "sha256",
                "file",
                "icon",
                "screenshot"
            ]
        );
        let field = |k: &str| {
            let p = got.iter().find(|p| p.0 == k).unwrap();
            (p.1.as_deref(), p.2.as_deref(), p.3.as_slice())
        };
        let text = |k: &str| {
            let (file, _, bytes) = field(k);
            assert_eq!(file, None, "{k} is a text field");
            String::from_utf8(bytes.to_vec()).unwrap()
        };
        assert_eq!(text("id"), "tally-ada");
        assert_eq!(text("name"), "Tally");
        assert_eq!(text("tagline"), "Counts things");
        assert_eq!(text("description"), "Taps add one. \"Quotes\" stay.");
        assert_eq!(text("category"), "Life");
        assert_eq!(text("licence"), "MIT");
        assert_eq!(text("sha256"), openvaffel_platform::sha256(&s.file));
        assert_eq!(
            field("file"),
            (
                Some("app.vaffel"),
                Some("application/octet-stream"),
                &s.file[..]
            )
        );
        assert_eq!(
            field("icon"),
            (Some("icon.svg"), Some("image/svg+xml"), s.icon.as_bytes())
        );
        assert_eq!(
            field("screenshot"),
            (Some("shot.png"), Some("image/png"), &s.screenshot[..])
        );
    }

    #[test]
    fn a_remix_says_where_it_came_from_and_a_jpeg_is_a_jpeg() {
        let (base, seen) = serve(vec![(
            201,
            "application/json",
            json!({ "submission": "b".repeat(24), "app": "tally-ada" }).to_string(),
        )]);
        let mut s = submission();
        s.remixed_from = Some("tally".into());
        s.screenshot = b"\xff\xd8\xff\xe0jpeg".to_vec();
        publish(&Server::at(&base).unwrap(), &signed_in_vault(), &s).unwrap();
        let got = parts(&seen.recv().unwrap());
        let p = got.iter().find(|p| p.0 == "remixed_from").unwrap();
        assert_eq!(p.3, b"tally");
        let p = got.iter().find(|p| p.0 == "screenshot").unwrap();
        assert_eq!(
            (p.1.as_deref(), p.2.as_deref()),
            (Some("shot.jpg"), Some("image/jpeg"))
        );
    }

    #[test]
    fn publishing_needs_an_account_and_a_name() {
        // Signed out: nothing is sent.
        let nowhere = Server::at("http://127.0.0.1:1").unwrap();
        assert_eq!(
            publish(&nowhere, &Memory::default(), &submission()).unwrap(),
            Published::NeedsSignIn
        );
        let (base, _seen) = serve(vec![
            refusal(
                409,
                "profile_needed",
                "Choose a name and a handle before publishing.",
            ),
            refusal(401, "signed_out", "Sign in to OpenVaffel to do this."),
            refusal(
                400,
                "bad_listing",
                "The tagline must be one line of 1 to 100 characters.",
            ),
            refusal(
                403,
                "id_taken",
                "That id belongs to another app. Choose another.",
            ),
            (500, "text/html", "<html>".into()),
            json_answer(json!({ "ok": true })),
        ]);
        let server = Server::at(&base).unwrap();
        let vault = signed_in_vault();
        assert_eq!(
            publish(&server, &vault, &submission()).unwrap(),
            Published::NeedsProfile
        );
        // A session that ended: signed out here too.
        assert_eq!(
            publish(&server, &vault, &submission()).unwrap(),
            Published::NeedsSignIn
        );
        assert_eq!(vault.get(), None);
        // Any other refusal is the server's own words.
        let vault = signed_in_vault();
        for want in [
            "The tagline must be one line of 1 to 100 characters.",
            "That id belongs to another app. Choose another.",
            "OpenVaffel's server couldn't do that (500). Try again in a moment.",
            UNREADABLE,
        ] {
            let e = publish(&server, &vault, &submission()).unwrap_err();
            assert_eq!(e.to_string(), want);
        }
    }

    #[test]
    fn my_apps_asks_only_when_signed_in() {
        let nowhere = Server::at("http://127.0.0.1:1").unwrap();
        assert_eq!(my_apps(&nowhere, &Memory::default()).unwrap(), None);
        let mine = json!({ "apps": [], "submissions": [] });
        let (base, seen) = serve(vec![json_answer(mine.clone())]);
        let got = my_apps(&Server::at(&base).unwrap(), &signed_in_vault()).unwrap();
        assert_eq!(got, Some(mine));
        let r = seen.recv().unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str()),
            ("GET", "/v1/apps/mine")
        );
        assert_eq!(
            r.header("authorization"),
            Some(format!("Bearer {SESSION}").as_str())
        );
    }
}
