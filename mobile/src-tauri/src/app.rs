//! The Tauri shell of the phone app: the plugins, the commands, the start
//! and the events of the window. The logic is in [`crate::phone`].
//!
//! The webview gets no permission of a plugin (`capabilities/default.json`):
//! only the Rust of the phone calls the biometric, the notification and the
//! camera plugin. `tests/tauri_hardening.rs` of the desktop crate checks the
//! policy and the permissions of this app.

use std::sync::Arc;
use std::time::Duration;

use aichatrooms_remote::client::{BoxFuture, EndpointPlan, IrohNetwork, Network, SystemClock};
use aichatrooms_remote::identity::DeviceKey;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::watch;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::device::Device;
use crate::notices::Notifier;
use crate::phone::{
    ComputerView, NetworkMaker, PairingView, Parts, Phone, PhoneError, PhoneView, Removed,
};
use crate::plog::LogBuffer;
use crate::returns::{self, Back};
use crate::settings::{Patch, PhoneSettings};
use crate::ui::Ui;

/// The time limit of the start of the endpoint.
#[cfg_attr(all(feature = "mock-computer", debug_assertions), allow(dead_code))]
pub const BIND_LIMIT: Duration = Duration::from_secs(30);

/// The events to the webview, through Tauri.
struct TauriUi(AppHandle);

impl Ui for TauriUi {
    fn emit(&self, name: &str, payload: &Value) {
        if self.0.emit(name, payload).is_err() {
            tracing::warn!(event = name, "phone: an event did not reach the webview");
        }
    }

    // Not in a debug build with the mock computer: it holds only the invented
    // data of the recorded answers, and mobile.yml must take its screenshots
    // (design 20.3 and 21.3). With FLAG_SECURE, Android gives an empty
    // screenshot (the first run of mobile.yml with this flag, PR #612).
    fn hide_snapshots(&self, on: bool) {
        #[cfg(all(
            target_os = "android",
            not(all(feature = "mock-computer", debug_assertions))
        ))]
        crate::screen::hide_snapshots(&self.0, on);
        #[cfg(not(all(
            target_os = "android",
            not(all(feature = "mock-computer", debug_assertions))
        )))]
        let _ = on;
    }

    fn reload(&self) {
        match self.0.get_webview_window("main") {
            Some(window) => {
                if window.reload().is_err() {
                    tracing::warn!("phone: the webview did not load again");
                }
            }
            None => tracing::warn!("phone: no main window to load again"),
        }
    }
}

/// The endpoint on `iroh`, with the relays of the `iroh` project and the
/// lookup service (design 10).
#[cfg_attr(all(feature = "mock-computer", debug_assertions), allow(dead_code))]
struct IrohMaker;

impl NetworkMaker for IrohMaker {
    fn make<'a>(&'a self, key: &'a DeviceKey) -> BoxFuture<'a, Result<Arc<dyn Network>, String>> {
        Box::pin(async move {
            // The phone app has no reliable "no network" of the OS here: the
            // link says "The computer does not answer" in that case.
            let online: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| true);
            match tokio::time::timeout(
                BIND_LIMIT,
                IrohNetwork::bind(key, EndpointPlan::default(), online),
            )
            .await
            {
                Ok(Ok(net)) => Ok(Arc::new(net) as Arc<dyn Network>),
                Ok(Err(error)) => Err(error.to_string()),
                Err(_) => Err("the endpoint did not start in 30 seconds".to_owned()),
            }
        })
    }
}

/// The phone, after its start. Each command waits for it.
struct Slot(watch::Receiver<Option<Arc<Phone>>>);

async fn phone(slot: &State<'_, Slot>) -> Result<Arc<Phone>, PhoneError> {
    let mut rx = slot.0.clone();
    let ready = rx
        .wait_for(Option::is_some)
        .await
        .map_err(|_| PhoneError::new("startup", "The phone app did not start."))?;
    ready
        .clone()
        .ok_or_else(|| PhoneError::new("startup", "The phone app did not start."))
}

fn data_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|error| format!("this phone gave the app no data folder: {error}"))
}

fn device(app: &AppHandle) -> Arc<dyn Device> {
    #[cfg(mobile)]
    {
        Arc::new(crate::device::MobileDevice(app.clone()))
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Arc::new(crate::device::HostDevice)
    }
}

