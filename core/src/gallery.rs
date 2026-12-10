//! Publishing an app to the Gallery from OpenVaffel's window ("Publish to
//! Gallery…" on its tile). The app goes as the same file Share makes (its
//! code and icon, never its data), with a screenshot taken with no saved
//! data, and waits for review: it shows in the Gallery only once the
//! Gallery's owner approves it (`tools/gallery-review`).
//!
//! The listing's id is the app's id here with the maker's @handle, so two
//! people's "notes" never collide, and the same app sends new versions of
//! its own listing.

use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::account::{self, Published, Server, Submission, Vault};
use crate::{explore, make, share};

/// What the person writes about the app in the sheet.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    pub name: String,
    pub tagline: String,
    pub description: String,
    pub category: String,
    pub licence: String,
}

/// The listing id for the app `local` (its id here) by `handle`: at most 40
/// lowercase letters, digits and `-`, as `explore::valid_id` wants. The app's
/// part never holds "--", so the first "--" is where the handle starts, and
/// two makers' ids can't meet (`notes-b` by `cd` and `notes` by `b_cd` are
/// `notes-b--cd` and `notes--b-cd`). An id too long to fit is cut and ends
/// with a few characters of its hash, so two of one maker's apps that start
/// alike never share a listing.
pub fn listing_id(local: &str, handle: &str) -> String {
    let clean = |s: &str| -> String {
        s.to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("-")
    };
    // Every character kept, so each handle has its own: `_` becomes `-`.
    let handle: String = handle
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let room = 40usize.saturating_sub(handle.len() + 2);
    let base = clean(local);
    let base = if base.len() <= room {
        base
    } else {
        let mark = &openvaffel_platform::sha256(local.as_bytes())[..6];
        let cut = base[..room.saturating_sub(mark.len() + 1)].trim_end_matches('-');
        format!("{cut}-{mark}")
    };
    let base = if base.is_empty() { "app" } else { &base };
    format!("{base}--{handle}")
}

