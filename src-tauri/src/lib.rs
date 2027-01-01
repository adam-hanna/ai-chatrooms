//! The Rust core of the app (PRD 5).
//!
//! The core holds all state. The webview only renders it. The module layout
//! follows PRD 5, "Suggested crates and layout", and `docs/design.md`,
//! section 1.

pub mod background;
pub mod bus_mcp;
pub mod catalog;
pub mod cli_env;
pub mod clock;
pub mod commands;
pub mod data_dir;
pub mod drivers;
pub mod error;
pub mod events;
pub mod export;
pub mod hub;
pub mod instance;
pub mod logging;
pub mod model;
pub mod notify;
pub mod process;
pub mod remote;
pub mod shell_line;
pub mod state;
pub mod store;
pub mod supervisor;
pub mod template_file;
pub mod update;
pub mod worktree;

use std::sync::Arc;

use tauri::{App, AppHandle, Manager, RunEvent, Runtime, Window, WindowEvent};

pub use error::{Error, Result};

use crate::state::{CoreState, RestartAtExit, TauriLife, UpdateHold};
use crate::update::place::{self, PackageType, Place};
use crate::update::source::{Endpoint, PluginSource, SourceSettings};
use crate::update::{
    NotConfiguredSource, PlaceFacts, RemoteAccess, ServiceParts, Timing, UPDATE_NOW_VARIABLE,
    UPDATER_CONFIG_KEY, UpdateService, UpdateSource, signature,
};

/// The label of the main window in `tauri.conf.json`.
pub const MAIN_WINDOW: &str = "main";

/// Starts the app. Returns when the app exits.
pub fn run() {
    logging::init();
    // The first line of each start. It goes to the early buffer of the log
    // file (`docs/design-m4.md`, section 12).
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        pid = std::process::id(),
        "the core starts"
    );

    // The plugins of M4 (`docs/design-m4.md`, sections 6.5 and 10). Only
    // the core calls their commands: `capabilities/main.json` grants the
    // webview no permission of a plugin. The plugins still change the page:
    // the dialog plugin replaces `window.alert` and `window.confirm` (the
    // new `confirm` is async and its promise is always truthy), and the
    // notification plugin replaces `window.Notification` and logs one
    // refused call at each page load. The UI must not use these three names.
    // The opener does not open the links of the webview by itself.
    let context = tauri::generate_context!();
    let product = context.package_info().name.clone();
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        // Phone issue 2.3 (`docs/design-phone.md`, section 13.2): the login
        // item that starts the app with `--hidden`. Only `background/`
        // calls it, from Rust; the webview gets no permission of it.
        .plugin(background::autostart::plugin(&product));
    // The updater plugin (`docs/design-updater.md`, section 4), only when
    // `tauri.conf.json` has `plugins.updater` (section 3). Only
    // `update/source.rs` names it, and only the update service calls it:
    // the webview gets no permission of it.
    if context.config().plugins.0.contains_key(UPDATER_CONFIG_KEY) {
        builder = builder.plugin(update::source::plugin());
    }
    // The hold on new work of the updater and the handle of remote access,
    // and in `setup` the update service with the same handle (issue #604).
    let (builder, update_wiring) = UpdateWiring::manage(builder);
    let app = builder
        .manage(CoreState::new())
        // The AppImage that the app starts at its exit after an update
        // (section 6.3).
        .manage(RestartAtExit::default())
        .invoke_handler(commands::handler())
        .on_window_event(on_window_event)
        .setup(move |app| {
            setup(app, update_wiring);
            Ok(())
        })
        .build(context);

    match app {
        Ok(app) => app.run(|app, event| {
            // Phone issue 2.3 (`docs/design-phone.md`, section 13.1): each run
            // event goes to `background`, for the click on the icon in the
            // Dock.
            background::on_run_event(app, &event);
            // The updater (`docs/design-updater.md`, section 7.2, "No exit
            // during the install"): an exit that the app did not ask for
            // waits for the end of the install, at most its limit. The
            // restart itself is never held back.
            if let RunEvent::ExitRequested { api, .. } = &event
                && update_holds_exit(app)
            {
                tracing::warn!(
                    "the app installs an update; the exit waits for the end of the install"
                );
                api.prevent_exit();
                return;
            }
            if ends_core(&event) {
                // The tray, the login item and the sleep lock act no more:
                // the end of the app is not a "Turn off".
                background::on_end(app);
                shutdown(app);
            }
            if matches!(event, RunEvent::Exit) {
                start_app_image_at_exit(app);
            }
        }),
        Err(error) => {
            tracing::error!(%error, "the app did not start");
            std::process::exit(1);
        }
    }
}

