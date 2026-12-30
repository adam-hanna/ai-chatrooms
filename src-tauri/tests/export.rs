//! Issue 4.1 (#327): the room export, the data commands and Delete room
//! (`docs/design-m4.md`, sections 8 and 9; PRD 11.8, 12; decisions 5 and 7).
//! M5 (issue 5.3, `docs/design-m5.md`, section 12.1): the export of a
//! moderated room, of a room of an earlier version, and of a room that used
//! the bus (the module `m5`).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! data directory. A database fixture writes the rows of two closed rooms
//! with SQL before the start, with a marker text in each field that must
//! never be in an export: the token hash, the session row ID, the vendor
//! session ID, the adopted session ID and the input of an approval. No test
//! opens a real panel or a file manager: the save panel and the reveal are
//! stand-ins. The abort test runs the real Claude driver with the fake CLI
//! `tests/fake_cli/claude/claude`, never the real CLI.

mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::bus_mcp::{BusEndpoints, MemberRef};
use ai_chatrooms::cli_env::{Probe, ProviderOptions};
use ai_chatrooms::commands::{
    Reveal, create_room_with, delete_room_with, export_room_to, export_room_with,
    get_data_info_with, get_room_with, post_message_with, reveal_data_dir_with,
    set_room_state_with,
};
use ai_chatrooms::drivers::fake::{FakeControl, FakeProvider};
use ai_chatrooms::drivers::{BusUrl, DriverFactory};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::export::{ExportError, SavePanel};
use ai_chatrooms::logging::LOG_DIR;
use ai_chatrooms::model::{
    DeliveryState, ExportFormat, MemberId, MemberState, MessageDraft, NewAgent, NewRoom,
    PermissionPreset, ProviderId, RoomAction, RoomId,
};
use ai_chatrooms::process::platform;
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use ai_chatrooms::supervisor::actor::{Limits, TokioClock};
use ai_chatrooms::supervisor::manager::SupervisorOptions;
use async_trait::async_trait;
use common::{Sink, WAIT, call_over_http, eventually};
use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

const P_FAKE: &str = "fake";
const ROOM: &str = "r-billing";
const OTHER_ROOM: &str = "r-other";
/// The turns of `impl`: more than one page of `room_transcript_page`.
const IMPL_TURNS: usize = 130;

/// The marker texts of the fields that never go into an export.
const MARK_TOKEN_HASH: &str = "marker-token-hash-4c1e";
const MARK_SESSION_ROW: &str = "marker-session-row-9a7b";
const MARK_VENDOR: &str = "marker-vendor-session-2f60";
const MARK_ADOPTED: &str = "marker-adopted-session-81d3";
const MARK_APPROVAL_INPUT: &str = "marker-approval-input-5e02";

/// A body with a run of three and of four backticks.
const BODY: &str = "Fix it:\n```\ncode\n```\nand ```` four.";
/// A tool input with four backticks.
const TOOL_COMMAND: &str = "printf '````'";

/// One data directory and the repository of the rooms.
struct Fixture {
    dir: tempfile::TempDir,
    data: PathBuf,
    worktree: PathBuf,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
        let data = root.join("data");
        let worktree = root.join("worktree-of-impl");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(root.join("repo")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        let fixture = Self {
            dir,
            data,
            worktree,
        };
        fixture.write_database().await;
        fixture
    }

    fn out(&self, name: &str) -> PathBuf {
        let out = self.dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        out.join(name)
    }

    /// The schema of the app, then the rows of two closed rooms.
    async fn write_database(&self) {
        let file = self.data.join(DATABASE_FILE);
        Store::open(&file).await.unwrap().close().await;
        let options = SqliteConnectOptions::new()
            .filename(&file)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let repo = self.dir.path().join("repo").to_string_lossy().into_owned();
        let worktree = self.worktree.to_string_lossy().into_owned();
        let run = async |sql: &str, binds: &[Value]| {
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()));
            for bind in binds {
                query = match bind {
                    Value::String(text) => query.bind(text.clone()),
                    Value::Number(number) => query.bind(number.as_i64().unwrap()),
                    Value::Null => query.bind(None::<String>),
                    other => panic!("no bind for {other}"),
                };
            }
            query.execute(&pool).await.unwrap();
        };
        for (id, name) in [(ROOM, "Billing room"), (OTHER_ROOM, "Other room")] {
            run(
                "INSERT INTO rooms (id, name, brief, repo_path, state, settings_json, next_seq, created_at) \
                 VALUES (?, ?, 'The brief.', ?, 'closed', '{}', 3, 1000)",
                &[json!(id), json!(name), json!(repo)],
            )
            .await;
        }
        let member = "INSERT INTO members (id, room_id, name, kind, role, provider, prompt, \
             permission_preset, cwd, worktree_path, branch, state, status_json, token_hash, \
             adopt_session, joined_seq, removed_at) \
             VALUES (?, ?, ?, ?, ?, ?, 'the prompt', ?, ?, ?, ?, 'stopped', '{}', ?, ?, ?, ?)";
        let agent = |id: &str, room: &str, name: &str| {
            vec![
                json!(id),
                json!(room),
                json!(name),
                json!("agent"),
                json!("the *role*"),
                json!(P_FAKE),
                json!("full_auto"),
                json!(repo),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                json!(0),
                Value::Null,
            ]
        };
        for room in [ROOM, OTHER_ROOM] {
            run(
                member,
                &[
                    json!(format!("{room}-human")),
                    json!(room),
                    json!("human"),
                    json!("human"),
                    json!(""),
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    json!(0),
                    Value::Null,
                ],
            )
            .await;
        }
        let mut impl_row = agent("m-impl", ROOM, "impl");
        impl_row[8] = json!(worktree);
        impl_row[9] = json!("aichatrooms/impl");
        impl_row[10] = json!(MARK_TOKEN_HASH);
        impl_row[11] = json!(MARK_ADOPTED);
        run(member, &impl_row).await;
        let mut old_row = agent("m-old", ROOM, "old");
        old_row[13] = json!(2000);
        run(member, &old_row).await;
        run(member, &agent("m-other", OTHER_ROOM, "other")).await;

        let message = "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, \
             reply_to, depth, urgent, routing_state, created_at) \
             VALUES (?, ?, ?, ?, 'task', ?, NULL, 0, ?, 'addressed', 1500)";
        run(
            message,
            &[
                json!(ROOM),
                json!(1),
                json!(format!("{ROOM}-human")),
                json!(r#"["m-impl"]"#),
                json!(BODY),
                json!(0),
            ],
        )
        .await;
        run(
            message,
            &[
                json!(ROOM),
                json!(2),
                json!("m-impl"),
                json!(format!(r#"["{ROOM}-human"]"#)),
                json!("Done."),
                json!(1),
            ],
        )
        .await;
        run(
            message,
            &[
                json!(OTHER_ROOM),
                json!(1),
                json!(format!("{OTHER_ROOM}-human")),
                json!(r#"["m-other"]"#),
                json!("The other room."),
                json!(0),
            ],
        )
        .await;
        run(
            "INSERT INTO routing_decisions (room_id, seq, decided_by, action, to_json, note, decided_at) \
             VALUES (?, 2, 'm-impl', 'dismiss', '[]', 'no route', 1600)",
            &[json!(ROOM)],
        )
        .await;
        run(
            "INSERT INTO room_events (room_id, at_seq, type, payload_json, created_at) \
             VALUES (?, 2, 'closed', '{}', 1700)",
            &[json!(ROOM)],
        )
        .await;
        let session = "INSERT INTO sessions (id, member_id, vendor_session_id, origin, route, \
             started_at, ended_at) VALUES (?, ?, ?, 'started', 'subscription', 1000, 1900)";
        run(
            session,
            &[json!(MARK_SESSION_ROW), json!("m-impl"), json!(MARK_VENDOR)],
        )
        .await;
        run(session, &[json!("s-old"), json!("m-old"), json!("v-old")]).await;
        run(
            session,
            &[json!("s-other"), json!("m-other"), json!("v-other")],
        )
        .await;
        let turn = "INSERT INTO turns (id, member_id, session_id, trigger, state, input, \
             context_tokens, context_window, input_tokens, output_tokens, started_at, ended_at) \
             VALUES (?, ?, ?, 'delivery', 'completed', ?, 100, 1000, 10, 5, ?, ?)";
        for index in 0..IMPL_TURNS {
            let started = 2000 + i64::try_from(index).unwrap();
            run(
                turn,
                &[
                    json!(format!("t-impl-{index:04}")),
                    json!("m-impl"),
                    json!(MARK_SESSION_ROW),
                    json!(format!("input of impl turn {index}")),
                    json!(started),
                    json!(started),
                ],
            )
            .await;
        }
        run(
            turn,
            &[
                json!("t-old-0"),
                json!("m-old"),
                json!("s-old"),
                json!("input of old"),
                json!(1500),
                json!(1600),
            ],
        )
        .await;
        run(
            turn,
            &[
                json!("t-other-0"),
                json!("m-other"),
                json!("s-other"),
                json!("input of other"),
                json!(1500),
                json!(1600),
            ],
        )
        .await;
        let event =
            "INSERT INTO turn_events (turn_id, idx, type, payload_json) VALUES (?, ?, ?, ?)";
        let rows = [
            ("text", json!({ "text": "I read the invoice code." })),
            (
                "tool_call",
                json!({ "id": "c1", "name": "Bash", "input": { "command": TOOL_COMMAND } }),
            ),
            (
                "tool_result",
                json!({ "id": "c1", "ok": true, "summary": "exit 0" }),
            ),
            (
                "error",
                json!({ "message": "a late error", "kind": "other", "recoverable": true }),
            ),
            (
                "permission",
                json!({ "approval": "a-1", "tool": "Write", "decision": "allowed", "by": "user" }),
            ),
            (
                "steered",
                json!({ "inputId": "i-9", "text": "Stop and run the tests." }),
            ),
        ];
        for (idx, (kind, payload)) in rows.iter().enumerate() {
            run(
                event,
                &[
                    json!("t-impl-0000"),
                    json!(idx),
                    json!(kind),
                    json!(payload.to_string()),
                ],
            )
            .await;
        }
        run(
            "INSERT INTO approvals (id, member_id, room_id, turn_id, permission_id, tool, \
             input_json, match_key, state, remember, created_at) \
             VALUES ('a-1', 'm-impl', ?, 't-impl-0000', 'p-1', 'Write', ?, 'k', 'allowed', 1, 2000)",
            &[
                json!(ROOM),
                json!(json!({ "content": MARK_APPROVAL_INPUT }).to_string()),
            ],
        )
        .await;
        pool.close().await;
    }

    /// Starts the core with one fake provider. The rooms are closed, so no
    /// actor starts.
    async fn start(&self, sink: &Arc<Sink>) -> Core {
        self.start_full(sink.clone() as Arc<dyn EventSink>).await.0
    }

    /// [`Fixture::start`] with any sink, and the control of the fake
    /// provider.
    async fn start_full(&self, sink: Arc<dyn EventSink>) -> (Core, FakeControl) {
        let (provider, control) = FakeProvider::new(P_FAKE);
        let config = CoreConfig::new(
            "test",
            "9.8.7",
            &self.data,
            vec![provider as Arc<dyn DriverFactory>],
            sink,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(P_FAKE)]),
        );
        (Core::start_with(config).await.unwrap(), control)
    }
}

