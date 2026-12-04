use super::*;

// ---- Live state ---------------------------------------------------------------

/// What the person sees while an app is made or changed, written to
/// `<dir>/making.json` (atomically, at most a few times a second). The window
/// reads it; notes come back in `<dir>/notes.jsonl`, Stop as `<dir>/stop`.
pub struct Live {
    pub(super) dir: PathBuf,
    pub(super) state: std::sync::Mutex<Value>,
    last: std::sync::Mutex<std::time::Instant>,
}

impl Live {
    pub fn new(dir: &Path, request: &str, kind: &str) -> Self {
        let _ = std::fs::remove_file(dir.join("stop"));
        // Notes the last run never read (it stopped or finished first) carry
        // over: this run reads them after its first step. How many were read
        // is kept apart from making.json, which a reverted change swaps back.
        let seen = std::fs::read_to_string(dir.join("notes.seen"))
            .ok()
            .or_else(|| {
                let m: Value =
                    serde_json::from_str(&std::fs::read_to_string(dir.join("making.json")).ok()?)
                        .ok()?;
                Some(m["notes"].as_array()?.len().to_string())
            })
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0);
        let _ = std::fs::remove_file(dir.join("notes.seen"));
        let unread: String = std::fs::read_to_string(dir.join("notes.jsonl"))
            .unwrap_or_default()
            .lines()
            .skip(seen)
            .map(|l| format!("{l}\n"))
            .collect();
        let _ = std::fs::write(dir.join("notes.jsonl"), unread);
        let st = json!({ "kind": kind, "phase": "planning", "request": request, "started": now(), "step": 0, "checks": 0,
                         "thinking": "", "plan": null, "part": 0, "doing": "", "kb": 0, "notes": [], "ghost": null, "files_seq": 0 });
        let l = Live {
            dir: dir.to_path_buf(),
            state: std::sync::Mutex::new(st),
            last: std::sync::Mutex::new(std::time::Instant::now()),
        };
        l.flush(true);
        l
    }
    pub fn set(&self, k: &str, v: Value) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[k] = v;
        self.flush(false);
    }
    pub fn set_now(&self, k: &str, v: Value) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[k] = v;
        self.flush(true);
    }
    pub fn get(&self, k: &str) -> Value {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[k]
            .clone()
    }
    pub fn bump(&self, k: &str) -> u64 {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = st[k].as_u64().unwrap_or(0) + 1;
        st[k] = json!(n);
        n
    }
    /// Remembers what a step of the plan did and which file it wrote, for
    /// the step's own line to open into: `steps["2"] = {did: [...], files: [...]}`.
    pub fn note_step(&self, part: u64, did: Option<&str>, file: Option<&str>) {
        if part == 0 {
            return;
        }
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !st["steps"].is_object() {
            st["steps"] = json!({});
        }
        let e = &mut st["steps"][part.to_string()];
        if !e.is_object() {
            *e = json!({ "did": [], "files": [] });
        }
        for (k, v) in [("did", did), ("files", file)] {
            let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else {
                continue;
            };
            if let Some(a) = e[k].as_array_mut() {
                // Said once each, in the order they happened, and never a wall.
                if !a.iter().any(|x| x == v) && a.len() < 12 {
                    a.push(json!(v));
                }
            }
        }
    }
    pub fn flush(&self, force: bool) {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !force && last.elapsed().as_millis() < 250 {
            return;
        }
        *last = std::time::Instant::now();
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st["now"] = json!(now());
        let tmp = self.dir.join(".making.tmp");
        if std::fs::write(&tmp, st.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, self.dir.join("making.json"));
        }
    }
    pub fn stopped(&self) -> bool {
        self.dir.join("stop").exists()
    }
    /// The model's first words after reading a note stay on that note, so
    /// the person sees it was heard and how it was taken.
    pub fn ack_notes(&self, said: &str) {
        let said: String = said.trim().chars().take(300).collect();
        if said.is_empty() {
            return;
        }
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for n in st["notes"].as_array_mut().into_iter().flatten() {
            if n.get("ack").is_none() {
                n["ack"] = json!(said);
            }
        }
    }
    /// What finish said about each note; "checked": a check ran after it was read.
    pub fn answer_notes(&self, answers: &[Value]) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let checks = st["checks"].as_u64().unwrap_or(0);
        for a in answers {
            let Some(i) = a["note"].as_u64().and_then(|i| i.checked_sub(1)) else {
                continue;
            };
            if let Some(n) = st["notes"].get_mut(i as usize) {
                n["status"] = a["status"].clone();
                n["said"] = json!(a["said"].as_str().unwrap_or("").trim());
                n["checked"] = json!(checks > n["checks"].as_u64().unwrap_or(0));
            }
        }
    }
    /// Notes the person typed since the last call.
    pub fn new_notes(&self) -> Vec<String> {
        let all: Vec<String> = std::fs::read_to_string(self.dir.join("notes.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                serde_json::from_str::<Value>(l)
                    .ok()?
                    .get("text")?
                    .as_str()
                    .map(str::to_string)
            })
            .collect();
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seen = st["notes"].as_array().map(|a| a.len()).unwrap_or(0);
        let fresh: Vec<String> = all.into_iter().skip(seen).collect();
        let (step, checks) = (st["step"].clone(), st["checks"].clone());
        if let Some(notes) = st["notes"].as_array_mut() {
            notes.extend(
                fresh
                    .iter()
                    .map(|n| json!({ "text": n, "t": now(), "step": step, "checks": checks })),
            );
        }
        let read = st["notes"].as_array().map_or(0, Vec::len);
        drop(st);
        if !fresh.is_empty() {
            let _ = std::fs::write(self.dir.join("notes.seen"), read.to_string());
            self.flush(true);
        }
        fresh
    }
}

