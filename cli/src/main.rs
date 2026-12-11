//! openvaffel new "<what you want>"     make an app and install it
//! openvaffel change <app> "<change>"   change an app (its data is kept)
//! openvaffel undo <app>                put back the version before the last change
//! openvaffel list                      your apps
//! openvaffel reinstall [app]           copy the current Runner into your apps again
//! openvaffel setup [--force]           install the OpenVaffel window (list + New App)
//! openvaffel serve                     the Helper (apps start it when needed)
//! openvaffel mcp                       an MCP server on stdio, for any MCP client
//! openvaffel update-apply [pid]        install a staged update (the Helper starts it)
//! openvaffel update-verify <manifest> <signature> <file>   check a release's update files
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Result};
use openvaffel_core::make::Refreshed;
use openvaffel_core::{install, make, paths};
use openvaffel_platform::handover::{self, Outcome};
use openvaffel_platform::Quit;

mod helper;
mod mcp;
mod update;

fn say(s: &str) {
    eprintln!("{s}");
}

const MANAGER_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024" role="img" aria-label="OpenVaffel icon"><rect width="1024" height="1024" rx="0" fill="#F6B93B"/><rect x="312.3" y="378.9" width="112.6" height="204.8" rx="56.3" fill="#2A1D0A"/><rect x="599.0" y="378.9" width="112.6" height="204.8" rx="56.3" fill="#2A1D0A"/></svg>"##;

/// What setup says and how it reopens the window, from how quitting the
/// window and retiring the Helper went.
struct Finish {
    /// Open the new window in the background (as before), not in front.
    quiet: bool,
    /// One line about the Helper, when there's something to tell.
    helper: Option<String>,
    /// The last line, when the update isn't done yet.
    last: Option<&'static str>,
}

fn finish(quit: Option<Quit>, helper: &Outcome) -> Finish {
    Finish {
        // Only a window that was open comes back in front.
        quiet: !matches!(quit, Some(Quit::Quit | Quit::Refused)),
        helper: match helper {
            Outcome::Stopped => Some("Stopped the old Helper.".into()),
            Outcome::StillRunning(why) => Some(format!("The old Helper is still running ({why}).")),
            _ => None,
        },
        last: (quit == Some(Quit::Refused))
            .then_some("Quit OpenVaffel and open it again to finish the update."),
    }
}

/// What setup says about bringing the saved apps up to date: nothing when
/// they all were already.
fn apps_summary(results: &[(String, Refreshed)]) -> Vec<String> {
    let named = |want: fn(&Refreshed) -> bool| -> Vec<&str> {
        results
            .iter()
            .filter(|(_, r)| want(r))
            .map(|(n, _)| n.as_str())
            .collect()
    };
    let mut lines = Vec::new();
    match named(|r| *r == Refreshed::Updated).len() {
        0 => {}
        1 => lines.push("Brought 1 app up to date.".to_string()),
        n => lines.push(format!("Brought {n} apps up to date.")),
    }
    let open = named(|r| *r == Refreshed::Open);
    if !open.is_empty() {
        lines.push(format!(
            "Open now, brought up to date once closed: {}.",
            open.join(", ")
        ));
    }
    let busy = named(|r| *r == Refreshed::Busy);
    if !busy.is_empty() {
        lines.push(format!(
            "Being changed now, brought up to date later: {}.",
            busy.join(", ")
        ));
    }
    for (name, r) in results {
        if let Refreshed::Failed(why) = r {
            lines.push(format!("Couldn't bring {name} up to date: {why}"));
        }
    }
    lines
}

