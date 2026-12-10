use crate::*;

#[derive(Clone)]
pub(crate) struct App {
    pub(crate) folder: PathBuf,
    pub(crate) name: String,
    /// The installed copy's own id: notifications, and on Windows the taskbar
    /// identity, belong to it, not to the Runner it was copied from.
    pub(crate) id: Option<String>,
    /// Load-check mode: where to write the report.
    pub(crate) check: Option<PathBuf>,
    /// The `openvaffel` binary that runs the Helper.
    pub(crate) helper: Option<PathBuf>,
    /// The Helper's signing team when this copy was installed, if any.
    pub(crate) helper_team: Option<String>,
    pub(crate) manager: bool,
    /// A draft being made: the column shows the making and can't be closed.
    pub(crate) making: bool,
    /// A non-default setup carried in the copy, passed on to the Helper.
    pub(crate) env: Vec<(String, String)>,
}

impl App {
    /// The app's id is its folder's name (`<root>/apps/<id>`).
    pub(crate) fn app_id(&self) -> String {
        self.folder
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

pub(crate) struct NetToggle {
    pub(crate) item: tauri::menu::CheckMenuItem<tauri::Wry>,
}

pub(crate) struct Store {
    pub(crate) file: PathBuf,
    pub(crate) map: Mutex<Map<String, Value>>,
    /// Off in the load check: the app can read the real data but never write it.
    pub(crate) persist: bool,
}

pub(crate) fn which_app() -> App {
    // An installed copy: its own identity (Info.plist, or openvaffel-app.json
    // beside the program on Windows).
    if let Some(who) = openvaffel_platform::own_identity() {
        return App {
            folder: who.folder,
            name: who.name,
            id: Some(who.id).filter(|i| !i.is_empty() && !RUNNER_IDS.contains(&i.as_str())),
            check: None,
            helper: who.helper,
            helper_team: who.helper_team,
            manager: who.manager,
            making: false,
            env: who.env,
        };
    }
    let args: Vec<String> = std::env::args().collect();
    let arg = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let check_folder = arg("--check");
    let folder = PathBuf::from(
        check_folder
            .clone()
            .or_else(|| arg("--app"))
            .unwrap_or_else(|| ".".into()),
    );
    let name = std::fs::read_to_string(folder.join("app.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
        .or_else(|| folder.file_name().map(|f| f.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "App".into());
    let making = args.iter().any(|a| a == "--making");
    if making {
        // Tells the build that someone is here to choose Save as App or Discard.
        let _ = std::fs::write(
            folder.with_extension("open"),
            std::process::id().to_string(),
        );
    }
    App {
        folder,
        name: if making { "New app".into() } else { name },
        id: arg("--id"),
        check: check_folder.and(arg("--report")).map(PathBuf::from),
        helper: openvaffel_platform::names::var("HELPER")
            .ok()
            .map(PathBuf::from),
        helper_team: None,
        manager: false,
        making,
        env: vec![],
    }
}

/// The setup's root: the one carried in the copy, else `OPENVAFFEL_ROOT`,
/// else the default (where an OpenAs folder from before the rename moves,
/// the first time).
pub(crate) fn root(me: &App) -> PathBuf {
    me.env
        .iter()
        .find(|(k, _)| k == "OPENVAFFEL_ROOT")
        .map(|(_, v)| PathBuf::from(v))
        .unwrap_or_else(openvaffel_platform::names::data_root)
}

/// The load check's store: what `snap::seed` gives (the same rule as the
/// screenshot check), kept in memory only.
pub(crate) fn check_store(folder: &Path, seed: &str) -> Store {
    Store {
        file: folder.join("data/store.json"),
        map: Mutex::new(
            serde_json::from_str::<Value>(seed)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default(),
        ),
        persist: false,
    }
}

pub(crate) fn load_store(folder: &Path, persist: bool) -> Store {
    let data = folder.join("data");
    if persist {
        let _ = std::fs::create_dir_all(&data);
    }
    let file = data.join("store.json");
    let map = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    Store {
        file,
        map: Mutex::new(map),
        persist,
    }
}
