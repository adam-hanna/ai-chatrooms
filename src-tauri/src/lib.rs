//! The Rust core of the app (PRD 5).
//!
//! The core holds all state. The webview only renders it. The module layout
//! follows PRD 5, "Suggested crates and layout".

pub mod bus_mcp;
pub mod commands;
pub mod data_dir;
pub mod drivers;
pub mod error;
pub mod events;
pub mod hub;
pub mod logging;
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
        state::start(&startup_handle).await;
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

#[cfg(test)]
mod bindings {
    //! The TypeScript types in `src/bindings/` come from the Rust types through
    //! `ts-rs`. This test fails when a file is not up to date, is missing, or has
    //! no Rust type. To write the files again, run
    //! `UPDATE_BINDINGS=1 cargo test --manifest-path src-tauri/Cargo.toml bindings`.

    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use ts_rs::{Config, TS};

    use crate::commands::AppInfo;
    use crate::error::{CommandError, ErrorKind};

    const UPDATE_COMMAND: &str =
        "UPDATE_BINDINGS=1 cargo test --manifest-path src-tauri/Cargo.toml bindings";

    fn config() -> Config {
        // serde_json sends every Rust integer as a JSON number. The UI receives a
        // `number`, never a `bigint`.
        Config::new().with_large_int("number")
    }

    fn bindings_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/bindings")
    }

    struct Binding {
        file: PathBuf,
        contents: String,
    }

    fn binding<T: TS + 'static>() -> Binding {
        Binding {
            file: T::output_path().expect("the type is exportable"),
            contents: T::export_to_string(&config()).expect("ts-rs exports the type"),
        }
    }

    /// Every Rust type that the UI receives. Add each new payload type here.
    fn bindings() -> Vec<Binding> {
        vec![
            binding::<AppInfo>(),
            binding::<CommandError>(),
            binding::<ErrorKind>(),
        ]
    }

    #[test]
    fn typescript_bindings_are_up_to_date() {
        let dir = bindings_dir();
        let bindings = bindings();

        if std::env::var_os("UPDATE_BINDINGS").is_some() {
            std::fs::create_dir_all(&dir).expect("create src/bindings");
            for entry in std::fs::read_dir(&dir).expect("read src/bindings") {
                let path = entry.expect("read src/bindings").path();
                if path.extension().is_some_and(|ext| ext == "ts") {
                    std::fs::remove_file(path).expect("remove an old binding");
                }
            }
            for binding in &bindings {
                std::fs::write(dir.join(&binding.file), &binding.contents)
                    .expect("write a binding");
            }
            return;
        }

        let stale: Vec<String> = bindings
            .iter()
            .filter(|binding| {
                std::fs::read_to_string(dir.join(&binding.file)).unwrap_or_default()
                    != binding.contents
            })
            .map(|binding| binding.file.display().to_string())
            .collect();
        assert!(
            stale.is_empty(),
            "these bindings are missing or not up to date: {stale:?}. Run `{UPDATE_COMMAND}` from the repository root."
        );

        let expected: BTreeSet<PathBuf> = bindings.into_iter().map(|b| b.file).collect();
        let present: BTreeSet<PathBuf> = std::fs::read_dir(&dir)
            .expect("read src/bindings")
            .map(|entry| PathBuf::from(entry.expect("read src/bindings").file_name()))
            .collect();
        let extra: Vec<_> = present.difference(&expected).collect();
        assert!(
            extra.is_empty(),
            "these files in src/bindings/ have no Rust type in the bindings test: {extra:?}. Run `{UPDATE_COMMAND}` from the repository root."
        );
    }
}
