//! The sheets Save as App and Discard open on the build window, so choosing
//! happens in the menu and its sheet and never inside the conversation. In
//! OpenVaffel's own window on a Mac, Save as App is a card of its own laid
//! over the window (pages/card.html), which leads into the install moment;
//! everywhere else, and for Discard, it's the system's own dialog. Asked
//! from the bar's Share, Save as App reads "Save and Share": the answer says
//! so, and the app shares itself once it opens (share.rs).

use crate::talk::read_json;
use crate::Who;
use tauri::{AppHandle, Manager};

/// Asks before saving (with the name to save under) or discarding the draft
/// the build window shows; `share` (with `save`) to share it once it's saved.
/// The answer goes to the conversation page, which shows the progress and
/// makes the choice.
pub(crate) fn ask(app: &AppHandle, save: bool, share: bool) {
    let share = save && share;
    let Some(talk) = app.get_webview("talk") else {
        return;
    };
    let Ok(me) = app.state::<Who>().me_by_label("talk") else {
        return;
    };
    if !me.making {
        return;
    }
    let name = read_json(&me.folder.join("making.json"))["name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    // OpenVaffel's own window asks to save with its own card, which hands
    // over to the install moment; Discard and other windows keep the system's.
    if save && cfg!(target_os = "macos") && app.state::<Who>().home.manager {
        let icon = std::fs::read(me.folder.join("icon.svg"))
            .ok()
            .map(|b| format!("data:image/svg+xml;base64,{}", crate::powers::b64(&b)));
        if open_card(app, &name, icon, share) {
            return;
        }
    }
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let answer = move |name: Option<String>| {
            let Some(t) = app2.get_webview("talk") else {
                return;
            };
            let _ = t.eval(chose_js(name.as_deref(), share));
        };
        #[cfg(target_os = "macos")]
        {
            // The dialog shows the app being saved, not OpenVaffel.
            let icon = me.folder.join("icon.svg");
            let icon = icon.exists().then(|| icon.to_string_lossy().into_owned());
            if let Ok(win) = talk.window().ns_window() {
                // SAFETY: the window pointer is this live build window, used
                // on the main thread.
                unsafe { mac::sheet(win, save, share, &name, icon.as_deref(), answer) };
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            // Windows: the system's own question; the app keeps the name the
            // builder gave it (it can be renamed after).
            use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
            let shown = if name.is_empty() {
                "this app".to_string()
            } else {
                format!("\u{201c}{name}\u{201d}")
            };
            let (text, yes) = if save {
                (format!("Save {shown} as an app?"), save_label(share))
            } else {
                (format!("Discard {shown}? It won't be saved."), "Discard")
            };
            talk.app_handle()
                .dialog()
                .message(text)
                .title(if save { "Save as App" } else { "Discard" })
                .buttons(MessageDialogButtons::OkCancelCustom(
                    yes.into(),
                    "Cancel".into(),
                ))
                .show(move |ok| {
                    if ok {
                        answer(save.then_some(name));
                    }
                });
        }
    });
}

/// The Save button's words.
fn save_label(share: bool) -> &'static str {
    if share {
        "Save and Share"
    } else {
        "Save as App"
    }
}

/// The answer, for the conversation page: save under `name` (and then share,
/// if `share`), or, with no name, discard.
fn chose_js(name: Option<&str>, share: bool) -> String {
    match name {
        Some(n) => format!(
            "window.__oaChose && window.__oaChose(true, {}, {share})",
            serde_json::Value::from(n)
        ),
        None => "window.__oaChose && window.__oaChose(false, '', false)".into(),
    }
}

/// The card's webview label.
pub(crate) const CARD: &str = "card";

/// Lays the Save as App card (pages/card.html) over the whole window, on top
/// of the conversation and the preview, and gives it the keyboard. Whether it
/// opened; one already open stays.
fn open_card(app: &AppHandle, name: &str, icon: Option<String>, share: bool) -> bool {
    if app.get_webview(CARD).is_some() {
        return true;
    }
    let Some(win) = app.get_window("main") else {
        return false;
    };
    let data = serde_json::json!({ "name": name, "icon": icon, "share": share });
    let b = tauri::webview::WebviewBuilder::new(CARD, crate::serve::url("/__oa/card.html"))
        .transparent(true)
        .initialization_script(format!("window.__card = {data};"))
        .on_navigation(|u| u.scheme() == "app" || u.host_str() == Some("app.localhost"))
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
    #[cfg(windows)]
    let b = b.additional_browser_args(&crate::powers::browser_args());
    #[cfg(windows)]
    let b = match crate::powers::profile() {
        Some(d) => b.data_directory(d),
        None => b,
    };
    let Ok(card) = win.add_child(
        b,
        tauri::LogicalPosition::new(0.0, 0.0),
        tauri::LogicalSize::new(1.0, 1.0),
    ) else {
        return false;
    };
    crate::who::layout(app);
    let _ = card.set_focus();
    // Ready the install moment while the person reads the card.
    crate::install_fx::warm(app);
    true
}

