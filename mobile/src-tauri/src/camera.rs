//! The camera of the phone for the pairing QR code (`docs/design-phone.md`,
//! section 8.1), on Android and on iOS. Only the Rust of the phone calls it:
//! the webview gets no permission of a camera plugin (section 19.4).
//!
//! This small plugin loads the native class of each phone itself and calls
//! its commands `checkPermissions`, `requestPermissions`, `scan` and
//! `cancel` from Rust. Both
//! classes take the same commands and give the same answers.
//!
//! - Android: the class of the local plugin `mobile/plugins/scan` (#647,
//!   owner decision of 31 December 2026): CameraX and the open-source decoder
//!   ZXing core, with no Google Play services and no ML Kit.
//! - iOS: the Swift class of `tauri-plugin-barcode-scanner` 2.5.3 (the camera
//!   code of iOS, no code of Google). That crate has no Rust API: its handle
//!   is private and it gives only commands for the webview. The class loads
//!   through the binding in `src/ios_binding.rs` (owner decision of
//!   30 December 2026, issue #613).
//!
//! `src/scan.rs` keeps the state of a scan: one at a time, the camera right
//! after the permission answer, the end at the time limit, when the app goes
//! away and at Back, and no `cancel` in the set-up time of a scan.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};
// iOS: the Swift package of the barcode plugin comes with the crate.
#[cfg(target_os = "ios")]
use tauri_plugin_barcode_scanner as _;

use aichatrooms_remote::client::BoxFuture;

use crate::phone::Phone;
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
    fn check(&self) -> BoxFuture<'_, Result<String, Failed>> {
        Box::pin(async move {
            camera_state(
                self.0
                    .run_mobile_plugin_async("checkPermissions", json!({}))
                    .await,
            )
        })
    }

    fn request(&self) -> BoxFuture<'_, Result<String, Failed>> {
        Box::pin(async move {
            camera_state(
                self.0
                    .run_mobile_plugin_async("requestPermissions", json!({}))
                    .await,
            )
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

/// The state of the camera permission in an answer of the plugin
/// (`{"camera": "<state>"}`; the decision is in `scan::permission`).
fn camera_state<E>(answer: Result<Value, E>) -> Result<String, Failed> {
    answer
        .ok()
        .and_then(|answer| {
            answer
                .get("camera")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .ok_or(Failed)
}

/// The plugin that holds the handle of the native class.
pub fn init() -> TauriPlugin<Wry> {
    Builder::new("aichatrooms-camera")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let handle = tauri_plugin_aichatrooms_scan::register(&api)?;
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

/// Asks for the camera, then reads one QR code ([`Phone::scan_code`]).
/// Gives its text.
pub async fn scan(app: &AppHandle, phone: &Arc<Phone>) -> Result<String, PhoneError> {
    let camera = app
        .try_state::<Camera>()
        .ok_or_else(|| PhoneError::unavailable("The camera is not ready."))?;
    phone.scan_code(&camera.state, &camera.plugin, LIMITS).await
}

/// Ends the scan `id` after its set-up time, in a task.
fn cancel_later(app: &AppHandle, id: u64) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(camera) = app.try_state::<Camera>() {
            camera
                .state
                .cancel_after_setup(&camera.plugin, id, LIMITS)
                .await;
        }
    });
}

/// The app goes away (`Suspended`, on the thread of the window event): a
/// scan whose camera runs ends. In the permission step the "going away" is
/// the question itself, and it changes nothing.
pub fn going_away(app: &AppHandle) {
    let id = app
        .try_state::<Camera>()
        .and_then(|camera| camera.state.going_away());
    if let Some(id) = id {
        cancel_later(app, id);
    }
}

/// The user left the scan (Back, or the pairing page closed), or the app
/// locked: the scan ends, and a scan in the permission step starts no
/// camera.
pub fn leave(app: &AppHandle) {
    let id = app
        .try_state::<Camera>()
        .and_then(|camera| camera.state.leave());
    if let Some(id) = id {
        cancel_later(app, id);
    }
}

/// The variable of the scan probe ([`probe`]).
#[cfg(all(feature = "mock-computer", debug_assertions))]
pub const PROBE_VARIABLE: &str = "AICHATROOMS_SCAN_PROBE";

/// The file of the end of the scan probe, in the temporary folder of the
/// app ([`probe`]).
#[cfg(all(feature = "mock-computer", debug_assertions))]
pub const PROBE_FILE: &str = "aichatrooms-scan-probe.txt";

/// The app for the scan probe: it logs the answer. The probe logs no code,
/// so it needs no check of the lock.
#[cfg(all(feature = "mock-computer", debug_assertions))]
struct Probe;

#[cfg(all(feature = "mock-computer", debug_assertions))]
impl crate::scan::ScanHost for Probe {
    fn answered(&self, asked: bool) {
        tracing::info!(asked, "phone: scan probe: the permission step answered");
    }

    fn may_start(&self) -> bool {
        true
    }
}

/// The scan probe of `mobile.yml` (`mobile/scripts/launch-ios.sh`, #613).
/// With [`PROBE_VARIABLE`] set to `1`, a debug build with the mock computer
/// runs one scan at its start and logs the kind and the sentence of the
/// answer, never the text of a code. The simulator has no camera, so the
/// answer is "no code": the way to the typed code, with no crash. A tap on
/// "Scan the code" runs the same [`scan`]. The line of the end also goes
/// into [`PROBE_FILE`] in the temporary folder: the system log of iOS can
/// cut a line of the app, when several lines come in one read of the pipe
/// of Tauri.
#[cfg(all(feature = "mock-computer", debug_assertions))]
pub async fn probe(app: &AppHandle) {
    if std::env::var_os(PROBE_VARIABLE).is_none_or(|value| value != "1") {
        return;
    }
    tracing::info!("phone: scan probe: the scan starts");
    let Some(camera) = app.try_state::<Camera>() else {
        tracing::info!("phone: scan probe: the camera is not ready");
        return;
    };
    let line = match camera.state.scan(&camera.plugin, LIMITS, &Probe).await {
        Ok(_) => "phone: scan probe: a code was read".to_owned(),
        Err(error) => format!("phone: scan probe: {}: {}", error.kind, error.message),
    };
    tracing::info!("{line}");
    let file = std::env::temp_dir().join(PROBE_FILE);
    if let Err(error) = std::fs::write(&file, format!("{line}\n")) {
        tracing::info!("phone: scan probe: the file of the end was not written: {error}");
    }
}