/// The variable of the simulator run of `mobile.yml`
/// (`mobile/scripts/launch-ios.sh`): with `1`, a debug build with the mock
/// computer asks no question about notifications. Nobody can answer the
/// question on the simulator, and while it shows, iOS keeps the app not
/// active, so the run cannot see the return of the app (#646).
#[cfg(all(feature = "mock-computer", debug_assertions, mobile))]
const NO_NOTICE_QUESTION: &str = "AICHATROOMS_NO_NOTICE_QUESTION";

fn notifier(app: &AppHandle) -> Arc<dyn Notifier> {
    #[cfg(all(feature = "mock-computer", debug_assertions, mobile))]
    {
        if std::env::var_os(NO_NOTICE_QUESTION).is_some_and(|value| value == "1") {
            tracing::info!("phone: no question about notifications in this run");
            return Arc::new(crate::notices::LogNotifier);
        }
    }
    #[cfg(mobile)]
    {
        Arc::new(crate::notices::MobileNotifier(app.clone()))
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Arc::new(crate::notices::LogNotifier)
    }
}

async fn start(app: AppHandle, log: LogBuffer) -> Result<Arc<Phone>, String> {
    let data_dir = data_dir(&app)?;
    // A store that does not open gives its error at the first read: the app
    // starts and offers "Start again on this phone".
    let keys = crate::keys::app_store(&data_dir);
    #[cfg(all(feature = "mock-computer", debug_assertions))]
    let (networks, start_unlocked): (Arc<dyn NetworkMaker>, bool) =
        (crate::mock::prepare(&data_dir)?, true);
    #[cfg(not(all(feature = "mock-computer", debug_assertions)))]
    let (networks, start_unlocked): (Arc<dyn NetworkMaker>, bool) = (Arc::new(IrohMaker), false);
    let parts = Parts {
        data_dir,
        keys,
        device: device(&app),
        notifier: notifier(&app),
        ui: Arc::new(TauriUi(app.clone())),
        networks,
        clock: Arc::new(SystemClock),
        app_version: app.package_info().version.to_string(),
        log,
        start_unlocked,
    };
    Ok(Phone::start(parts).await)
}

// ---------------------------------------------------------------------------
// The commands

#[tauri::command]
async fn remote_call(
    slot: State<'_, Slot>,
    command: String,
    args: Option<Value>,
) -> Result<Value, PhoneError> {
    // The transport sends `{ command, args }`; a call with no arguments has
    // an empty object, as on the desktop.
    let args = args.unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    phone(&slot).await?.remote_call(&command, args).await
}

#[tauri::command]
async fn phone_state(slot: State<'_, Slot>) -> Result<PhoneView, PhoneError> {
    Ok(phone(&slot).await?.view().await)
}

#[tauri::command]
async fn phone_unlock(slot: State<'_, Slot>) -> Result<bool, PhoneError> {
    Ok(phone(&slot).await?.unlock().await)
}

#[tauri::command]
async fn phone_lock(app: AppHandle, slot: State<'_, Slot>) -> Result<(), PhoneError> {
    let phone = phone(&slot).await?;
    phone.lock_now().await;
    end_scan_when_locked(&app, &phone);
    Ok(())
}

/// A lock ends a scan of the pairing code: no camera and no code while the
/// app is locked (`src/scan.rs`).
fn end_scan_when_locked(app: &AppHandle, phone: &Phone) {
    #[cfg(mobile)]
    {
        if phone.is_locked() {
            crate::camera::leave(app);
        }
    }
    #[cfg(not(mobile))]
    let _ = (app, phone);
}

#[tauri::command]
async fn phone_set_lock(slot: State<'_, Slot>, on: bool) -> Result<PhoneSettings, PhoneError> {
    phone(&slot).await?.set_lock(on).await
}

#[tauri::command]
async fn phone_settings_set(
    slot: State<'_, Slot>,
    patch: Patch,
) -> Result<PhoneSettings, PhoneError> {
    phone(&slot).await?.apply_settings(&patch)
}

#[tauri::command]
async fn phone_log(slot: State<'_, Slot>) -> Result<Vec<String>, PhoneError> {
    phone(&slot).await?.log_lines()
}

