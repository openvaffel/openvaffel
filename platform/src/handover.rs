//! Handing the Helper over to a newer one.
//!
//! A Helper is right for a caller when its program is the caller's Helper file
//! as it is on disk now: the same path and the same file fingerprint (taken by
//! the Helper when it started).
//!
//! Two lines of the Helper's protocol serve this, answered before the Helper
//! asks who is calling: `{"op":"hello"}` (who are you) and `{"op":"retire"}`
//! (step aside: take no more connections, finish what's in flight, exit).
//! Helpers from before them answer an error, and can only be ended.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ipc::{self, Conn};

/// The longest request line the Helper reads (requests carry whole prompts).
pub const MAX_LINE: usize = 1 << 20;

/// How long a Helper has to answer `hello` or `retire`: both are answered at
/// once, so one that takes longer is hung or isn't listening for them.
const REPLY_WAIT: Duration = Duration::from_secs(2);

/// How often a wait asks again.
const POLL: Duration = Duration::from_millis(100);

/// The program names an OpenVaffel Helper has had (OpenAs before the rename).
/// Only a process with one of these names is ever ended.
const HELPER_NAMES: [&str; 4] = ["openvaffel", "openvaffel.exe", "openas", "openas.exe"];

/// What a Helper says about itself in answer to `{"op":"hello"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperId {
    pub exe: PathBuf,
    pub fingerprint: String,
    pub pid: u32,
}

/// What the Helper at a root answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Nothing listens.
    Nobody,
    /// A Helper of this release.
    Hello(HelperId),
    /// A Helper from before `hello`: the socket's server process, as seen by
    /// the system.
    Old {
        pid: Option<u32>,
        exe: Option<PathBuf>,
    },
}

/// What to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing to do: none runs, or it's the right one.
    Keep,
    /// Ask it to step aside.
    Retire,
    /// An old Helper (it can't be asked): end this process.
    Stop(u32),
    /// Something answers that we won't touch (not an OpenVaffel Helper by name).
    Leave,
}

/// How a handover went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    NoneRunning,
    AlreadyRight,
    Retired,
    Stopped,
    /// It's still there; the reason, for one plain line.
    StillRunning(String),
}

/// Decides, from what answered, whether the Helper is `want` (as fingerprinted
/// now, `want_fp`). No I/O beyond resolving the two paths.
pub fn judge(answer: &Answer, want: &Path, want_fp: Option<&str>) -> Verdict {
    match answer {
        Answer::Nobody => Verdict::Keep,
        Answer::Hello(id) => {
            // A fingerprint that couldn't be taken matches nothing: the Helper
            // sends "" for its own, and None here is never equal to it.
            if crate::canonical(&id.exe) == crate::canonical(want)
                && want_fp == Some(id.fingerprint.as_str())
            {
                Verdict::Keep
            } else {
                Verdict::Retire
            }
        }
        Answer::Old {
            pid: Some(pid),
            exe: Some(exe),
        } if is_helper_name(exe) => Verdict::Stop(*pid),
        Answer::Old { .. } => Verdict::Leave,
    }
}

/// Whether a program file is called what an OpenVaffel Helper is called.
fn is_helper_name(exe: &Path) -> bool {
    exe.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| HELPER_NAMES.contains(&n))
}

