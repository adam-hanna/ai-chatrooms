//! #459, issue 2 (`docs/design-agent-view.md`, sections 3 and 4): the
//! commands of the agent output window through the Tauri IPC layer, with the
//! mock runtime, the real `tauri.conf.json` and the real capabilities.
//!
//! The core has the real store on a temporary database, a hub and a
//! supervisor handle with no task behind them, and the provider service
//! with a `FakeProvider` (no login shell, no CLI). The tests open no real
//! window.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::{
    self, AGENT_WINDOW_COMMAND_NAMES, NO_SUCH_ROW, NO_SUCH_TURN, NOT_AN_AGENT, OTHER_MEMBER,
    OTHER_ROOM, OpeningWindows, RESULT_PREVIEW_BYTES, UNKNOWN_WINDOW,
};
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
use ai_chatrooms::{MAIN_WINDOW, RunAction, on_run_event};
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

fn window<M: Manager<MockRuntime>>(app: &M, label: &str) -> WebviewWindow<MockRuntime> {
    match app.get_webview_window(label) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, label, Default::default())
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
    app: App<MockRuntime>,
    main: WebviewWindow<MockRuntime>,
    core: Arc<Core>,
    _dir: TempDir,
}

impl Harness {
    fn new() -> Self {
        let app = app();
        let main = window(&app, MAIN_WINDOW);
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
            app,
            main,
            core,
            _dir: dir,
        }
    }

    fn window(&self, label: &str) -> WebviewWindow<MockRuntime> {
        window(&self.app, label)
    }
}

/// The arguments of each command of the agent list for the member `member`.
fn args(command: &str, member: &str) -> Value {
    let turn = if member == REVIEWER { TURN_R } else { TURN_1 };
    match command {
        "get_agent" | "stop_turn" => json!({ "memberId": member }),
        "read_transcript" => json!({ "memberId": member, "beforeTurnId": null, "limit": null }),
        "read_turn" => json!({ "memberId": member, "turnId": turn, "afterIdx": null }),
        // #459, issue 5 (d): the room of `member` (`impl`), else another room.
        "read_room_events" => {
            let room = if member == IMPL { ROOM } else { "room-other" };
            json!({ "roomId": room, "afterId": null, "beforeId": null, "limit": null })
        }
        other => panic!("give the arguments of the agent window command {other}"),
    }
}

/// Tells if the error is a refusal of the window check.
fn is_window_refusal(error: &Value) -> bool {
    kind(error) == "invalid" && [OTHER_MEMBER, OTHER_ROOM, UNKNOWN_WINDOW].contains(&message(error))
}

#[test]
fn the_agent_list_has_the_commands_of_the_design() {
    let mut list: Vec<&str> = AGENT_WINDOW_COMMAND_NAMES.to_vec();
    list.sort_unstable();
    // #459, issue 5 (d): `read_room_events`.
    assert_eq!(
        list,
        [
            "get_agent",
            "read_room_events",
            "read_transcript",
            "read_turn",
            "stop_turn"
        ]
    );
}

/// Section 3.2: the window `agent-<X>` reads and stops only the member X.
#[test]
fn an_agent_window_refuses_each_command_for_another_member() {
    let harness = Harness::new();
    let own = harness.window(&format!("agent-{IMPL}"));
    for name in AGENT_WINDOW_COMMAND_NAMES {
        for other in [REVIEWER, HUMAN, "m-unknown"] {
            let error = invoke(&own, name, args(name, other)).unwrap_err();
            assert_eq!(kind(&error), "invalid", "{name} for {other}: {error}");
            // `read_room_events` names a room: the room of another member.
            let text = if *name == "read_room_events" {
                OTHER_ROOM
            } else {
                OTHER_MEMBER
            };
            assert_eq!(message(&error), text, "{name} for {other}: {error}");
        }
    }
}

/// The check lets the own member through: each read answers, and the stop
/// reaches the supervisor (no supervisor task runs, so it is
/// `unavailable`).
#[test]
fn an_agent_window_runs_each_command_for_its_own_member() {
    let harness = Harness::new();
    let own = harness.window(&format!("agent-{IMPL}"));
    let header = invoke(&own, "get_agent", args("get_agent", IMPL)).unwrap();
    assert_eq!(header["member"]["id"], IMPL);
    let turns = invoke(&own, "read_transcript", args("read_transcript", IMPL)).unwrap();
    assert_eq!(turns.as_array().unwrap().len(), 3);
    let turn = invoke(&own, "read_turn", args("read_turn", IMPL)).unwrap();
    assert_eq!(turn["id"], TURN_1);
    let events = invoke(&own, "read_room_events", args("read_room_events", IMPL)).unwrap();
    assert!(events.is_array(), "{events}");
    let error = invoke(&own, "stop_turn", args("stop_turn", IMPL)).unwrap_err();
    assert!(!is_window_refusal(&error), "stop_turn: {error}");
    assert_eq!(kind(&error), "unavailable", "stop_turn: {error}");
}