/// The licence notices of third-party code in this build (#611): the text
/// that `build.rs` put in the program (`crate::licences`). It takes no
/// argument and needs no started phone, so the webview gets no file or asset
/// permission. A build with no notices file answers `not_found`.
#[tauri::command]
async fn phone_third_party_notices() -> Result<String, PhoneError> {
    crate::licences::text_of(crate::licences::TEXT)
}

#[tauri::command]
async fn phone_open(slot: State<'_, Slot>, computer: String) -> Result<(), PhoneError> {
    phone(&slot).await?.open_from_ui(&computer).await
}

#[tauri::command]
async fn phone_retry(slot: State<'_, Slot>) -> Result<(), PhoneError> {
    phone(&slot).await?.retry().await
}

#[tauri::command]
async fn phone_network_changed(slot: State<'_, Slot>) -> Result<(), PhoneError> {
    phone(&slot).await?.network_changed().await;
    Ok(())
}

#[tauri::command]
async fn phone_interest(
    slot: State<'_, Slot>,
    room: Option<String>,
    room_name: Option<String>,
) -> Result<(), PhoneError> {
    phone(&slot).await?.interest(room, room_name).await
}

#[tauri::command]
async fn phone_pair_begin(slot: State<'_, Slot>, text: String) -> Result<PairingView, PhoneError> {
    phone(&slot).await?.pair_begin(&text).await
}

#[tauri::command]
async fn phone_pair_finish(slot: State<'_, Slot>) -> Result<ComputerView, PhoneError> {
    phone(&slot).await?.pair_finish().await
}

#[tauri::command]
async fn phone_pair_cancel(app: AppHandle, slot: State<'_, Slot>) -> Result<(), PhoneError> {
    // Back also ends a scan of the pairing code (`src/scan.rs`).
    #[cfg(mobile)]
    crate::camera::leave(&app);
    #[cfg(not(mobile))]
    let _ = app;
    phone(&slot).await?.pair_cancel().await;
    Ok(())
}

#[tauri::command]
async fn phone_remove_computer(
    slot: State<'_, Slot>,
    computer: String,
) -> Result<Removed, PhoneError> {
    phone(&slot).await?.remove_computer(&computer).await
}

#[tauri::command]
async fn phone_rename_computer(
    slot: State<'_, Slot>,
    computer: String,
    name: Option<String>,
) -> Result<(), PhoneError> {
    phone(&slot)
        .await?
        .rename_computer(&computer, name.as_deref())
}

#[tauri::command]
async fn phone_remove_phone(
    slot: State<'_, Slot>,
    phone_key: String,
    phone_name: String,
) -> Result<(), PhoneError> {
    phone(&slot)
        .await?
        .remove_phone(&phone_key, &phone_name)
        .await
}

#[tauri::command]
async fn phone_turn_off(slot: State<'_, Slot>) -> Result<(), PhoneError> {
    phone(&slot).await?.turn_off().await
}

#[tauri::command]
async fn phone_start_again(slot: State<'_, Slot>) -> Result<(), PhoneError> {
    phone(&slot).await?.start_again().await
}

/// Reads a pairing QR code with the camera, on Android and iOS
/// (`src/camera.rs`). When the scan gives no code, the user types the code.
#[tauri::command]
async fn phone_scan(app: AppHandle, slot: State<'_, Slot>) -> Result<String, PhoneError> {
    let phone = phone(&slot).await?;
    if phone.is_locked() {
        return Err(PhoneError::locked());
    }
    #[cfg(mobile)]
    {
        // The lock rules of the scan are in `Phone::scan_code`.
        crate::camera::scan(&app, &phone).await
    }
    #[cfg(not(mobile))]
    {
        let _ = app;
        Err(PhoneError::unavailable(
            "The camera is not ready in this build. Type the code that the computer shows.",
        ))
    }
}

// ---------------------------------------------------------------------------
// The start

fn init_log(log: &LogBuffer) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let net_cap = tracing_subscriber::filter::filter_fn(crate::plog::passes);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(net_cap)
        .with(log.layer())
        .with(tracing_subscriber::fmt::layer().with_ansi(false))
        .try_init();
}

/// The handler of each command of `command_list.rs`.
macro_rules! command_list {
    ($($name:ident),* $(,)?) => {
        tauri::generate_handler![$($name),*]
    };
}

