//! A Helper hands over to a newer one: it says which program it is, and asked
//! to step aside it finishes what's in flight, frees the socket and exits, so
//! the next can start. These start real Helpers on a temporary root.

use openvaffel_platform::handover::{self, Answer};
use openvaffel_platform::{canonical, file_fingerprint, ipc};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_openvaffel");

/// A fresh root, removed afterwards with its socket (which may live in the
/// temp folder when the root's path is long). `OA_TEST_BASE` picks where.
struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Root {
        let base = std::env::var_os("OA_TEST_BASE").map_or_else(std::env::temp_dir, PathBuf::from);
        let root = base.join(format!("oa-handover-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("apps")).unwrap();
        Root(root)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(ipc::address(&self.0));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A Helper this test started; ended if the test stops early.
struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Helper {
    fn start(root: &Path) -> Helper {
        let h = Helper(
            Command::new(BIN)
                .arg("serve")
                .env("OPENVAFFEL_ROOT", root)
                .spawn()
                .unwrap(),
        );
        let t = Instant::now();
        while handover::hello(root) == Answer::Nobody {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "the Helper never started"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        h
    }

    fn exited_within(&mut self, wait: Duration) -> Option<ExitStatus> {
        let t = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return Some(status);
            }
            if t.elapsed() > wait {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn helper_id(root: &Path) -> handover::HelperId {
    match handover::hello(root) {
        Answer::Hello(id) => id,
        other => panic!("not a hello: {other:?}"),
    }
}

#[test]
fn a_helper_says_who_it_is_and_steps_aside_for_the_next() {
    let root = Root::new("steps-aside");
    let mut first = Helper::start(&root.0);
    // Answered for anyone: this test binary is a caller the Helper can't name.
    let id = helper_id(&root.0);
    assert_eq!(canonical(&id.exe), canonical(Path::new(BIN)));
    assert_eq!(id.pid, first.0.id());
    assert_eq!(Some(id.fingerprint), file_fingerprint(Path::new(BIN)));

    assert!(handover::retire(&root.0).unwrap());
    let status = first.exited_within(Duration::from_secs(10));
    assert!(status.is_some_and(|s| s.success()), "{status:?}");
    #[cfg(unix)]
    assert!(!ipc::address(&root.0).exists(), "the socket file is left");
    assert_eq!(handover::hello(&root.0), Answer::Nobody);

    let second = Helper::start(&root.0);
    assert_eq!(helper_id(&root.0).pid, second.0.id());
}

#[test]
fn a_helper_that_steps_aside_finishes_what_is_in_flight() {
    let root = Root::new("in-flight");
    let mut h = Helper::start(&root.0);
    // A caller that connected and hasn't sent its request yet.
    let mut held = ipc::connect(&root.0).unwrap();
    assert!(handover::retire(&root.0).unwrap());
    assert!(
        h.exited_within(Duration::from_millis(500)).is_none(),
        "it left a caller waiting"
    );
    #[cfg(unix)]
    assert_eq!(handover::hello(&root.0), Answer::Nobody);

    // The request is still answered (refused: this binary isn't an app).
    writeln!(held, r#"{{"op":"settings"}}"#).unwrap();
    let mut reply = String::new();
    BufReader::new(&held).read_line(&mut reply).unwrap();
    assert!(reply.contains("not an OpenVaffel app"), "{reply}");
    drop(held);
    let status = h.exited_within(Duration::from_secs(10));
    assert!(status.is_some_and(|s| s.success()), "{status:?}");
}

#[test]
fn the_window_replaces_a_helper_that_is_not_its_own() {
    let root = Root::new("ensure");
    let started = std::cell::RefCell::new(Vec::new());
    let starter = |exe: PathBuf| {
        let (root, started) = (&root.0, &started);
        move || {
            let child = Command::new(&exe)
                .arg("serve")
                .env("OPENVAFFEL_ROOT", root)
                .spawn()?;
            started.borrow_mut().push(Helper(child));
            Ok(())
        }
    };
    let wait = Duration::from_secs(10);
    let bin = Path::new(BIN);
    assert_eq!(
        handover::ensure(&root.0, bin, &starter(bin.into()), wait),
        handover::Outcome::NoneRunning
    );
    assert_eq!(
        handover::ensure(&root.0, bin, &starter(bin.into()), wait),
        handover::Outcome::AlreadyRight
    );

    // Another install: the same program in another folder.
    let other = root.0.join("other").join(bin.file_name().unwrap());
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(bin, &other).unwrap();
    assert_eq!(
        handover::ensure(&root.0, &other, &starter(other.clone()), wait),
        handover::Outcome::Retired
    );
    assert_eq!(canonical(&helper_id(&root.0).exe), canonical(&other));
    let status = started.borrow_mut()[0].exited_within(wait);
    assert!(status.is_some_and(|s| s.success()), "{status:?}");

    // Setup's way: whatever runs steps aside, and nothing is started.
    assert_eq!(
        handover::retire_running(&root.0, wait),
        handover::Outcome::Retired
    );
    assert_eq!(handover::hello(&root.0), Answer::Nobody);
    assert_eq!(
        handover::retire_running(&root.0, wait),
        handover::Outcome::NoneRunning
    );
    assert_eq!(started.borrow().len(), 2);
}