async fn shut_down(core: &Core) {
    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("the shutdown returns in its limit");
}

/// The names of the files in a folder, sorted.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn assert_no_secret(text: &str) {
    for marker in [
        MARK_TOKEN_HASH,
        MARK_SESSION_ROW,
        MARK_VENDOR,
        MARK_ADOPTED,
        MARK_APPROVAL_INPUT,
        "v-old",
        "s-old",
    ] {
        assert!(!text.contains(marker), "{marker} is in the export");
    }
}

/// A stand-in for the save panel: it records each suggested name and gives
/// its path, or `None` (a cancel).
struct StandInPanel {
    path: Option<PathBuf>,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl SavePanel for StandInPanel {
    async fn choose(
        &self,
        suggested: &str,
        _format: ExportFormat,
    ) -> Result<Option<PathBuf>, ExportError> {
        self.asked.lock().unwrap().push(suggested.to_owned());
        Ok(self.path.clone())
    }
}

/// A stand-in for the file manager: it records each path.
#[derive(Default)]
struct StandInReveal(Mutex<Vec<PathBuf>>);

impl Reveal for StandInReveal {
    fn reveal(&self, path: &Path) -> Result<(), String> {
        self.0.lock().unwrap().push(path.to_owned());
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_format_holds_the_full_transcripts_and_no_secret() {
    let fixture = Fixture::new().await;
    let sink = Arc::new(Sink::default());
    let core = fixture.start(&sink).await;
    let room = RoomId::from(ROOM);

    let path = fixture.out("billing.md");
    let receipt = export_room_to(&core, room.clone(), ExportFormat::Markdown, &path)
        .await
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(receipt.path, path.to_string_lossy());
    assert_eq!(receipt.bytes, text.len() as u64);
    let mode = platform::mode_of(&path).unwrap() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(listing(path.parent().unwrap()), ["billing.md"]);
    assert!(text.starts_with("# Room \"Billing room\"\n"));
    assert!(text.contains("Exported from AI Chatrooms 9.8.7 at "));
    // The fence rule for a body and a tool input with three and four
    // backticks.
    assert!(text.contains(&format!("`````\n{BODY}\n`````\n")), "{text}");
    assert!(text.contains(&format!(
        "`````json\n{{\n  \"command\": \"{TOOL_COMMAND}\"\n}}\n`````\n"
    )));
    assert!(text.contains("### #1 \"human\" to \"impl\" (task)"));
    assert!(text.contains("| \"impl\" | \"the \\*role\\*\" | - | agent |"));
    assert!(text.contains("worktree-of-impl\" | #0 | - |"), "{text}");
    assert!(text.contains("*#2 decision by \"impl\": dismiss, note \"no route\""));
    // M5 (`docs/design-m5.md`, section 12.1): an M4 room in the format of
    // version 2. Its rows are as stored: a decision of M4 has no decision
    // notice, the room has no moderator, and each agent has its prompt.
    assert!(text.contains("Format `aichatrooms.room-export`, version 2."));
    assert!(text.contains(
        "- Moderator: none. From the gate notice in the timeline on (or from the start of the room when it has no gate notice), each message of an agent to another agent waits for the human.\n"
    ));
    assert!(!text.contains("gate decision by"));
    assert!(text.contains("## Prompts\n\n### \"impl\"\n\n```\nthe prompt\n```\n"));
    assert!(text.contains("*#2 room event: closed"));
    // Each turn, over more than one page, in join order: `impl`, then the
    // removed `old`.
    assert_eq!(text.matches("#### Turn ").count(), IMPL_TURNS + 1);
    assert!(text.contains(&format!("#### Turn {IMPL_TURNS} (delivery, completed, ")));
    assert!(
        text.find(&format!("input of impl turn {}", IMPL_TURNS - 1))
            .unwrap()
            < text.rfind("### \"old\"").unwrap()
    );
    assert!(text.contains("input of old"));
    assert!(!text.contains("input of other"));
    for line in [
        "Text:\n\n```\nI read the invoice code.\n```\n",
        "Tool call \"Bash\":",
        "Tool result (ok): \"exit 0\"",
        "Error: \"a late error\"",
        "Permission for \"Write\": \"allowed\", by \"user\"",
        "Urgent message:\n\n```\nStop and run the tests.\n```\n",
    ] {
        assert!(text.contains(line), "{line}");
    }
    assert_no_secret(&text);

    let path = fixture.out("billing.json");
    let receipt = export_room_to(&core, room, ExportFormat::Json, &path)
        .await
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(receipt.bytes, text.len() as u64);
    assert_eq!(platform::mode_of(&path).unwrap() & 0o777, 0o600);
    let json: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["format"], "aichatrooms.room-export");
    assert_eq!(json["appVersion"], "9.8.7");
    assert_eq!(json["messages"][0]["body"], BODY);
    assert_eq!(json["messages"][1]["urgent"], true);
    let transcripts = json["transcripts"].as_array().unwrap();
    assert_eq!(transcripts.len(), 2);
    assert_eq!(transcripts[0]["name"], "impl");
    assert_eq!(
        transcripts[0]["turns"].as_array().unwrap().len(),
        IMPL_TURNS
    );
    let kinds: Vec<&str> = transcripts[0]["turns"][0]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "text",
            "tool_call",
            "tool_result",
            "error",
            "permission",
            "steered"
        ]
    );
    assert_eq!(
        transcripts[0]["turns"][0]["events"][1]["input"]["command"],
        TOOL_COMMAND
    );
    assert_eq!(transcripts[1]["name"], "old");
    assert_eq!(json["members"][2]["removedAt"], 2000);
    assert_eq!(json["version"], 2);
    assert_eq!(json["members"][2]["prompt"], "the prompt");
    assert_eq!(json["members"][0]["prompt"], Value::Null);
    assert_eq!(json["routingDecisions"][0]["action"], "dismiss");
    assert_eq!(json["routingDecisions"][0]["noticeSeq"], Value::Null);
    assert_no_secret(&text);
    shut_down(&core).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_export_leaves_no_file_and_no_link_is_followed() {
    let fixture = Fixture::new().await;
    let sink = Arc::new(Sink::default());
    let core = fixture.start(&sink).await;
    let room = RoomId::from(ROOM);
    let out = fixture.out("x").parent().unwrap().to_owned();

    // The rename fails: the target is a folder. The folder stays, and no
    // temporary file is left.
    let folder = out.join("taken.md");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("keep.txt"), "keep").unwrap();
    let error = export_room_to(&core, room.clone(), ExportFormat::Markdown, &folder)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Io);
    assert_eq!(listing(&out), ["taken.md"]);
    assert_eq!(listing(&folder), ["keep.txt"]);

    // The folder does not exist.
    let error = export_room_to(
        &core,
        room.clone(),
        ExportFormat::Json,
        &out.join("missing").join("a.json"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Io);
    assert_eq!(listing(&out), ["taken.md"]);

    // An unknown room makes no file.
    let error = export_room_to(
        &core,
        RoomId::from("none"),
        ExportFormat::Json,
        &out.join("none.json"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert_eq!(listing(&out), ["taken.md"]);

    // A link at the target: the export replaces the link and does not write
    // through it.
    let victim = out.join("victim.txt");
    std::fs::write(&victim, "keep").unwrap();
    let link = out.join("linked.md");
    if !platform::symlink_if_possible(&victim, &link).unwrap() {
        eprintln!("skipped: this Windows cannot make a symbolic link");
        shut_down(&core).await;
        return;
    }
    export_room_to(&core, room, ExportFormat::Markdown, &link)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    let meta = std::fs::symlink_metadata(&link).unwrap();
    assert!(meta.is_file());
    assert_eq!(platform::mode_of(&link).unwrap() & 0o777, 0o600);
    assert_eq!(listing(&out), ["linked.md", "taken.md", "victim.txt"]);
    shut_down(&core).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn export_room_opens_the_panel_of_the_core_and_a_cancel_gives_null() {
    let fixture = Fixture::new().await;
    let sink = Arc::new(Sink::default());
    let core = fixture.start(&sink).await;
    let room = RoomId::from(ROOM);

    let cancel = StandInPanel {
        path: None,
        asked: Mutex::default(),
    };
    let answer = export_room_with(&core, &cancel, room.clone(), ExportFormat::Markdown)
        .await
        .unwrap();
    assert_eq!(answer, None);
    let asked = cancel.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("billing-room-"), "{asked:?}");
    assert!(asked[0].ends_with(".md"), "{asked:?}");
    assert_eq!(asked[0].len(), "billing-room-YYYY-MM-DD.md".len());

    let path = fixture.out("chosen.json");
    let chosen = StandInPanel {
        path: Some(path.clone()),
        asked: Mutex::default(),
    };
    let receipt = export_room_with(&core, &chosen, room, ExportFormat::Json)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.path, path.to_string_lossy());
    assert!(chosen.asked.lock().unwrap()[0].ends_with(".json"));
    serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();

    // An unknown room opens no panel.
    let error = export_room_with(&core, &chosen, RoomId::from("none"), ExportFormat::Json)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert_eq!(chosen.asked.lock().unwrap().len(), 1);
    shut_down(&core).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn data_info_and_reveal_name_only_the_folders_of_the_core() {
    let fixture = Fixture::new().await;
    let sink = Arc::new(Sink::default());
    let core = fixture.start(&sink).await;

    let info = get_data_info_with(&core).await.unwrap();
    assert_eq!(
        info.database_path,
        fixture.data.join(DATABASE_FILE).to_string_lossy()
    );
    assert_eq!(info.log_dir, fixture.data.join(LOG_DIR).to_string_lossy());
    assert!(info.database_bytes > 0);

    let reveal = Arc::new(StandInReveal::default());
    reveal_data_dir_with(&core, "database".to_owned(), reveal.clone())
        .await
        .unwrap();
    assert_eq!(
        *reveal.0.lock().unwrap(),
        [fixture.data.join(DATABASE_FILE)]
    );
    let logs = fixture.data.join(LOG_DIR);
    if !logs.exists() {
        let error = reveal_data_dir_with(&core, "logs".to_owned(), reveal.clone())
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotFound);
        std::fs::create_dir(&logs).unwrap();
    }
    reveal_data_dir_with(&core, "logs".to_owned(), reveal.clone())
        .await
        .unwrap();
    assert_eq!(reveal.0.lock().unwrap().last(), Some(&logs));
    for which in ["/etc", "../data", ""] {
        let error = reveal_data_dir_with(&core, which.to_owned(), reveal.clone())
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{which}");
    }
    assert_eq!(reveal.0.lock().unwrap().len(), 2);
    shut_down(&core).await;
}

/// The scratch folder of a member.
fn scratch(data: &Path, member: &str) -> PathBuf {
    data.join(SCRATCH_DIR).join(member)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_room_removes_the_rows_the_tokens_and_the_scratch_folders() {
    let fixture = Fixture::new().await;
    let sink = Arc::new(Sink::default());
    let core = fixture.start(&sink).await;
    let room = RoomId::from(ROOM);
    for member in ["m-impl", "m-old", "m-other"] {
        std::fs::create_dir_all(scratch(&fixture.data, member)).unwrap();
        std::fs::write(scratch(&fixture.data, member).join("notes.txt"), "x").unwrap();
    }
    // A token that no actor revokes, as the token of an actor that
    // `forget_room` aborted at its limit.
    let bus = core.bus().unwrap().clone();
    let url = bus
        .issue(&MemberRef {
            member: MemberId::from("m-impl"),
            room: room.clone(),
        })
        .unwrap();
    assert!(bus.resolve(&url).is_some());

    delete_room_with(&core, room.clone()).await.unwrap();

    assert!(bus.resolve(&url).is_none(), "no token of the room works");
    let refused = call_over_http(url.expose(), "send", json!({"to": ["human"], "body": "x"})).await;
    assert!(refused.is_err());
    let store = core.store();
    assert_eq!(store.room(&room).await.unwrap(), None);
    assert!(store.members(&room).await.unwrap().is_empty());
    assert!(
        store
            .room_transcript_page(&room, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!scratch(&fixture.data, "m-impl").exists());
    assert!(!scratch(&fixture.data, "m-old").exists());
    // The worktree stays on disk (decision 7), and the other room is whole.
    assert!(fixture.worktree.is_dir());
    assert!(scratch(&fixture.data, "m-other").is_dir());
    let other = RoomId::from(OTHER_ROOM);
    assert!(store.room(&other).await.unwrap().is_some());
    assert_eq!(store.members(&other).await.unwrap().len(), 2);
    assert_eq!(
        store
            .room_transcript_page(&other, None, 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        sink.events()
            .iter()
            .any(|event| matches!(event, UiEvent::RoomDeleted(deleted) if deleted.room_id == room))
    );
    // A second delete finds no room.
    let error = delete_room_with(&core, room).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    shut_down(&core).await;
}

/// A room that is not closed is refused before any step: no actor of it
/// is forgotten, and no row goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_room_refuses_a_room_that_is_not_closed() {
    let fixture = Fixture::new().await;
    let sink = Arc::new(Sink::default());
    let (core, fake) = fixture.start_full(sink.clone() as Arc<dyn EventSink>).await;
    let spec = NewRoom {
        full_auto: false,
        name: "running".to_owned(),
        brief: String::new(),
        repo_path: fixture
            .dir
            .path()
            .join("repo")
            .to_string_lossy()
            .into_owned(),
        agents: vec![NewAgent {
            about: String::new(),
            name: "worker".to_owned(),
            role: "the worker".to_owned(),
            provider: ProviderId::from(P_FAKE),
            model: None,
            effort: None,
            prompt: String::new(),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }],
        base_branch: None,
        settings: Default::default(),
        moderator: Some(moderator_of(P_FAKE)),
    };
    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id.clone();
    eventually(&sink, "the worker is idle", async || {
        get_room_with(&core, room.clone())
            .await
            .unwrap()
            .members
            .iter()
            .any(|member| member.name == "worker" && member.state == MemberState::Idle)
    })
    .await;
    let error = delete_room_with(&core, room.clone()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert!(error.message.contains("running"), "{}", error.message);
    // No forget ran: a forget would shut the actor down and revoke its
    // token. The token of the worker still works, and a turn still runs.
    let worker = snapshot
        .members
        .iter()
        .find(|member| member.name == "worker")
        .unwrap()
        .id
        .clone();
    let url = fake.launches(&worker).pop().unwrap().bus_url;
    assert!(core.bus().unwrap().resolve(&url).is_some());
    let draft = MessageDraft {
        to: vec!["worker".to_owned()],
        body: "One more task.".to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    let seq = post_message_with(&core, room.clone(), draft)
        .await
        .unwrap()
        .seq;
    eventually(&sink, "the turn of the worker ends", async || {
        core.store()
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .any(|delivery| delivery.state == DeliveryState::Done)
    })
    .await;
    assert!(core.bus().unwrap().resolve(&url).is_some());
    set_room_state_with(&core, room.clone(), RoomAction::Close)
        .await
        .unwrap();
    delete_room_with(&core, room.clone()).await.unwrap();
    assert_eq!(core.store().room(&room).await.unwrap(), None);
    shut_down(&core).await;
}

/// A drop of the export future at any point (as a quit of the app during an
/// export) leaves no temporary file, and a file at the target only when it
/// is whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_export_leaves_no_temporary_file() {
    let fixture = Fixture::new().await;
    let sink = Arc::new(Sink::default());
    let core = fixture.start(&sink).await;
    let room = RoomId::from(ROOM);
    let base = fixture.out("x").parent().unwrap().join("drops");
    let mut dropped = 0;
    let mut folders = Vec::new();
    for step in 0..150_u64 {
        let folder = base.join(step.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        let target = folder.join("room.json");
        let export = export_room_to(&core, room.clone(), ExportFormat::Json, &target);
        if tokio::time::timeout(Duration::from_micros(step * 150), export)
            .await
            .is_err()
        {
            dropped += 1;
        }
        folders.push(folder);
    }
    assert!(dropped > 0, "no export was dropped");
    // The file operations that a dropped future started end in the
    // blocking pool.
    tokio::time::sleep(Duration::from_millis(500)).await;
    for folder in &folders {
        let names = listing(folder);
        assert!(
            names.is_empty() || names == ["room.json"],
            "{}: {names:?}",
            folder.display()
        );
        if !names.is_empty() {
            let text = std::fs::read_to_string(folder.join("room.json")).unwrap();
            serde_json::from_str::<Value>(&text).expect("a file at the target is whole");
        }
    }
    shut_down(&core).await;
}

/// The command waits until no child process of a member is live before the
/// hub deletes the rows. The stand-in child ends 500 ms after the start of
/// the delete, as the CLI of an aborted driver that ends late.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_room_waits_for_a_child_process_of_a_member() {
    use ai_chatrooms::cli_env::AgentEnv;
    use ai_chatrooms::process::{ChildSpec, GracefulSignal, ProcessSpawner};

    let fixture = Fixture::new().await;
    let order = Arc::new(OrderSink::default());
    let (core, _fake) = fixture
        .start_full(order.clone() as Arc<dyn EventSink>)
        .await;
    let room = RoomId::from(ROOM);
    let member = MemberId::from("m-impl");
    let processes = core.processes().unwrap().clone();
    let mut vars = BTreeMap::new();
    vars.insert("PATH".into(), "/usr/bin:/bin".into());
    let child = processes
        .spawn(ChildSpec {
            owner: member.as_str().to_owned(),
            program: platform::posix_tool("sleep").expect("the system has a sleep program"),
            args: vec![OsString::from("30")],
            env: Arc::new(AgentEnv::from_vars(vars)),
            extra_env: Vec::new(),
            cwd: std::env::temp_dir(),
            graceful: GracefulSignal::Term,
        })
        .await
        .unwrap();
    let bus = core.bus().unwrap().clone();
    let url = bus
        .issue(&MemberRef {
            member: member.clone(),
            room: room.clone(),
        })
        .unwrap();
    {
        let (bus, url, processes, member) =
            (bus.clone(), url.clone(), processes.clone(), member.clone());
        let check: DeleteCheck = Box::new(move || {
            let live = processes
                .live_children()
                .into_iter()
                .filter(|child| child.owner == member.as_str())
                .count();
            (live, bus.resolve(&url).is_some())
        });
        assert!(order.check.set(check).is_ok());
    }
    let mut control = child.control;
    let ender = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        control.stop(Duration::from_millis(200)).await
    });
    let started = std::time::Instant::now();
    delete_room_with(&core, room.clone()).await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(400));
    assert_eq!(
        *order.seen.lock().unwrap(),
        Some((0, false)),
        "at the delete of the hub: no live child process and no working token"
    );
    ender.await.unwrap();
    assert_eq!(core.store().room(&room).await.unwrap(), None);
    shut_down(&core).await;
}

// ---- the abort of `forget_room` with the real Claude driver ----

/// The output of `claude auth status --json` for a subscription login.
const AUTH_SUBSCRIPTION: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","subscriptionType":"<plan>","email":"fake.user@example.com"}"#;

fn fake_claude() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_cli/claude/claude")
}

