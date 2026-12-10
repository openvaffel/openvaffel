//! Provider keys. On Windows they live in Credential Manager (see the end
//! of this file). On a Mac they live in the login Keychain (service
//! "OpenVaffel", one item per provider), entered once in the OpenVaffel window.
//! They are written and read through Apple's `security` tool, so rebuilding
//! OpenVaffel never brings up a Keychain prompt. That keeps keys out of files
//! and backups. It does not hide them from other programs running as you:
//! any of them can ask `security` for the item, and while a key is being
//! saved it is briefly visible in that child process's arguments.
//!
//! A key never appears in progress lines, logs or the usage file; the
//! settings only say whether one is set.

use anyhow::{bail, Result};
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};

const SERVICE: &str = "OpenVaffel";
/// Where keys were kept when the product was called OpenAs: copied to
/// `SERVICE` once (`carry_over`), read as a fallback until then. The old
/// item stays, for copies still running the old code.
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
    // -U updates an existing item. The key is passed as an argument to a
    // short-lived child, so for that moment `ps` can show it to this user's
    // processes (see the note at the top).
    let ok = Command::new("/usr/bin/security")
        .args([
            "add-generic-password",
            "-U",
            "-s",
            service,
            "-a",
            provider,
            "-l",
            &format!("{SERVICE}: {provider}"),
            "-w",
            key,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success();
    if !ok {
        bail!("couldn't save the key in the Keychain");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn remove(provider: &str) {
    let _ = Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", &service(), "-a", provider])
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

#[cfg(not(target_os = "macos"))]
pub fn remove(provider: &str) {
    if let Some(e) = entry(&service(), provider) {
        let _ = e.delete_credential();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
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
    fn a_failed_write_is_counted_and_nothing_is_lost() {
        let kc = store(&[("OpenAs", "openai", "sk-old")]);
        let ids = ["openai".to_string()];
        let read = |s: &str, p: &str| kc.borrow().get(&(s.into(), p.into())).cloned();
        assert_eq!(carry(&ids, read, |_, _| anyhow::bail!("locked")), (0, 1));
        assert_eq!(kc.borrow().len(), 1);
    }
}