/// A downloaded OpenVaffel is the manager itself, wherever the person put
/// it: recorded (with its code hash) so the Helper trusts it. Nothing is
/// installed or written into it. Refused when it runs from a place it can't
/// stay, or isn't signed by the developer its Helper is. Another downloaded
/// OpenVaffel already recorded keeps the job unless `take_over` (setup run
/// by hand), so two copies never take it from each other in turn. A copy
/// built from source gives the job up and stays where it is (the person is
/// told once that it can go), unless it was set up by hand over a
/// downloaded one (`setup --force`): then it too keeps the job until setup
/// is run by hand.
pub(crate) fn own_shipped(
    root: &Path,
    shipped: &openvaffel_platform::Shipped,
    take_over: bool,
) -> Result<()> {
    use openvaffel_platform::canonical;
    if openvaffel_platform::temporary_place(&shipped.app) {
        bail!(openvaffel_platform::MOVE_TO_APPLICATIONS);
    }
    let folder = root.join("manager");
    std::fs::create_dir_all(folder.join("app"))?;
    if !folder.join("icon.png").exists() {
        let _ = install::render_png(MANAGER_ICON, &folder.join("icon.png"));
    }
    let cdhash = install::cdhash(&shipped.app);
    let record = helper::manager_record_in(root);
    let field = |k: &str| record.as_ref()?.get(k)?.as_str().map(str::to_owned);
    let recorded = field("installed").map(PathBuf::from);
    let this_one = |p: &Path| canonical(p) == canonical(&shipped.app);
    if recorded.as_deref().is_some_and(this_one) && field("cdhash") == cdhash {
        return Ok(());
    }
    if let Some(team) = openvaffel_platform::signing_team(&shipped.helper) {
        if openvaffel_platform::signing_team(&shipped.app).as_deref() != Some(team.as_str()) {
            bail!(
                "{} isn't signed by OpenVaffel's developer, or it was changed",
                shipped.app.display()
            );
        }
    }
    if let Some(other) = recorded.filter(|p| p.exists() && !this_one(p)) {
        if openvaffel_platform::shipped_in(&other).is_some() {
            if !take_over {
                bail!(
                    "The OpenVaffel at {} looks after your apps. Open that one, or delete it \
                     and open this one again.",
                    other.display()
                );
            }
        } else if field_true(&record, "forced") && !take_over {
            bail!(
                "The OpenVaffel at {} was set up to look after your apps. To use this one \
                 instead, run its setup: {} setup",
                other.display(),
                shipped.helper.display()
            );
        } else {
            let place = other.parent().unwrap_or(&other);
            eprintln!(
                "An older OpenVaffel is in {}; you can move it to the Trash.",
                place.display()
            );
        }
    }
    helper::record_manager(root, &shipped.app, cdhash.as_deref(), false)
}

fn field_true(record: &Option<serde_json::Value>, k: &str) -> bool {
    record
        .as_ref()
        .and_then(|r| r.get(k)?.as_bool())
        .unwrap_or(false)
}

/// Setup for a downloaded OpenVaffel: nothing to install, only to record it
/// (its window does this too when it opens) and bring the saved apps up to
/// date with its Runner and its Helper's place.
fn setup_shipped(shipped: &openvaffel_platform::Shipped) -> Result<()> {
    own_shipped(&paths::root(), shipped, true)?;
    let helper = handover::retire_running(&paths::root(), Duration::from_secs(10));
    if let Some(line) = finish(None, &helper).helper {
        say(&line);
    }
    for line in apps_summary(&make::refresh_all()) {
        say(&line);
    }
    eprintln!("Ready: {}", shipped.app.display());
    Ok(())
}

/// `setup`, noted for updates on Windows: Setup runs it silently after an
/// update, so a failure is kept for OpenVaffel's window to tell.
fn setup_noted(force: bool) -> Result<()> {
    let result = setup(force);
    // Only an install made by Setup (place() runs codesign on a Mac).
    let installed = cfg!(windows)
        && matches!(
            openvaffel_platform::update::place(),
            openvaffel_platform::update::Place::Here(_)
        );
    if installed {
        if let Some(u) = openvaffel_core::update::Updater::for_this() {
            let why = result.as_ref().err().map(|e| format!("{e:#}"));
            u.record_setup(why.as_deref());
        }
    }
    result
}

