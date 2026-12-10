//! Provider keys. On Windows they live in Credential Manager (see the end
//! of this file). On a Mac they live in the login Keychain (service
//! "OpenVaffel", one item per provider), entered once in the OpenVaffel window.
//! They are written and read through Apple's `security` tool, so rebuilding
//! OpenVaffel never brings up a Keychain prompt. That keeps keys out of files
//! and backups. It does not hide them from other programs running as you:
//! any of them can ask `security` for the item. A key being saved goes to
//! `security` on its input, never in its arguments, which `ps` shows to
//! every account on the Mac.
//!
//! A key never appears in progress lines, logs or the usage file; the
//! settings only say whether one is set.

use anyhow::{bail, Result};
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};

const SERVICE: &str = "OpenVaffel";
/// Where keys were kept when the product was called OpenAs: copied to
/// `SERVICE` once (`carry_over`), read as a fallback until then. The old
/// item stays, for copies still running the old code, until the key is
/// removed (`remove`).
const OPENAS_SERVICE: &str = "OpenAs";
/// Where keys were kept before that: read as a fallback, never copied.
#[cfg(target_os = "macos")]
const OLD_SERVICE: &str = "Open Apps";

/// A key as typed or pasted, without the spaces and line breaks that come
/// with copying (a key never has any inside): "" when nothing is left.
pub fn clean(key: &str) -> String {
    key.chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect()
}

fn service() -> String {
    use openvaffel_platform::names::env;
    service_for(env("ID_PREFIX").as_deref(), env("ROOT").as_deref())
}

/// The keychain service of a setup with this id prefix and root. A test
/// setup keeps its items apart from the real ones: one with its own id
/// prefix, or else its own root (a root alone must not reach the person's
/// session). Copies installed from a setup carry both, so they agree.
fn service_for(id_prefix: Option<&str>, root: Option<&str>) -> String {
    use openvaffel_platform::names::{ID_PREFIX, OLD_ID_PREFIX};
    match (id_prefix, root) {
        (Some(p), _) if p != ID_PREFIX && p != OLD_ID_PREFIX => format!("{SERVICE} ({p})"),
        (_, Some(r)) => format!("{SERVICE} (root {r})"),
        _ => SERVICE.into(),
    }
}

/// Whether `item` is one of the account's session items, never a provider's
/// key (`account::session_item`).
fn is_session(item: &str) -> bool {
    item.starts_with(crate::account::SESSION_ITEM)
}

/// Copies each provider's key from the OpenAs item to the OpenVaffel one,
/// once per setup, for the person's own setup only (never a test root or a
/// test id prefix). A key already saved under the new name is never
/// replaced; the old item is left as it is.
pub fn carry_over() {
    if crate::paths::own_root() || service() != SERVICE {
        return;
    }
    let done = crate::paths::root().join(".keys-carried");
    if done.exists() {
        return;
    }
    let ids: Vec<String> = crate::model::providers()
        .map(|p| p.into_keys().collect())
        .unwrap_or_default();
    let (copied, failed) = carry(&ids, read, |provider, key| write(SERVICE, provider, key));
    if copied > 0 {
        eprintln!("Copied {copied} saved key(s) from the OpenAs item to the OpenVaffel one.");
    }
    // Tried again next time if a write failed.
    if failed == 0 && std::fs::create_dir_all(crate::paths::root()).is_ok() {
        let _ = std::fs::write(done, "");
    }
}

/// The carrying over itself, for each provider in `ids`: a key under
/// `OPENAS_SERVICE` and none under `SERVICE` is written under `SERVICE`.
/// Returns (copied, failed).
fn carry(
    ids: &[String],
    read: impl Fn(&str, &str) -> Option<String>,
    mut write: impl FnMut(&str, &str) -> Result<()>,
) -> (usize, usize) {
    let (mut copied, mut failed) = (0, 0);
    for id in ids {
        if read(SERVICE, id).is_some() {
            continue;
        }
        if let Some(key) = read(OPENAS_SERVICE, id) {
            match write(id, &key) {
                Ok(()) => copied += 1,
                Err(_) => failed += 1,
            }
        }
    }
    (copied, failed)
}

#[cfg(target_os = "macos")]
fn read(service: &str, provider: &str) -> Option<String> {
    let out = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service, "-a", provider, "-w"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let k = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !k.is_empty()).then_some(k)
}

