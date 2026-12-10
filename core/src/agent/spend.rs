use super::*;

// ---- Spend ------------------------------------------------------------------

/// What making one app costs, before anything is spent: the token profile we
/// measured on real builds (low, typical, high; changes are about the same),
/// times this model's price. Claude reuses most of its input from cache; an
/// OpenAI-compatible endpoint is counted at full price. None if the price
/// isn't known.
pub fn estimate(provider: &str, model: &str) -> Option<Value> {
    const PROFILE: [(f64, f64); 3] = [(0.6e6, 40e3), (1.5e6, 55e3), (2.6e6, 100e3)];
    let p = crate::model::providers().ok()?.get(provider).cloned()?;
    let each: Vec<f64> = if model.starts_with("claude-") {
        if !matches!(
            model,
            "claude-opus-5-5" | "claude-sonnet-5-5" | "claude-haiku-5-5"
        ) {
            return None;
        }
        PROFILE
            .iter()
            .map(|&(i, o)| {
                let u = json!({ "input_tokens": (i * 0.02) as u64, "cache_creation_input_tokens": (i * 0.08) as u64,
                                "cache_read_input_tokens": (i * 0.90) as u64, "output_tokens": o as u64 });
                claude::cost(model, &u)
            })
            .collect()
    } else {
        let (pi, po) = crate::oai::known_price(&p.base_url, model)?;
        PROFILE
            .iter()
            .map(|&(i, o)| i / 1e6 * pi + o / 1e6 * po)
            .collect()
    };
    Some(json!({ "low": each[0], "typical": each[1], "high": each[2] }))
}

/// Where the spend ledger is: `OPENVAFFEL_LEDGER_DIR` when set; else a test
/// setup's own root (`OPENVAFFEL_ROOT`), so a scratch setup never reads or
/// adds to the person's real spending; else the OpenVaffel folder.
pub(super) fn ledger_dir() -> PathBuf {
    use openvaffel_platform::names::env;
    ledger_dir_from(env("LEDGER_DIR"), env("ROOT"), default_ledger_dir)
}

/// The OpenVaffel folder, as the rest of the app finds it. On a Mac it is
/// spelt out from HOME, as it always was, so the count goes on in the same
/// file.
fn default_ledger_dir() -> PathBuf {
    default_ledger_dir_on(
        cfg!(target_os = "macos"),
        || PathBuf::from(std::env::var("HOME").unwrap_or_default()),
        paths::root,
    )
}

fn default_ledger_dir_on(
    mac: bool,
    home: impl FnOnce() -> PathBuf,
    root: impl FnOnce() -> PathBuf,
) -> PathBuf {
    if mac {
        home().join("Library/Application Support/OpenVaffel")
    } else {
        root()
    }
}

/// `ledger_dir`, with the settings and the default folder given (asked for
/// only when neither setting is there).
fn ledger_dir_from(
    ledger: Option<String>,
    root: Option<String>,
    default: impl FnOnce() -> PathBuf,
) -> PathBuf {
    if let Some(d) = ledger {
        return PathBuf::from(d);
    }
    // A set root is a setup of its own: nothing is copied into it.
    if let Some(r) = root {
        return PathBuf::from(r);
    }
    let dir = default();
    // The ledger from before the rename (beside it, on a Mac) comes along
    // once, so the count goes on.
    let Some(old) = dir.parent().map(|p| p.join("Open Apps POC")) else {
        return dir;
    };
    if !dir.join("spend.json").exists() && old.join("spend.json").exists() {
        let _ = std::fs::create_dir_all(&dir);
        for f in ["spend.json", "spend.jsonl"] {
            let _ = std::fs::copy(old.join(f), dir.join(f));
        }
    }
    dir
}

pub(super) fn ledger_path() -> PathBuf {
    ledger_dir().join("spend.json")
}

/// "2026-11" for a Unix time, in UTC (civil-from-days, Howard Hinnant).
pub(super) fn month_of(t: u64) -> String {
    crate::make::day_of(t)[..7].to_string()
}

/// What was spent this calendar month, from the per-step log. A log that
/// exists but can't be read counts as over any limit.
pub fn spent_this_month() -> f64 {
    let Ok(text) = std::fs::read_to_string(ledger_dir().join("spend.jsonl")) else {
        return 0.0;
    };
    let month = month_of(now());
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["t"].as_u64().is_some_and(|t| month_of(t) == month))
        .filter_map(|v| v["usd"].as_f64())
        .sum()
}