/// Installs "OpenVaffel" itself: a Runner copy marked as the manager, recorded
/// so the Helper trusts exactly this copy to make apps. The running window
/// and Helper are the old code, so the window is quit and the Helper steps
/// aside first; the new window then starts the new Helper.
/// `force`: even over a downloaded OpenVaffel that looks after the apps now.
fn setup(force: bool) -> Result<()> {
    if let Some(shipped) = openvaffel_platform::shipped() {
        return setup_shipped(&shipped);
    }
    let recorded =
        helper::manager_record().and_then(|m| m.get("installed")?.as_str().map(PathBuf::from));
    if let Some(downloaded) = recorded
        .as_deref()
        .filter(|p| !force && openvaffel_platform::shipped_in(p).is_some())
    {
        bail!(
            "The downloaded OpenVaffel at {} looks after your apps. To use this build \
             instead, run: openvaffel setup --force",
            downloaded.display()
        );
    }
    // Set up over a downloaded OpenVaffel (by hand: `--force`), or over a
    // build set up so before: a downloaded one opening later doesn't take
    // the job back by itself (`own_shipped`).
    let forced = recorded
        .as_deref()
        .is_some_and(|p| openvaffel_platform::shipped_in(p).is_some())
        || field_true(&helper::manager_record(), "forced");
    let quit = recorded
        .as_deref()
        .map(|p| openvaffel_platform::quit_app(p, Duration::from_secs(10)));
    let helper = handover::retire_running(&paths::root(), Duration::from_secs(10));
    let finish = finish(quit, &helper);
    if let Some(line) = &finish.helper {
        say(line);
    }

    let folder = openvaffel_platform::names::manager_folder();
    std::fs::create_dir_all(folder.join("app"))?;
    // A second copy (the proof of concept) takes its own name, so it never replaces the first.
    let name =
        openvaffel_platform::names::var("MANAGER_NAME").unwrap_or_else(|_| "OpenVaffel".into());
    let app = install::install_as(&folder, "manager", &name, MANAGER_ICON, true)?;
    // The person's own OpenAs.app from before the rename goes, now that
    // OpenVaffel.app is in its place: only the copy manager.json records,
    // only if it has the old manager id and belongs to this setup, and never
    // for a second copy with its own name (OPENVAFFEL_MANAGER_NAME).
    let old_manager = format!("{}manager", openvaffel_platform::names::OLD_ID_PREFIX);
    if let Some(old) = recorded.filter(|old| {
        openvaffel_platform::names::env("MANAGER_NAME").is_none()
            && *old != app
            && openvaffel_platform::is_install(old)
            && paths::in_install_dir(old)
            && install::owned_by(old, &folder)
            && openvaffel_platform::read_identity(old).is_some_and(|w| w.id == old_manager)
    }) {
        openvaffel_platform::remove_install(&old);
        eprintln!("Removed {}", old.display());
    }
    helper::record_manager(
        &paths::root(),
        &app,
        install::cdhash(&app).as_deref(),
        forced,
    )?;
    eprintln!("Installed {}", app.display());
    // Saved apps are copies of the Runner too: the closed ones get the new
    // one now, the open ones from the Helper once they're closed.
    for line in apps_summary(&make::refresh_all()) {
        say(&line);
    }
    // In the background unless it was open, so it never takes over the screen.
    openvaffel_platform::launch(&app, finish.quiet)?;
    if let Some(line) = finish.last {
        say(line);
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Release: OpenVaffel.app before its Helper and Runner go in (see
    // scripts/release_mac.sh). It touches no setup, so it comes first.
    if let [ship, runner, app] = args.as_slice() {
        if ship == "ship" {
            return install::ship(runner.as_ref(), app.as_ref(), MANAGER_ICON);
        }
    }
    // Updating OpenVaffel itself (docs/updates.md): these touch no setup
    // either. `update-apply` is started by the Helper for Restart;
    // `update-verify` is for the release scripts.
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["update-apply"] => return update::apply(None),
        ["update-apply", pid] => return update::apply(Some(pid.parse()?)),
        ["update-verify", manifest, signature, file] => {
            return update::verify_release(manifest.as_ref(), signature.as_ref(), file.as_ref())
        }
        _ => {}
    }
    // Before anything can make an app under the new rule.
    if let Err(e) = make::migrate_internet() {
        eprintln!("couldn't carry the apps' internet setting over: {e}");
    }
    // Keys saved when this was called OpenAs, once.
    openvaffel_core::keys::carry_over();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        // Builds an app with the step-wise builder (same limits as the window)
        // and installs it.
        ["new", prompt] => {
            let (ws, f) = openvaffel_core::agent::new_draft(prompt, &make::Events::lines(&say))?;
            if let Some(why) = &f.unfinished {
                eprintln!("{why} What it made so far is saved; ask for changes to finish it.");
            }
            let info = make::install_draft(&ws, &f.name)?;
            println!("installed: {}
summary: {}", info.name, f.summary);
            if let Some(p) = &info.installed {
                // A test run never brings a window in front of the person.
                let quiet = openvaffel_platform::names::var("QUIET_WINDOW").is_ok();
                openvaffel_platform::launch(p, quiet)?;
            }
        }
        // A change, kept straight away (in the app's column it waits for Save).
        ["change", app, request] => {
            let (_, f) = openvaffel_core::agent::change(app, request, &make::Events::lines(&say))?;
            openvaffel_core::agent::save_change(app)?;
            println!("changed: {app}
summary: {}", f.summary);
        }
        ["make-start", request] => {
            let ws = openvaffel_core::agent::start_make(request, &std::env::current_exe()?, true)?;
            println!("{}", ws.display());
        }
        // Share an app as one file (code and icon, never data), or install one.
        ["share", app] => println!("{}", openvaffel_core::share::export(&make::find(app)?, None)?.display()),
        // An app's own Share… menu item: the file for the share sheet (or,
        // on Windows, in Downloads and shown), as JSON (`file`, `revealed`).
        ["share-export", app] => println!("{}", helper::share_export(&make::find(app)?, &paths::root())?),
        ["share", app, dir] => println!("{}", openvaffel_core::share::export(&make::find(app)?, Some(std::path::Path::new(dir)))?.display()),
        ["import", file] => {
            use openvaffel_core::account;
            if !account::may_get(&account::Server::current()?, &account::Keychain)? {
                anyhow::bail!("Getting apps needs an account. Sign in in OpenVaffel's window first.");
            }
            let r = openvaffel_core::share::open(std::path::Path::new(file))?;
            let info = openvaffel_core::share::install(&r, &r.name.clone())?;
            println!("installed: {}", info.installed.map(|p| p.display().to_string()).unwrap_or_default());
        }
        // Explore (docs/explore-catalog.md). `explore-add` is for its owner:
        // it puts a saved app into a catalog folder, as published later.
        ["explore-list"] => {
            let (_, apps) = openvaffel_core::explore::list()?;
            for e in apps {
                println!("{}  v{}  {}  ({})", e.id, e.version, e.name, e.powers.join(", "));
            }
        }
        // Like Get in OpenVaffel's window: it needs the account signed in there.
        ["explore-install", id] => {
            use openvaffel_core::account;
            match account::get_app(&account::Server::current()?, &account::Keychain, id, None, openvaffel_core::explore::install_listed)? {
                account::Gate::NeedsSignIn => anyhow::bail!("Getting apps from the Gallery needs an account. Sign in in OpenVaffel's window first."),
                account::Gate::Changed(_) => anyhow::bail!("The Gallery's listing changed while getting it. Try again."),
                account::Gate::Done(info) => println!("installed: {}", info.installed.map(|p| p.display().to_string()).unwrap_or_default()),
            }
        }
        // What the Helper would do with a link from the website, changing
        // nothing: open an unchanged copy with the words, or offer the
        // listing (a link never installs).
        ["explore-link", link] => {
            use openvaffel_core::explore;
            let link = explore::Link::parse(link)?;
            match explore::follow(&link)? {
                explore::Followed::Open(info) => {
                    println!("would open {} ({}), its change box holding {:?}", info.name, info.id, link.prompt);
                }
                explore::Followed::Offer(e) => println!("would offer {} ({}) with Get, holding {:?}", e.name, e.id, link.prompt),
            }
        }
        ["explore-add", app, catalog, fields @ ..] => {
            let field = |k: &str| {
                fields
                    .iter()
                    .find_map(|f| f.strip_prefix(&format!("{k}=")))
                    .map(str::to_string)
            };
            let need = |k: &str| field(k).ok_or_else(|| anyhow::anyhow!("explore-add needs {k}=…"));
            let listing = openvaffel_core::explore::Listing {
                id: need("id")?,
                powers: field("powers").map(|p| {
                    p.split(',')
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .map(str::to_string)
                        .collect()
                }),
                tagline: need("tagline")?,
                category: need("category")?,
                description: field("description").unwrap_or_default(),
                maker: field("maker").unwrap_or_else(|| "OpenVaffel".into()),
                licence: field("licence").unwrap_or_else(|| "MIT".into()),
            };
            let shot = field("screenshot").map(std::path::PathBuf::from);
            let e = openvaffel_core::explore::publish(&make::find(app)?, std::path::Path::new(catalog), &listing, shot.as_deref())?;
            println!("added: {} v{} ({} bytes), asks for: {}", e.id, e.version, e.size, if e.powers.is_empty() { "nothing".into() } else { e.powers.join(", ") });
        }
        ["make-run", draft] => openvaffel_core::agent::make_run(std::path::Path::new(draft))?,
        ["keep", draft, name] => {
            let info = make::install_draft(std::path::Path::new(draft), name)?;
            println!("installed: {}", info.installed.map(|p| p.display().to_string()).unwrap_or_default());
        }
        // Development: an icon as it will look installed.
        ["icon-preview", svg, png] => {
            openvaffel_core::install::render_png(&std::fs::read_to_string(svg)?, std::path::Path::new(png))?;
        }
        ["icon-preview", svg, png, px] => {
            openvaffel_core::install::shaped(&std::fs::read_to_string(svg)?, px.parse()?)?.save_png(png)?;
        }
        // Development: what making one app would cost with this model.
        ["estimate", provider, model] => println!("{}", openvaffel_core::agent::estimate(provider, model).map_or("unknown".into(), |v| v.to_string())),
        ["spent"] => {
            let (total, v) = openvaffel_core::agent::spent();
            println!("total ${total:.2}\n{}", serde_json::to_string_pretty(&v["jobs"]).unwrap_or_default());
        }
        ["undo", app] => {
            make::undo(app)?;
            eprintln!("Put back the previous version.");
        }
        ["list"] => {
            for i in make::list()? {
                println!("{:24} {:24} {}", i.name, i.id, i.model);
            }
        }
        ["reinstall"] => {
            // One app that can't be reinstalled (open, say) doesn't stop the rest.
            for i in make::list()? {
                match make::reinstall(&i.id) {
                    Ok(i) => eprintln!("Reinstalled {}", i.name),
                    Err(e) => eprintln!("Couldn't reinstall {}: {e}", i.name),
                }
            }
            if paths::root().join("manager.json").exists() {
                setup(false)?;
            }
        }
        ["reinstall", app] => {
            let i = make::reinstall(app)?;
            eprintln!("Reinstalled {}", i.name);
        }
        ["import-key"] => {
            // Moves keys from an old .env into the Keychain, without printing them.
            for (id, p) in openvaffel_core::model::providers()? {
                if let Some(var) = &p.key_env {
                    let k = openvaffel_core::model::legacy_key(var)
                        .map(|k| openvaffel_core::keys::clean(&k))
                        .filter(|k| !k.is_empty());
                    if let Some(k) = k {
                        openvaffel_core::keys::set(&id, &k)?;
                        eprintln!("Saved the {} key in the Keychain.", p.name);
                    }
                }
            }
        }
        ["setup"] => setup_noted(false)?,
        ["setup", "--force"] => setup_noted(true)?,
        ["serve"] => helper::serve()?,

        ["mcp"] => mcp::serve()?,
        _ => bail!(
            "usage:\n  openvaffel new \"<what you want>\"\n  openvaffel change <app> \"<change>\"\n  openvaffel undo <app>\n  openvaffel list\n  openvaffel share <app>\n  openvaffel import <file.vaffel>\n  openvaffel reinstall [<app>]\n  openvaffel setup [--force]\n  openvaffel serve\n  openvaffel mcp"
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in downloaded OpenVaffel at `app` (unsigned, so as a build
    /// signed only on this Mac).
    #[cfg(target_os = "macos")]
    fn downloaded(app: &Path) -> openvaffel_platform::Shipped {
        let helpers = app.join("Contents/Helpers");
        std::fs::create_dir_all(helpers.join("Runner.app")).unwrap();
        std::fs::write(helpers.join("openvaffel"), "").unwrap();
        openvaffel_platform::shipped_in(app).unwrap()
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_downloaded_openvaffel_records_itself_once() {
        let tmp = std::env::temp_dir().join(format!("ov-own-{}", std::process::id()));
        let root = tmp.join("root");
        let me = downloaded(&tmp.join("Applications/OpenVaffel.app"));
        own_shipped(&root, &me, false).unwrap();
        let record = helper::manager_record_in(&root).unwrap();
        assert_eq!(record["installed"], json_path(&me.app));
        assert!(root.join("manager/app").is_dir() && root.join("manager/icon.png").is_file());
        // Recorded already: the record isn't written again, but a missing
        // manager folder comes back.
        let marked = serde_json::json!({ "installed": me.app, "cdhash": null, "mark": 1 });
        std::fs::write(root.join("manager.json"), marked.to_string()).unwrap();
        std::fs::remove_dir_all(root.join("manager")).unwrap();
        own_shipped(&root, &me, false).unwrap();
        assert_eq!(helper::manager_record_in(&root).unwrap()["mark"], 1);
        assert!(root.join("manager/app").is_dir() && root.join("manager/icon.png").is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_downloaded_openvaffel_in_a_temporary_place_records_nothing() {
        let tmp = std::env::temp_dir().join(format!("ov-moved-{}", std::process::id()));
        let root = tmp.join("root");
        let me = downloaded(&tmp.join("AppTranslocation/0A1B/d/OpenVaffel.app"));
        let e = own_shipped(&root, &me, false).unwrap_err();
        assert_eq!(e.to_string(), openvaffel_platform::MOVE_TO_APPLICATIONS);
        assert!(helper::manager_record_in(&root).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Two downloaded copies never take the job from each other in turn:
    /// only setup run by hand moves it to the second.
    /// A build set up by hand over a downloaded OpenVaffel (`setup
    /// --force`) keeps the job when a downloaded one opens; one set up
    /// plainly gives it up, and the downloaded one's own setup takes it.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_build_set_up_by_force_keeps_the_job() {
        let tmp = std::env::temp_dir().join(format!("ov-forced-{}", std::process::id()));
        let root = tmp.join("root");
        let me = downloaded(&tmp.join("Applications/OpenVaffel.app"));
        let built = tmp.join("Built/OpenVaffel.app");
        std::fs::create_dir_all(&built).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        helper::record_manager(&root, &built, None, true).unwrap();
        assert!(own_shipped(&root, &me, false).is_err());
        assert_eq!(
            helper::manager_record_in(&root).unwrap()["installed"],
            json_path(&built)
        );
        own_shipped(&root, &me, true).unwrap();
        let record = helper::manager_record_in(&root).unwrap();
        assert_eq!(record["installed"], json_path(&me.app));
        assert!(record.get("forced").is_none());
        // Set up plainly: the downloaded one takes over when it opens.
        helper::record_manager(&root, &built, None, false).unwrap();
        own_shipped(&root, &me, false).unwrap();
        assert_eq!(
            helper::manager_record_in(&root).unwrap()["installed"],
            json_path(&me.app)
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_second_downloaded_openvaffel_takes_over_only_by_hand() {
        let tmp = std::env::temp_dir().join(format!("ov-two-{}", std::process::id()));
        let root = tmp.join("root");
        let first = downloaded(&tmp.join("Applications/OpenVaffel.app"));
        let second = downloaded(&tmp.join("Desktop/OpenVaffel.app"));
        own_shipped(&root, &first, false).unwrap();
        assert!(own_shipped(&root, &second, false).is_err());
        assert_eq!(
            helper::manager_record_in(&root).unwrap()["installed"],
            json_path(&first.app)
        );
        own_shipped(&root, &second, true).unwrap();
        assert_eq!(
            helper::manager_record_in(&root).unwrap()["installed"],
            json_path(&second.app)
        );
        // The first, gone, gives the job up to whichever opens next.
        // (See below for a build set up by hand.)
        std::fs::remove_dir_all(&second.app).unwrap();
        own_shipped(&root, &first, false).unwrap();
        assert_eq!(
            helper::manager_record_in(&root).unwrap()["installed"],
            json_path(&first.app)
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    fn json_path(p: &Path) -> serde_json::Value {
        serde_json::json!(p)
    }

    #[test]
    fn setup_says_what_happened_to_the_saved_apps() {
        let r = |n: &str, r: Refreshed| (n.to_string(), r);
        assert!(apps_summary(&[]).is_empty());
        assert_eq!(
            apps_summary(&[r("Tea", Refreshed::Updated)]),
            ["Brought 1 app up to date."]
        );
        assert_eq!(
            apps_summary(&[
                r("Tea", Refreshed::Updated),
                r("Clock", Refreshed::Open),
                r("Notes", Refreshed::Updated),
                r("Sakura", Refreshed::Open),
                r("Tally", Refreshed::Busy),
                r("Plants", Refreshed::Failed("the disk is full".into())),
            ]),
            [
                "Brought 2 apps up to date.",
                "Open now, brought up to date once closed: Clock, Sakura.",
                "Being changed now, brought up to date later: Tally.",
                "Couldn't bring Plants up to date: the disk is full",
            ]
        );
    }

    #[test]
    fn setup_reopens_in_front_only_a_window_that_was_open() {
        let none = Outcome::NoneRunning;
        assert!(!finish(Some(Quit::Quit), &none).quiet);
        assert!(!finish(Some(Quit::Refused), &none).quiet);
        for quit in [None, Some(Quit::NotRunning), Some(Quit::Unsupported)] {
            assert!(finish(quit, &none).quiet, "{quit:?}");
        }
    }

    #[test]
    fn setup_tells_only_what_needs_telling() {
        let quiet = finish(Some(Quit::Quit), &Outcome::Retired);
        assert_eq!((quiet.helper, quiet.last), (None, None));
        assert_eq!(
            finish(None, &Outcome::Stopped).helper.as_deref(),
            Some("Stopped the old Helper.")
        );
        assert_eq!(
            finish(
                None,
                &Outcome::StillRunning("pid 7 is finishing its work".into())
            )
            .helper
            .as_deref(),
            Some("The old Helper is still running (pid 7 is finishing its work).")
        );
        assert_eq!(
            finish(Some(Quit::Refused), &Outcome::NoneRunning).last,
            Some("Quit OpenVaffel and open it again to finish the update.")
        );
    }
}
