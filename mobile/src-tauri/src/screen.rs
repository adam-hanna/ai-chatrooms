//! Android: no screenshot of the app in the app switcher while the app lock
//! is on (`docs/design-phone.md`, section 12), and the answer of Android to
//! "does this phone have a screen lock?" (design 16.1).
//!
//! The window of the activity gets the flag `FLAG_SECURE`. Android then shows
//! no content of the app in the app switcher, and allows no screenshot and no
//! screen recording of it. Tauri 2.13 has no way to set it on a phone
//! (`set_content_protected` works only on macOS and Windows), so this file
//! calls the method of the window through JNI on the thread of the webview,
//! with the safe API of the crate `jni` that Tauri itself uses. No `unsafe`.
//!
//! [`device_secure`] reads `KeyguardManager.isDeviceSecure()` the same way.
//! It is true for a PIN, a pattern or a password, also with no fingerprint,
//! so the phone does not depend on the status of the biometric plugin (which
//! never says "no lock" on Android). When it gives no answer, the phone uses
//! the status of the plugin, and the lock applies (it fails closed).
//!
//! [`fit_system_bars`] keeps the webview clear of the system bars. The
//! Android project of Tauri 2 starts the activity edge to edge
//! (`enableEdgeToEdge()` in the generated `MainActivity`, and the target SDK
//! 37 of the template makes it the rule from Android 15), and wry 0.58 and
//! Tauri 2.13 do nothing with the insets. The System WebView fills
//! `env(safe-area-inset-*)` only in newer versions, so the page drew under
//! the status bar on the emulator of PR #612 (API 34). This file gives the
//! parent of the webview (`android.R.id.content`, where wry puts it) a
//! padding of the insets of the system bars and of the display cutout. The
//! webview then has only the safe part of the screen, and the bars show the
//! background of the window.
//!
//! Not built here: no Android tools on the machine of issue 3.1. Issue 4.2
//! does the first build, and a person checks the app switcher on a phone
//! (section 21.4).

use jni::JNIEnv;
use jni::objects::{JObject, JValue};
use tauri::{AppHandle, Manager};

/// `android.view.WindowManager.LayoutParams.FLAG_SECURE`.
const FLAG_SECURE: i32 = 0x0000_2000;

/// The time limit of the question to Android about the screen lock.
const ASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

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

/// `KeyguardManager.isDeviceSecure()`: does the phone have a PIN, a pattern
/// or a password? `None` when Android gave no answer in [`ASK_LIMIT`] (for
/// example before the window exists). It waits for the thread of the
/// webview: call it only in a blocking task, never on that thread.
pub fn device_secure(app: &AppHandle) -> Option<bool> {
    let window = app.get_webview_window("main")?;
    let (tell, answer) = std::sync::mpsc::channel::<bool>();
    window
        .with_webview(move |webview| {
            webview.jni_handle().exec(move |env, activity, _webview| {
                let secure = env
                    .new_string("keyguard")
                    .and_then(|name| {
                        env.call_method(
                            activity,
                            "getSystemService",
                            "(Ljava/lang/String;)Ljava/lang/Object;",
                            &[JValue::from(&name)],
                        )
                    })
                    .and_then(|service| service.l())
                    .and_then(|keyguard| env.call_method(&keyguard, "isDeviceSecure", "()Z", &[]))
                    .and_then(|secure| secure.z());
                match secure {
                    Ok(secure) => {
                        let _ = tell.send(secure);
                    }
                    Err(_) => {
                        // A Java exception must not stay pending on this thread.
                        let _ = env.exception_clear();
                        tracing::warn!("phone: Android did not say if the phone has a screen lock");
                    }
                }
            });
        })
        .ok()?;
    answer.recv_timeout(ASK_LIMIT).ok()
}

/// `android.R.id.content`: the parent of the webview (wry calls
/// `setContentView` with the webview).
const CONTENT_ID: i32 = 0x0102_0002;

/// The first SDK with `WindowInsets.getInsets(int)` (Android 11).
const SDK_INSETS_BY_TYPE: i32 = 30;

/// Gives the parent of the webview a padding of the insets of the system
/// bars and the display cutout (see the top of this file). The app calls it
/// at each `Resumed`, `Focused(true)` and `Resized` of the window: a turn of
/// the phone changes the insets. Before the window has insets (at the very
/// start) it changes nothing, and a later event does it. It never waits.
pub fn fit_system_bars(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let result = window.with_webview(move |webview| {
        webview.jni_handle().exec(move |env, activity, _webview| {
            if pad_content(env, activity).is_err() {
                // A Java exception must not stay pending on this thread.
                let _ = env.exception_clear();
                tracing::warn!("phone: the padding of the system bars was not set");
            }
        });
    });
    if result.is_err() {
        tracing::warn!("phone: the padding of the system bars was not set");
    }
}

/// The left, top, right and bottom insets in pixels, or `None` before the
/// window has insets.
fn system_insets(
    env: &mut JNIEnv<'_>,
    activity: &JObject<'_>,
) -> jni::errors::Result<Option<[i32; 4]>> {
    let window = env
        .call_method(activity, "getWindow", "()Landroid/view/Window;", &[])?
        .l()?;
    let decor = env
        .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
        .l()?;
    let insets = env
        .call_method(
            &decor,
            "getRootWindowInsets",
            "()Landroid/view/WindowInsets;",
            &[],
        )?
        .l()?;
    if insets.is_null() {
        return Ok(None);
    }
    let sdk = env
        .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
        .i()?;
    if sdk >= SDK_INSETS_BY_TYPE {
        let bars = env
            .call_static_method("android/view/WindowInsets$Type", "systemBars", "()I", &[])?
            .i()?;
        let cutout = env
            .call_static_method(
                "android/view/WindowInsets$Type",
                "displayCutout",
                "()I",
                &[],
            )?
            .i()?;
        let edges = env
            .call_method(
                &insets,
                "getInsets",
                "(I)Landroid/graphics/Insets;",
                &[JValue::Int(bars | cutout)],
            )?
            .l()?;
        let mut sides = [0; 4];
        for (side, name) in sides.iter_mut().zip(["left", "top", "right", "bottom"]) {
            *side = env.get_field(&edges, name, "I")?.i()?;
        }
        return Ok(Some(sides));
    }
    // Android 7 to 10: the stable insets are the system bars, with no
    // keyboard.
    let mut sides = [0; 4];
    for (side, name) in sides.iter_mut().zip([
        "getStableInsetLeft",
        "getStableInsetTop",
        "getStableInsetRight",
        "getStableInsetBottom",
    ]) {
        *side = env.call_method(&insets, name, "()I", &[])?.i()?;
    }
    Ok(Some(sides))
}

/// Sets the padding of `android.R.id.content` to the system insets.
fn pad_content(env: &mut JNIEnv<'_>, activity: &JObject<'_>) -> jni::errors::Result<()> {
    let Some([left, top, right, bottom]) = system_insets(env, activity)? else {
        return Ok(());
    };
    let content = env
        .call_method(
            activity,
            "findViewById",
            "(I)Landroid/view/View;",
            &[JValue::Int(CONTENT_ID)],
        )?
        .l()?;
    if content.is_null() {
        return Ok(());
    }
    env.call_method(
        &content,
        "setPadding",
        "(IIII)V",
        &[
            JValue::Int(left),
            JValue::Int(top),
            JValue::Int(right),
            JValue::Int(bottom),
        ],
    )?;
    Ok(())
}