/// The bus URL that the fake CLI read from its MCP configuration file
/// (the record line `MCP {...}`).
fn recorded_bus_url(record: &Path) -> Option<String> {
    let text = std::fs::read_to_string(record).ok()?;
    let line = text.lines().find(|line| line.starts_with("MCP "))?;
    let config: Value = serde_json::from_str(&line[4..]).ok()?;
    config["mcpServers"]
        .as_object()?
        .values()
        .find_map(|server| server["url"].as_str().map(str::to_owned))
}

/// The check that [`OrderSink`] runs at `room://deleted`.
type DeleteCheck = Box<dyn Fn() -> (usize, bool) + Send + Sync>;

/// A sink that runs a check at `room://deleted`: the hub emits it in its
/// own task right after the commit of the delete. The check sees what the
/// steps before the hub left.
#[derive(Default)]
struct OrderSink {
    inner: Sink,
    check: std::sync::OnceLock<DeleteCheck>,
    seen: Mutex<Option<(usize, bool)>>,
}

impl EventSink for OrderSink {
    fn emit(&self, event: UiEvent) {
        if matches!(event, UiEvent::RoomDeleted(_))
            && let Some(check) = self.check.get()
        {
            *self.seen.lock().unwrap() = Some(check());
        }
        self.inner.emit(event);
    }
}

