//! openvaffel new "<what you want>"     make an app and install it
//! openvaffel change <app> "<change>"   change an app (its data is kept)
//! openvaffel undo <app>                put back the version before the last change
//! openvaffel list                      your apps
//! openvaffel reinstall [app]           copy the current Runner into your apps again
//! openvaffel setup                     install the OpenVaffel window (list + New App)
//! openvaffel serve                     the Helper (apps start it when needed)
//! openvaffel mcp                       an MCP server on stdio, for any MCP client
use anyhow::{bail, Result};
use openvaffel_core::{install, make, paths};
use serde_json::json;

mod helper;
mod mcp;

fn say(s: &str) {
    eprintln!("{s}");
}

const MANAGER_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024" role="img" aria-label="OpenVaffel icon"><rect width="1024" height="1024" rx="0" fill="#F6B93B"/><rect x="312.3" y="378.9" width="112.6" height="204.8" rx="56.3" fill="#2A1D0A"/><rect x="599.0" y="378.9" width="112.6" height="204.8" rx="56.3" fill="#2A1D0A"/></svg>"##;

/// Installs "OpenVaffel" itself: a Runner copy marked as the manager, recorded
/// so the Helper trusts exactly this copy to make apps.
fn setup() -> Result<()> {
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
    if let Some(old) = helper::manager_record()
        .and_then(|m| m.get("installed")?.as_str().map(std::path::PathBuf::from))
        .filter(|old| {
            openvaffel_platform::names::env("MANAGER_NAME").is_none()
                && *old != app
                && openvaffel_platform::is_install(old)
                && paths::in_install_dir(old)
                && install::owned_by(old, &folder)
                && openvaffel_platform::read_identity(old).is_some_and(|w| w.id == old_manager)
        })
    {
        openvaffel_platform::remove_install(&old);
        eprintln!("Removed {}", old.display());
    }
    let record = json!({ "installed": app, "cdhash": install::cdhash(&app) });
    std::fs::write(
        paths::root().join("manager.json"),
        serde_json::to_string_pretty(&record)?,
    )?;
    eprintln!("Installed {}", app.display());
    // In the background, so it never takes over the screen.
    openvaffel_platform::launch(&app, true)?;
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
            for i in make::list()? {
                let i = make::reinstall(&i.id)?;
                eprintln!("Reinstalled {}", i.name);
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
