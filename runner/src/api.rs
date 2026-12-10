use crate::*;

// ---- The page's API -------------------------------------------------------

#[tauri::command]
pub fn store_get(key: String, webview: tauri::Webview, who: State<Who>) -> Result<Value, String> {
    let store = who.store(&webview)?;
    let v = store
        .map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .cloned()
        .unwrap_or(Value::Null);
    Ok(v)
}

#[tauri::command]
pub fn store_set(
    key: String,
    value: Value,
    webview: tauri::Webview,
    who: State<Who>,
) -> Result<bool, String> {
    let store = who.store(&webview)?;
    let mut map = store
        .map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let bytes = put(&mut map, key, value)?;
    if !store.persist {
        return Ok(true);
    }
    // Write then rename, so a crash never leaves half a file.
    let tmp = store.file.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &store.file).map_err(|e| e.to_string())?;
    Ok(true)
}

/// The most one key may hold, its name's length, and all of an app's data.
const MAX_VALUE: usize = 5 << 20;
const MAX_KEY: usize = 200;
const MAX_STORE: usize = 50 << 20;

/// Sets `key` and returns the whole store as it is written. Refused, and
/// left as it was, past the limits: every set writes the whole file, so a
/// loop of big values would fill the disk.
fn put(map: &mut Map<String, Value>, key: String, value: Value) -> Result<Vec<u8>, String> {
    if key.chars().count() > MAX_KEY {
        return Err(format!(
            "too-big: a key can be at most {MAX_KEY} characters"
        ));
    }
    let size = serde_json::to_vec(&value).map_err(|e| e.to_string())?.len();
    if size > MAX_VALUE {
        return Err("too-big: one value can be at most 5 MB; keep big files with app.files".into());
    }
    let old = map.insert(key.clone(), value);
    let grew = old
        .as_ref()
        .is_none_or(|o| serde_json::to_vec(o).map_or(0, |b| b.len()) < size);
    let bytes = serde_json::to_vec(&*map).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_STORE && grew {
        match old {
            Some(o) => map.insert(key, o),
            None => map.remove(&key),
        };
        return Err("too-big: an app's saved data can be at most 50 MB in all".into());
    }
    Ok(bytes)
}

#[tauri::command]
pub fn notify(
    text: String,
    webview: tauri::Webview,
    app: AppHandle,
    who: State<Who>,
) -> Result<bool, String> {
    // A few at once, then one every few seconds: a loop can't flood the
    // person's notifications.
    static RATE: powers::Rate = powers::Rate::new(&[
        (3, std::time::Duration::from_secs(5)),
        (30, std::time::Duration::from_secs(600)),
    ]);
    let me = who.me(&webview)?;
    powers::only_app(&webview, &me)?;
    if me.check.is_some() || me.making {
        return Ok(true);
    }
    powers::need(&me, "notifications")?;
    if !RATE.allow() {
        return Err(
            "too-many: an app can send a few notifications at once, and at most 30 in ten minutes"
                .into(),
        );
    }
    let text: String = text.chars().take(300).collect();
    app.notification()
        .builder()
        .title(&me.name)
        .body(text)
        .show()
        .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Only the load check may call this; for an ordinary app window it does nothing.
#[tauri::command]
pub fn check_report(mut report: Value, webview: tauri::Webview, app: AppHandle, who: State<Who>) {
    let (Ok(me), Ok(store)) = (who.me(&webview), who.store(&webview)) else {
        return;
    };
    if let Some(path) = &me.check {
        // What the app saved as it opened (kept in memory; nothing is written).
        report["store_keys"] = json!(store
            .map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect::<Vec<_>>());
        let _ = std::fs::write(path, report.to_string());
        app.exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_has_limits() {
        let mut m = Map::new();
        assert!(put(&mut m, "a".into(), json!("x")).is_ok());
        assert!(put(&mut m, "k".repeat(201), json!(1)).is_err());
        let big = json!("a".repeat(5 << 20));
        assert!(put(&mut m, "b".into(), big)
            .unwrap_err()
            .starts_with("too-big"));
        assert!(!m.contains_key("b"));
        let four = "a".repeat(4 << 20);
        for i in 0..12 {
            assert!(put(&mut m, format!("v{i}"), json!(four)).is_ok(), "{i}");
        }
        // Past 50 MB in all: refused, and nothing changed.
        assert!(put(&mut m, "v12".into(), json!(four)).is_err());
        assert!(!m.contains_key("v12"));
        // Making a value smaller is always fine.
        assert!(put(&mut m, "v0".into(), json!("small")).is_ok());
        assert_eq!(m["a"], "x");
    }
}