/// A test setup reads its own item first, then the real one (read only, never
/// copied), so the one real key serves both.
#[cfg(target_os = "macos")]
pub fn get(provider: &str) -> Option<String> {
    // OpenVaffel's session is no provider's key (`account` reads it with `get_own`).
    if is_session(provider) {
        return None;
    }
    read(&service(), provider)
        .or_else(|| {
            (service() != SERVICE)
                .then(|| read(SERVICE, provider))
                .flatten()
        })
        .or_else(|| read(OPENAS_SERVICE, provider))
        .or_else(|| read(OLD_SERVICE, provider))
}

/// An item of this setup's own, with none of `get`'s fallbacks: for what
/// must never be borrowed from another setup or an older name (the
/// account's session).
#[cfg(target_os = "macos")]
pub fn get_own(item: &str) -> Option<String> {
    read(&service(), item)
}

#[cfg(target_os = "macos")]
pub fn set(provider: &str, key: &str) -> Result<()> {
    write(&service(), provider, key)
}

#[cfg(target_os = "macos")]
fn write(service: &str, provider: &str, key: &str) -> Result<()> {
    use std::io::Write;
    // On `security`'s input (its interactive mode), never in its arguments.
    let line = add_command(service, provider, key)?;
    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let sent = child.stdin.take().map(|mut i| i.write_all(line.as_bytes()));
    child.wait()?;
    // The interactive mode always ends well: what's saved is the answer.
    if !matches!(sent, Some(Ok(()))) || read(service, provider).as_deref() != Some(key) {
        bail!("couldn't save the key in the Keychain");
    }
    Ok(())
}

/// The line that saves `key` (-U updates an existing item), quoted the way
/// `security -i` reads it. A line break would end the command: refused.
#[cfg(target_os = "macos")]
fn add_command(service: &str, provider: &str, key: &str) -> Result<String> {
    let quote = |v: &str| -> Result<String> {
        if v.chars().any(char::is_control) {
            bail!("a key can't have line breaks or other control characters in it");
        }
        Ok(format!(
            "\"{}\"",
            v.replace('\\', "\\\\").replace('"', "\\\"")
        ))
    };
    Ok(format!(
        "add-generic-password -U -s {} -a {} -l {} -w {}\n",
        quote(service)?,
        quote(provider)?,
        quote(&format!("{SERVICE}: {provider}"))?,
        quote(key)?
    ))
}

/// An item of this setup's own (the account's session), with none of
/// `remove`'s older names.
#[cfg(target_os = "macos")]
pub fn remove_own(item: &str) {
    delete(&service(), item);
}

/// The services a provider's key may be read from on a Mac: removing it
/// clears them all.
#[cfg(target_os = "macos")]
const OLD_SERVICES: &[&str] = &[OPENAS_SERVICE, OLD_SERVICE];