/// The card's answer, after its exit: the name to save under, or nothing
/// for Cancel, and whether it was Save and Share. The card goes, and the
/// answer goes to the conversation page as the system sheet's does.
#[tauri::command]
pub fn card_done(
    name: Option<String>,
    share: bool,
    webview: tauri::Webview,
    app: AppHandle,
) -> Result<(), String> {
    if webview.label() != CARD {
        return Err("not allowed".into());
    }
    let _ = webview.close();
    let talk = app.get_webview("talk");
    if let Some(t) = &talk {
        let _ = t.set_focus();
    }
    if let (Some(t), Some(n)) = (talk, name) {
        let _ = t.eval(chose_js(Some(&n), share));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod mac {
    use block2::RcBlock;
    use objc2::encode::{Encode, Encoding};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use std::ffi::{c_void, CString};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }
    unsafe impl Encode for Rect {
        const ENCODING: Encoding = Encoding::Struct(
            "CGRect",
            &[
                Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]),
                Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]),
            ],
        );
    }

    unsafe fn ns(s: &str) -> *mut AnyObject {
        let c = CString::new(s.replace('\0', "")).unwrap_or_default();
        msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()]
    }

    unsafe fn text(s: *mut AnyObject) -> String {
        if s.is_null() {
            return String::new();
        }
        let p: *const std::ffi::c_char = msg_send![s, UTF8String];
        if p.is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }

    const FIRST_BUTTON: isize = 1000;

    /// `answer(Some(name))` for Save, `answer(None)` for Discard; nothing on Cancel.
    pub(super) unsafe fn sheet(
        win: *mut c_void,
        save: bool,
        share: bool,
        name: &str,
        icon: Option<&str>,
        answer: impl Fn(Option<String>) + 'static,
    ) {
        let win = win.cast::<AnyObject>();
        if win.is_null() {
            return;
        }
        let alert: *mut AnyObject = msg_send![class!(NSAlert), new];
        let shown = if name.is_empty() { "this app" } else { name };
        let (title, info, ok) = if save {
            (
                "Save as App".to_string(),
                "It goes in your Applications folder with its own icon and window. It can't reach your files or run programs unless you allow it.",
                super::save_label(share),
            )
        } else {
            (
                format!("Discard {shown}?"),
                "The app and its conversation are deleted. Nothing is added to your Applications.",
                "Discard",
            )
        };
        if let Some(path) = icon {
            let img: *mut AnyObject = msg_send![class!(NSImage), alloc];
            let img: *mut AnyObject = msg_send![img, initWithContentsOfFile: ns(path)];
            if !img.is_null() {
                let _: () = msg_send![alert, setIcon: img];
                let _: () = msg_send![img, release];
            }
        }
        let _: () = msg_send![alert, setMessageText: ns(&title)];
        let _: () = msg_send![alert, setInformativeText: ns(info)];
        let b: *mut AnyObject = msg_send![alert, addButtonWithTitle: ns(ok)];
        if !save {
            let _: () = msg_send![b, setHasDestructiveAction: true];
        }
        let _: *mut AnyObject = msg_send![alert, addButtonWithTitle: ns("Cancel")];
        let field: *mut AnyObject = if save {
            let f: *mut AnyObject = msg_send![class!(NSTextField), alloc];
            let f: *mut AnyObject =
                msg_send![f, initWithFrame: Rect { x: 0.0, y: 0.0, w: 260.0, h: 24.0 }];
            let _: () = msg_send![f, setStringValue: ns(name)];
            let _: () = msg_send![f, setPlaceholderString: ns("Name")];
            let _: () = msg_send![alert, setAccessoryView: f];
            let aw: *mut AnyObject = msg_send![alert, window];
            let _: () = msg_send![aw, setInitialFirstResponder: f];
            f
        } else {
            std::ptr::null_mut()
        };
        let done = RcBlock::new(move |resp: isize| {
            if resp == FIRST_BUTTON {
                if field.is_null() {
                    answer(None);
                } else {
                    let v: *mut AnyObject = msg_send![field, stringValue];
                    answer(Some(text(v).trim().chars().take(60).collect()));
                }
            }
            if !field.is_null() {
                let _: () = msg_send![field, release];
            }
            let _: () = msg_send![alert, release];
        });
        let _: () = msg_send![alert, beginSheetModalForWindow: win, completionHandler: &*done];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_says_whether_to_share_after_saving() {
        assert_eq!(
            chose_js(Some("Tea \"Timer\""), true),
            r#"window.__oaChose && window.__oaChose(true, "Tea \"Timer\"", true)"#
        );
        assert_eq!(
            chose_js(Some("Tea"), false),
            r#"window.__oaChose && window.__oaChose(true, "Tea", false)"#
        );
        assert_eq!(
            chose_js(None, true),
            "window.__oaChose && window.__oaChose(false, '', false)"
        );
        assert_eq!(save_label(true), "Save and Share");
        assert_eq!(save_label(false), "Save as App");
    }

    /// The card, the page and the bridge carry the same flag.
    #[test]
    fn save_and_share_reaches_the_card_and_back() {
        let card = crate::CARD_PAGE;
        for hook in [
            r#"if (data.share) $("yes").textContent = "Save and Share""#,
            r#"call("card_done", { name: save ? value : null, share: !!data.share })"#,
        ] {
            assert!(card.contains(hook), "card.html lost {hook}");
        }
        let bridge = crate::serve::oa_bridge("OpenVaffel");
        for hook in [
            r#"choose: (save, name, share) => call("talk_choose", { save, name, share: !!share })"#,
            r#"ask: (save, share) => call("talk_ask", { save, share: !!share })"#,
        ] {
            assert!(bridge.contains(hook), "the bridge lost {hook}");
        }
    }
}