/// One line of text: line breaks and tabs become spaces, other control
/// characters go, and the ends are trimmed (the Gallery takes one line).
fn one_line(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect::<String>()
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The app in `folder`, ready to send as `id`. `shot` takes the screenshot
/// of an app folder into a PNG file (`explore::screenshot`; a stand-in in
/// tests); it sees only the shared file's code, never the app's data.
pub fn prepare(
    folder: &Path,
    id: &str,
    l: &Listing,
    shot: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<Submission> {
    if !explore::valid_id(id) {
        bail!("This app's name can't be used as a Gallery id.");
    }
    let info = make::read_info(folder)?;
    // Not while a change swaps its code, or Delete takes it away.
    let _held = make::lock_app(folder)?.ok_or_else(|| anyhow!(make::BEING_CHANGED))?;
    let work = tempfile::Builder::new()
        .prefix("openvaffel-publish-")
        .tempdir()?;
    let file = share::export(folder, Some(work.path()))?;
    let bytes = std::fs::read(&file)?;
    if bytes.len() as u64 > explore::MAX_FILE {
        bail!(
            "This app is {} MB. The Gallery takes apps up to 25 MB.",
            bytes.len() >> 20
        );
    }
    let received = share::open(&file)?;
    let icon = share::icon(&received);
    if !explore::icon_is_inert(&icon) {
        let _ = std::fs::remove_dir_all(&received.dir);
        bail!("This app's icon has scripts or outside links in it. The Gallery takes plain drawings only.");
    }
    let picture = work.path().join("shot.png");
    let taken = shot(&received.dir.join("app"), &picture);
    let _ = std::fs::remove_dir_all(&received.dir);
    let screenshot = taken
        .and_then(|_| Ok(std::fs::read(&picture)?))
        .ok()
        .filter(|b| !b.is_empty() && b.len() as u64 <= 4 << 20)
        .ok_or_else(|| {
            anyhow!(
                "OpenVaffel couldn't take a picture of this app, so nothing was sent. Try again."
            )
        })?;
    Ok(Submission {
        id: id.to_string(),
        name: one_line(&l.name),
        tagline: one_line(&l.tagline),
        description: one_line(&l.description),
        category: one_line(&l.category),
        licence: one_line(&l.licence),
        // Got from the Gallery: a remix of that listing (unless it is the
        // maker's own listing coming back as a new version).
        remixed_from: info.explore.map(|o| o.id).filter(|o| o != id),
        file: bytes,
        icon,
        screenshot,
    })
}

/// Publishes the app in `folder`: signed in, with a name and @handle, its
/// file and listing go to the review queue.
pub fn publish(
    server: &Server,
    vault: &dyn Vault,
    folder: &Path,
    l: &Listing,
    shot: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<Published> {
    // Asked first, so a missing sign-in or name never costs an upload.
    let Some(me) = account::summary(server, vault)? else {
        return Ok(Published::NeedsSignIn);
    };
    let (Some(handle), Some(_)) = (me.handle.as_deref(), me.name.as_deref()) else {
        return Ok(Published::NeedsProfile);
    };
    let info = make::read_info(folder).context("reading the app")?;
    let s = prepare(folder, &listing_id(&info.id, handle), l, shot)?;
    account::publish(server, vault, &s)
}

/// Where one of the person's apps stands in the Gallery.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    /// "waiting" (sent, not yet checked), "published" (in the Gallery), or
    /// "rejected" (the last one sent wasn't taken; `reason` says why).
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The status of the listing `id` in `mine` (`GET /v1/apps/mine`), or None
/// when it was never sent. The newest sending decides, then whether it's
/// listed.
pub fn status_of(mine: &Value, id: &str) -> Option<Status> {
    let newest = mine["submissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["app_id"] == id)
        .max_by_key(|s| s["created_at"].as_i64().unwrap_or(0));
    let listed = mine["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|a| a["id"] == id && a["listed"] == true);
    let state = newest.and_then(|s| s["status"].as_str());
    match state {
        Some("pending" | "approving") => Some(Status {
            state: "waiting",
            reason: None,
        }),
        _ if listed => Some(Status {
            state: "published",
            reason: None,
        }),
        Some("rejected") => Some(Status {
            state: "rejected",
            reason: newest
                .and_then(|s| s["reason"].as_str())
                .map(one_line)
                .filter(|r| !r.is_empty())
                .map(|r| r.chars().take(500).collect()),
        }),
        _ => None,
    }
}

/// Where each of `apps` stands in the Gallery, by its id here (only those
/// ever sent), or None when signed out. Nothing is asked when there are no
/// apps, or when the account has no @handle (it can't have published).
pub fn statuses(
    server: &Server,
    vault: &dyn Vault,
    apps: &[make::AppInfo],
) -> Result<Option<serde_json::Map<String, Value>>> {
    if !account::signed_in(vault) {
        return Ok(None);
    }
    if apps.is_empty() {
        return Ok(Some(Default::default()));
    }
    let Some(me) = account::summary(server, vault)? else {
        return Ok(None);
    };
    let Some(handle) = me.handle else {
        return Ok(Some(Default::default()));
    };
    let Some(mine) = account::my_apps(server, vault)? else {
        return Ok(None);
    };
    Ok(Some(
        apps.iter()
            .filter_map(|a| {
                let s = status_of(&mine, &listing_id(&a.id, &handle))?;
                Some((a.id.clone(), serde_json::to_value(s).ok()?))
            })
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::test_server::serve;
    use serde_json::json;
    use std::cell::RefCell;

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

    fn signed_in() -> Memory {
        Memory(RefCell::new(Some(SESSION.into())))
    }

    fn account(handle: Option<&str>) -> (u16, &'static str, String) {
        let a = json!({ "email": "a@b.co", "handle": handle, "name": handle.map(|_| "Ada"), "plan": "free",
            "past_due": false, "left": { "builds": { "low": 1, "high": 1 } } });
        (200, "application/json", a.to_string())
    }

    /// An app folder as `make` keeps one: code, an icon and saved data.
    fn app_folder(tag: &str, explore: Option<&str>) -> tempfile::TempDir {
        let d = tempfile::Builder::new()
            .prefix(&format!("ov-gallery-{tag}-"))
            .tempdir()
            .unwrap();
        let f = d.path();
        std::fs::create_dir_all(f.join("app")).unwrap();
        std::fs::create_dir_all(f.join("data")).unwrap();
        std::fs::write(f.join("app/index.html"), "<h1>Tally</h1>").unwrap();
        std::fs::write(f.join("data/store.json"), r#"{"secret":"diary"}"#).unwrap();
        std::fs::write(
            f.join("icon.svg"),
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#fa0"/></svg>"##,
        )
        .unwrap();
        let origin = explore
            .map(|id| json!({ "id": id, "version": 1, "sha256": "", "powers": [], "code": "" }));
        let info = json!({ "id": "tally", "name": "Tally", "provider": "", "model": "m", "created": 0, "explore": origin });
        std::fs::write(f.join("app.json"), info.to_string()).unwrap();
        d
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\npicture";

    fn png(_: &Path, out: &Path) -> Result<()> {
        std::fs::write(out, PNG)?;
        Ok(())
    }

    fn listing() -> Listing {
        Listing {
            name: " Tally ".into(),
            tagline: "Counts\nthings".into(),
            description: "Line one.\r\n\r\nLine\ttwo.\u{7}".into(),
            category: "Life".into(),
            licence: "MIT".into(),
        }
    }

    #[test]
    fn listing_ids_are_the_apps_id_with_the_handle() {
        assert_eq!(listing_id("tally", "ada"), "tally--ada");
        assert_eq!(
            listing_id("tally-2", "ada_lovelace"),
            "tally-2--ada-lovelace"
        );
        // Two makers can't land on one id.
        assert_ne!(listing_id("notes-b", "cd"), listing_id("notes", "b_cd"));
        assert_ne!(listing_id("a", "b__c"), listing_id("a", "b_c"));
        // At most 40, never ending a part in "-", always valid.
        let long = listing_id(&"word-".repeat(20), "a_handle_of_twenty_c");
        assert!(long.len() <= 40 && explore::valid_id(&long), "{long}");
        assert!(long.ends_with("--a-handle-of-twenty-c"), "{long}");
        assert_eq!(long.matches("--").count(), 1, "{long}");
        // Two long ids that start alike stay two listings.
        let (a, b) = (
            listing_id("some-long-name-here-abc", "a_handle_of_twenty_c"),
            listing_id("some-long-name-here-abc-2", "a_handle_of_twenty_c"),
        );
        assert_ne!(a, b);
        assert!(a.len() <= 40 && b.len() <= 40 && explore::valid_id(&a) && explore::valid_id(&b));
        // And the same app always gets the same one.
        assert_eq!(
            a,
            listing_id("some-long-name-here-abc", "a_handle_of_twenty_c")
        );
        assert_eq!(listing_id("", "ada"), "app--ada");
        assert_eq!(listing_id("--", "ada"), "app--ada");
        for (local, handle) in [
            ("Tea Timer!", "bob"),
            ("x".repeat(60).as_str(), "zed"),
            ("ünï", "q_q"),
        ] {
            let id = listing_id(local, handle);
            assert!(explore::valid_id(&id), "{id}");
        }
    }

    #[test]
    fn the_text_goes_as_one_line() {
        assert_eq!(one_line(" a\n\nb\tc\u{0}d "), "a b cd");
        assert_eq!(one_line("\r\n"), "");
    }

    #[test]
    fn prepare_sends_the_shared_file_never_the_data() {
        let d = app_folder("prep", None);
        let mut looked_at = None;
        let s = prepare(d.path(), "tally-ada", &listing(), |dir, out| {
            looked_at = Some(dir.to_path_buf());
            // The screenshot sees the shared file's code only.
            assert!(dir.join("index.html").is_file());
            assert!(!dir.join("../data").exists());
            png(dir, out)
        })
        .unwrap();
        assert_eq!(s.id, "tally-ada");
        assert_eq!(
            (s.name.as_str(), s.tagline.as_str()),
            ("Tally", "Counts things")
        );
        assert_eq!(s.description, "Line one. Line two.");
        assert_eq!((s.category.as_str(), s.licence.as_str()), ("Life", "MIT"));
        assert_eq!(s.remixed_from, None);
        assert_eq!(s.screenshot, PNG);
        assert!(s.icon.contains("<rect"), "{}", s.icon);
        // The file is what Share makes: code and icon, no data.
        let f = tempfile::tempdir().unwrap();
        let path = f.path().join("x.vaffel");
        std::fs::write(&path, &s.file).unwrap();
        let r = share::open(&path).unwrap();
        assert_eq!(r.name, "Tally");
        assert!(!r.dir.join("data").exists());
        let _ = std::fs::remove_dir_all(&r.dir);
        // The unpacked copy the screenshot used is gone.
        assert!(!looked_at.unwrap().exists());
    }

    #[test]
    fn an_app_from_the_gallery_is_a_remix_unless_its_the_makers_own() {
        let d = app_folder("remix", Some("tally"));
        let s = prepare(d.path(), "tally-ada", &listing(), png).unwrap();
        assert_eq!(s.remixed_from.as_deref(), Some("tally"));
        let d = app_folder("own", Some("tally-ada"));
        let s = prepare(d.path(), "tally-ada", &listing(), png).unwrap();
        assert_eq!(s.remixed_from, None);
    }

    #[test]
    fn no_screenshot_means_nothing_is_sent() {
        let d = app_folder("noshot", None);
        let want =
            "OpenVaffel couldn't take a picture of this app, so nothing was sent. Try again.";
        let e = prepare(d.path(), "tally-ada", &listing(), |_, _| {
            bail!("the Runner crashed")
        })
        .unwrap_err();
        assert_eq!(e.to_string(), want);
        // Taken, but empty.
        let e = prepare(d.path(), "tally-ada", &listing(), |_, out| {
            Ok(std::fs::write(out, "")?)
        })
        .unwrap_err();
        assert_eq!(e.to_string(), want);
        assert!(prepare(d.path(), "Not An Id", &listing(), png).is_err());
    }

    #[test]
    fn publishing_asks_who_first_and_sends_only_with_a_name() {
        let d = app_folder("pub", Some("tally"));
        // Signed out: nothing asked, no screenshot taken.
        let nowhere = Server::at("http://127.0.0.1:1").unwrap();
        let r = publish(
            &nowhere,
            &Memory::default(),
            d.path(),
            &listing(),
            |_, _| panic!("screenshot"),
        )
        .unwrap();
        assert_eq!(r, Published::NeedsSignIn);
        let (base, seen) = serve(vec![
            account(None),
            account(Some("ada")),
            (
                201,
                "application/json",
                json!({ "submission": "c".repeat(24), "app": "tally--ada" }).to_string(),
            ),
        ]);
        let server = Server::at(&base).unwrap();
        // No @handle yet: no screenshot, no upload.
        let r = publish(&server, &signed_in(), d.path(), &listing(), |_, _| {
            panic!("screenshot")
        })
        .unwrap();
        assert_eq!(r, Published::NeedsProfile);
        assert_eq!(seen.recv().unwrap().path, "/v1/account");
        let r = publish(&server, &signed_in(), d.path(), &listing(), png).unwrap();
        assert_eq!(
            r,
            Published::Waiting {
                app: "tally--ada".into(),
                submission: "c".repeat(24)
            }
        );
        assert_eq!(seen.recv().unwrap().path, "/v1/account");
        let sent = seen.recv().unwrap();
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            ("POST", "/v1/apps")
        );
        let body = String::from_utf8_lossy(&sent.raw);
        assert!(body.contains("name=\"id\"\r\n\r\ntally--ada\r\n"), "{body}");
        assert!(
            body.contains("name=\"remixed_from\"\r\n\r\ntally\r\n"),
            "{body}"
        );
    }

    #[test]
    fn the_newest_sending_decides_then_the_listing() {
        let mine = json!({
            "apps": [{ "id": "a--ada", "listed": true }, { "id": "b--ada", "listed": false }, { "id": "c--ada", "listed": true }, { "id": "d--ada", "listed": false }],
            "submissions": [
                { "app_id": "a--ada", "status": "approved", "created_at": 1 },
                { "app_id": "b--ada", "status": "rejected", "reason": "It\nopens blank.", "created_at": 2 },
                { "app_id": "b--ada", "status": "pending", "created_at": 1 },
                { "app_id": "c--ada", "status": "approving", "created_at": 5 },
                { "app_id": "c--ada", "status": "approved", "created_at": 4 },
                { "app_id": "d--ada", "status": "rejected", "reason": null, "created_at": 3 },
                { "app_id": "e--ada", "status": "pending", "created_at": 3 },
            ],
        });
        let s = |id| status_of(&mine, id).map(|s| (s.state, s.reason));
        assert_eq!(s("a--ada"), Some(("published", None)));
        assert_eq!(
            s("b--ada"),
            Some(("rejected", Some("It opens blank.".into())))
        );
        assert_eq!(s("c--ada"), Some(("waiting", None)));
        assert_eq!(s("d--ada"), Some(("rejected", None)));
        assert_eq!(s("e--ada"), Some(("waiting", None)));
        assert_eq!(s("f--ada"), None);
        // A listed app with a rejected newer version still shows as published.
        let mine = json!({ "apps": [{ "id": "a--ada", "listed": true }],
            "submissions": [{ "app_id": "a--ada", "status": "rejected", "created_at": 9 }] });
        assert_eq!(status_of(&mine, "a--ada").unwrap().state, "published");
    }

    #[test]
    fn statuses_go_by_the_apps_id_here() {
        let app = |id: &str| -> make::AppInfo {
            serde_json::from_value(
                json!({ "id": id, "name": id, "provider": "", "model": "", "created": 0 }),
            )
            .unwrap()
        };
        let apps = [app("tally"), app("notes")];
        // Signed out: None, and nothing asked.
        let nowhere = Server::at("http://127.0.0.1:1").unwrap();
        assert_eq!(statuses(&nowhere, &Memory::default(), &apps).unwrap(), None);
        // No apps: nothing asked.
        assert_eq!(
            statuses(&nowhere, &signed_in(), &[]).unwrap(),
            Some(Default::default())
        );
        let mine = json!({ "apps": [{ "id": "tally--ada", "listed": true }], "submissions": [] });
        let (base, seen) = serve(vec![
            account(None),
            account(Some("ada")),
            (200, "application/json", mine.to_string()),
        ]);
        let server = Server::at(&base).unwrap();
        // No @handle: nothing published, so only the account is asked.
        assert_eq!(
            statuses(&server, &signed_in(), &apps).unwrap(),
            Some(Default::default())
        );
        let got = statuses(&server, &signed_in(), &apps).unwrap().unwrap();
        assert_eq!(
            Value::Object(got),
            json!({ "tally": { "state": "published" } })
        );
        let paths: Vec<String> = seen.try_iter().map(|s| s.path).collect();
        assert_eq!(paths, ["/v1/account", "/v1/account", "/v1/apps/mine"]);
    }
}
