//! The Rust core of the app (PRD 5).
//!
//! The core holds all state. The webview only renders it. The module layout
//! follows PRD 5, "Suggested crates and layout", and `docs/design.md`,
//! section 1.

pub mod bus_mcp;
pub mod cli_env;
pub mod commands;
pub mod data_dir;
pub mod drivers;
pub mod error;
pub mod events;
pub mod hub;
pub mod logging;
pub mod model;
pub mod process;
pub mod state;
pub mod store;
pub mod supervisor;
pub mod worktree;

use tauri::{App, AppHandle, Manager, RunEvent, Runtime};

pub use error::{Error, Result};

use crate::state::CoreState;

/// The label of the main window in `tauri.conf.json`.
pub const MAIN_WINDOW: &str = "main";

/// Starts the app. Returns when the app exits.
pub fn run() {
    logging::init();

    let app = tauri::Builder::default()
        .manage(CoreState::new())
        .invoke_handler(commands::handler())
        .setup(|app| {
            setup(app);
            Ok(())
        })
        .build(tauri::generate_context!());

    match app {
        Ok(app) => app.run(|app, event| {
            if let RunEvent::Exit = event {
                shutdown(app);
            }
        }),
        Err(error) => {
            tracing::error!(%error, "the app did not start");
            std::process::exit(1);
        }
    }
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
    let startup_handle = handle.clone();
    tauri::async_runtime::spawn(state::run_guarded(handle, async move {
        // The entry point of the app is the only code that runs the login
        // shell of the user (`docs/design.md`, section 6).
        state::start(&startup_handle, cli_env::ProviderOptions::login_shell()).await;
    }));
}

/// Closes the store, so that SQLite merges the WAL file into the database.
fn shutdown<R: Runtime>(app: &AppHandle<R>) {
    if let Some(core) = app
        .try_state::<CoreState>()
        .and_then(|state| state.current())
    {
        tauri::async_runtime::block_on(core.store().close());
        tracing::info!("the store is closed");
    }
}
