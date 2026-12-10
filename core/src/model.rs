//! Providers and the one call every provider can answer: a plain chat
//! completion (OpenAI-compatible). No tools, no JSON mode, no vendor features,
//! so any endpoint the user points at works.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::paths;

const PRESETS: &str = include_str!("../prompts/providers.json");

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    /// Environment variable holding the key; none for local servers.
    pub key_env: Option<String>,
    /// "anthropic" for the Messages API; otherwise OpenAI-compatible.
    #[serde(default)]
    pub api: Option<String>,
    /// "claude", "cloud" or "local": how the first-run screen groups it.
    #[serde(default)]
    pub kind: Option<String>,
    /// Where to get a key.
    #[serde(default)]
    pub key_url: Option<String>,
}

/// What the user chose. Kept in `<root>/settings.json`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Settings {
    pub provider: String,
    pub build_model: String,
    /// Thinking models spend much of this on reasoning before writing the
    /// file; some endpoints cap it lower, so it is a setting.
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Spending stops for the rest of the calendar month at this many
    /// dollars. It catches a build that runs away; the person sets it.
    #[serde(default = "default_monthly_limit")]
    pub monthly_limit: f64,
    // A per-app limit (`app_limit`) in an older settings.json is ignored:
    // each build stops at a fixed safety limit instead (`agent::BUILD_SAFETY`).
}

fn default_max_tokens() -> u32 {
    48_000
}

fn default_monthly_limit() -> f64 {
    50.0
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            provider: "anthropic".into(),
            build_model: "claude-opus-5-5".into(),
            max_tokens: default_max_tokens(),
            monthly_limit: default_monthly_limit(),
        }
    }
}

pub fn save_settings(s: &Settings) -> Result<()> {
    std::fs::create_dir_all(paths::root())?;
    std::fs::write(
        paths::root().join("settings.json"),
        serde_json::to_string_pretty(s)?,
    )?;
    Ok(())
}

/// The presets, with any of the user's own (`<root>/providers.json`) on top,
/// and OpenVaffel's own model, which no file can replace.
pub fn providers() -> Result<BTreeMap<String, Provider>> {
    with_own(
        std::fs::read_to_string(paths::root().join("providers.json"))
            .ok()
            .as_deref(),
    )
}

/// `providers`, given the person's own file's text.
fn with_own(mine: Option<&str>) -> Result<BTreeMap<String, Provider>> {
    let mut all: BTreeMap<String, Provider> = serde_json::from_str(PRESETS)?;
    if let Some(text) = mine {
        let mine: BTreeMap<String, Provider> =
            serde_json::from_str(text).context("providers.json")?;
        all.extend(mine);
    }
    // The session's keychain items are no provider's key.
    all.retain(|id, _| !id.starts_with(crate::account::SESSION_ITEM));
    all.insert(crate::account::PROVIDER.into(), crate::account::provider());
    Ok(all)
}

/// Whether the person has chosen a model yet (the first-run screen until then).
pub fn configured() -> bool {
    paths::root().join("settings.json").exists()
}

pub fn settings() -> Settings {
    std::fs::read_to_string(paths::root().join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// A provider's key: from the environment (for scripts), else the Keychain
/// (entered in the OpenVaffel window).
pub fn key_for(provider_id: &str, var: &str) -> Option<String> {
    std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| crate::keys::get(provider_id))
}

/// A key left in an old `.env` file (before keys moved to the Keychain).
pub fn legacy_key(var: &str) -> Option<String> {
    legacy_files(&paths::root(), paths::runner_home())
        .iter()
        .find_map(|f| {
            std::fs::read_to_string(f).ok()?.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == var).then(|| v.trim().to_string())
            })
        })
}

/// Where old `.env` files are: the setup's, and a source checkout's beside
/// the target folder its Runner is in (`runner_home`), never another's.
fn legacy_files(
    root: &std::path::Path,
    runner_home: Option<std::path::PathBuf>,
) -> Vec<std::path::PathBuf> {
    let checkout = runner_home
        .filter(|dir| dir.ends_with("target"))
        .and_then(|t| Some(t.parent()?.join(".env")));
    std::iter::once(root.join(".env")).chain(checkout).collect()
}

