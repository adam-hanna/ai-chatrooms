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
//!
//! The last test runs the real core (`Core::start_with`) with the real
//! supervisor and `FakeProvider` agents (section 12.1, "with the real hub and
//! `FakeDriver`"): during the hold no prompt reaches the driver and the
//! member shows the reason of the update; after "off" exactly one prompt
//! holds the message. No test runs a real CLI.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use ai_chatrooms::MAIN_WINDOW;
use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands;
use ai_chatrooms::commands::{create_room_with, get_room_with, post_message_with};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::{FakeCall, FakeProvider};
use ai_chatrooms::events::EventSink;
use ai_chatrooms::hub::UPDATE_HOLD_TEXT;
use ai_chatrooms::model::{
    HoldReason, MemberKind, MemberState, MemberView, MessageDraft, ModeratorSettings, NewAgent,
    NewModerator, NewRoom, PermissionPreset, ProviderId, RoomId, RoomSettings,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, CoreState, UpdateHold};
use common::{Sink, WAIT, eventually};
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

// ---------------------------------------------------------------------------
// The real core
// ---------------------------------------------------------------------------

const FAKE: &str = "fake";

fn fake_agent(name: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(FAKE),
        model: None,
        effort: None,
        prompt: format!("The prompt of {name}."),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    }
}

async fn member(core: &Core, room: &RoomId, name: &str) -> MemberView {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("no member {name}"))
}

/// Section 12.1: the hold with the real hub, the real supervisor and the
/// fake driver. A post during the hold is stored, its claim is held, the
/// member shows `held` with the reason `app_update`, and no prompt reaches
/// the driver. "Off" wakes the member, and exactly one prompt holds the
/// message.
#[tokio::test]
async fn the_hold_with_the_real_supervisor_holds_the_prompt_until_off() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let (provider, fake) = FakeProvider::new(FAKE);
    let sink = Arc::new(Sink::default());
    let config = CoreConfig::new(
        "test",
        "0",
        &data,
        vec![provider.clone() as Arc<dyn DriverFactory>],
        sink.clone() as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]),
    );
    let core = Core::start_with(config).await.unwrap();
    fake.hold_core_token(core.weak_token());

    let spec = NewRoom {
        full_auto: false,
        name: "hold".to_owned(),
        brief: "The brief.".to_owned(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: vec![fake_agent("impl")],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: Some(NewModerator {
            name: "moderator".to_owned(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(FAKE),
                model: None,
                effort: None,
                prompt: "Keep the order.".to_owned(),
                context_policy: None,
                compact_threshold: None,
            },
        }),
    };
    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id.clone();
    for view in snapshot
        .members
        .iter()
        .filter(|m| m.kind == MemberKind::Agent)
    {
        let name = view.name.clone();
        eventually(&sink, &format!("{name} is idle"), async || {
            member(&core, &room, &name).await.state == MemberState::Idle
        })
        .await;
    }
    let impl_id = member(&core, &room, "impl").await.id;
    let body = "The task that waits for the update.";
    let prompts = |fake: &ai_chatrooms::drivers::fake::FakeControl| {
        fake.calls(&impl_id)
            .into_iter()
            .filter(|call| matches!(call, FakeCall::Prompt(prompt) if prompt.contains(body)))
            .count()
    };

    // "On": nobody works.
    assert!(core.hub().set_update_hold(true).await.unwrap().is_empty());
    let draft = MessageDraft {
        to: vec!["impl".to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    post_message_with(&core, room.clone(), draft).await.unwrap();
    eventually(&sink, "impl shows the hold of the update", async || {
        let view = member(&core, &room, "impl").await;
        view.state == MemberState::Held
            && view
                .hold
                .is_some_and(|hold| hold.reason == HoldReason::AppUpdate)
    })
    .await;
    let view = member(&core, &room, "impl").await;
    assert_eq!(view.pending_deliveries, 1);
    assert_eq!(view.hold.and_then(|hold| hold.until), None);
    assert_eq!(
        prompts(&fake),
        0,
        "no prompt reaches the driver during the hold"
    );
    assert!(core.hub().set_update_hold(true).await.unwrap().is_empty());

    // "Off": one prompt with the message, then the member is idle.
    core.hub().set_update_hold(false).await.unwrap();
    eventually(&sink, "impl gets the message after off", async || {
        let view = member(&core, &room, "impl").await;
        prompts(&fake) >= 1 && view.state == MemberState::Idle && view.pending_deliveries == 0
    })
    .await;
    assert_eq!(prompts(&fake), 1, "exactly one prompt holds the message");
    assert_eq!(member(&core, &room, "impl").await.hold, None);

    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + std::time::Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("the shutdown returns in its limit");
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("no task of the core is left after the shutdown");
    assert_eq!(fake.live_tasks(), 0);
    assert_eq!(fake.violations(), Vec::<String>::new());
}