/// Tells if the core stops at this event, so that no agent runs on with no UI
/// (`docs/design-agent-view.md`, section 3.3).
///
/// A close of the main window ends the app: it is the only window, and Tauri
/// asks for the exit when the last window closes. `ExitRequested` comes first.
/// `Exit` also comes after an exit that was not requested; the second call of
/// `Core::shutdown` returns at once.
#[must_use]
pub fn ends_core(event: &RunEvent) -> bool {
    matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit)
}

/// Phone issue 2.3 (`docs/design-phone.md`, section 13.1): a close request
/// of the main window asks `background::on_close`. With remote access off it
/// says "close", and the close ends the app as today. With remote access on
/// it puts the window away itself (hide, or minimize) and says "hide".
fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    // The updater: the window that shows "Installing" stays open until the
    // app starts again (section 7.2, "No exit during the install").
    if let WindowEvent::CloseRequested { api, .. } = event
        && window.label() == MAIN_WINDOW
        && update_holds_exit(window.app_handle())
    {
        api.prevent_close();
        return;
    }
    if let WindowEvent::CloseRequested { api, .. } = event
        && window.label() == MAIN_WINDOW
        && background::on_close(window) == background::CloseAction::Hide
    {
        api.prevent_close();
    }
}

fn setup<R: Runtime>(app: &App<R>, update_wiring: UpdateWiring) {
    let package = app.package_info();
    tracing::info!(name = %package.name, version = %package.version, "starting");

    // The product name is set in one place: `productName` in `tauri.conf.json`.
    if let Some(window) = app.get_webview_window(MAIN_WINDOW)
        && let Err(error) = window.set_title(&package.name)
    {
        tracing::warn!(%error, "cannot set the window title");
    }

    // The update service (`docs/design-updater.md`, section 4): Tauri state
    // of its own, next to `CoreState`. `state::launch` starts it after
    // `core://ready`.
    update_wiring.install(app);
    // Phone issue 2.3 (`docs/design-phone.md`, section 13): the window by the
    // argument `--hidden` (the window starts hidden in `tauri.conf.json`),
    // the tray, the login item and the stay awake.
    background::on_setup(app);
    // Phone issue 1.1: the panels and the notifications of remote access
    // (`docs/design-phone.md`, sections 8.2 and 9.7), before the core starts.
    remote::install_os(app.handle());

    let handle = app.handle().clone();
    // An exit signal (`SIGTERM`, `SIGINT`, `SIGHUP`) ends the app through the
    // exit events, so that `Core::shutdown` runs: the deliveries of a turn go
    // back with no counted attempt, and the store closes. The signal thread
    // ends the process itself if this takes too long (`docs/design.md`,
    // section 4.5, "The signal handlers").
    let exit_handle = handle.clone();
    process::set_exit_request(move |code| exit_handle.exit(code));
    let startup_handle = handle.clone();
    tauri::async_runtime::spawn(state::run_guarded(handle, async move {
        // The entry point of the app is the only code that runs the login
        // shell of the user (`docs/design.md`, section 6).
        state::start(&startup_handle, cli_env::ProviderOptions::login_shell()).await;
    }));
}

/// The state that the updater and remote access share (issue #604;
/// `docs/design-updater.md`, sections 7.1 and 7.6). `run` uses it, and a
/// test uses it with the mock runtime of Tauri, so the test checks the same
/// wiring as the app.
pub struct UpdateWiring {
    remote_access: remote::RemoteAccess,
}

impl UpdateWiring {
    /// Manages two values on `builder`. Both live longer than the core.
    ///
    /// - The hold on new work of the updater (section 7.1).
    /// - The one handle of remote access (phone issue 0.2;
    ///   `docs/design-phone.md`, section 5.4). The commands of remote access
    ///   read it with no wait for the core, and `state::start` gives a clone
    ///   to the core.
    pub fn manage<R: Runtime>(builder: tauri::Builder<R>) -> (tauri::Builder<R>, Self) {
        let remote_access = remote::RemoteAccess::default();
        let builder = builder
            .manage(UpdateHold::default())
            .manage(remote_access.clone());
        (builder, Self { remote_access })
    }

    /// In `setup`: manages the update service (`docs/design-updater.md`,
    /// section 4), Tauri state of its own next to `CoreState`. It gets a
    /// clone of the managed handle of remote access, so the rule of section
    /// 7.6 and the stop before the restart read the real state. No stand-in
    /// exists.
    pub fn install<R: Runtime>(self, app: &App<R>) {
        app.manage(update_service(app, self.remote_access));
    }
}

