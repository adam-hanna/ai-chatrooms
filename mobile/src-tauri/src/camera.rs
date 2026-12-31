//! The camera of the phone for the pairing QR code (`docs/design-phone.md`,
//! section 8.1), on Android and on iOS. Only the Rust of the phone calls it:
//! the webview gets no permission of the barcode plugin (section 19.4).
//!
//! The crate `tauri-plugin-barcode-scanner` 2.5.3 has no Rust API: its
//! handle is private and the crate gives only commands for the webview. So
//! this small plugin loads the native class of that crate itself and calls
//! its commands `requestPermissions`, `scan` and `cancel` from Rust. Android
//! loads the Kotlin class by its name. iOS loads the Swift class through the
//! binding in `src/ios_binding.rs` (owner decision of 30 December 2026,
//! issue #613).
//!
//! The scan covers the whole screen, and iOS shows no control to leave it.
//! So the phone ends a scan after [`SCAN_LIMIT`], and when the app goes to
//! the background ([`stop`]). The user can then type the code.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};
// The native library of the barcode plugin (its Kotlin class and its Swift
// package) comes with the crate.
use tauri_plugin_barcode_scanner as _;

use crate::phone::PhoneError;

// The binding of the Swift class: the one exception of the phone crate
// (`src/ios_binding.rs`).
#[cfg(target_os = "ios")]
include!("ios_binding.rs");

/// The longest scan. After it the phone ends the scan.
pub const SCAN_LIMIT: Duration = Duration::from_secs(120);

/// The sentence when the phone has no permission to use the camera.
pub const NO_PERMISSION: &str = "AI Chatrooms has no permission to use the camera. Allow it in the settings of the phone, or type the code.";

/// The sentence when the scan ended with no code.
pub const NO_CODE: &str = "No code was read. Type the code that the computer shows.";

struct Camera {
    handle: PluginHandle<Wry>,
    /// A scan runs: [`stop`] ends only a scan that runs.
    scanning: AtomicBool,
}

#[derive(Deserialize)]
struct Scanned {
    content: String,
}

/// The plugin that holds the handle of the native class.
pub fn init() -> TauriPlugin<Wry> {
    Builder::new("aichatrooms-camera")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let handle =
                api.register_android_plugin("app.tauri.barcodescanner", "BarcodeScannerPlugin")?;
            #[cfg(target_os = "ios")]
            let handle = api.register_ios_plugin(init_plugin_barcode_scanner)?;
            app.manage(Camera {
                handle,
                scanning: AtomicBool::new(false),
            });
            tracing::info!("phone: the camera is ready");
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
        .handle
        .run_mobile_plugin_async("requestPermissions", json!({}))
        .await
        .map_err(|_| PhoneError::unavailable("The camera did not answer."))?;
    if permission.get("camera").and_then(Value::as_str) != Some("granted") {
        return Err(PhoneError::invalid(NO_PERMISSION));
    }
    camera.scanning.store(true, Ordering::SeqCst);
    let scanned = tokio::time::timeout(
        SCAN_LIMIT,
        camera.handle.run_mobile_plugin_async::<Scanned>(
            "scan",
            json!({ "formats": ["QR_CODE"], "windowed": false }),
        ),
    )
    .await;
    let result = match scanned {
        Ok(Ok(scanned)) => Ok(scanned.content),
        // Also a phone with no camera (the iOS simulator), a refusal and a
        // stop: the user types the code.
        Ok(Err(_)) => Err(PhoneError::unavailable(NO_CODE)),
        Err(_) => {
            stop(app).await;
            Err(PhoneError::unavailable(NO_CODE))
        }
    };
    camera.scanning.store(false, Ordering::SeqCst);
    result
}

/// The variable of the scan probe ([`probe`]).
#[cfg(all(feature = "mock-computer", debug_assertions))]
pub const PROBE_VARIABLE: &str = "AICHATROOMS_SCAN_PROBE";

/// The scan probe of `mobile.yml` (`mobile/scripts/launch-ios.sh`, #613).
/// With [`PROBE_VARIABLE`] set to `1`, a debug build with the mock computer
/// runs one scan at its start and logs the kind and the sentence of the
/// answer, never the text of a code. The simulator has no camera, so the
/// answer is [`NO_CODE`]: the way to the typed code, with no crash. A tap on
/// "Scan the code" runs the same [`scan`].
#[cfg(all(feature = "mock-computer", debug_assertions))]
pub async fn probe(app: &AppHandle) {
    if std::env::var_os(PROBE_VARIABLE).is_none_or(|value| value != "1") {
        return;
    }
    tracing::info!("phone: scan probe: the scan starts");
    match scan(app).await {
        Ok(_) => tracing::info!("phone: scan probe: a code was read"),
        Err(error) => tracing::info!("phone: scan probe: {}: {}", error.kind, error.message),
    }
}

/// Ends a scan that runs: the camera closes, and the scan gives [`NO_CODE`].
pub async fn stop(app: &AppHandle) {
    let Some(camera) = app.try_state::<Camera>() else {
        return;
    };
    if camera.scanning.swap(false, Ordering::SeqCst) {
        let stopped: Result<Value, _> = camera
            .handle
            .run_mobile_plugin_async("cancel", json!({}))
            .await;
        if stopped.is_err() {
            tracing::warn!("phone: the camera did not stop");
        }
    }
}
