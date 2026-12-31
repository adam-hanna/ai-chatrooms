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
//! `src/scan.rs` keeps the state of a scan: one at a time, the camera only
//! while the app shows, the end at the time limit and when the app goes
//! away, and no `cancel` in the set-up time of a scan.

use serde::Deserialize;
use serde_json::{Value, json};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};
// The native library of the barcode plugin (its Kotlin class and its Swift
// package) comes with the crate.
use tauri_plugin_barcode_scanner as _;

use aichatrooms_remote::client::BoxFuture;

use crate::phone::PhoneError;
use crate::scan::{Failed, LIMITS, ScanState, Scanner};

// The binding of the Swift class: one of the two places of the phone crate
// where a macro of Tauri makes unchecked code (`src/ios_binding.rs`).
#[cfg(target_os = "ios")]
include!("ios_binding.rs");

/// The handle of the native class.
struct Plugin(PluginHandle<Wry>);

struct Camera {
    plugin: Plugin,
    state: ScanState,
}

#[derive(Deserialize)]
struct Scanned {
    content: String,
}

impl Scanner for Plugin {
    fn permission(&self) -> BoxFuture<'_, Result<bool, Failed>> {
        Box::pin(async move {
            let answer: Value = self
                .0
                .run_mobile_plugin_async("requestPermissions", json!({}))
                .await
                .map_err(|_| Failed)?;
            Ok(answer.get("camera").and_then(Value::as_str) == Some("granted"))
        })
    }

    fn scan(&self) -> BoxFuture<'_, Result<String, Failed>> {
        Box::pin(async move {
            let scanned: Scanned = self
                .0
                .run_mobile_plugin_async(
                    "scan",
                    json!({ "formats": ["QR_CODE"], "windowed": false }),
                )
                .await
                .map_err(|_| Failed)?;
            Ok(scanned.content)
        })
    }

    fn cancel(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let stopped: Result<Value, _> =
                self.0.run_mobile_plugin_async("cancel", json!({})).await;
            if stopped.is_err() {
                tracing::warn!("phone: the camera did not stop");
            }
        })
    }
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
                plugin: Plugin(handle),
                state: ScanState::default(),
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
    camera.state.scan(&camera.plugin, LIMITS).await
}

/// The app goes away: a scan that runs ends (after its set-up time), and a
/// scan that did not start waits until the app shows again.
pub async fn stop(app: &AppHandle) {
    if let Some(camera) = app.try_state::<Camera>() {
        camera.state.stop(&camera.plugin, LIMITS).await;
    }
}

/// The app shows again.
pub fn back(app: &AppHandle) {
    if let Some(camera) = app.try_state::<Camera>() {
        camera.state.back();
    }
}

/// The variable of the scan probe ([`probe`]).
#[cfg(all(feature = "mock-computer", debug_assertions))]
pub const PROBE_VARIABLE: &str = "AICHATROOMS_SCAN_PROBE";

/// The scan probe of `mobile.yml` (`mobile/scripts/launch-ios.sh`, #613).
/// With [`PROBE_VARIABLE`] set to `1`, a debug build with the mock computer
/// runs one scan at its start and logs the kind and the sentence of the
/// answer, never the text of a code. The simulator has no camera, so the
/// answer is "no code": the way to the typed code, with no crash. A tap on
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
