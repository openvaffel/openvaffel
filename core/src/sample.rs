//! A stand-in for an app's saved data, for checks made with a model that
//! isn't on this Mac. Same shape (keys, types, nesting) so the app opens the
//! way it would with the real data; no values from it.
//!
//! Keys are data too ("Sarah": 80, "2026-11-30": [...]). A key is kept only
//! when it looks like code AND the app's own code spells it out; any other
//! nested key is renamed, and any other top-level entry is left out (an app
//! can't read a key its code never names, except by listing).

use std::path::Path;

use serde_json::{Map, Value};

/// Lists keep at most this many items: enough to show a list, not its size.
const LIST_ITEMS: usize = 3;

pub(crate) fn stand_in(v: &Value, code: &str) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(k, _)| known(k, code))
                .map(|(k, v)| (k.clone(), value(v, code)))
                .collect(),
        ),
        other => value(other, code),
    }
}

fn value(v: &Value, code: &str) -> Value {
    match v {
        Value::Null | Value::Bool(_) => v.clone(),
        Value::Number(n) => {
            if n.is_f64() {
                Value::from(1.5)
            } else {
                Value::from(1)
            }
        }
        Value::String(s) => text(s, code),
        Value::Array(a) => {
            Value::Array(a.iter().take(LIST_ITEMS).map(|v| value(v, code)).collect())
        }
        Value::Object(m) => Value::Object(object(m, code)),
    }
}

fn object(m: &Map<String, Value>, code: &str) -> Map<String, Value> {
    m.iter()
        .enumerate()
        .map(|(i, (k, v))| {
            let key = if known(k, code) {
                k.clone()
            } else {
                format!("item{}", i + 1)
            };
            (key, value(v, code))
        })
        .collect()
}

/// A key kept as it is: it looks like code, not like data (a date, a
/// person's name), and the app's code uses it as a property or store name:
/// `.key`, `["key"]`, `key:` in an object, or `get("key")` / `set("key", …)`.
/// A word that only shows up in the page's text doesn't count.
fn known(k: &str, code: &str) -> bool {
    let code_like = !k.is_empty()
        && k.len() <= 32
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    code_like && !looks_like_data(k) && used_as_name(code, k)
}

/// "2026-11-30", "2026", "Sarah", "Therapy": what a person typed, not what
/// a programmer named.
fn looks_like_data(k: &str) -> bool {
    let b = k.as_bytes();
    let dated = b.len() >= 4 && b[..4].iter().all(u8::is_ascii_digit);
    let named =
        b.len() >= 2 && b[0].is_ascii_uppercase() && b[1..].iter().all(u8::is_ascii_lowercase);
    dated || named
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '$'
}

fn used_as_name(code: &str, k: &str) -> bool {
    code.match_indices(k).any(|(i, _)| {
        let before = &code[..i];
        let after = &code[i + k.len()..];
        let prev = before.chars().next_back();
        let next = after.chars().next();
        // `.key` / `?.key`: a whole word after the dot (a number can't follow
        // a dot as a name: `1.5`).
        if prev == Some('.')
            && !next.is_some_and(is_word)
            && !k.starts_with(|c: char| c.is_ascii_digit())
            && !before[..before.len() - 1].ends_with('.')
        {
            return true;
        }
        // `key:` in an object literal (also `"key":`).
        let bare = !prev.is_some_and(is_word) && !next.is_some_and(is_word);
        if bare && after.trim_start().starts_with(':') && !after.trim_start().starts_with("::") {
            return true;
        }
        // Quoted: `["key"]`, `get("key")`, `set("key", …)`, `"key":`.
        let Some(q) = prev.filter(|c| matches!(c, '"' | '\'' | '`')) else {
            return false;
        };
        if !after.starts_with(q) {
            return false;
        }
        let close = after[1..].trim_start();
        let open = before[..before.len() - 1].trim_end();
        if close.starts_with(':') {
            return true;
        }
        if let Some(o) = open.strip_suffix('[') {
            // An index, not an array literal: something to index comes first.
            return close.starts_with(']')
                && o.trim_end()
                    .chars()
                    .next_back()
                    .is_some_and(|c| is_word(c) || c == ')' || c == ']');
        }
        if let Some(o) = open.strip_suffix('(') {
            let name = o.trim_end().rsplit(|c: char| !is_word(c)).next();
            return matches!(name, Some("get" | "set"));
        }
        false
    })
}

/// Text that is itself JSON keeps its shape; a date or date-time keeps the
/// look of one; anything else becomes sample words.
fn text(s: &str, code: &str) -> Value {
    let t = s.trim();
    if t.starts_with('{') || t.starts_with('[') {
        if let Ok(inner) = serde_json::from_str::<Value>(t) {
            return Value::String(value(&inner, code).to_string());
        }
    }
    if s.is_empty() {
        return Value::String(String::new());
    }
    if let Some(d) = date(t) {
        return Value::String(d);
    }
    Value::String("Sample".into())
}

/// "2026-11-30" or "2026-11-30T09:15:00.000Z" → the same form on 1 January,
/// at midnight. Anything after the date that isn't a time ("2026-11-30
/// dentist") makes it plain text.
fn date(t: &str) -> Option<String> {
    let b = t.as_bytes();
    let is_date = b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit);
    if !is_date {
        return None;
    }
    let tail = &t[10..];
    let time_only = tail.len() <= 20
        && tail
            .chars()
            .all(|c| c.is_ascii_digit() || ":.+-TZ ".contains(c))
        && (tail.is_empty() || tail.starts_with('T') || tail.starts_with(' '));
    time_only.then(|| {
        let zeroed: String = tail
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        format!("2026-01-01{zeroed}")
    })
}

