//! The Rust core of the app (PRD 5).
//!
//! The core holds all state. The webview only renders it. The module layout
//! follows PRD 5, "Suggested crates and layout".

pub mod bus_mcp;
pub mod commands;
pub mod drivers;
pub mod error;
pub mod events;
pub mod hub;
pub mod logging;
pub mod state;
pub mod store;
pub mod supervisor;
pub mod worktree;

use tauri::{App, Manager, Runtime};

pub use error::{Error, Result};

use crate::state::CoreState;

/// The label of the main window in `tauri.conf.json`.
pub const MAIN_WINDOW: &str = "main";

/// Starts the app. Returns when the app exits.
pub fn run() {
    logging::init();

    let result = tauri::Builder::default()
        .manage(CoreState::new())
        .invoke_handler(commands::handler())
        .setup(|app| {
            setup(app);
            Ok(())
        })
        .run(tauri::generate_context!());

    if let Err(error) = result {
        tracing::error!(%error, "the app stopped with an error");
        std::process::exit(1);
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
    tauri::async_runtime::spawn(async move {
        state::start(&handle).await;
    });
}

#[cfg(test)]
mod bindings {
    //! The TypeScript types in `src/bindings/` come from the Rust types through
    //! `ts-rs`. This test fails when a file is not up to date. To write the files
    //! again, run `UPDATE_BINDINGS=1 cargo test bindings`.

    use std::path::PathBuf;

    use ts_rs::{Config, TS};

    use crate::commands::AppInfo;
    use crate::error::{CommandError, ErrorKind};

    fn config() -> Config {
        // serde_json sends every Rust integer as a JSON number. The UI receives a
        // `number`, never a `bigint`.
        Config::new().with_large_int("number")
    }

    fn check<T: TS + 'static>() -> Option<String> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src/bindings");
        let path = dir.join(T::output_path().expect("the type is exportable"));
        let expected = T::export_to_string(&config()).expect("ts-rs exports the type");

        if std::env::var_os("UPDATE_BINDINGS").is_some() {
            std::fs::create_dir_all(&dir).expect("create src/bindings");
            std::fs::write(&path, &expected).expect("write the binding");
            return None;
        }

        let actual = std::fs::read_to_string(&path).unwrap_or_default();
        (actual != expected).then(|| path.display().to_string())
    }

    #[test]
    fn typescript_bindings_are_up_to_date() {
        let stale: Vec<String> = [
            check::<AppInfo>(),
            check::<CommandError>(),
            check::<ErrorKind>(),
        ]
        .into_iter()
        .flatten()
        .collect();

        assert!(
            stale.is_empty(),
            "these bindings are not up to date: {stale:?}. Run `UPDATE_BINDINGS=1 cargo test bindings` in src-tauri."
        );
    }
}