/// Delete room right after Close, while the actor of the agent still stops
/// its CLI. The supervisor limit `shutdown` is zero, so `forget_room`
/// aborts each task that is left at once. After the delete, no child
/// process of the member is live and its bus token does not work (the
/// review of PR #342). Both hold already when the hub deletes the rows:
/// `forget_room`, the revoke and the wait come before the hub.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_aborted_actor_leaves_no_working_token_and_no_child_process() {
    use ai_chatrooms::drivers::claude::factory::{PROVIDER_ID, new_factory_with_limits};

    let dir = tempfile::tempdir().unwrap();
    let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let record = root.join("record.txt");
    let mut env = BTreeMap::new();
    for (name, value) in [
        ("PATH", OsString::from("/usr/bin:/bin")),
        ("FAKE_CLAUDE_SCENARIO", OsString::from("normal")),
        ("FAKE_CLAUDE_RECORD", record.clone().into()),
        ("FAKE_CLAUDE_AUTH_JSON", OsString::from(AUTH_SUBSCRIPTION)),
        ("FAKE_CLAUDE_AUTH_CODE", OsString::from("0")),
    ] {
        env.insert(OsString::from(name), value);
    }
    // The moderator runs on a `FakeProvider`, not on the fake CLI: it writes
    // nothing to the record, so the first `MCP` line of the record is the one
    // of the reviewer (review of PR #419, P2-1).
    let moderator = ProviderId::from(P_FAKE);
    let options = ProviderOptions {
        probe: Probe::Given(env),
        cli_paths: BTreeMap::from([
            (ProviderId::from(PROVIDER_ID), fake_claude()),
            (moderator.clone(), PathBuf::from("/nonexistent/fake-cli")),
        ]),
        check_cli: false,
        catalog: ai_chatrooms::cli_env::test_catalog(std::slice::from_ref(&moderator)),
    };
    let (moderator_factory, _moderator) = FakeProvider::new(P_FAKE);
    let factory = new_factory_with_limits(
        ai_chatrooms::catalog::builtin_entry(PROVIDER_ID).unwrap(),
        ai_chatrooms::drivers::claude::driver::Limits::default(),
    );
    let order = Arc::new(OrderSink::default());
    let limits = Limits {
        shutdown: Duration::ZERO,
        ..Limits::default()
    };
    let config = CoreConfig::new(
        "test",
        "0",
        root.join("data"),
        vec![
            factory as Arc<dyn DriverFactory>,
            moderator_factory as Arc<dyn DriverFactory>,
        ],
        order.clone() as Arc<dyn EventSink>,
        options,
    )
    .with_supervisor(SupervisorOptions::new(Arc::new(TokioClock::new()), limits));
    let core = Core::start_with(config).await.unwrap();

    let spec = NewRoom {
        full_auto: false,
        name: "abort".to_owned(),
        brief: String::new(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: vec![NewAgent {
            about: String::new(),
            name: "reviewer".to_owned(),
            role: "the reviewer".to_owned(),
            provider: ProviderId::from(PROVIDER_ID),
            model: None,
            effort: None,
            prompt: String::new(),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }],
        base_branch: None,
        settings: Default::default(),
        moderator: Some(moderator_of(P_FAKE)),
    };
    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id.clone();
    let member = snapshot
        .members
        .iter()
        .find(|member| member.name == "reviewer")
        .unwrap()
        .id
        .clone();
    let processes = core.processes().unwrap().clone();
    let owned = |member: &MemberId| {
        processes
            .live_children()
            .into_iter()
            .filter(|child| child.owner == member.as_str())
            .count()
    };
    eventually(
        &order.inner,
        "the reviewer is idle with a live CLI",
        async || {
            let idle = get_room_with(&core, room.clone())
                .await
                .unwrap()
                .members
                .iter()
                .any(|view| view.id == member && view.state == MemberState::Idle);
            idle && owned(&member) == 1 && recorded_bus_url(&record).is_some()
        },
    )
    .await;
    let url = BusUrl::new(recorded_bus_url(&record).unwrap());
    let bus = core.bus().unwrap().clone();
    assert!(bus.resolve(&url).is_some(), "the token of the agent works");
    {
        let (bus, url, processes, member) =
            (bus.clone(), url.clone(), processes.clone(), member.clone());
        let check: DeleteCheck = Box::new(move || {
            let live = processes
                .live_children()
                .into_iter()
                .filter(|child| child.owner == member.as_str())
                .count();
            (live, bus.resolve(&url).is_some())
        });
        assert!(order.check.set(check).is_ok());
    }

    set_room_state_with(&core, room.clone(), RoomAction::Close)
        .await
        .unwrap();
    tokio::time::timeout(WAIT, delete_room_with(&core, room.clone()))
        .await
        .expect("the delete returns")
        .unwrap();

    assert_eq!(
        *order.seen.lock().unwrap(),
        Some((0, false)),
        "at the delete of the hub: no live child process and no working token"
    );
    assert_eq!(owned(&member), 0, "no child process of the member is live");
    assert!(bus.resolve(&url).is_none(), "the token does not work");
    assert!(
        call_over_http(url.expose(), "send", json!({"to": ["human"], "body": "x"}))
            .await
            .is_err()
    );
    assert_eq!(core.store().room(&room).await.unwrap(), None);
    shut_down(&core).await;
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("no task of the core is left");
    assert!(processes.live_children().is_empty());
}