/// Runs the phone app. Its entry point macro is one of the two places of the
/// phone crate where a macro of Tauri makes unchecked code
/// (`tests/one_binding.rs`, design 19.4).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let log = LogBuffer::default();
    init_log(&log);
    let (ready, slot) = watch::channel(None::<Arc<Phone>>);
    let builder = tauri::Builder::default().plugin(tauri_plugin_notification::init());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_biometric::init());
    #[cfg(mobile)]
    let builder = builder.plugin(crate::camera::init());
    // Android: the webview stays clear of the system bars, the display
    // cutout and the keyboard (mobile/plugins/insets).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(tauri_plugin_aichatrooms_insets::init());
    let result = builder
        .manage(Slot(slot))
        .invoke_handler(include!("command_list.rs"))
        .setup(move |app| {
            let handle = app.handle().clone();
            #[cfg(all(feature = "mock-computer", debug_assertions, mobile))]
            let probe = handle.clone();
            tauri::async_runtime::spawn(async move {
                match start(handle, log).await {
                    Ok(phone) => {
                        let _ = ready.send(Some(phone));
                        #[cfg(all(feature = "mock-computer", debug_assertions, mobile))]
                        crate::camera::probe(&probe).await;
                    }
                    Err(why) => tracing::error!("phone: the app did not start: {why}"),
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            let slot = window.state::<Slot>();
            let Some(phone) = slot.0.borrow().clone() else {
                return;
            };
            // The window events of the life cycle go to the log: which events
            // come after a system sheet of iOS is not verified on a phone
            // (#536; design-phone 24).
            match event {
                #[cfg(mobile)]
                tauri::WindowEvent::Suspended => {
                    tracing::info!("phone: window event: Suspended");
                    // The cover goes before the app is away (design 12).
                    phone.going_away();
                    // The scan covers the whole screen: it ends when the app
                    // goes away, so that the user can type the code
                    // (`src/scan.rs`).
                    crate::camera::going_away(window.app_handle());
                    tauri::async_runtime::spawn(async move { phone.tell_interest().await });
                }
                // Android: `onResume`. iOS: "will enter foreground"; the
                // scene is not active yet. `crate::returns` decides which
                // return event ends a time away on which system (#646).
                #[cfg(mobile)]
                tauri::WindowEvent::Resumed => {
                    tracing::info!("phone: window event: Resumed");
                    // The mark now, on this thread: a later `Suspended` makes
                    // the task change nothing.
                    let mark = phone.coming_back();
                    let app = window.app_handle().clone();
                    tauri::async_runtime::spawn(async move {
                        phone.back_from(mark, Back::Foreground).await;
                        end_scan_when_locked(&app, &phone);
                    });
                }
                // On iOS, `Suspended` is "will resign active" and also comes
                // for a system sheet (Control Center, the notification
                // centre, the Face ID prompt of the app itself), after which
                // no `Resumed` comes. The app has a scene manifest
                // (`Info.ios.plist`, #646), so tao sends `Focused(true)` at
                // "did become active": on iOS the only event that ends a time
                // away. Not verified on a phone (#536). The prompt of the app
                // lock does not wait for it (`Phone::ask`, #649).
                tauri::WindowEvent::Focused(true) => {
                    tracing::info!("phone: window event: Focused(true)");
                    let mark = phone.coming_back();
                    let app = window.app_handle().clone();
                    tauri::async_runtime::spawn(async move {
                        phone.back_from(mark, Back::Active).await;
                        end_scan_when_locked(&app, &phone);
                    });
                }
                // iOS ended the one scene of the app (or the app ends): tao
                // gives the next scene no window, and it cannot stop the
                // event loop on iOS. So the app stops here, and the next open
                // is a new start, locked when the app lock is on (#646).
                tauri::WindowEvent::Destroyed
                    if returns::stops_when_the_window_ends(returns::THIS_SYSTEM) =>
                {
                    tracing::info!("phone: window event: Destroyed; the app stops");
                    drop(phone);
                    std::process::exit(0);
                }
                tauri::WindowEvent::Focused(false) => {
                    tracing::info!("phone: window event: Focused(false)");
                    drop(phone);
                }
                _ => drop(phone),
            }
        })
        .run(tauri::generate_context!());
    if let Err(error) = result {
        tracing::error!("phone: the app stopped with an error: {error}");
    }
}