/// The update service of this app, with the real parts.
///
/// The build is configured when `tauri.conf.json` has `plugins.updater` and
/// the source has an endpoint (section 3: a debug build with no valid
/// `AICHATROOMS_UPDATE_ENDPOINT` has none). Else the service gets
/// [`NotConfiguredSource`] and never asks for an update.
///
/// `remote_access` is the handle that the app manages as Tauri state
/// (issue #604): the rule of section 7.6 and the stop before the restart act
/// on the real remote access.
fn update_service<R: Runtime>(app: &App<R>, remote_access: remote::RemoteAccess) -> UpdateService {
    let handle = app.handle().clone();
    let settings = SourceSettings::for_this_app();
    let configured = app.config().plugins.0.contains_key(UPDATER_CONFIG_KEY)
        && settings.endpoint != Endpoint::Off;
    let package = settings.package;
    let executable = settings.executable_path.clone();
    let source: Arc<dyn UpdateSource> = if configured {
        Arc::new(PluginSource::new(handle.clone(), settings))
    } else {
        Arc::new(NotConfiguredSource)
    };
    // Phone issue 2.1 and issue #604: the handle of remote access, so that
    // `confirm_update(when_idle)` is refused while remote access is on or
    // starting, and a restart for an update closes each phone with the
    // reason "update".
    let remote: Arc<dyn RemoteAccess> = Arc::new(remote_access);
    let life = Arc::new(TauriLife::new(
        handle.clone(),
        Arc::clone(&remote),
        package,
        executable,
    ));
    // The smoke test of section 12.3. A release build ignores the variable.
    let update_now = cfg!(debug_assertions)
        && std::env::var_os(UPDATE_NOW_VARIABLE).is_some_and(|value| value == "1");
    if update_now {
        tracing::warn!("{UPDATE_NOW_VARIABLE}=1: an update installs with no click");
    }
    let emit_handle = handle;
    UpdateService::new(ServiceParts {
        current_version: app.package_info().version.to_string(),
        configured,
        source,
        life,
        remote,
        place: Arc::new(place_of_this_app),
        opener: Arc::new(commands::OpenerUrl),
        hold: app.state::<UpdateHold>().inner().clone(),
        clock: Arc::new(clock::SystemClock),
        emit: Arc::new(move |status| {
            if let Err(error) = events::emit_update_changed(&emit_handle, status) {
                tracing::warn!(%error, "cannot send update://changed");
            }
        }),
        timing: Timing::default(),
        update_now,
        // Section 9.2: a short read of the code signature of the program.
        ad_hoc_signature: signature::ad_hoc_signature_of_this_app(),
    })
}

/// The action of the place of this app (section 6), and the path that the
/// dialog shows (section 9.2): the `.app` bundle on macOS, the file of
/// `$APPIMAGE`, else the program.
fn place_of_this_app() -> PlaceFacts {
    let place = Place::of_this_app();
    let action = place::action(&place);
    let path = match place.package {
        PackageType::AppImage => place.app_image.clone(),
        PackageType::MacApp => place::mac_bundle(&place.exe),
        _ => Some(place.exe.clone()),
    }
    .filter(|path| !path.as_os_str().is_empty())
    .map(|path| path.to_string_lossy().into_owned());
    PlaceFacts { action, path }
}

/// `true` while the update service holds back an exit (section 7.2).
fn update_holds_exit<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<UpdateService>()
        .is_some_and(|service| service.holds_exit())
}

/// The last step of the app after an update of an AppImage (section 6.3):
/// it starts the new file. The core and the watchdog have ended.
fn start_app_image_at_exit<R: Runtime>(app: &AppHandle<R>) {
    let Some(path) = app
        .try_state::<RestartAtExit>()
        .and_then(|slot| slot.take())
    else {
        return;
    };
    match process::platform::start_app_image(&path) {
        Ok(()) => tracing::info!("the new AppImage starts"),
        // The text of the error can name the path: only at debug level.
        Err(error) => {
            tracing::error!(kind = ?error.kind(), "cannot start the AppImage again");
            tracing::debug!(%error, "the error of the start of the AppImage");
        }
    }
}

/// Stops the core (`Core::shutdown`, at most 5 s): the agents, the actors,
/// the child processes, the bus, the hub and the store. A quit in a turn
/// loses the reply in progress and no message (`docs/design.md`, section
/// 4.4).
fn shutdown<R: Runtime>(app: &AppHandle<R>) {
    if let Some(core) = app
        .try_state::<CoreState>()
        .and_then(|state| state.current())
    {
        tauri::async_runtime::block_on(core.shutdown());
    }
}
