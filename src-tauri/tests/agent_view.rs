//! The commands of the view "Agents" of a room (`docs/design-agent-view.md`,
//! section 4.1) through the Tauri IPC layer, with the mock runtime, the real
//! `tauri.conf.json` and the real capabilities; and the close of the main
//! window, the only window of the app.
//!
//! The core has the real store on a temporary database, a hub and a
//! supervisor handle with no task behind them, and the provider service
//! with a `FakeProvider` (no login shell, no CLI). The tests open no real
//! window.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::MAIN_WINDOW;
use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::{self, NO_SUCH_TURN, NOT_AN_AGENT};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::FakeProvider;
use ai_chatrooms::events::{EventSink, RecordingSink};
use ai_chatrooms::hub::{HUB_CHANNEL_CAPACITY, HubHandle};
use ai_chatrooms::model::{
    ContextPolicy, DEFAULT_COMPACT_THRESHOLD, Effort, LaunchEnv, Member, MemberId, MemberKind,
    MemberState, MemberStatus, PermissionPreset, ProviderId, Room, RoomId, RoomState, Route,
    SessionId, SessionOrigin, StopReason, TurnEventKind, TurnId, TurnTrigger,
};
use ai_chatrooms::process::ProcessManager;
use ai_chatrooms::state::{Core, CoreParts, CoreState};
use ai_chatrooms::store::{self, NewTurn, Store};
use ai_chatrooms::supervisor::supervisor_channel;
use serde_json::{Value, json};
use tauri::ipc::InvokeBody;
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{App, Manager, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;

const ROOM: &str = "room-1";
const FAKE: &str = "fake";
const HUMAN: &str = "m-human";
const IMPL: &str = "m-impl";
const REVIEWER: &str = "m-reviewer";
const GONE: &str = "m-gone";

/// The turns of `impl`: two in the first session, one in the second.
const TURN_1: &str = "t-1";
const TURN_2: &str = "t-2";
const TURN_3: &str = "t-3";
/// The turn of `reviewer`.
const TURN_R: &str = "t-r";

fn app() -> App<MockRuntime> {
    mock_builder()
        .manage(CoreState::new())
        .invoke_handler(commands::handler())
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

fn kind(error: &Value) -> &str {
    error["kind"].as_str().unwrap_or("")
}

fn message(error: &Value) -> &str {
    error["message"].as_str().unwrap_or("")
}

fn room_row() -> Room {
    Room {
        id: RoomId::from(ROOM),
        name: "billing".into(),
        brief: "Fix the bill.".into(),
        repo_path: Some("/repo".into()),
        state: RoomState::Running,
        next_seq: 1,
        created_at: 1000,
        base_branch: None,
        settings: Default::default(),
        pause_reason: None,
        quiet: false,
        read_seq: 0,
        turns_used: 0,
        roster_rev: 0,
        brief_rev: 0,
        close_proposal: None,
        moderator_turns: 0,
    }
}

fn member_row(id: &str, name: &str, kind: MemberKind) -> Member {
    let agent = kind == MemberKind::Agent;
    Member {
        about: String::new(),
        id: MemberId::from(id),
        room_id: RoomId::from(ROOM),
        name: name.into(),
        kind,
        role: if agent {
            "implementer".into()
        } else {
            String::new()
        },
        is_moderator: false,
        provider: agent.then(|| ProviderId::from(FAKE)),
        model: None,
        effort: agent.then_some(Effort::High),
        prompt: String::new(),
        permission_preset: agent.then_some(PermissionPreset::FullAuto),
        launch_env: LaunchEnv::Native,
        cwd: agent.then(|| "/repo".into()),
        status: MemberStatus::new(MemberState::Idle),
        joined_seq: 0,
        removed_at: None,
        worktree_path: None,
        branch: None,
        catch_up: Default::default(),
        seen: Default::default(),
        context_policy: ContextPolicy::Compact,
        compact_threshold: DEFAULT_COMPACT_THRESHOLD,
        prompt_rev: 0,
        adopt_session: None,
        replace_count: 0,
        roster_at: 0,
    }
}

/// Writes a turn with `rows` text rows, and ends it when `ended`.
async fn turn(store: &Store, member: &str, session: &str, id: &str, rows: u32, ended: bool) {
    let store = store.supervisor();
    let member = MemberId::from(member);
    let session = match store.open_session_of(&member).await.unwrap() {
        Some(open) if open.vendor.as_str() == session => open.id,
        Some(open) => {
            store.end_session(&open.id).await.unwrap();
            store
                .open_session(
                    &member,
                    &SessionId::from(session),
                    SessionOrigin::Restarted,
                    Route::Subscription,
                    0,
                )
                .await
                .unwrap()
        }
        None => store
            .open_session(
                &member,
                &SessionId::from(session),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap(),
    };
    let turn = TurnId::from(id);
    store
        .begin_turn(&NewTurn {
            id: turn.clone(),
            member,
            session,
            trigger: TurnTrigger::Delivery,
            input: format!("input of {id}"),
        })
        .await
        .unwrap();
    for idx in 0..rows {
        store
            .append_turn_event(
                &turn,
                idx,
                TurnEventKind::Text,
                &json!({ "text": format!("{id} row {idx}") }),
            )
            .await
            .unwrap();
    }
    if ended {
        store
            .end_turn(&turn, StopReason::Completed, None)
            .await
            .unwrap();
    }
}

/// The app, its main window, the core and the folder of its database.
struct Harness {
    _app: App<MockRuntime>,
    main: WebviewWindow<MockRuntime>,
    _core: Arc<Core>,
    _dir: TempDir,
}

impl Harness {
    fn new() -> Self {
        let app = app();
        let main = main_window(&app);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(store::DATABASE_FILE);
        let core = tauri::async_runtime::block_on(async move {
            let store = Store::open(&path).await.unwrap();
            let mut writer = store.take_hub_writer().unwrap();
            let gone = Member {
                removed_at: Some(5),
                ..member_row(GONE, "gone", MemberKind::Agent)
            };
            writer
                .create_room(
                    &room_row(),
                    &[
                        member_row(HUMAN, "human", MemberKind::Human),
                        member_row(IMPL, "impl", MemberKind::Agent),
                        member_row(REVIEWER, "reviewer", MemberKind::Agent),
                        gone,
                    ],
                )
                .await
                .unwrap();
            turn(&store, IMPL, "s-1", TURN_1, 2, true).await;
            turn(&store, IMPL, "s-1", TURN_2, 3, true).await;
            turn(&store, IMPL, "s-2", TURN_3, 1, false).await;
            turn(&store, REVIEWER, "s-r", TURN_R, 1, true).await;
            let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
            let (factory, _control) = FakeProvider::new(FAKE);
            let factories: Vec<Arc<dyn DriverFactory>> = vec![factory];
            let providers = ProviderService::start_with(
                factories,
                store.clone(),
                Arc::clone(&events),
                ProcessManager::without_watchdog(store.process_log()),
                ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]),
            )
            .await;
            // No hub task and no supervisor task: a call of the hub or of
            // the supervisor answers `unavailable`.
            let hub = HubHandle::channel(HUB_CHANNEL_CAPACITY).0;
            let (supervisors, _rx) = supervisor_channel();
            Arc::new(Core::from_parts(CoreParts::new(
                "AI Chatrooms test",
                "0.0.0",
                store,
                hub,
                supervisors,
                providers,
                events,
            )))
        });
        app.state::<CoreState>().set_ready(Arc::clone(&core));
        Self {
            _app: app,
            main,
            _core: core,
            _dir: dir,
        }
    }
}

#[test]
fn get_agent_gives_the_member_and_its_room() {
    let harness = Harness::new();
    let header = invoke(&harness.main, "get_agent", json!({ "memberId": IMPL })).unwrap();
    assert_eq!(header["roomId"], ROOM);
    assert_eq!(header["roomName"], "billing");
    assert_eq!(header["roomState"], "running");
    assert_eq!(header["member"]["name"], "impl");
    assert_eq!(header["member"]["removed"], false);
    assert_eq!(header["member"]["pendingDeliveries"], 0);
    // The history of a removed agent stays.
    let header = invoke(&harness.main, "get_agent", json!({ "memberId": GONE })).unwrap();
    assert_eq!(header["member"]["removed"], true);
}

#[test]
fn get_agent_refuses_a_member_that_is_not_an_agent() {
    let harness = Harness::new();
    for member in [HUMAN, "m-unknown"] {
        let error = invoke(&harness.main, "get_agent", json!({ "memberId": member })).unwrap_err();
        assert_eq!(kind(&error), "invalid", "{member}: {error}");
        assert_eq!(message(&error), NOT_AN_AGENT, "{member}: {error}");
    }
}

#[test]
fn read_turn_gives_each_row_for_null_and_the_later_rows_for_a_number() {
    let harness = Harness::new();
    let read = |after: Value| {
        invoke(
            &harness.main,
            "read_turn",
            json!({ "memberId": IMPL, "turnId": TURN_2, "afterIdx": after }),
        )
        .unwrap()
    };
    let idx = |turn: &Value| -> Vec<u64> {
        turn["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["idx"].as_u64().unwrap())
            .collect()
    };
    let all = read(Value::Null);
    assert_eq!(all["id"], TURN_2);
    assert_eq!(all["state"], "completed");
    assert_eq!(all["sessionStart"], false);
    assert_eq!(idx(&all), [0, 1, 2]);
    assert_eq!(all["events"][1]["payload"], r#"{"text":"t-2 row 1"}"#);
    assert_eq!(idx(&read(json!(0))), [1, 2]);
    assert_eq!(idx(&read(json!(1))), [2]);
    assert_eq!(idx(&read(json!(2))), Vec::<u64>::new());
    assert_eq!(idx(&read(json!(u32::MAX))), Vec::<u64>::new());
    // The first turn of the second session.
    let third = invoke(
        &harness.main,
        "read_turn",
        json!({ "memberId": IMPL, "turnId": TURN_3, "afterIdx": null }),
    )
    .unwrap();
    assert_eq!(third["sessionStart"], true);
    assert_eq!(third["endedAt"], Value::Null);
}

/// A turn that is not a turn of the member, or that is not written yet,
/// gives `invalid`.
#[test]
fn read_turn_refuses_a_turn_of_another_member_and_an_unknown_turn() {
    let harness = Harness::new();
    for turn in [TURN_R, "t-not-written"] {
        let error = invoke(
            &harness.main,
            "read_turn",
            json!({ "memberId": IMPL, "turnId": turn, "afterIdx": null }),
        )
        .unwrap_err();
        assert_eq!(kind(&error), "invalid", "{turn}: {error}");
        assert_eq!(message(&error), NO_SUCH_TURN, "{turn}: {error}");
    }
}

#[test]
fn read_transcript_fills_session_start() {
    let harness = Harness::new();
    let turns = invoke(
        &harness.main,
        "read_transcript",
        json!({ "memberId": IMPL, "beforeTurnId": null, "limit": null }),
    )
    .unwrap();
    let starts: Vec<(&str, bool)> = turns
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| {
            (
                turn["id"].as_str().unwrap(),
                turn["sessionStart"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(starts, [(TURN_1, true), (TURN_2, false), (TURN_3, true)]);
}

/// A close of the main window ends the app, so that the core stops and no
/// agent runs on with no UI (`docs/design-agent-view.md`, section 3.3). Tauri
/// asks for the exit when the last window closes, and the main window is the
/// only window of `tauri.conf.json`. `run` stops the core at each event that
/// `ends_core` names, so the test asks it for each event of the close.
///
/// When the app does not end, `app.run` does not return: a watchdog thread
/// then asks each window that is left to close, and the test fails.
#[test]
fn a_close_of_the_main_window_ends_the_app() {
    const LIMIT: Duration = Duration::from_secs(5);
    let app = app();
    let seen: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
    let record = Arc::clone(&seen);
    let timed_out = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&timed_out);
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let handle = app.handle().clone();
    let watchdog = std::thread::spawn(move || {
        if done_rx.recv_timeout(LIMIT).is_err() {
            flag.store(true, Ordering::SeqCst);
            for window in handle.webview_windows().into_values() {
                let _ = window.close();
            }
        }
    });
    app.run(move |handle, event| {
        let ends_core = ai_chatrooms::ends_core(&event);
        let name = match event {
            tauri::RunEvent::Ready => {
                assert!(!ends_core, "the core must run after the start");
                // The setup made each window of `tauri.conf.json`.
                let windows = handle.webview_windows();
                assert_eq!(windows.keys().collect::<Vec<_>>(), [MAIN_WINDOW]);
                windows[MAIN_WINDOW].close().unwrap();
                return;
            }
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { .. },
                ..
            } => format!("close {label}"),
            tauri::RunEvent::ExitRequested { .. } => "exit requested".to_owned(),
            tauri::RunEvent::Exit => "exit".to_owned(),
            _ if ends_core => "another event".to_owned(),
            _ => return,
        };
        let ended = name == "exit";
        record.lock().unwrap().push((name, ends_core));
        if ended {
            let _ = done_tx.send(());
        }
    });
    watchdog.join().unwrap();
    assert!(
        !timed_out.load(Ordering::SeqCst),
        "the close of the main window did not end the app within {LIMIT:?}"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("close main".to_owned(), false),
            ("exit requested".to_owned(), true),
            ("exit".to_owned(), true),
        ],
        "the events of the close, and if the core stops at each one"
    );
}
