//! The Rust core of the app (PRD 5).
//!
//! The core holds all state. The webview only renders it. The module layout
//! follows PRD 5, "Suggested crates and layout", and `docs/design.md`,
//! section 1.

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
pub mod state;
pub mod store;
pub mod supervisor;
pub mod worktree;

use tauri::{App, AppHandle, Manager, RunEvent, Runtime, WindowEvent};

pub use error::{Error, Result};

use crate::state::CoreState;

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
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .manage(CoreState::new())
        .invoke_handler(commands::handler())
        .setup(|app| {
            setup(app);
            Ok(())
        })
        .build(tauri::generate_context!());

    match app {
        Ok(app) => app.run(|app, event| {
            on_run_event(&event, || app.exit(0), || shutdown(app));
        }),
        Err(error) => {
            tracing::error!(%error, "the app did not start");
            std::process::exit(1);
        }
    }
}

/// What the run loop of the app does for one event (#459,
/// `docs/design-agent-view.md`, section 3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunAction {
    /// Nothing.
    Nothing,
    /// Ask for the exit of the app (`AppHandle::exit`). `ExitRequested`
    /// and `Exit` follow.
    ExitApp,
    /// Stop the core (`Core::shutdown`).
    Shutdown,
}

/// The action of the run loop for `event`.
///
/// - A close of the main window ends the app. Tauri ends the app only when
///   its last window closes, so with an agent window open the agents would
///   run on with no main window. The agent windows close with the app.
/// - A close of an agent window changes nothing in the core.
/// - `ExitRequested` comes first. `Exit` also comes after an exit that was
///   not requested; the second call of `Core::shutdown` returns at once.
#[must_use]
pub fn run_action(event: &RunEvent) -> RunAction {
    match event {
        RunEvent::ExitRequested { .. } | RunEvent::Exit => RunAction::Shutdown,
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { .. },
            ..
        } if label == MAIN_WINDOW => RunAction::ExitApp,
        _ => RunAction::Nothing,
    }
}

/// The handler of the run loop of the app: runs `exit` for
/// [`RunAction::ExitApp`] and `shutdown` for [`RunAction::Shutdown`]. `run`
/// gives `AppHandle::exit(0)` and the shutdown of the core; a test gives
/// its own functions, because the mock runtime has no exit.
pub fn on_run_event(event: &RunEvent, exit: impl FnOnce(), shutdown: impl FnOnce()) -> RunAction {
    let action = run_action(event);
    match action {
        RunAction::ExitApp => exit(),
        RunAction::Shutdown => shutdown(),
        RunAction::Nothing => {}
    }
    action
}

fn setup<R: Runtime>(app: &App<R>) {
    let package = app.package_info();
    tracing::info!(name = %package.name, version = %package.version, "starting");

    // The product name is set in one place: `productName` in `tauri.conf.json`.
    if let Some(window) = app.get_webview_window(MAIN_WINDOW)
        && let Err(error) = window.set_title(&package.name)
    {
        tracing::warn!(%error, "cannot set the window title");
    }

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
