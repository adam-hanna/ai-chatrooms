//! The updater (`docs/design-updater.md`, sections 7.1 and 12.1): the
//! commands that read the hold on new work (`UpdateHold`), through the Tauri
//! IPC layer with the real `tauri.conf.json` and capabilities.
//!
//! The core of the test app never starts: it failed, so that a command that
//! the hold does not refuse answers `startup` at once. A command that the
//! hold refuses answers `invalid` with the one text of the hold before it
//! waits for the core. The hub refuses its own paths (Start room, Resume,
//! Reopen, Add agent, the moderator tools `compact` and `restart`); the hub
//! tests (`hub::hold`) and `tests/hub_property.rs` test them.

use ai_chatrooms::MAIN_WINDOW;
use ai_chatrooms::commands;
use ai_chatrooms::hub::UPDATE_HOLD_TEXT;
use ai_chatrooms::state::{CoreState, UpdateHold};
use serde_json::{Value, json};
use tauri::ipc::InvokeBody;
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{App, Manager, WebviewWindow, WebviewWindowBuilder};

const MEMBER: &str = "m-reviewer";
const ROOM: &str = "r-parser";
const PROVIDER: &str = "fake";

/// The commands of section 7.1 that read the flag, with valid arguments.
/// `start_fresh` is in the list too: it starts a new session, as
/// `retry_member` does.
fn refused() -> Vec<(&'static str, Value)> {
    vec![
        (
            "compact_member",
            json!({ "memberId": MEMBER, "keep": null }),
        ),
        ("restart_member", json!({ "memberId": MEMBER })),
        (
            "edit_member",
            json!({ "memberId": MEMBER, "settings": {
                "role": "r", "prompt": "", "model": null, "effort": null,
                "permissionPreset": "full_auto", "contextPolicy": "compact",
                "compactThreshold": 75 } }),
        ),
        ("retry_member", json!({ "memberId": MEMBER })),
        ("start_fresh", json!({ "memberId": MEMBER })),
        (
            "set_moderator",
            json!({ "roomId": ROOM, "moderator": {
                "name": "moderator",
                "settings": { "provider": PROVIDER, "model": null, "effort": null,
                    "prompt": "Route the work.", "contextPolicy": null,
                    "compactThreshold": null } } }),
        ),
    ]
}

/// Commands that stop work or read: the flag does not refuse them. The
/// paths that the hub refuses by its own flag are here too: their command
/// does not read `UpdateHold`.
fn permitted() -> Vec<(&'static str, Value)> {
    vec![
        ("stop_turn", json!({ "memberId": MEMBER })),
        ("get_member_settings", json!({ "memberId": MEMBER })),
        (
            "set_room_state",
            json!({ "roomId": ROOM, "action": "resume" }),
        ),
        ("list_rooms", json!({})),
    ]
}

fn app() -> App<MockRuntime> {
    mock_builder()
        .manage(CoreState::new())
        .manage(UpdateHold::default())
        .invoke_handler(commands::handler())
        // `test = true` stops a second copy of the macOS Info.plist symbol.
        .build(tauri::generate_context!(test = true))
        .unwrap()
}

fn window(app: &App<MockRuntime>) -> WebviewWindow<MockRuntime> {
    match app.get_webview_window(MAIN_WINDOW) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, MAIN_WINDOW, Default::default())
            .build()
            .unwrap(),
    }
}

fn invoke(window: &WebviewWindow<MockRuntime>, cmd: &str, args: Value) -> Result<Value, Value> {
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
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|body| body.deserialize::<Value>().unwrap())
}

#[test]
fn the_hold_refuses_the_commands_that_start_work_with_the_one_text() {
    let app = app();
    let window = window(&app);
    app.state::<CoreState>().set_failed("the disk is full");
    let hold = app.state::<UpdateHold>().inner().clone();

    // Off: each command goes on to the core, which failed.
    for (name, args) in refused().into_iter().chain(permitted()) {
        let error = invoke(&window, name, args).unwrap_err();
        assert_eq!(error["kind"], "startup", "{name}: {error}");
    }

    hold.set(true);
    for (name, args) in refused() {
        let error = invoke(&window, name, args).unwrap_err();
        assert_eq!(error["kind"], "invalid", "{name}: {error}");
        assert_eq!(error["message"], UPDATE_HOLD_TEXT, "{name}: {error}");
    }
    for (name, args) in permitted() {
        let error = invoke(&window, name, args).unwrap_err();
        assert_eq!(error["kind"], "startup", "{name}: {error}");
    }

    // Off again: no command is refused for the update.
    hold.set(false);
    for (name, args) in refused() {
        let error = invoke(&window, name, args).unwrap_err();
        assert_eq!(error["kind"], "startup", "{name}: {error}");
    }
}

#[test]
fn the_text_of_the_hold_is_the_text_of_the_design() {
    assert_eq!(
        UPDATE_HOLD_TEXT,
        "The app is about to update. Try again after the restart."
    );
}