/// How long the model has thought in this build, for "Thought for …". A run
/// of thinking starts at its first piece and ends when the model does
/// anything else (writes text, starts a tool, streams a file) or the reply
/// ends; the time between runs isn't thinking, so it doesn't count.
#[derive(Default)]
pub(super) struct ThinkClock {
    done: std::time::Duration,
    since: Option<std::time::Instant>,
}

impl ThinkClock {
    /// A piece of thinking arrived.
    pub(super) fn thinking(&mut self, at: std::time::Instant) {
        self.since.get_or_insert(at);
    }
    /// Something other than thinking happened, or the reply ended.
    pub(super) fn other(&mut self, at: std::time::Instant) {
        if let Some(s) = self.since.take() {
            self.done += at.saturating_duration_since(s);
        }
    }
    /// Thinking so far, the open run counted up to `at`.
    pub(super) fn ms(&self, at: std::time::Instant) -> u64 {
        let open = self
            .since
            .map(|s| at.saturating_duration_since(s))
            .unwrap_or_default();
        (self.done + open).as_millis() as u64
    }
}

#[cfg(test)]
mod think_clock_tests {
    use super::ThinkClock;
    use std::time::{Duration, Instant};

    #[test]
    fn runs_add_up_and_the_gaps_between_them_dont() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut c = ThinkClock::default();
        c.thinking(t0);
        c.thinking(t0 + s(1));
        c.other(t0 + s(3));
        // Ten seconds of writing a file: not thinking.
        c.thinking(t0 + s(13));
        c.other(t0 + s(15));
        assert_eq!(c.ms(t0 + s(60)), 5000);
    }

    #[test]
    fn an_open_run_counts_up_to_now() {
        let t0 = Instant::now();
        let mut c = ThinkClock::default();
        c.thinking(t0);
        assert_eq!(c.ms(t0 + Duration::from_millis(2500)), 2500);
        assert_eq!(c.ms(t0 + Duration::from_millis(4000)), 4000);
    }

    #[test]
    fn nothing_thought_is_zero() {
        let t0 = Instant::now();
        let mut c = ThinkClock::default();
        c.other(t0 + Duration::from_secs(5));
        assert_eq!(c.ms(t0 + Duration::from_secs(9)), 0);
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;

    #[test]
    fn a_note_no_run_read_carries_over_and_a_read_one_does_not() {
        let d = std::env::temp_dir().join(format!("ov-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let add = |t: &str| {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(d.join("notes.jsonl"))
                .unwrap();
            writeln!(f, "{}", json!({ "text": t })).unwrap();
        };
        let a = Live::new(&d, "first", "new");
        add("read");
        assert_eq!(a.new_notes(), ["read"]);
        add("never read");
        // Stopped before reading the second; a reverted change brings back an older making.json.
        std::fs::write(d.join("making.json"), r#"{"notes":[]}"#).unwrap();
        let b = Live::new(&d, "go on", "new");
        assert_eq!(b.new_notes(), ["never read"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