#[cfg(target_os = "macos")]
fn delete(service: &str, provider: &str) {
    let _ = Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", service, "-a", provider])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

// Elsewhere: the system's credential store (Windows Credential Manager),
// one item per provider under the same service name.
#[cfg(not(target_os = "macos"))]
fn entry(service: &str, provider: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(service, provider).ok()
}

#[cfg(not(target_os = "macos"))]
fn read(service: &str, provider: &str) -> Option<String> {
    entry(service, provider)?
        .get_password()
        .ok()
        .filter(|k| !k.is_empty())
}

#[cfg(not(target_os = "macos"))]
pub fn get(provider: &str) -> Option<String> {
    // OpenVaffel's session is no provider's key (`account` reads it with `get_own`).
    if is_session(provider) {
        return None;
    }
    read(&service(), provider)
        .or_else(|| {
            (service() != SERVICE)
                .then(|| read(SERVICE, provider))
                .flatten()
        })
        .or_else(|| read(OPENAS_SERVICE, provider))
}

/// See the Mac's `get_own`.
#[cfg(not(target_os = "macos"))]
pub fn get_own(item: &str) -> Option<String> {
    read(&service(), item)
}

#[cfg(not(target_os = "macos"))]
pub fn set(provider: &str, key: &str) -> Result<()> {
    write(&service(), provider, key)
}

#[cfg(not(target_os = "macos"))]
fn write(service: &str, provider: &str, key: &str) -> Result<()> {
    let ok = entry(service, provider).is_some_and(|e| e.set_password(key).is_ok());
    if !ok {
        bail!("couldn't save the key in the credential store");
    }
    Ok(())
}

/// See the Mac's `remove_own`.
#[cfg(not(target_os = "macos"))]
pub fn remove_own(item: &str) {
    delete(&service(), item);
}

/// See the Mac's `OLD_SERVICES`.
#[cfg(not(target_os = "macos"))]
const OLD_SERVICES: &[&str] = &[OPENAS_SERVICE];

#[cfg(not(target_os = "macos"))]
fn delete(service: &str, provider: &str) {
    if let Some(e) = entry(service, provider) {
        let _ = e.delete_credential();
    }
}

/// Removes a provider's saved key: this setup's item, and for the person's
/// own setup the items under older names too (`get` reads those, so one
/// left behind would keep the key working). A test setup clears only its
/// own item, never the person's. The account's session is never touched.
/// An error if the key can still be read from any of them afterwards.
pub fn remove(provider: &str) -> Result<()> {
    if is_session(provider) {
        bail!("not a provider's key");
    }
    let own = !crate::paths::own_root() && service() == SERVICE;
    clear(&services_to_clear(&service(), own), provider, read, delete)
}

/// The services `remove` clears: `current` always, the older names only
/// for the person's own setup (as `carry_over` decides).
fn services_to_clear(current: &str, own: bool) -> Vec<String> {
    let mut all = vec![current.to_string()];
    if own {
        all.extend(OLD_SERVICES.iter().map(|s| s.to_string()));
    }
    all
}

/// The removal itself: `provider`'s item deleted from each of `services`,
/// then read back to make sure none is left.
fn clear(
    services: &[String],
    provider: &str,
    read: impl Fn(&str, &str) -> Option<String>,
    mut delete: impl FnMut(&str, &str),
) -> Result<()> {
    for s in services {
        delete(s, provider);
    }
    if services.iter().any(|s| read(s, provider).is_some()) {
        bail!("couldn't remove the key");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// What `security -i` stores is the key exactly, odd characters and
    /// all (in a keychain of the test's own, never the login one).
    #[cfg(target_os = "macos")]
    #[test]
    fn keys_go_to_security_on_its_input() {
        let dir = tempfile::tempdir().unwrap();
        let kc = dir.path().join("t.keychain-db");
        let kc = kc.to_str().unwrap();
        let sec = |args: &[&str]| {
            Command::new("/usr/bin/security")
                .args(args)
                .output()
                .unwrap()
        };
        assert!(sec(&["create-keychain", "-p", "t", kc]).status.success());
        for key in ["sk-ant-api03_AbC-123", r#"a"b c\d'e$f"#] {
            let line = add_command("svc test", "anthropic", key).unwrap();
            let line = format!("{} \"{kc}\"\n", line.trim_end());
            let mut c = Command::new("/usr/bin/security")
                .arg("-i")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            std::io::Write::write_all(&mut c.stdin.take().unwrap(), line.as_bytes()).unwrap();
            c.wait().unwrap();
            let got = sec(&[
                "find-generic-password",
                "-s",
                "svc test",
                "-a",
                "anthropic",
                "-w",
                kc,
            ]);
            assert_eq!(
                String::from_utf8_lossy(&got.stdout).trim_end_matches('\n'),
                key
            );
        }
        let _ = sec(&["delete-keychain", kc]);
        assert!(add_command("s", "p", "a\nb").is_err());
    }
    use std::collections::HashMap;

    /// An in-memory stand-in for the Keychain: (service, provider) -> key.
    fn store(items: &[(&str, &str, &str)]) -> RefCell<HashMap<(String, String), String>> {
        RefCell::new(
            items
                .iter()
                .map(|(s, p, k)| ((s.to_string(), p.to_string()), k.to_string()))
                .collect(),
        )
    }

    #[test]
    fn a_test_setup_has_its_own_service() {
        use openvaffel_platform::names::ID_PREFIX;
        assert_eq!(service_for(None, None), SERVICE);
        assert_eq!(service_for(Some(ID_PREFIX), None), SERVICE);
        // Its own id prefix, as before (with or without a root).
        assert_eq!(service_for(Some("test.x."), None), "OpenVaffel (test.x.)");
        assert_eq!(
            service_for(Some("test.x."), Some("/t/root")),
            "OpenVaffel (test.x.)"
        );
        // A root alone: its own too, never the person's.
        assert_eq!(
            service_for(None, Some("/t/root")),
            "OpenVaffel (root /t/root)"
        );
        assert_eq!(
            service_for(Some(ID_PREFIX), Some("/t/root")),
            "OpenVaffel (root /t/root)"
        );
    }

    #[test]
    fn session_items_are_no_providers_key() {
        assert!(is_session("account session"));
        assert!(is_session("account session (http://127.0.0.1:8797)"));
        assert!(!is_session("anthropic"));
        assert_eq!(get("account session (http://127.0.0.1:8797)"), None);
    }

    #[test]
    fn old_keys_are_copied_once_and_new_ones_never_replaced() {
        let kc = store(&[
            ("OpenAs", "openai", "sk-old"),
            ("OpenAs", "anthropic", "a-old"),
            ("OpenVaffel", "anthropic", "a-new"),
        ]);
        let ids = ["openai", "anthropic", "groq"].map(String::from);
        let read = |s: &str, p: &str| kc.borrow().get(&(s.into(), p.into())).cloned();
        let write = |p: &str, k: &str| {
            kc.borrow_mut().insert((SERVICE.into(), p.into()), k.into());
            Ok(())
        };
        assert_eq!(carry(&ids, read, write), (1, 0));
        let kc = kc.into_inner();
        let get = |s: &str, p: &str| kc.get(&(s.to_string(), p.to_string())).cloned();
        assert_eq!(get("OpenVaffel", "openai").as_deref(), Some("sk-old"));
        assert_eq!(get("OpenVaffel", "anthropic").as_deref(), Some("a-new"));
        // The old items stay.
        assert_eq!(get("OpenAs", "openai").as_deref(), Some("sk-old"));
        assert_eq!(get("OpenAs", "anthropic").as_deref(), Some("a-old"));
        assert_eq!(get("OpenVaffel", "groq"), None);
    }

    #[test]
    fn removing_clears_older_names_only_for_the_persons_own_setup() {
        let own = services_to_clear(SERVICE, true);
        assert_eq!(own[0], SERVICE);
        assert!(own.iter().any(|s| s == OPENAS_SERVICE));
        #[cfg(target_os = "macos")]
        assert!(own.iter().any(|s| s == OLD_SERVICE));
        // A test setup (its own id prefix, or its own root): its item only.
        for test in [
            service_for(Some("test.x."), None),
            service_for(None, Some("/t/root")),
        ] {
            assert_eq!(services_to_clear(&test, false), vec![test.clone()]);
        }
    }

    #[test]
    fn a_removed_key_is_gone_from_every_name_and_nothing_else_is() {
        let kc = store(&[
            ("OpenVaffel", "anthropic", "a-new"),
            ("OpenAs", "anthropic", "a-older"),
            ("Open Apps", "anthropic", "a-oldest"),
            ("OpenVaffel", "openai", "sk-1"),
            ("OpenVaffel", "account session", "s"),
            ("OpenVaffel (test.x.)", "anthropic", "a-test"),
        ]);
        let all = ["OpenVaffel", "OpenAs", "Open Apps"].map(String::from);
        let read = |s: &str, p: &str| kc.borrow().get(&(s.into(), p.into())).cloned();
        let delete = |s: &str, p: &str| {
            kc.borrow_mut().remove(&(s.to_string(), p.to_string()));
        };
        clear(&all, "anthropic", read, delete).unwrap();
        let kc = kc.into_inner();
        for s in all {
            assert!(!kc.contains_key(&(s, "anthropic".into())));
        }
        assert_eq!(kc.len(), 3);
        assert!(kc.contains_key(&("OpenVaffel".into(), "openai".into())));
        assert!(kc.contains_key(&("OpenVaffel".into(), "account session".into())));
        assert!(kc.contains_key(&("OpenVaffel (test.x.)".into(), "anthropic".into())));
    }

    #[test]
    fn a_key_that_stays_after_removing_is_an_error() {
        let kc = store(&[("OpenAs", "anthropic", "locked")]);
        let read = |s: &str, p: &str| kc.borrow().get(&(s.into(), p.into())).cloned();
        let services = ["OpenVaffel", "OpenAs"].map(String::from);
        assert!(clear(&services, "anthropic", read, |_, _| {}).is_err());
    }

    #[test]
    fn removing_never_takes_the_session() {
        // Refused before anything is read or deleted.
        assert!(remove("account session").is_err());
        assert!(remove("account session (http://127.0.0.1:8797)").is_err());
    }

    #[test]
    fn a_failed_write_is_counted_and_nothing_is_lost() {
        let kc = store(&[("OpenAs", "openai", "sk-old")]);
        let ids = ["openai".to_string()];
        let read = |s: &str, p: &str| kc.borrow().get(&(s.into(), p.into())).cloned();
        assert_eq!(carry(&ids, read, |_, _| anyhow::bail!("locked")), (0, 1));
        assert_eq!(kc.borrow().len(), 1);
    }
}
