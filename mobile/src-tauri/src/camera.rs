//! The camera of Android for the pairing QR code (`docs/design-phone.md`,
//! section 8.1). Only the Rust of the phone calls it: the webview gets no
//! permission of the barcode plugin.
//!
//! The crate `tauri-plugin-barcode-scanner` 2.5.3 has no Rust API: its
//! handle is private and the crate gives only commands for the webview. So
//! this small plugin loads the Kotlin class of that crate itself and calls
//! its commands `requestPermissions` and `scan` from Rust. On iOS the same
//! way needs `unsafe` code (the Swift class loads through a raw pointer),
//! which this repository does not allow outside `process/platform/`: on iOS
//! the user types the code (see the PR of issue 3.1).
//!
//! Not built here: no Android tools on the machine of issue 3.1. Issue 4.2
//! does the first build.

use serde::Deserialize;
use serde_json::{Value, json};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};
// The Android library of the barcode plugin (its Kotlin class) comes with
// the crate.
use tauri_plugin_barcode_scanner as _;

use crate::phone::PhoneError;

struct Camera(PluginHandle<Wry>);

#[derive(Deserialize)]
struct Scanned {
    content: String,
}

/// The plugin that holds the handle of the Kotlin class.
pub fn init() -> TauriPlugin<Wry> {
    Builder::new("aichatrooms-camera")
        .setup(|app, api| {
            let handle =
                api.register_android_plugin("app.tauri.barcodescanner", "BarcodeScannerPlugin")?;
            app.manage(Camera(handle));
            Ok(())
        })
        .build()
}

/// Asks for the camera, then reads one QR code. Gives its text.
pub async fn scan(app: &AppHandle) -> Result<String, PhoneError> {
    let camera = app
        .try_state::<Camera>()
        .ok_or_else(|| PhoneError::unavailable("The camera is not ready."))?;
    let permission: Value = camera
        .0
        .run_mobile_plugin_async("requestPermissions", json!({}))
        .await
        .map_err(|_| PhoneError::unavailable("The camera did not answer."))?;
    if permission.get("camera").and_then(Value::as_str) != Some("granted") {
        return Err(PhoneError::invalid(
            "AI Chatrooms has no permission to use the camera. Allow it in the settings of the phone, or type the code.",
        ));
    }
    let scanned: Scanned = camera
        .0
        .run_mobile_plugin_async("scan", json!({ "formats": ["QR_CODE"], "windowed": false }))
        .await
        .map_err(|_| PhoneError::unavailable("No code was read."))?;
    Ok(scanned.content)
}
