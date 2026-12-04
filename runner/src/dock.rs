//! OpenVaffel's Dock icon says how the build in its window is going: the
//! Vaffel blinks while it cooks, turns toasted brown when it's done and grey
//! when it failed, and is itself again once the person looks. macOS only;
//! elsewhere it does nothing (Windows has the taskbar flash, `who::ended`).

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use tauri::AppHandle;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Mood {
    Plain = 0,
    Cooking = 1,
    Done = 2,
    Failed = 3,
}

static MOOD: AtomicU8 = AtomicU8::new(Mood::Plain as u8);
static BLINKING: AtomicBool = AtomicBool::new(false);

const BLINK: &[u8] = include_bytes!("../icons/dock-blink.png");
const DONE: &[u8] = include_bytes!("../icons/dock-done.png");
const FAILED: &[u8] = include_bytes!("../icons/dock-failed.png");
/// The preview's Vaffel blinks every 4.2 s (main.rs `WAITING_PAGE`): the
/// Dock's keeps the same beat, eyes shut for a moment.
const BLINK_EVERY: Duration = Duration::from_millis(4200);
const BLINK_SHUT: Duration = Duration::from_millis(160);

pub(crate) fn mood() -> Mood {
    match MOOD.load(Ordering::Acquire) {
        1 => Mood::Cooking,
        2 => Mood::Done,
        3 => Mood::Failed,
        _ => Mood::Plain,
    }
}

/// Changes the Dock icon's mood; nothing happens if it's already in it.
pub(crate) fn set(app: &AppHandle, mood: Mood) {
    if MOOD.swap(mood as u8, Ordering::AcqRel) == mood as u8 {
        return;
    }
    apply(app, mood);
    if mood == Mood::Cooking && !BLINKING.swap(true, Ordering::AcqRel) {
        let app = app.clone();
        std::thread::spawn(move || {
            while self::mood() == Mood::Cooking {
                std::thread::sleep(BLINK_EVERY);
                if self::mood() != Mood::Cooking {
                    break;
                }
                show(&app, Some(BLINK));
                std::thread::sleep(BLINK_SHUT);
                // Whatever the mood is by now: a build that ended mid-blink
                // isn't left with its eyes shut.
                apply(&app, self::mood());
            }
            BLINKING.store(false, Ordering::Release);
        });
    }
}

fn apply(app: &AppHandle, mood: Mood) {
    match mood {
        Mood::Plain | Mood::Cooking => show(app, None),
        Mood::Done => show(app, Some(DONE)),
        Mood::Failed => show(app, Some(FAILED)),
    }
}

/// Puts `png` in the Dock, or the app's own icon back for None.
#[cfg(target_os = "macos")]
fn show(app: &AppHandle, png: Option<&'static [u8]>) {
    let _ = app.run_on_main_thread(move || {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        // SAFETY: on the main thread, where AppKit calls belong. The NSData
        // copies the bytes; the NSImage is retained by the application once
        // set, so the +1 from alloc/init is released after.
        unsafe {
            let ns_app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            match png {
                None => {
                    let none: *mut AnyObject = std::ptr::null_mut();
                    let _: () = msg_send![ns_app, setApplicationIconImage: none];
                }
                Some(bytes) => {
                    let data: *mut AnyObject = msg_send![class!(NSData), dataWithBytes: bytes.as_ptr().cast::<std::ffi::c_void>(), length: bytes.len()];
                    let img: *mut AnyObject = msg_send![class!(NSImage), alloc];
                    let img: *mut AnyObject = msg_send![img, initWithData: data];
                    if !img.is_null() {
                        let _: () = msg_send![ns_app, setApplicationIconImage: img];
                        let _: () = msg_send![img, release];
                    }
                }
            }
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn show(_app: &AppHandle, _png: Option<&'static [u8]>) {}

#[cfg(test)]
mod tests {
    #[test]
    fn the_frames_are_pngs() {
        for f in [super::BLINK, super::DONE, super::FAILED] {
            assert_eq!(&f[..8], b"\x89PNG\r\n\x1a\n");
        }
    }
}
