//! End-to-end tests of the command and the event, through the Tauri IPC layer.
//!
//! The tests use the Tauri mock runtime and the real `tauri.conf.json` and
//! capabilities, so they also prove that the capability grants the command. They
//! open no window and use a temporary data directory.

use std::sync::mpsc;
use std::time::Duration;

use ai_chatrooms::commands::{self, AppInfo};
use ai_chatrooms::events::CORE_READY;
use ai_chatrooms::state::{self, CoreState};
use ai_chatrooms::{MAIN_WINDOW, store};
use serde_json::{Value, json};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{App, Listener, Manager, WebviewWindow, WebviewWindowBuilder};

/// The version of the last embedded migration. Each migration PR changes it, so
/// no test writes it as a literal.
fn last_migration_version() -> i64 {
    store::MIGRATOR
        .iter()
        .map(|migration| migration.version)
        .max()
        .unwrap()
}

/// Tells if `error` is the text that Tauri sends when it rejects a request for
/// the command `name`: no grant in the ACL, or no handler. An error of the
/// command itself is a `CommandError` object, never one of these texts.
fn is_tauri_rejection(name: &str, error: &Value) -> bool {
    let Some(text) = error.as_str() else {
        return false;
    };
    // Debug builds: "<name> not allowed. ...". Release builds: "Command <name>
    // not allowed by ACL". No handler: "Command <name> not found".
    text.starts_with(&format!("{name} not allowed"))
        || text == format!("Command {name} not allowed by ACL")
        || text == format!("Command {name} not found")
}

fn app() -> App<MockRuntime> {
    mock_builder()
        .manage(CoreState::new())
        .invoke_handler(commands::handler())
        // `test = true` stops a second copy of the macOS Info.plist symbol, which
        // the library already embeds.
        .build(tauri::generate_context!(test = true))
        .unwrap()
}

fn main_window(app: &App<MockRuntime>) -> WebviewWindow<MockRuntime> {
    match app.get_webview_window(MAIN_WINDOW) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, MAIN_WINDOW, Default::default())
            .build()
            .unwrap(),
    }
}

fn invoke(window: &WebviewWindow<MockRuntime>, cmd: &str) -> Result<Value, Value> {
    let url = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: cmd.into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: url.parse().unwrap(),
            body: tauri::ipc::InvokeBody::default(),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|body| body.deserialize::<Value>().unwrap())
}

#[test]
fn startup_sends_core_ready_and_app_info_returns_the_same_value() {
    let app = app();
    let window = main_window(&app);
    let data_dir = tempfile::tempdir().unwrap();

    let (ready_tx, ready_rx) = mpsc::channel::<String>();
    app.listen_any(CORE_READY, move |event| {
        ready_tx.send(event.payload().to_owned()).unwrap();
    });

    tauri::async_runtime::block_on(state::start_in(app.handle(), data_dir.path()));

    assert!(data_dir.path().join(store::DATABASE_FILE).is_file());

    let payload = ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let event: Value = serde_json::from_str(&payload).unwrap();
    let package = app.package_info();
    let expected = json!({
        "name": package.name,
        "version": package.version.to_string(),
        "schemaVersion": last_migration_version(),
    });
    assert_eq!(event, expected);

    assert_eq!(invoke(&window, "app_info"), Ok(expected));
}

#[test]
fn app_info_returns_a_startup_error_when_the_store_does_not_open() {
    let app = app();
    let window = main_window(&app);

    // A regular file where the data directory must be. The store cannot create
    // its directory there.
    let blocker = tempfile::NamedTempFile::new().unwrap();
    tauri::async_runtime::block_on(state::start_in(app.handle(), blocker.path()));

    let error = invoke(&window, "app_info").unwrap_err();
    assert_eq!(error["kind"], "startup");
    assert!(error["message"].as_str().unwrap().contains("did not start"));
}

#[test]
fn the_capability_denies_a_command_that_it_does_not_grant() {
    let app = app();
    let window = main_window(&app);

    // The app has an ACL manifest (`build.rs`), so Tauri checks the ACL before
    // it looks for the command. Without the manifest, the command handler runs
    // and the error is only "Command not_a_command not found".
    let error = invoke(&window, "not_a_command").unwrap_err();
    assert!(
        error
            .as_str()
            .unwrap()
            .starts_with("not_a_command not allowed"),
        "the ACL rejects the request: {error}"
    );
    assert!(is_tauri_rejection("not_a_command", &error));
}

#[test]
fn app_info_payload_matches_the_typescript_binding_fields() {
    // The UI reads these field names (src/bindings/AppInfo.ts).
    let info = AppInfo {
        name: "n".into(),
        version: "v".into(),
        schema_version: 1,
    };
    let value = serde_json::to_value(info).unwrap();
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["name", "schemaVersion", "version"]);
}

#[test]
fn a_panic_in_the_startup_task_fails_the_startup() {
    let app = app();
    let window = main_window(&app);

    // Without the guard, the status stays "starting" and each command waits
    // forever.
    tauri::async_runtime::block_on(state::run_guarded(app.handle().clone(), async {
        panic!("a startup step failed");
    }));

    let error = invoke(&window, "app_info").unwrap_err();
    assert_eq!(error["kind"], "startup");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("the startup task stopped"),
        "{error}"
    );
}

#[test]
fn main_capability_grants_no_app_command() {
    // build.rs grants the app commands in the generated `commands.json`. A grant
    // by hand in `main.json` is a second list that can disagree.
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities/main.json");
    let capability: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    // An entry is a string, or an object with an `identifier` and a scope.
    let app_permissions: Vec<&str> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|permission| {
            permission
                .as_str()
                .or_else(|| permission["identifier"].as_str())
        })
        .filter(|permission| !permission.contains(':'))
        .collect();
    assert!(
        app_permissions.is_empty(),
        "capabilities/main.json must not grant app commands: {app_permissions:?}. Add the command to src/command_list.rs."
    );
}

#[test]
fn each_listed_command_is_registered_and_granted() {
    let app = app();
    let window = main_window(&app);
    let data_dir = tempfile::tempdir().unwrap();
    tauri::async_runtime::block_on(state::start_in(app.handle(), data_dir.path()));

    // Each command runs with no arguments against a core in a temporary
    // directory, so it has no effect outside this test. A command with
    // arguments fails on the missing arguments, and a command can fail on its
    // own, for example with "room not found". Only a rejection by Tauri itself
    // shows a missing grant or a missing handler.
    for name in commands::COMMAND_NAMES {
        if let Err(error) = invoke(&window, name) {
            assert!(
                !is_tauri_rejection(name, &error),
                "command {name} is not granted or not registered: {error}"
            );
        }
    }
}