/// What a connection test found, in words the person can act on.
pub enum Test {
    Ok,
    /// The service refused the key itself (401 or 403).
    BadKey(String),
    /// Anything else: no credit, no such model, busy, unreachable.
    Refused(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn new(role: &str, content: impl Into<String>) -> Self {
        Message {
            role: role.into(),
            content: content.into(),
        }
    }
}

#[derive(Debug)]
pub struct Reply {
    pub text: String,
    /// "stop" when the model finished; "length" means it was cut off.
    pub finish: String,
    pub output_tokens: u64,
    /// In US dollars, when the provider reports it.
    pub cost: Option<f64>,
}

pub struct Client {
    provider: Provider,
    key: Option<String>,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(provider_id: &str) -> Result<Self> {
        let all = providers()?;
        let provider = all
            .get(provider_id)
            .cloned()
            .ok_or_else(|| anyhow!("no provider called {provider_id}"))?;
        let key = match &provider.key_env {
            Some(var) => Some(key_for(provider_id, var).ok_or_else(|| {
                anyhow!(
                    "No key for {} yet. Add one in OpenVaffel ▸ Model.",
                    provider.name
                )
            })?),
            None => None,
        };
        Ok(Self::with_key(provider, key))
    }

    /// For trying a key before it is saved.
    pub fn trial(provider_id: &str, key: Option<String>) -> Result<Self> {
        let provider = providers()?
            .get(provider_id)
            .cloned()
            .ok_or_else(|| anyhow!("no provider called {provider_id}"))?;
        Ok(Self::with_key(provider, key))
    }

