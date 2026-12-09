//! openvaffel new "<what you want>"     make an app and install it
//! openvaffel change <app> "<change>"   change an app (its data is kept)
//! openvaffel undo <app>                put back the version before the last change
//! openvaffel list                      your apps
//! openvaffel reinstall [app]           copy the current Runner into your apps again
//! openvaffel setup                     install the OpenVaffel window (list + New App)
//! openvaffel serve                     the Helper (apps start it when needed)
//! openvaffel mcp                       an MCP server on stdio, for any MCP client
use std::time::Duration;

use anyhow::{bail, Result};
use openvaffel_core::make::Refreshed;
use openvaffel_core::{install, make, paths};
use openvaffel_platform::handover::{self, Outcome};
use openvaffel_platform::Quit;
use serde_json::json;

mod helper;
mod mcp;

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

/// Installs "OpenVaffel" itself: a Runner copy marked as the manager, recorded
/// so the Helper trusts exactly this copy to make apps. The running window
/// and Helper are the old code, so the window is quit and the Helper steps
/// aside first; the new window then starts the new Helper.
fn setup() -> Result<()> {
    let recorded = helper::manager_record()
        .and_then(|m| m.get("installed")?.as_str().map(std::path::PathBuf::from));
    let quit = recorded
        .as_deref()
        .map(|p| openvaffel_platform::quit_app(p, Duration::from_secs(10)));
    let helper = handover::retire_running(&paths::root(), Duration::from_secs(10));
    let finish = finish(quit, &helper);
    if let Some(line) = &finish.helper {
        say(line);
    }

    let folder = paths::root().join("manager");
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
    let record = json!({ "installed": app, "cdhash": install::cdhash(&app) });
    std::fs::write(
        paths::root().join("manager.json"),
        serde_json::to_string_pretty(&record)?,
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
                eprintln!("It stopped before it was finished: {why}");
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
        ["share", app, dir] => println!("{}", openvaffel_core::share::export(&make::find(app)?, Some(std::path::Path::new(dir)))?.display()),
        ["import", file] => {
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
        ["explore-install", id] => {
            let info = openvaffel_core::explore::install(id)?;
            println!("installed: {}", info.installed.map(|p| p.display().to_string()).unwrap_or_default());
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
                setup()?;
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
                    if let Some(k) = openvaffel_core::model::legacy_key(var) {
                        openvaffel_core::keys::set(&id, &k)?;
                        eprintln!("Saved the {} key in the Keychain.", p.name);
                    }
                }
            }
        }
        ["setup"] => setup()?,
        ["serve"] => helper::serve()?,
        ["mcp"] => mcp::serve()?,
        _ => bail!(
            "usage:\n  openvaffel new \"<what you want>\"\n  openvaffel change <app> \"<change>\"\n  openvaffel undo <app>\n  openvaffel list\n  openvaffel share <app>\n  openvaffel import <file.vaffel>\n  openvaffel reinstall [<app>]\n  openvaffel setup\n  openvaffel serve\n  openvaffel mcp"
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