/// Asks the Helper at `root` who it is.
pub fn hello(root: &Path) -> Answer {
    let conn = match ipc::connect(root) {
        Ok(c) => c,
        Err(e) if is_nobody(&e) => return Answer::Nobody,
        // Something holds the address but won't let us in: not ours to
        // judge, so it reads as an old Helper we can't name (left alone).
        Err(_) => {
            return Answer::Old {
                pid: None,
                exe: None,
            }
        }
    };
    // Taken now, while the connection is surely up: after a timeout the
    // other end may be gone.
    let (pid, exe) = (conn.peer_pid(), conn.peer_exe());
    #[derive(Deserialize)]
    struct Reply {
        helper: HelperId,
    }
    let reply = ask(&conn, r#"{"op":"hello"}"#);
    match reply.as_deref().map(serde_json::from_str::<Value>) {
        Some(Ok(v)) => match serde_json::from_value::<Reply>(v) {
            Ok(r) => Answer::Hello(r.helper),
            // An old Helper answers every line with an error (it doesn't know
            // the op, or can't name the caller), at once.
            Err(_) => Answer::Old { pid, exe },
        },
        // No answer in time, or not one a Helper writes: it may be a Helper of
        // this release that's slow, and ending it would cut off its work, so
        // it reads as one we can't name (left alone).
        _ => Answer::Old {
            pid: None,
            exe: None,
        },
    }
}

/// Asks the Helper at `root` to step aside; Ok(true) if it agreed.
pub fn retire(root: &Path) -> io::Result<bool> {
    let conn = ipc::connect(root)?;
    Ok(ask(&conn, r#"{"op":"retire"}"#)
        .and_then(|l| serde_json::from_str::<Value>(&l).ok())
        .is_some_and(|v| v == serde_json::json!({ "ok": true })))
}

/// For setup: whatever Helper runs at `root` steps aside (asked, or for an
/// old one, ended), waiting up to `wait` for the socket to be free.
pub fn retire_running(root: &Path, wait: Duration) -> Outcome {
    match hello(root) {
        Answer::Nobody => Outcome::NoneRunning,
        Answer::Hello(id) => match retire(root) {
            Ok(true) if wait_until(wait, || moved_on(&hello(root), id.pid)) => Outcome::Retired,
            Ok(true) => Outcome::StillRunning(format!("pid {} is finishing its work", id.pid)),
            Ok(false) => Outcome::StillRunning(format!("pid {} didn't agree to stop", id.pid)),
            Err(e) => Outcome::StillRunning(format!("couldn't ask it to stop: {e}")),
        },
        // An old Helper's verdict doesn't depend on what we want.
        old => match judge(&old, Path::new(""), None) {
            Verdict::Stop(pid) => stop(root, pid, wait),
            _ => Outcome::StillRunning(leave_reason(&old)),
        },
    }
}

/// For OpenVaffel's window: makes sure the Helper answering at `root` is
/// `want`; if not, under the lifecycle lock, replaces it (retire or end it,
/// then `start` launches `want serve`), waiting up to `wait`.
pub fn ensure(
    root: &Path,
    want: &Path,
    start: &dyn Fn() -> io::Result<()>,
    wait: Duration,
) -> Outcome {
    let Some(fp) = crate::file_fingerprint(want) else {
        // Without the file's fingerprint no Helper can be shown to be right,
        // and replacing one would start a program we can't even read. So
        // start one only if none runs, and otherwise leave it be.
        return match hello(root) {
            Answer::Nobody => start_and_check(root, want, None, start, wait, Outcome::NoneRunning),
            _ => Outcome::StillRunning(format!("can't read {}", want.display())),
        };
    };
    let want_fp = Some(fp.as_str());
    match hello(root) {
        // Two windows may both find nobody and both start one: the second
        // Helper can't take the address and exits, so no lock is needed.
        Answer::Nobody => {
            return start_and_check(root, want, want_fp, start, wait, Outcome::NoneRunning)
        }
        a if judge(&a, want, want_fp) == Verdict::Keep => return Outcome::AlreadyRight,
        _ => {}
    }

    let _lock = match ipc::lifecycle_lock(root) {
        Ok(l) => l,
        Err(e) => return Outcome::StillRunning(format!("couldn't take the Helper's lock: {e}")),
    };
    // Another window may have replaced it while we waited for the lock.
    let now = hello(root);
    let done = match judge(&now, want, want_fp) {
        Verdict::Keep if now == Answer::Nobody => Outcome::NoneRunning,
        Verdict::Keep => return Outcome::AlreadyRight,
        Verdict::Retire => match retire(root) {
            Ok(true) => Outcome::Retired,
            Ok(false) => return Outcome::StillRunning("the Helper didn't agree to stop".into()),
            Err(e) => return Outcome::StillRunning(format!("couldn't ask it to stop: {e}")),
        },
        Verdict::Stop(pid) if crate::end_process(pid) => Outcome::Stopped,
        Verdict::Stop(pid) => {
            return Outcome::StillRunning(format!("couldn't end the old Helper (pid {pid})"))
        }
        Verdict::Leave => return Outcome::StillRunning(leave_reason(&now)),
    };
    // Wait for the old one to be gone, or for the right one (started by
    // someone else) to answer. A Windows Helper keeps serving until it's
    // idle; if it's still there when the wait runs out, a second one isn't
    // started (it couldn't take the pipe's name anyway).
    let mut right = false;
    let gone = wait_until(wait, || match hello(root) {
        Answer::Nobody => true,
        a => {
            right = judge(&a, want, want_fp) == Verdict::Keep;
            right
        }
    });
    if !gone {
        return Outcome::StillRunning("the old Helper is still finishing its work".into());
    }
    if right {
        return done;
    }
    start_and_check(root, want, want_fp, start, wait, done)
}

/// Starts the Helper and waits for it to answer as `want`; `done` if it does.
fn start_and_check(
    root: &Path,
    want: &Path,
    want_fp: Option<&str>,
    start: &dyn Fn() -> io::Result<()>,
    wait: Duration,
    done: Outcome,
) -> Outcome {
    if let Err(e) = start() {
        return Outcome::StillRunning(format!("couldn't start the Helper: {e}"));
    }
    let answers = |a: &Answer| match (a, want_fp) {
        (Answer::Hello(_), Some(_)) => judge(a, want, want_fp) == Verdict::Keep,
        // Unfingerprinted: the right path is as close as we can get.
        (Answer::Hello(id), None) => crate::canonical(&id.exe) == crate::canonical(want),
        _ => false,
    };
    if wait_until(wait, || answers(&hello(root))) {
        done
    } else {
        Outcome::StillRunning("the new Helper didn't answer".into())
    }
}

/// Ends an old Helper and waits for its socket to stop answering.
fn stop(root: &Path, pid: u32, wait: Duration) -> Outcome {
    if !crate::end_process(pid) {
        return Outcome::StillRunning(format!("couldn't end the old Helper (pid {pid})"));
    }
    if wait_until(wait, || moved_on(&hello(root), pid)) {
        Outcome::Stopped
    } else {
        Outcome::StillRunning(format!("the old Helper (pid {pid}) didn't stop"))
    }
}

/// Whether the Helper with `pid` no longer answers at the address.
fn moved_on(answer: &Answer, pid: u32) -> bool {
    match answer {
        Answer::Nobody => true,
        Answer::Hello(id) => id.pid != pid,
        Answer::Old { pid: p, .. } => *p != Some(pid),
    }
}

/// Why something that answered is left alone, for one plain line.
fn leave_reason(answer: &Answer) -> String {
    match answer {
        Answer::Old { exe: Some(exe), .. } => {
            format!("{} answers there, not an OpenVaffel Helper", exe.display())
        }
        _ => "something answers there that can't be named".into(),
    }
}

/// Connection errors that mean no Helper listens (a missing or stale socket).
fn is_nobody(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Sends one line and reads one line back, waiting at most `REPLY_WAIT`.
/// `Conn` has no read timeout on both systems, but it has a stopper: a
/// watchdog thread cuts the connection if the answer is late, which makes the
/// blocked read return.
fn ask(conn: &Conn, line: &str) -> Option<String> {
    // A write error isn't the end: an old Helper may refuse a caller it can't
    // name before reading anything, and its refusal is still there to read.
    let _ = writeln!(&*conn, "{line}");
    let (answered, late) = mpsc::channel::<()>();
    let watchdog = conn.stopper().map(|stopper| {
        std::thread::spawn(move || {
            if late.recv_timeout(REPLY_WAIT) == Err(mpsc::RecvTimeoutError::Timeout) {
                stopper.stop();
            }
        })
    });
    let reply = read_line(conn, MAX_LINE);
    // Before the connection is dropped: the Windows stopper is its raw handle.
    let _ = answered.send(());
    if let Some(w) = watchdog {
        let _ = w.join();
    }
    reply.ok().flatten()
}

/// Reads one line of at most `max` bytes. Ok(None) when the other end hung
/// up before sending anything; an error for a longer line.
fn read_line(r: impl Read, max: usize) -> io::Result<Option<String>> {
    let mut line = String::new();
    BufReader::new(r)
        .take(max as u64 + 1)
        .read_line(&mut line)?;
    if line.len() > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
    }
    Ok((!line.is_empty()).then_some(line))
}

/// Asks `done` until it says yes or `wait` runs out (asking at least once).
fn wait_until(wait: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello_from(exe: &str, fingerprint: &str, pid: u32) -> Answer {
        Answer::Hello(HelperId {
            exe: exe.into(),
            fingerprint: fingerprint.into(),
            pid,
        })
    }

    fn old(pid: Option<u32>, exe: Option<&str>) -> Answer {
        Answer::Old {
            pid,
            exe: exe.map(PathBuf::from),
        }
    }

    const WANT: &str = "/a/openvaffel";

    #[test]
    fn nobody_is_kept() {
        assert_eq!(
            judge(&Answer::Nobody, Path::new(WANT), Some("f")),
            Verdict::Keep
        );
    }

    #[test]
    fn a_helper_is_right_only_as_the_same_file_as_it_is_now() {
        let want = Path::new(WANT);
        assert_eq!(
            judge(&hello_from(WANT, "f1", 7), want, Some("f1")),
            Verdict::Keep
        );
        // Rebuilt in place.
        assert_eq!(
            judge(&hello_from(WANT, "f0", 7), want, Some("f1")),
            Verdict::Retire
        );
        // Installed from another folder.
        assert_eq!(
            judge(&hello_from("/b/openvaffel", "f1", 7), want, Some("f1")),
            Verdict::Retire
        );
        // Fingerprints that couldn't be taken match nothing.
        assert_eq!(judge(&hello_from(WANT, "", 7), want, None), Verdict::Retire);
        assert_eq!(
            judge(&hello_from(WANT, "", 7), want, Some("f1")),
            Verdict::Retire
        );
    }

    #[test]
    fn the_same_file_by_another_path_is_right() {
        let dir = std::env::temp_dir().join(format!("oa-judge-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("real")).unwrap();
        let file = dir.join("real/openvaffel");
        std::fs::write(&file, b"x").unwrap();
        let roundabout = dir.join("real/../real/openvaffel");
        let answer = hello_from(roundabout.to_str().unwrap(), "f", 7);
        assert_eq!(judge(&answer, &file, Some("f")), Verdict::Keep);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_helper_is_stopped_only_by_its_name() {
        let want = Path::new(WANT);
        for name in HELPER_NAMES {
            let exe = format!("/somewhere/{name}");
            assert_eq!(
                judge(&old(Some(42), Some(&exe)), want, None),
                Verdict::Stop(42),
                "{name}"
            );
        }
        for exe in ["/usr/bin/python3", "/a/OpenVaffel.app", "/a/openvaffel-x"] {
            assert_eq!(
                judge(&old(Some(42), Some(exe)), want, None),
                Verdict::Leave,
                "{exe}"
            );
        }
        // Not knowing who it is, we leave it.
        assert_eq!(judge(&old(None, Some(WANT)), want, None), Verdict::Leave);
        assert_eq!(judge(&old(Some(42), None), want, None), Verdict::Leave);
        assert_eq!(judge(&old(None, None), want, None), Verdict::Leave);
    }

    #[test]
    fn a_line_is_read_up_to_its_cap() {
        assert_eq!(
            read_line(&b"{\"op\":\"hello\"}\nrest"[..], 64).unwrap(),
            Some("{\"op\":\"hello\"}\n".into())
        );
        assert_eq!(read_line(&b""[..], 64).unwrap(), None);
        assert_eq!(
            read_line(&b"12345678"[..], 8).unwrap(),
            Some("12345678".into())
        );
        assert!(read_line(&b"123456789"[..], 8).is_err());
    }

    /// Something listening at a fresh root that answers one connection
    /// with `reply`, or holds it without a word.
    fn listening(tag: &str, reply: Option<&'static str>) -> PathBuf {
        let root = std::env::temp_dir().join(format!("oa-hello-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let listener = ipc::Listener::bind(&root).unwrap();
        std::thread::spawn(move || {
            let mut conn = listener.accept().unwrap();
            let _ = read_line(&conn, MAX_LINE);
            match reply {
                Some(r) => writeln!(conn, "{r}").unwrap(),
                None => std::thread::sleep(REPLY_WAIT * 2),
            }
            listener.close();
        });
        root
    }

    #[test]
    fn hello_reads_what_answers() {
        let root = listening(
            "new",
            Some(r#"{"ok":true,"helper":{"exe":"/a/openvaffel","fingerprint":"f","pid":7}}"#),
        );
        assert_eq!(hello(&root), hello_from(WANT, "f", 7));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_error_is_an_old_helper_and_silence_is_left_alone() {
        // The process on the other end is this one, as the system sees it.
        let me = Answer::Old {
            pid: Some(std::process::id()),
            exe: std::env::current_exe().ok(),
        };
        let root = listening("error", Some(r#"{"error":"bad request (hello)"}"#));
        assert_eq!(hello(&root), me);
        let _ = std::fs::remove_dir_all(&root);

        let root = listening("silent", None);
        let t = Instant::now();
        let nameless = Answer::Old {
            pid: None,
            exe: None,
        };
        assert_eq!(hello(&root), nameless);
        assert!(t.elapsed() < REPLY_WAIT * 2, "{:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_helper_has_moved_on_when_another_or_none_answers() {
        assert!(moved_on(&Answer::Nobody, 7));
        assert!(!moved_on(&hello_from(WANT, "f", 7), 7));
        assert!(moved_on(&hello_from(WANT, "f", 8), 7));
        assert!(!moved_on(&old(Some(7), None), 7));
        assert!(moved_on(&old(Some(8), None), 7));
    }
}