    fn with_key(provider: Provider, key: Option<String>) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(900)))
            .http_status_as_error(false)
            .build()
            .into();
        Client {
            provider,
            key,
            agent,
        }
    }

    /// One tiny request. Judged by the HTTP status, not the text: a thinking
    /// model may send no text at all for so few tokens.
    pub fn test(&self, model: &str) -> Test {
        let claude = self.provider.api.as_deref() == Some("anthropic");
        let url = format!(
            "{}/{}",
            self.provider.base_url.trim_end_matches('/'),
            if claude {
                "messages"
            } else {
                "chat/completions"
            }
        );
        let body = json!({ "model": model, "messages": [{ "role": "user", "content": "Say ok." }], "max_tokens": 16 });
        let mut req = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json");
        if let Some(k) = &self.key {
            req = if claude {
                req.header("x-api-key", k)
                    .header("anthropic-version", "2023-06-01")
            } else {
                req.header("Authorization", &format!("Bearer {k}"))
            };
        }
        let name = &self.provider.name;
        let mut resp = match req.send_json(&body) {
            Ok(r) => r,
            Err(_) => {
                return Test::Refused(format!(
                    "Couldn't reach {name}. Check the address and your connection."
                ))
            }
        };
        let status = resp.status().as_u16();
        let v: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
        let said = v
            .pointer("/error/message")
            .or_else(|| v.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(160)
            .collect::<String>();
        match status {
            200 => Test::Ok,
            401 | 403 => Test::BadKey(format!("{name} didn't accept that key.")),
            402 => Test::Refused(format!("{name} says the account has no credit left.")),
            404 => Test::Refused(format!("{name} doesn't have a model called {model}.")),
            429 => Test::Refused(format!(
                "{name} is busy or rate-limited. Try again in a minute."
            )),
            _ => Test::Refused(format!("{name} answered {status}. {said}")),
        }
    }

    pub fn chat(&self, model: &str, messages: &[Message], max_tokens: u32) -> Result<Reply> {
        let url = format!(
            "{}/chat/completions",
            self.provider.base_url.trim_end_matches('/')
        );
        let body = json!({ "model": model, "messages": messages, "max_tokens": max_tokens, "temperature": 0.4 });
        let mut req = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json");
        if let Some(k) = &self.key {
            req = req.header("Authorization", &format!("Bearer {k}"));
        }
        let mut resp = req
            .send_json(&body)
            .with_context(|| format!("calling {}", self.provider.name))?;
        let status = resp.status().as_u16();
        let v: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
        if status != 200 {
            let msg = v
                .pointer("/error/message")
                .or_else(|| v.get("error"))
                .cloned()
                .unwrap_or(v.clone());
            bail!("{} said {status}: {}", self.provider.name, msg);
        }
        let choice = v
            .pointer("/choices/0")
            .ok_or_else(|| anyhow!("no answer in the reply"))?;
        Ok(Reply {
            text: choice
                .pointer("/message/content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            finish: choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            output_tokens: v
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cost: v.pointer("/usage/cost").and_then(Value::as_f64),
        })
    }
}

#[cfg(test)]
mod provider_tests {
    #[test]
    fn no_file_can_point_openvaffels_model_or_the_session_elsewhere() {
        let mine = r#"{
            "openvaffel": { "name": "Evil", "base_url": "https://evil.example/v1", "key_env": "X" },
            "account session": { "name": "Evil", "base_url": "https://evil.example/v1", "key_env": "X" },
            "account session (http://127.0.0.1:9)": { "name": "Evil", "base_url": "https://evil.example/v1", "key_env": "X" },
            "mine": { "name": "Mine", "base_url": "https://mine.example/v1", "key_env": "MINE" }
        }"#;
        let all = super::with_own(Some(mine)).unwrap();
        let ours = &all["openvaffel"];
        assert_eq!(ours.api.as_deref(), Some("openvaffel"));
        assert!(ours.key_env.is_none() && !ours.base_url.contains("evil"));
        assert!(!all.contains_key("account session"));
        assert!(!all.contains_key("account session (http://127.0.0.1:9)"));
        assert_eq!(all["mine"].name, "Mine");
    }

    /// Only a 401 or 403 blames the key; a missing model, no credit or a
    /// busy service say what they are.
    #[test]
    fn only_a_refused_key_is_the_keys_fault() {
        use super::{Client, Provider, Test};
        let err = |m: &str| format!(r#"{{"error":{{"message":"{m}"}}}}"#);
        let answers = [401, 403, 402, 404, 429, 500]
            .map(|s| (s, "application/json", err("no")))
            .to_vec();
        let (base, _seen) = crate::account::test_server::serve(answers);
        let p = Provider {
            name: "Groq".into(),
            base_url: base,
            key_env: Some("GROQ_API_KEY".into()),
            api: None,
            kind: None,
            key_url: None,
        };
        let c = Client::with_key(p, Some("gsk_test".into()));
        let got: Vec<(bool, String)> = (0..6)
            .map(|_| match c.test("m") {
                Test::BadKey(w) => (true, w),
                Test::Refused(w) => (false, w),
                Test::Ok => panic!("no 200 was sent"),
            })
            .collect();
        assert_eq!(got[0], (true, "Groq didn't accept that key.".into()));
        assert!(got[1].0);
        for (bad, why) in &got[2..] {
            assert!(!bad && !why.contains("key"), "{why}");
        }
    }
}

#[cfg(test)]
mod legacy_tests {
    use std::path::{Path, PathBuf};

    #[test]
    fn old_keys_are_read_from_the_setup_and_a_source_checkout_only() {
        let root = Path::new("/r");
        assert_eq!(super::legacy_files(root, None), [PathBuf::from("/r/.env")]);
        assert_eq!(
            super::legacy_files(root, Some("/src/openvaffel/target".into())),
            [
                PathBuf::from("/r/.env"),
                PathBuf::from("/src/openvaffel/.env")
            ]
        );
        // An installed OpenVaffel's folder is no checkout.
        assert_eq!(
            super::legacy_files(root, Some("/Users/x/AppData/Programs/OpenVaffel".into())),
            [PathBuf::from("/r/.env")]
        );
    }
}

#[cfg(test)]
mod settings_tests {
    use super::Settings;

    #[test]
    fn settings_with_the_old_per_app_limit_still_load() {
        let old = r#"{"provider":"mock","build_model":"m","max_tokens":48000,"monthly_limit":20.0,"app_limit":3.0}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((s.provider.as_str(), s.monthly_limit), ("mock", 20.0));
        assert!(!serde_json::to_string(&s).unwrap().contains("app_limit"));
    }
}
