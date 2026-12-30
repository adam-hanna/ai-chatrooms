//! Android: no screenshot of the app in the app switcher while the app lock
//! is on (`docs/design-phone.md`, section 12).
//!
//! The window of the activity gets the flag `FLAG_SECURE`. Android then shows
//! no content of the app in the app switcher, and allows no screenshot and no
//! screen recording of it. Tauri 2.13 has no way to set it on a phone
//! (`set_content_protected` works only on macOS and Windows), so this file
//! calls the method of the window through JNI on the thread of the webview,
//! with the safe API of the crate `jni` that Tauri itself uses. No `unsafe`.
//!
//! Not built here: no Android tools on the machine of issue 3.1. Issue 4.2
//! does the first build, and a person checks the app switcher on a phone
//! (section 21.4).

use jni::objects::JValue;
use tauri::{AppHandle, Manager};

/// `android.view.WindowManager.LayoutParams.FLAG_SECURE`.
const FLAG_SECURE: i32 = 0x0000_2000;

/// Sets (`on`) or clears the flag on the main window. It never waits.
/// A debug build with the mock computer does not call it (`app.rs`).
#[cfg_attr(all(feature = "mock-computer", debug_assertions), allow(dead_code))]
pub fn hide_snapshots(app: &AppHandle, on: bool) {
    let Some(window) = app.get_webview_window("main") else {
        tracing::warn!("phone: no main window for the screenshot flag");
        return;
    };
    let result = window.with_webview(move |webview| {
        webview.jni_handle().exec(move |env, activity, _webview| {
            let method = if on { "addFlags" } else { "clearFlags" };
            let done = env
                .call_method(activity, "getWindow", "()Landroid/view/Window;", &[])
                .and_then(|window| window.l())
                .and_then(|window| {
                    env.call_method(&window, method, "(I)V", &[JValue::Int(FLAG_SECURE)])
                });
            if done.is_err() {
                // A Java exception must not stay pending on this thread.
                let _ = env.exception_clear();
                tracing::warn!(on, "phone: the screenshot flag was not set");
            }
        });
    });
    if result.is_err() {
        tracing::warn!(on, "phone: the screenshot flag was not set");
    }
}