/// The limits in force: the person's monthly limit, and the fixed safety
/// limit for one build, unless the environment overrides them (tests and
/// comparisons do).
pub fn limits() -> (f64, f64) {
    let s = crate::model::settings();
    (
        env_f("SPEND_CAP", s.monthly_limit),
        env_f("BUILD_CAP", BUILD_SAFETY),
    )
}

/// The total so far. A ledger that exists but can't be read stops spending
/// (counts as over any cap) rather than starting again at zero.
pub fn spent() -> (f64, Value) {
    match std::fs::read_to_string(ledger_path()) {
        Err(_) => (0.0, json!({})),
        Ok(t) => match serde_json::from_str::<Value>(&t) {
            Ok(v) => (
                v.get("total")
                    .and_then(Value::as_f64)
                    .unwrap_or(f64::INFINITY),
                v,
            ),
            Err(_) => (f64::INFINITY, json!({ "unreadable": true })),
        },
    }
}

pub(super) fn add_spend(job: &str, dollars: f64, usage: &Value) -> Result<f64> {
    // One writer at a time across processes (two builds can run at once).
    std::fs::create_dir_all(ledger_dir())?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(ledger_dir().join("spend.lock"))?;
    // Released when `lock` is dropped at the end of this function.
    lock.lock()?;
    let (total, mut v) = spent();
    if v.get("unreadable").is_some() {
        bail!("the spend ledger can't be read; stopping rather than counting from zero");
    }
    let total = total + dollars;
    v["total"] = json!(total);
    let j = v["jobs"][job].as_f64().unwrap_or(0.0) + dollars;
    v["jobs"][job] = json!(j);
    let tmp = ledger_dir().join("spend.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&v)?)?;
    std::fs::rename(&tmp, ledger_path())?;
    let line = json!({ "t": now(), "job": job, "model": model(), "usd": dollars, "usage": usage });
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ledger_dir().join("spend.jsonl"))?;
    writeln!(f, "{line}")?;
    Ok(j)
}

#[cfg(test)]
mod month_tests {
    use super::month_of;

    #[test]
    fn months_fall_on_calendar_boundaries() {
        assert_eq!(month_of(0), "1970-01");
        assert_eq!(month_of(1_709_164_800), "2024-02"); // 29 Feb 2024
        assert_eq!(month_of(1_709_251_200), "2024-03"); // 1 Mar 2024, 00:00 UTC
        assert_eq!(month_of(1_798_675_200 - 1), "2026-12");
    }
}

#[cfg(test)]
mod ledger_tests {
    use super::ledger_dir_from;
    use std::path::PathBuf;

    fn home(tag: &str) -> PathBuf {
        let h = std::env::temp_dir().join(format!("ov-ledger-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&h);
        let old = h.join("Library/Application Support/Open Apps POC");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("spend.json"), "{}").unwrap();
        std::fs::write(old.join("spend.jsonl"), "").unwrap();
        h
    }

    #[test]
    fn a_set_root_has_its_own_ledger_and_copies_nothing() {
        let h = home("root");
        let root = h.join("scratch");
        let d = ledger_dir_from(None, Some(root.display().to_string()), || unreachable!());
        assert_eq!(d, root);
        assert!(!h.join("Library/Application Support/OpenVaffel").exists());
        assert!(!root.join("spend.json").exists());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn the_ledger_setting_wins_over_the_root() {
        let h = home("ledger");
        let d = ledger_dir_from(Some("/l".into()), Some("/r".into()), || unreachable!());
        assert_eq!(d, PathBuf::from("/l"));
        assert!(!h.join("Library/Application Support/OpenVaffel").exists());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn without_settings_the_old_ledger_comes_along_once() {
        let h = home("default");
        let d = ledger_dir_from(None, None, || {
            h.join("Library/Application Support/OpenVaffel")
        });
        assert_eq!(d, h.join("Library/Application Support/OpenVaffel"));
        assert!(d.join("spend.json").exists());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn the_default_is_the_apps_own_folder() {
        use super::default_ledger_dir_on;
        let (home, root) = (|| PathBuf::from("/h"), || PathBuf::from("/data/OpenVaffel"));
        // On a Mac as in 0.1.0.
        assert_eq!(
            default_ledger_dir_on(true, home, || unreachable!()),
            PathBuf::from("/h/Library/Application Support/OpenVaffel")
        );
        // Elsewhere the app's own folder, not a Mac path under the home folder.
        assert_eq!(
            default_ledger_dir_on(false, || unreachable!(), root),
            PathBuf::from("/data/OpenVaffel")
        );
    }
}