/// M5 (`docs/design-m5.md`, section 13.1): each room has a moderator, on
/// `provider`.
fn moderator_of(provider: &str) -> ai_chatrooms::model::NewModerator {
    ai_chatrooms::model::NewModerator {
        name: "moderator".to_owned(),
        settings: ai_chatrooms::model::ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from(provider),
            model: None,
            effort: None,
            prompt: String::new(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

// ---- M5: the export of a moderated room (`docs/design-m5.md`, section 12.1) ----

mod m5 {
    //! Issue 5.3: the export of the rows of M5. Two tests run the real hub
    //! task on a temporary database with a manual wall clock and play the
    //! supervisor (as `tests/hub_gate.rs`): a moderated room with each gate
    //! decision and each state of the gate, and a room of an earlier version
    //! at its first start on M5. A third test runs the core with a fake
    //! provider whose agents and moderator use the real bus over HTTP, and
    //! searches the export for a member token.

    use super::*;

    use ai_chatrooms::clock::{SystemClock, WallClock};
    use ai_chatrooms::drivers::fake::{FakeBus, FakeScript, FakeStep, FakeTurn};
    use ai_chatrooms::export::{Header, render_room};
    use ai_chatrooms::hub::{HubHandle, HubOptions, PostOrigin, SupervisorLink, spawn_hub_with};
    use ai_chatrooms::model::{
        DecisionDraft, InputId, Member, MemberKind, MemberStatus, MessageKind, ModeratorSettings,
        NewModerator, Room, RoomSettings, RoutingState, Seq, UnixMillis,
    };
    use ai_chatrooms::store::HubWriter;
    use common::HttpFakeBus;
    use tokio::sync::watch;
    use tokio::task::JoinHandle;

    /// The time limit of the gate in the default settings, in milliseconds.
    const TIME_LIMIT: UnixMillis = 300_000;

    /// A wall clock that moves only when the test moves it.
    struct ManualClock {
        now: watch::Sender<UnixMillis>,
    }

    impl WallClock for ManualClock {
        fn now(&self) -> UnixMillis {
            *self.now.borrow()
        }

        fn sleep_until(
            &self,
            at: UnixMillis,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
            let mut now = self.now.subscribe();
            Box::pin(async move {
                let _ = now.wait_for(|now| *now >= at).await;
            })
        }
    }

    /// The tests play the supervisor: no signal needs an answer.
    struct NoLink;

    impl SupervisorLink for NoLink {
        fn member_added(&self, _member: MemberId) {}
        fn wake(&self, _member: MemberId) {}
        fn stop_member(&self, _member: MemberId, _end_session: bool) {}
    }

    fn prompt_of(name: &str) -> String {
        format!("The prompt of {name}: keep the ```tests``` green.")
    }

    fn agent(name: &str) -> NewAgent {
        NewAgent {
            about: String::new(),
            name: name.to_owned(),
            role: "implementer".to_owned(),
            provider: ProviderId::from(P_FAKE),
            model: None,
            effort: None,
            prompt: prompt_of(name),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }
    }

    fn moderator(prompt: &str) -> NewModerator {
        NewModerator {
            name: "lead".to_owned(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(P_FAKE),
                model: None,
                effort: None,
                prompt: prompt.to_owned(),
                context_policy: None,
                compact_threshold: None,
            },
        }
    }

    fn spec(dir: &Path, agents: Vec<NewAgent>, moderator: Option<NewModerator>) -> NewRoom {
        NewRoom {
            full_auto: false,
            name: "Gate room".to_owned(),
            brief: String::new(),
            repo_path: dir.to_string_lossy().into_owned(),
            base_branch: None,
            // A depth cap of 1: a message of a turn with a decision notice
            // (depth 1) as input is capped.
            settings: RoomSettings {
                depth_cap: Some(1),
                duplicate_window_secs: 0,
                waiting_per_agent: Some(50),
                ..RoomSettings::default()
            },
            agents,
            moderator,
        }
    }

    fn draft(to: &[&str], body: &str) -> MessageDraft {
        MessageDraft {
            to: to.iter().map(|name| (*name).to_owned()).collect(),
            body: body.to_owned(),
            kind: None,
            reply_to: None,
            urgent: false,
        }
    }

    /// The real hub task on a temporary database.
    struct Gate {
        _dir: tempfile::TempDir,
        store: Store,
        clock: Arc<ManualClock>,
        hub: HubHandle,
        _task: JoinHandle<()>,
        room: Room,
    }

    impl Gate {
        async fn open(dir: &Path, clock: &Arc<ManualClock>) -> Store {
            Store::open_with_clock(
                &dir.join(DATABASE_FILE),
                Arc::clone(clock) as Arc<dyn WallClock>,
            )
            .await
            .unwrap()
        }

        fn spawn(
            store: &Store,
            clock: &Arc<ManualClock>,
            writer: HubWriter,
        ) -> (HubHandle, JoinHandle<()>) {
            spawn_hub_with(
                writer,
                store.clone(),
                Arc::new(NoLink),
                Arc::new(ai_chatrooms::events::RecordingSink::new()),
                HubOptions {
                    clock: Arc::clone(clock) as Arc<dyn WallClock>,
                },
            )
        }

        fn clock() -> Arc<ManualClock> {
            Arc::new(ManualClock {
                now: watch::Sender::new(SystemClock.now()),
            })
        }

        /// A running moderated room with the agents `a`, `b` and `c`.
        async fn moderated() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let clock = Self::clock();
            let store = Self::open(dir.path(), &clock).await;
            let writer = store.take_hub_writer().unwrap();
            let (hub, task) = Self::spawn(&store, &clock, writer);
            let agents = ["a", "b", "c"].map(agent).to_vec();
            let snapshot = hub
                .create_room(spec(
                    dir.path(),
                    agents,
                    Some(moderator(&prompt_of("lead"))),
                ))
                .await
                .unwrap();
            let room = store.room(&snapshot.room.id).await.unwrap().unwrap();
            for member in store.members(&room.id).await.unwrap() {
                if member.kind == MemberKind::Agent {
                    hub.set_member_status(member.id, MemberStatus::new(MemberState::Idle))
                        .await
                        .unwrap();
                }
            }
            Self {
                _dir: dir,
                store,
                clock,
                hub,
                _task: task,
                room,
            }
        }

        async fn member(&self, name: &str) -> Member {
            self.store
                .members(&self.room.id)
                .await
                .unwrap()
                .into_iter()
                .find(|member| member.name == name)
                .unwrap()
        }

        async fn post(&self, from: &str, draft: MessageDraft) -> ai_chatrooms::model::PostReceipt {
            let origin = if from == "human" {
                PostOrigin::Human {
                    room: self.room.id.clone(),
                }
            } else {
                PostOrigin::Member(self.member(from).await.id)
            };
            self.hub.post(origin, draft).await.unwrap()
        }

        /// A message of `a` to `b` that waits at the gate.
        async fn gated(&self, body: &str) -> Seq {
            let receipt = self.post("a", draft(&["b"], body)).await;
            assert!(receipt.waiting.is_some(), "{receipt:?}");
            receipt.seq
        }

        async fn decide(&self, by: &str, seq: Seq, decision: DecisionDraft) -> Option<Seq> {
            let origin = if by == "human" {
                PostOrigin::Human {
                    room: self.room.id.clone(),
                }
            } else {
                PostOrigin::Member(self.member(by).await.id)
            };
            self.hub
                .decide(origin, self.room.id.clone(), seq, decision)
                .await
                .unwrap()
                .notice_seq
        }

        async fn state(&self, seq: Seq) -> RoutingState {
            self.store
                .messages(&self.room.id, Some(seq - 1), 1, None)
                .await
                .unwrap()
                .remove(0)
                .routing_state
        }

        async fn render(&self, format: ExportFormat) -> String {
            let header = Header {
                app_version: "9.8.7".to_owned(),
                exported_at: self.clock.now(),
            };
            render_room(&self.store, &self.room.id, format, &header)
                .await
                .unwrap()
        }
    }

    /// The text from the heading of message `seq` to the next heading.
    fn block_of(text: &str, seq: Seq) -> &str {
        let start = text
            .find(&format!("\n### #{seq} "))
            .unwrap_or_else(|| panic!("no message #{seq}"))
            + 1;
        let end = text[start + 4..]
            .find("\n### ")
            .map_or(text.len(), |end| start + 4 + end);
        &text[start..end]
    }

    fn redirect(to: &[&str], reason: Option<&str>) -> DecisionDraft {
        DecisionDraft::Redirect {
            to: to.iter().map(|name| (*name).to_owned()).collect(),
            reason: reason.map(str::to_owned),
        }
    }

    fn refuse(reason: Option<&str>) -> DecisionDraft {
        DecisionDraft::Refuse {
            reason: reason.map(str::to_owned),
        }
    }

    /// A moderated room with each gate decision of the moderator and of the
    /// human, a message in each state of the gate, and a replace of the
    /// moderator. A reader of the Markdown file follows each decision with no
    /// app; the JSON file has the same facts as data.
    #[tokio::test]
    async fn the_export_of_a_moderated_room_shows_each_gate_state_and_decision() {
        let g = Gate::moderated().await;
        let start = g.post("human", draft(&["a"], "start the work")).await.seq;
        let allowed = g.gated("allowed body").await;
        assert_eq!(g.decide("lead", allowed, DecisionDraft::Allow).await, None);
        let redirected = g.gated("redirected body").await;
        let redirect_notice = g
            .decide("lead", redirected, redirect(&["c"], Some("c owns billing")))
            .await
            .unwrap();
        let refused = g.gated("refused body, only the human reads it").await;
        let refuse_notice = g
            .decide("lead", refused, refuse(Some("out of scope")))
            .await
            .unwrap();
        // A replace of the moderator, with a new prompt. It comes before the
        // time limit: a replace gives each message in `needs_human` to the
        // new moderator again (section 13.4).
        g.hub
            .set_moderator(g.room.id.clone(), moderator("The new prompt of lead."))
            .await
            .unwrap();
        let lead = g.member("lead").await;
        // Three messages pass the time limit and ask for the human.
        let timed_out = [
            g.gated("the human sends it on").await,
            g.gated("the human dismisses it").await,
            g.gated("it still waits for the human").await,
        ];
        g.clock.now.send_modify(|now| *now += TIME_LIMIT + 1);
        for _ in 0..500 {
            let mut done = true;
            for seq in timed_out {
                done &= g.state(seq).await == RoutingState::NeedsHuman;
            }
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for seq in timed_out {
            assert_eq!(g.state(seq).await, RoutingState::NeedsHuman, "#{seq}");
        }
        let human_redirect_notice = g
            .decide("human", timed_out[0], redirect(&["c"], None))
            .await
            .unwrap();
        let human_refuse_notice = g.decide("human", timed_out[1], refuse(None)).await.unwrap();
        let waiting = g.gated("it waits for lead").await;
        // A turn of `a` with its decision notices (depth 1) as input: a
        // message of that turn has depth 2, and the cap (1) holds it.
        let a = g.member("a").await.id;
        g.hub
            .claim_deliveries(a, InputId::from("input-of-a"))
            .await
            .unwrap();
        let mut reply = draft(&["b"], "a reply over the cap");
        reply.reply_to = Some(refuse_notice);
        let capped = g.post("a", reply).await.seq;
        let mut note = draft(&[], "a note for the log");
        note.kind = Some(MessageKind::Fyi);
        let stored = g.post("a", note).await.seq;

        let text = g.render(ExportFormat::Markdown).await;
        assert!(text.contains(&format!(
            "> **Warning.** {}\n",
            ai_chatrooms::export::EXPORT_WARNING
        )));
        assert!(text.contains("version 2."));
        assert!(text.contains("- Moderator: \"lead\"\n"), "{text}");
        let prompts = &text[text.find("## Prompts").unwrap()..text.find("## Timeline").unwrap()];
        assert!(
            prompts.contains("### \"lead\"\n\n```\nThe new prompt of lead.\n```\n"),
            "{prompts}"
        );
        for name in ["a", "b", "c"] {
            assert!(
                prompts.contains(&format!(
                    "### \"{name}\"\n\n````\n{}\n````\n",
                    prompt_of(name)
                )),
                "{prompts}"
            );
        }
        assert!(block_of(&text, start).contains("routing addressed*"));
        let decided = [
            (
                allowed,
                "routing routed",
                "gate decision by \"lead\": allow to \"b\" (".to_owned(),
            ),
            (
                redirected,
                "routing routed",
                format!(
                    "gate decision by \"lead\": redirect to \"c\", reason \"c owns billing\", decision notice #{redirect_notice} ("
                ),
            ),
            (
                refused,
                "routing dismissed",
                format!(
                    "gate decision by \"lead\": refuse, reason \"out of scope\", decision notice #{refuse_notice} ("
                ),
            ),
            (
                timed_out[0],
                "routing routed",
                format!(
                    "gate decision by \"human\": redirect to \"c\", no reason, decision notice #{human_redirect_notice} ("
                ),
            ),
            (
                timed_out[1],
                "routing dismissed",
                format!(
                    "gate decision by \"human\": refuse, no reason, decision notice #{human_refuse_notice} ("
                ),
            ),
        ];
        for (seq, state, line) in &decided {
            let block = block_of(&text, *seq);
            assert!(block.contains(state), "#{seq}: {block}");
            assert!(
                block.contains(&format!("*#{seq} {line}")),
                "#{seq}: {block}"
            );
        }
        // The body of the refused message is in the file.
        assert!(block_of(&text, refused).contains("refused body, only the human reads it"));
        // Each decision notice: from the decider to the sender, with the
        // text of the hub.
        for (notice, from, on, text_part) in [
            (
                redirect_notice,
                "lead",
                redirected,
                "Reason: c owns billing",
            ),
            (
                refuse_notice,
                "lead",
                refused,
                "was not delivered. Reason: out of scope",
            ),
            (
                human_redirect_notice,
                "human",
                timed_out[0],
                "The human sent your message",
            ),
            (
                human_refuse_notice,
                "human",
                timed_out[1],
                "The human dismissed your message",
            ),
        ] {
            let block = block_of(&text, notice);
            assert!(
                block.starts_with(&format!("### #{notice} \"{from}\" to \"a\" (decision)\n")),
                "{block}"
            );
            assert!(
                block.contains(&format!("decision notice on #{on}")),
                "{block}"
            );
            assert!(block.contains(text_part), "{block}");
        }
        for (seq, state) in [
            (
                timed_out[2],
                "routing needs_human (waiting for a decision: the human is asked)",
            ),
            (waiting, "routing needs_routing (waiting for the moderator)"),
            (capped, "routing capped (held by the depth cap)"),
            (stored, "routing stored_only (stored only: no agent got it)"),
        ] {
            let block = block_of(&text, seq);
            assert!(block.contains(state), "#{seq}: {block}");
            assert!(!block.contains("decision by"), "#{seq}: {block}");
        }
        assert!(text.contains(&format!(
            "room event: routing\\_escalated, seq {}",
            timed_out[2]
        )));
        assert!(
            text.contains("room event: moderator\\_set, member \"lead\", replaced true. The moderator was replaced:"),
            "{text}"
        );

        let json: Value = serde_json::from_str(&g.render(ExportFormat::Json).await).unwrap();
        assert_eq!(json["version"], 2);
        let members = json["members"].as_array().unwrap();
        let row = |name: &str| {
            members
                .iter()
                .find(|row| row["name"] == name)
                .unwrap()
                .clone()
        };
        assert_eq!(row("lead")["prompt"], "The new prompt of lead.");
        assert_eq!(row("lead")["isModerator"], true);
        assert_eq!(row("lead")["permissionPreset"], "ask");
        assert_eq!(row("b")["prompt"], prompt_of("b"));
        assert_eq!(row("human")["prompt"], Value::Null);
        let decisions: Vec<(i64, String, String, Value, Value, Value)> = json["routingDecisions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["seq"].as_i64().unwrap(),
                    row["decidedBy"].as_str().unwrap().to_owned(),
                    row["action"].as_str().unwrap().to_owned(),
                    row["to"].clone(),
                    row["note"].clone(),
                    row["noticeSeq"].clone(),
                )
            })
            .collect();
        let s = |text: &str| text.to_owned();
        assert_eq!(
            decisions,
            [
                (
                    allowed,
                    s("lead"),
                    s("allow"),
                    json!(["b"]),
                    Value::Null,
                    Value::Null
                ),
                (
                    redirected,
                    s("lead"),
                    s("redirect"),
                    json!(["c"]),
                    json!("c owns billing"),
                    json!(redirect_notice)
                ),
                (
                    refused,
                    s("lead"),
                    s("refuse"),
                    json!([]),
                    json!("out of scope"),
                    json!(refuse_notice)
                ),
                (
                    timed_out[0],
                    s("human"),
                    s("redirect"),
                    json!(["c"]),
                    Value::Null,
                    json!(human_redirect_notice)
                ),
                (
                    timed_out[1],
                    s("human"),
                    s("refuse"),
                    json!([]),
                    Value::Null,
                    json!(human_refuse_notice)
                ),
            ]
        );
        let messages = json["messages"].as_array().unwrap();
        let message = |seq: Seq| {
            messages
                .iter()
                .find(|row| row["seq"] == seq)
                .unwrap()
                .clone()
        };
        assert_eq!(message(refuse_notice)["kind"], "decision");
        assert_eq!(message(refuse_notice)["from"], "lead");
        assert_eq!(message(refuse_notice)["to"], json!(["a"]));
        assert_eq!(message(refuse_notice)["replyTo"], refused);
        assert_eq!(
            message(refused)["body"],
            "refused body, only the human reads it"
        );
        for (seq, state) in [
            (timed_out[2], "needs_human"),
            (waiting, "needs_routing"),
            (capped, "capped"),
            (stored, "stored_only"),
        ] {
            assert_eq!(message(seq)["routingState"], state, "#{seq}");
        }
        assert!(
            json["roomEvents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["kind"]
                    == json!({ "type": "moderator_set", "member": lead.id.as_str(), "replaced": true }))
        );
    }

    /// A room of M4 with a moderator of M2 (with a worktree) and messages of
    /// the human that waited for it, at its first start on M5
    /// (`docs/design-m5.md`, sections 13.6 and 13.8). The export shows the
    /// replaced moderator with its earlier worktree and branch, the preset
    /// Ask and its new `joined_seq`, the room event, and each converted
    /// message of the human as a normal message with no decision.
    #[tokio::test]
    async fn the_export_of_a_room_of_an_earlier_version_is_truthful() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Gate::clock();
        let store = Gate::open(dir.path(), &clock).await;
        let mut writer = store.take_hub_writer().unwrap();
        let mut lead = agent("lead");
        lead.is_moderator = true;
        lead.worktree = true;
        let room = common::earlier::earlier_room(
            &mut writer,
            spec(dir.path(), vec![lead, agent("a")], None),
            clock.now(),
        )
        .await;
        let human_task =
            common::earlier::earlier_post(&mut writer, &store, &room.id, "human", &[], "a task")
                .await;
        let agent_task = common::earlier::earlier_post(
            &mut writer,
            &store,
            &room.id,
            "a",
            &[],
            "who takes this",
        )
        .await;
        let old = store
            .members(&room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == "lead")
            .unwrap();
        assert!(old.worktree_path.is_some() && old.branch.is_some());
        writer.recover().await.unwrap();
        let (hub, _task) = Gate::spawn(&store, &clock, writer);
        hub.ready().await.unwrap();
        let g = Gate {
            _dir: dir,
            store,
            clock,
            hub,
            _task,
            room,
        };
        let new = g.member("lead").await;
        assert_eq!(new.replace_count, 1);
        assert_ne!(new.joined_seq, old.joined_seq);

        let json: Value = serde_json::from_str(&g.render(ExportFormat::Json).await).unwrap();
        let members = json["members"].as_array().unwrap();
        let row = members.iter().find(|row| row["name"] == "lead").unwrap();
        assert_eq!(row["isModerator"], true);
        assert_eq!(row["permissionPreset"], "ask");
        assert_eq!(row["worktreePath"], json!(old.worktree_path));
        assert_eq!(row["branch"], json!(old.branch));
        assert_eq!(row["joinedSeq"], new.joined_seq);
        assert_eq!(row["prompt"], prompt_of("lead"));
        assert!(
            json["roomEvents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["kind"]
                    == json!({
                        "type": "earlier_moderator_replaced",
                        "member": old.id.as_str(),
                        "worktreePath": old.worktree_path,
                        "branch": old.branch,
                    }))
        );
        let messages = json["messages"].as_array().unwrap();
        let message = |seq: Seq| {
            messages
                .iter()
                .find(|row| row["seq"] == seq)
                .unwrap()
                .clone()
        };
        assert_eq!(message(human_task)["routingState"], "addressed");
        assert_eq!(message(agent_task)["routingState"], "needs_routing");
        assert_eq!(json["routingDecisions"], json!([]));

        let text = g.render(ExportFormat::Markdown).await;
        assert!(text.contains("- Moderator: \"lead\"\n"));
        let event = text
            .lines()
            .find(|line| line.contains("room event: earlier\\_moderator\\_replaced"))
            .unwrap();
        assert!(event.contains("member \"lead\""), "{event}");
        assert!(
            event.contains(&format!("branch \"{}\"", old.branch.as_deref().unwrap())),
            "{event}"
        );
        assert!(event.contains("worktreePath \""), "{event}");
        assert!(
            event.contains("The app replaced the moderator of an earlier version: \"lead\" runs in a new session, with no worktree, on the preset ask. Its earlier worktree and branch stay on disk."),
            "{event}"
        );
        let human = block_of(&text, human_task);
        assert!(human.contains("routing addressed*"), "{human}");
        assert!(!human.contains("decision by"), "{human}");
        assert!(block_of(&text, agent_task).contains("(waiting for the moderator)"));
    }

    /// The core with a fake provider whose agents and moderator call the real
    /// bus over HTTP: the agent `impl` sends to `review`, the moderator
    /// allows it with the bus tool `allow`, and `review` gets it. The export
    /// of the room holds the tool calls, and no member token: no bus URL of
    /// a call, and no run of 64 hex characters (the form of a token).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_export_of_a_room_that_used_the_bus_holds_no_token() {
        let dir = tempfile::tempdir().unwrap();
        let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
        let data = root.join("data");
        let repo = root.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let bus = Arc::new(HttpFakeBus::default());
        let (provider, control) = FakeProvider::new(P_FAKE);
        control.bus(bus.clone() as Arc<dyn FakeBus>);
        control.script_for_text(
            &prompt_of("impl"),
            FakeScript {
                first_turn: FakeTurn::new(vec![FakeStep::Send {
                    to: vec!["review".to_owned()],
                    body: "Please review the invoice fix.".to_owned(),
                    kind: None,
                }]),
                ..FakeScript::default()
            },
        );
        let sink = Arc::new(Sink::default());
        let config = CoreConfig::new(
            "test",
            "9.8.7",
            &data,
            vec![provider as Arc<dyn DriverFactory>],
            sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(P_FAKE)]),
        );
        let core = Core::start_with(config).await.unwrap();
        control.hold_core_token(core.weak_token());
        let mut spec = spec(&repo, vec![agent("impl"), agent("review")], None);
        spec.settings = RoomSettings::default();
        spec.moderator = Some(moderator(&prompt_of("lead")));
        let room = create_room_with(&core, spec).await.unwrap().room.id;
        post_message_with(
            &core,
            room.clone(),
            draft(&["impl"], "Fix the invoice export."),
        )
        .await
        .unwrap();
        eventually(
            &sink,
            "review ends a turn on the allowed message",
            async || {
                let messages = core.store().messages(&room, None, 100, None).await.unwrap();
                let Some(sent) = messages
                    .iter()
                    .find(|message| message.body == "Please review the invoice fix.")
                else {
                    return false;
                };
                sent.routing_state == RoutingState::Routed
                    && core
                        .store()
                        .deliveries(&room, sent.seq)
                        .await
                        .unwrap()
                        .iter()
                        .any(|delivery| {
                            !delivery.needs_routing && delivery.state == DeliveryState::Done
                        })
            },
        )
        .await;
        set_room_state_with(&core, room.clone(), RoomAction::Close)
            .await
            .unwrap();
        let calls = bus.calls();
        let tools: Vec<&str> = calls.iter().map(|(_, tool, _)| tool.as_str()).collect();
        assert!(
            tools.contains(&"send") && tools.contains(&"allow"),
            "{tools:?}"
        );
        assert!(
            calls.iter().all(|(_, _, outcome)| outcome.is_ok()),
            "{calls:?}"
        );
        let tokens: Vec<String> = calls
            .iter()
            .map(|(url, _, _)| url.rsplit('/').next().unwrap().to_owned())
            .collect();
        assert!(tokens.iter().all(|token| token.len() == 64), "{tokens:?}");

        for (name, format) in [
            ("bus.md", ExportFormat::Markdown),
            ("bus.json", ExportFormat::Json),
        ] {
            let path = root.join(name);
            export_room_to(&core, room.clone(), format, &path)
                .await
                .unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("Please review the invoice fix."));
            assert!(text.contains("allow"));
            for token in &tokens {
                assert!(
                    !text.contains(token.as_str()),
                    "{name} holds a member token"
                );
            }
            let mut run = 0;
            for c in text.chars() {
                run = if c.is_ascii_hexdigit() { run + 1 } else { 0 };
                assert!(run < 64, "{name} holds a run of 64 hex characters");
            }
            assert!(!text.contains("/mcp/"), "{name} holds a bus path");
        }
        let json: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("bus.json")).unwrap()).unwrap();
        assert_eq!(json["routingDecisions"][0]["action"], "allow");
        assert_eq!(json["routingDecisions"][0]["decidedBy"], "lead");
        shut_down(&core).await;
    }
}