/// The app's own code as one text (its HTML, scripts and styles), so the
/// stand-in data keeps only the names the code spells out.
pub(crate) fn code_of(dir: &Path) -> String {
    let mut out = String::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if matches!(
                p.extension().and_then(|x| x.to_str()),
                Some("html" | "htm" | "js" | "mjs" | "css" | "json")
            ) {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    out.push_str(&t);
                    out.push('\n');
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CODE: &str = "store.get('notes'); n.title; n.due; n.done; n.n; store.get('budget'); b.rent; store.get('balances'); store.get('rows'); store.get('theme');";

    fn assert_clean(s: &Value, secrets: &[&str]) {
        let txt = s.to_string();
        for secret in secrets {
            assert!(!txt.contains(secret), "{secret} leaked: {txt}");
        }
    }

    #[test]
    fn keeps_shape_drops_values() {
        let real = json!({
            "notes": [{"title": "Call Mum", "due": "2026-11-30T09:15:00Z", "done": false, "n": 42}],
            "budget": "{\"rent\": 1450.5, \"Sarah's gift\": 80}",
            "theme": "dark"
        });
        let s = stand_in(&real, CODE);
        assert_clean(
            &s,
            &["Mum", "1450", "Sarah", "42", "11-30", "09:15", "dark"],
        );
        assert_eq!(s["notes"][0]["done"], json!(false));
        assert_eq!(s["notes"][0]["due"], json!("2026-01-01T00:00:00Z"));
        let budget: Value = serde_json::from_str(s["budget"].as_str().unwrap()).unwrap();
        assert!(budget.get("rent").is_some());
    }

    #[test]
    fn text_after_a_date_is_not_kept() {
        let s = stand_in(&json!({"notes": ["2026-11-30 dentist, Dr Patel"]}), CODE);
        assert_clean(&s, &["dentist", "Patel", "11-30"]);
    }

    #[test]
    fn keys_that_are_data_are_renamed_or_dropped() {
        let real = json!({
            "balances": {"Sarah": 80, "Therapy": 20, "2026-11-30": 5},
            "Sarah-notes": "private",
            "theme": "light"
        });
        let s = stand_in(&real, CODE);
        assert_clean(&s, &["Sarah", "Therapy", "11-30", "private"]);
        assert_eq!(s["balances"].as_object().unwrap().len(), 3);
        assert!(s.get("theme").is_some());
    }

    #[test]
    fn a_key_inside_a_longer_word_is_not_known() {
        // "Sam" appears in "Sample" but not as a word of its own.
        assert!(!known("Sam", "const Sample = 1;"));
        assert!(known("rent", "b.rent + 1"));
    }

    #[test]
    fn a_key_counts_only_where_code_uses_it_as_a_name() {
        // Property, index, object literal, store calls.
        assert!(known("rent", "b.rent"));
        assert!(known("rent", "b?.rent"));
        assert!(known("rent", "b[\"rent\"]"));
        assert!(known("rent", "b['rent'] = 1"));
        assert!(known("rent", "rows[0]['rent']"));
        assert!(known("rent", "const b = { rent: 1 }"));
        assert!(known("rent", "const b = { \"rent\": 1 }"));
        assert!(known("notes", "await app.store.get(\"notes\")"));
        assert!(known("notes", "store.set('notes', list)"));
        assert!(known("notes", "store.get(`notes`)"));
        // Only in text, in a longer word, in an array literal, other calls.
        assert!(!known("rent", "<p>Pay the rent today</p>"));
        assert!(!known("rent", "const msg = \"rent\";"));
        assert!(!known("rent", "b.rental"));
        assert!(!known("rent", "const names = [\"rent\", \"food\"]"));
        assert!(!known("rent", "forget(\"rent\")"));
        assert!(!known("rent", "const rent = 1; rent + 2"));
        assert!(!known("5", "x = 1.5"));
    }

    #[test]
    fn keys_that_look_like_data_are_never_kept() {
        // Even spelled out as names in the code.
        for k in ["Sarah", "Therapy", "2026-11-30", "2026", "20261130"] {
            let code = format!("x.{k}; x[\"{k}\"]; store.get(\"{k}\"); y = {{ {k}: 1 }}");
            assert!(!known(k, &code), "{k}");
        }
        // Code-like names with capitals stay.
        assert!(known("userId", "u.userId"));
        assert!(known("ID", "u.ID"));
        assert!(known("Total2", "u.Total2"));
    }

    #[test]
    fn a_name_in_the_sample_text_does_not_keep_a_real_key() {
        let code = "const hint = \"Sarah\"; el.textContent = 'Ask Sarah or Dentist'; store.get('balances'); p.dentist";
        let real = json!({
            "balances": {"Sarah": 80, "Dentist": 20, "dentist": 1},
            "Sarah": "private"
        });
        let s = stand_in(&real, code);
        assert_clean(&s, &["Sarah", "Dentist", "private"]);
        assert!(s["balances"].get("dentist").is_some());
        assert_eq!(s.as_object().unwrap().len(), 1);
    }

    #[test]
    fn long_lists_are_cut() {
        let s = stand_in(&json!({"rows": [1, 2, 3, 4, 5, 6]}), CODE);
        assert_eq!(s["rows"].as_array().unwrap().len(), LIST_ITEMS);
    }
}