/// Review P3-7 of PR #475: the window of a removed agent reads the room
/// events of its room (design 3.4: the history of a removed agent stays),
/// and no other room. A window whose member row does not exist (a deleted
/// room) reads no room.
#[test]
fn the_window_of_a_removed_agent_reads_only_the_events_of_its_room() {
    let harness = Harness::new();
    let gone = harness.window(&format!("agent-{GONE}"));
    let events = invoke(&gone, "read_room_events", args("read_room_events", IMPL)).unwrap();
    assert!(events.is_array(), "{events}");
    let error = invoke(
        &gone,
        "read_room_events",
        args("read_room_events", REVIEWER),
    )
    .unwrap_err();
    assert_eq!(kind(&error), "invalid", "{error}");
    assert_eq!(message(&error), OTHER_ROOM, "{error}");
    let missing = harness.window("agent-m-missing");
    for member in [IMPL, REVIEWER] {
        let error = invoke(
            &missing,
            "read_room_events",
            args("read_room_events", member),
        )
        .unwrap_err();
        assert_eq!(kind(&error), "invalid", "{member}: {error}");
        assert_eq!(message(&error), OTHER_ROOM, "{member}: {error}");
    }
}

/// The main window has no limit: it names each member.
#[test]
fn the_main_window_runs_each_command_for_each_member() {
    let harness = Harness::new();
    for member in [IMPL, REVIEWER] {
        for name in AGENT_WINDOW_COMMAND_NAMES {
            if let Err(error) = invoke(&harness.main, name, args(name, member)) {
                assert!(!is_window_refusal(&error), "{name} for {member}: {error}");
                assert_eq!(*name, "stop_turn", "{name} for {member}: {error}");
            }
        }
    }
}

