//! The load check: open the app in the Runner with no window shown, let it
//! run for a moment, and report what went wrong. It catches broken and empty
//! apps; it doesn't click through them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::paths;

#[derive(Debug, Default, Deserialize)]
pub struct Report {
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub dialogs: Vec<String>,
    #[serde(default)]
    pub text_chars: u64,
    #[serde(default)]
    pub elements: u64,
    #[serde(default)]
    pub controls: u64,
    #[serde(default)]
    pub canvases: u64,
    #[serde(default)]
    pub timeout: bool,
    /// The keys in the app's data after it opened (what it saved on load).
    #[serde(default)]
    pub store_keys: Vec<String>,
}

impl Report {
    pub fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        if self.timeout {
            out.push("The app never finished loading.".into());
        }
        for e in self.errors.iter().take(5) {
            out.push(format!("Error while loading: {e}"));
        }
        for d in &self.dialogs {
            out.push(format!("It called {d}(); use in-page UI instead."));
        }
        if self.text_chars < 20 && self.canvases == 0 {
            out.push("The window is empty: no visible text after loading. Show the app with sample data.".into());
        }
        out
    }
}

/// The hosts a page tried to reach (blocked, since apps start offline).
pub fn wanted_hosts(problems: &[String]) -> Vec<String> {
    let mut hosts: Vec<String> = problems
        .iter()
        .filter_map(|p| p.split("It tried to reach ").nth(1))
        .filter_map(|rest| rest.split("://").nth(1))
        .filter_map(|rest| rest.split(['/', '?', ':', ' ']).next())
        .filter(|h| !h.is_empty())
        .map(str::to_string)
        .collect();
    hosts.sort();
    hosts.dedup();
    hosts
}

/// Whether checks of the app in `folder` may show its real saved data. The
/// checks' screenshots, script results and errors go to the model, so only a
/// model on this computer sees real data, and only while the app's internet
/// switch is off: real data and the internet never meet in a check, where
/// new, unreviewed code runs. Otherwise the checks get a stand-in (`seed`).
pub fn shows_real_data(folder: &Path, model_is_local: bool) -> bool {
    model_is_local && !openvaffel_platform::network_switch(folder)
}

/// The data both checks of `folder` start with when they mustn't show its
/// saved data (`shows_real_data`): a stand-in with the same shape and none of
/// its values (`sample::stand_in`), written beside it as `.check-seed.json`.
/// `None` when nothing is saved, or the real data may be shown. Unreadable
/// data gives an empty store, never the file itself.
pub fn seed(folder: &Path, model_is_local: bool) -> Result<Option<PathBuf>> {
    let store = folder.join("data/store.json");
    let out = folder.join(".check-seed.json");
    let _ = std::fs::remove_file(&out);
    if !store.exists() || shows_real_data(folder, model_is_local) {
        return Ok(None);
    }
    let v = std::fs::read_to_string(&store)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|v| crate::sample::stand_in(&v, &crate::sample::code_of(&folder.join("app"))))
        .unwrap_or_else(|| serde_json::json!({}));
    std::fs::write(&out, v.to_string())?;
    Ok(Some(out))
}

/// The load check of the app in `folder`, with the saved data replaced by
/// `seed` when given (see `seed`).
pub fn run(folder: &Path, seed: Option<&Path>) -> Result<Report> {
    let report = folder.join(".check.json");
    let _ = std::fs::remove_file(&report);
    let mut child = Command::new(paths::runner_exe()?)
        .arg("--check")
        .arg(folder)
        .arg("--report")
        .arg(&report)
        .args(
            seed.map(|s| [std::ffi::OsStr::new("--seed"), s.as_os_str()])
                .into_iter()
                .flatten(),
        )
        // Never onto our stdout: the MCP server speaks JSON-RPC there.
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("starting the Runner for the load check")?;
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if start.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            return Ok(Report {
                timeout: true,
                ..Default::default()
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let text = std::fs::read_to_string(&report).unwrap_or_default();
    let _ = std::fs::remove_file(&report);
    let r: Report = serde_json::from_str(&text).unwrap_or(Report {
        timeout: true,
        ..Default::default()
    });
    let _ = std::fs::write(
        folder.join(".store-keys.json"),
        serde_json::to_string(&r.store_keys).unwrap_or_default(),
    );
    Ok(r)
}

#[cfg(test)]
mod tests {

    /// An app with saved data and its internet switch `on` or off.
    fn app(tag: &str, on: bool) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("oa-checkseed-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("data")).unwrap();
        std::fs::create_dir_all(d.join("app")).unwrap();
        std::fs::write(d.join("app/app.js"), "app.store.get('entries')").unwrap();
        std::fs::write(
            d.join("data/store.json"),
            format!(r#"{{"entries":[{{"text":"{SECRET}"}}]}}"#),
        )
        .unwrap();
        std::fs::write(d.join("permissions.json"), format!(r#"{{"network":{on}}}"#)).unwrap();
        d
    }

    const SECRET: &str = "Dear diary, the code is 4471";

    #[test]
    fn real_data_only_for_a_local_model_offline() {
        let d = app("local-off", false);
        assert!(super::seed(&d, true).unwrap().is_none());
        for (tag, local, on) in [
            ("cloud-off", false, false),
            ("cloud-on", false, true),
            ("local-on", true, true),
        ] {
            let d = app(tag, on);
            let seed = super::seed(&d, local).unwrap().expect(tag);
            let t = std::fs::read_to_string(seed).unwrap();
            assert!(!t.contains(SECRET), "{tag}: {t}");
            assert!(t.contains("entries"), "{tag}: the shape is kept: {t}");
            let _ = std::fs::remove_dir_all(&d);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unreadable_or_missing_data_never_shows() {
        let d = app("broken", false);
        std::fs::write(d.join("data/store.json"), format!("{{not json {SECRET}")).unwrap();
        let t = std::fs::read_to_string(super::seed(&d, false).unwrap().unwrap()).unwrap();
        assert_eq!(t, "{}");
        std::fs::remove_file(d.join("data/store.json")).unwrap();
        assert!(super::seed(&d, false).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hosts_come_from_blocked_requests_only() {
        let p = vec![
            "Error while loading: It tried to reach https://api.open-meteo.com/v1/forecast?x=1. Apps have no internet access".to_string(),
            "Error while loading: It tried to reach wss://feed.example.org:443/live. Apps have no internet access".to_string(),
            "Error while loading: Unhandled: Load failed".to_string(),
        ];
        assert_eq!(
            super::wanted_hosts(&p),
            vec!["api.open-meteo.com", "feed.example.org"]
        );
        assert!(super::wanted_hosts(&["It called confirm()".to_string()]).is_empty());
    }
}