/// A label that passes the glob `agent-*` of the capability but names no
/// valid member ID gets no command, also for a member whose ID is the text
/// after the prefix.
#[test]
fn a_label_that_is_not_a_valid_member_id_gets_no_command() {
    let harness = Harness::new();
    for (label, member) in [
        ("agent-", IMPL),
        ("agent-a:b", "a:b"),
        ("agent-a/b", IMPL),
        ("agent-m_impl", "m_impl"),
    ] {
        let window = harness.window(label);
        for name in AGENT_WINDOW_COMMAND_NAMES {
            let error = invoke(&window, name, args(name, member)).unwrap_err();
            assert_eq!(kind(&error), "invalid", "{label}, {name}: {error}");
            assert_eq!(message(&error), UNKNOWN_WINDOW, "{label}, {name}: {error}");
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
    // A removed agent keeps its window: its history stays.
    let header = invoke(&harness.main, "get_agent", json!({ "memberId": GONE })).unwrap();
    assert_eq!(header["member"]["removed"], true);
}

#[test]
fn get_agent_and_open_refuse_a_member_that_is_not_an_agent() {
    let harness = Harness::new();
    for member in [HUMAN, "m-unknown"] {
        for name in ["get_agent", "open_agent_window"] {
            let error = invoke(&harness.main, name, json!({ "memberId": member })).unwrap_err();
            assert_eq!(kind(&error), "invalid", "{name} for {member}: {error}");
            assert_eq!(
                message(&error),
                NOT_AN_AGENT,
                "{name} for {member}: {error}"
            );
        }
    }
    assert!(
        harness
            .app
            .webview_windows()
            .keys()
            .all(|label| !label.starts_with("agent-")),
        "a refused open makes no window"
    );
}

/// Section 3.1: one window for each member. A second open focuses the
/// window that exists.
#[test]
fn open_agent_window_twice_makes_one_window() {
    let harness = Harness::new();
    for _ in 0..2 {
        let answer = invoke(
            &harness.main,
            "open_agent_window",
            json!({ "memberId": IMPL }),
        );
        assert_eq!(answer, Ok(Value::Null));
    }
    invoke(
        &harness.main,
        "open_agent_window",
        json!({ "memberId": GONE }),
    )
    .unwrap();
    let mut agents: Vec<String> = harness
        .app
        .webview_windows()
        .into_keys()
        .filter(|label| label.starts_with("agent-"))
        .collect();
    agents.sort();
    assert_eq!(agents, [format!("agent-{GONE}"), format!("agent-{IMPL}")]);
}

/// Review P3-1 of PR #470: a call that comes while another call builds the
/// same window makes no second window. Tauri adds a window to its map only
/// after the main thread made it; the mock runtime makes windows at once,
/// so this test holds the claim of the first call itself.
#[test]
fn an_open_while_the_same_window_opens_makes_no_second_window() {
    let harness = Harness::new();
    harness.app.manage(OpeningWindows::default());
    let opening = harness.app.state::<OpeningWindows>();
    let label = format!("agent-{IMPL}");
    let claim = opening.claim(&label).unwrap();
    let answer = invoke(
        &harness.main,
        "open_agent_window",
        json!({ "memberId": IMPL }),
    );
    assert_eq!(answer, Ok(Value::Null));
    assert!(harness.app.get_webview_window(&label).is_none());
    // After the build, an open makes or focuses the window.
    drop(claim);
    invoke(
        &harness.main,
        "open_agent_window",
        json!({ "memberId": IMPL }),
    )
    .unwrap();
    assert!(harness.app.get_webview_window(&label).is_some());
}

/// The ACL gives `open_agent_window` to the main window only.
#[test]
fn an_agent_window_cannot_open_a_window() {
    let harness = Harness::new();
    let own = harness.window(&format!("agent-{IMPL}"));
    let error = invoke(&own, "open_agent_window", json!({ "memberId": IMPL })).unwrap_err();
    let text = error.as_str().unwrap_or_default();
    assert!(text.contains("not allowed"), "{error}");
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

/// #490 (`docs/design-agent-view.md`, section 4.6): `read_transcript` and
/// `read_turn` give the first part of a long tool result and the count of the
/// missing bytes, and `read_turn_row` gives the whole row. A short result, and
/// a long text of the agent, are whole.
#[test]
fn a_long_tool_result_is_cut_in_a_page_and_read_turn_row_gives_the_whole_row() {
    let harness = Harness::new();
    let long = format!("a{}", "é".repeat(100 * 1024));
    let short = "s".repeat(RESULT_PREVIEW_BYTES);
    let result = |summary: &str| json!({ "id": "t", "ok": true, "summary": summary });
    let rows = [
        (TurnEventKind::ToolResult, result(&long)),
        (TurnEventKind::ToolResult, result(&short)),
        (TurnEventKind::Text, json!({ "text": long })),
        (TurnEventKind::Thinking, json!({ "text": "I read" })),
    ];
    tauri::async_runtime::block_on(async {
        for (idx, (kind, payload)) in (1..).zip(&rows) {
            harness
                .core
                .store()
                .supervisor()
                .append_turn_event(&TurnId::from(TURN_3), idx, *kind, payload)
                .await
                .unwrap();
        }
    });
    let page = invoke(
        &harness.main,
        "read_transcript",
        json!({ "memberId": IMPL, "beforeTurnId": null, "limit": 1 }),
    )
    .unwrap();
    let turn = invoke(
        &harness.main,
        "read_turn",
        json!({ "memberId": IMPL, "turnId": TURN_3, "afterIdx": null }),
    )
    .unwrap();
    assert_eq!(page[0], turn);
    let events = turn["events"].as_array().unwrap();
    let payload = |event: &Value| -> Value {
        serde_json::from_str(event["payload"].as_str().unwrap()).unwrap()
    };
    let cut = payload(&events[1])["summary"].as_str().unwrap().to_owned();
    let (kept, mark) = cut.rsplit_once('\n').unwrap();
    // The limit is in a character: the cut goes before it.
    assert_eq!(kept.len(), RESULT_PREVIEW_BYTES - 1);
    assert!(long.starts_with(kept));
    let missing = long.len() - kept.len();
    assert_eq!(events[1]["cutBytes"], missing);
    assert_eq!(mark, format!("[{missing} more bytes]"));
    for (event, (_, stored)) in events[2..].iter().zip(&rows[1..]) {
        assert_eq!(event.get("cutBytes"), None);
        assert_eq!(payload(event), *stored);
    }
    let read = |member: &str, turn: &str, idx: u32| {
        invoke(
            &harness.main,
            "read_turn_row",
            json!({ "memberId": member, "turnId": turn, "idx": idx }),
        )
    };
    let whole = read(IMPL, TURN_3, 1).unwrap();
    assert_eq!(whole["idx"], 1);
    assert_eq!(whole["kind"], "tool_result");
    assert_eq!(whole.get("cutBytes"), None);
    assert!(payload(&whole) == rows[0].1);
    // No such row, a turn of another member, and an unknown turn.
    for (member, turn, idx) in [
        (IMPL, TURN_3, 5),
        (IMPL, TURN_3, u32::MAX),
        (REVIEWER, TURN_3, 1),
        (IMPL, "t-unknown", 0),
    ] {
        let error = read(member, turn, idx).unwrap_err();
        assert_eq!(kind(&error), "invalid", "{error}");
        assert_eq!(message(&error), NO_SUCH_ROW, "{error}");
    }
}

/// #490: the size of a page of 50 turns that each have 20 tool results of
/// 256 KiB (250 MiB in the store). The bound of the page is the preview of
/// each result, not the stored size.
#[test]
fn a_page_with_many_large_results_has_its_bound() {
    const TURNS: usize = 50;
    const RESULTS: u32 = 20;
    let harness = Harness::new();
    let summary = "x".repeat(ai_chatrooms::drivers::MAX_TOOL_RESULT_BYTES);
    let payload = json!({ "id": "t", "ok": true, "summary": summary });
    tauri::async_runtime::block_on(async {
        let store = harness.core.store();
        for index in 0..TURNS {
            let id = format!("t-big-{index:02}");
            turn(store, REVIEWER, "s-r", &id, 0, false).await;
            for idx in 0..RESULTS {
                store
                    .supervisor()
                    .append_turn_event(
                        &TurnId::from(id.as_str()),
                        idx,
                        TurnEventKind::ToolResult,
                        &payload,
                    )
                    .await
                    .unwrap();
            }
            store
                .supervisor()
                .end_turn(&TurnId::from(id.as_str()), StopReason::Completed, None)
                .await
                .unwrap();
        }
    });
    let started = std::time::Instant::now();
    let page = invoke(
        &harness.main,
        "read_transcript",
        json!({ "memberId": REVIEWER, "beforeTurnId": null, "limit": 50 }),
    )
    .unwrap();
    let took = started.elapsed();
    assert_eq!(page.as_array().unwrap().len(), TURNS);
    let bytes = page.to_string().len();
    let stored = TURNS * usize::try_from(RESULTS).unwrap() * summary.len();
    println!("page of {TURNS} turns: {stored} bytes stored, {bytes} bytes in the answer, {took:?}");
    assert!(
        bytes < TURNS * usize::try_from(RESULTS).unwrap() * (RESULT_PREVIEW_BYTES + 256),
        "{bytes}"
    );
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

/// Section 3.4: a close of the main window asks for the exit of the app.
/// The mock runtime sends the real `CloseRequested` event; the handler of
/// the run loop is [`on_run_event`], the handler of `run`. A close of an
/// agent window changes nothing.
///
/// The mock runtime has no exit, so the `exit` function of this test closes
/// the last window, as the exit of the app does. When the exit rule breaks,
/// that window stays and `app.run` does not return: a watchdog thread then
/// closes each window after a time limit, and the test fails.
#[test]
fn a_close_of_the_main_window_asks_for_the_exit_and_an_agent_close_does_not() {
    const LIMIT: Duration = Duration::from_secs(5);
    let app = app();
    let seen: Arc<Mutex<Vec<(String, RunAction)>>> = Arc::default();
    let record = Arc::clone(&seen);
    let exits = Arc::new(Mutex::new(Vec::<&str>::new()));
    let exits_seen = Arc::clone(&exits);
    let timed_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&timed_out);
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let watchdog_handle = app.handle().clone();
    let watchdog = std::thread::spawn(move || {
        if done_rx.recv_timeout(LIMIT).is_err() {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            for window in watchdog_handle.webview_windows().into_values() {
                let _ = window.close();
            }
        }
    });
    app.run(move |handle, event| {
        if matches!(event, tauri::RunEvent::Ready) {
            // The setup made the main window of `tauri.conf.json`. An agent
            // window closes first, then the main window.
            let agent = window(handle, "agent-m1");
            window(handle, "agent-m2");
            agent.close().unwrap();
            window(handle, MAIN_WINDOW).close().unwrap();
            return;
        }
        let name = match &event {
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { .. },
                ..
            } => format!("close {label}"),
            tauri::RunEvent::ExitRequested { .. } => "exit requested".to_owned(),
            tauri::RunEvent::Exit => "exit".to_owned(),
            _ => return,
        };
        let action = on_run_event(
            &event,
            || {
                exits_seen.lock().unwrap().push("exit");
                if let Some(window) = handle.get_webview_window("agent-m2") {
                    window.close().unwrap();
                }
            },
            || exits_seen.lock().unwrap().push("shutdown"),
        );
        record.lock().unwrap().push((name, action));
        if matches!(event, tauri::RunEvent::Exit) {
            let _ = done_tx.send(());
        }
    });
    watchdog.join().unwrap();
    assert!(
        !timed_out.load(std::sync::atomic::Ordering::SeqCst),
        "the close of the main window did not end the app within {LIMIT:?}: {:?}",
        seen.lock().unwrap()
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("close agent-m1".to_owned(), RunAction::Nothing),
            ("close main".to_owned(), RunAction::ExitApp),
            ("close agent-m2".to_owned(), RunAction::Nothing),
            ("exit requested".to_owned(), RunAction::Shutdown),
            ("exit".to_owned(), RunAction::Shutdown),
        ]
    );
    assert_eq!(*exits.lock().unwrap(), ["exit", "shutdown", "shutdown"]);
}
