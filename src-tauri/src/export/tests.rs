//! Tests of the export writers (`docs/design-m4.md`, section 8.1), with
//! rows made in memory. `tests/export.rs` tests the reads, the file write and
//! the commands with a real store.

use serde_json::{Value, json};

use super::markdown::{fenced, inline};
use super::*;
use crate::model::{
    ContextPolicy, DEFAULT_COMPACT_THRESHOLD, DecisionAction, Effort, LaunchEnv, Member,
    MemberError, MemberErrorKind, MemberKind, MemberState, MemberStatus, Message, MessageKind,
    PermissionPreset, ProviderId, Room, RoomEvent, RoomEventKind, RoomState, RoutingDecision,
    RoutingState, SessionId, SessionRowId, TurnEventKind, TurnId, TurnState, TurnTrigger,
};
use crate::store::{TurnRow, TurnUsage};

/// A marker for each field that must never be in an export.
const SECRET_SESSION_ROW: &str = "marker-session-row-7f3a";
const SECRET_VENDOR: &str = "marker-vendor-session-91c2";
const SECRET_STATUS: &str = "marker-status-text-55d1";
const SECRET_APPROVAL_ID: &str = "marker-approval-id-2b8e";
const SECRET_INPUT_ID: &str = "marker-input-id-c04f";
const SECRET_PROMPT: &str = "marker-agent-prompt-6e19";

fn room() -> Room {
    Room {
        id: RoomId::from("room-1"),
        name: "Billing \"v2\"\nnext".to_owned(),
        brief: "Fix the invoice export.".to_owned(),
        repo_path: Some("/work/repo".to_owned()),
        state: RoomState::Closed,
        next_seq: 3,
        created_at: 951_782_400_000,
        base_branch: Some("main".to_owned()),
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

fn member(id: &str, name: &str, kind: MemberKind, joined: i64) -> Member {
    let mut status = MemberStatus::new(MemberState::Error);
    status.error = Some(MemberError {
        kind: MemberErrorKind::Other,
        message: SECRET_STATUS.to_owned(),
    });
    let agent = kind != MemberKind::Human;
    Member {
        id: MemberId::from(id),
        room_id: RoomId::from("room-1"),
        name: name.to_owned(),
        kind,
        role: if agent { "the *implementer*" } else { "" }.to_owned(),
        is_moderator: false,
        provider: agent.then(|| ProviderId::from("fake")),
        model: agent.then(|| "fake-model".to_owned()),
        effort: agent.then_some(Effort::Low),
        prompt: SECRET_PROMPT.to_owned(),
        permission_preset: agent.then_some(PermissionPreset::FullAuto),
        launch_env: LaunchEnv::Native,
        cwd: None,
        status,
        joined_seq: joined,
        removed_at: None,
        worktree_path: None,
        branch: None,
        catch_up: Default::default(),
        seen: Default::default(),
        context_policy: ContextPolicy::Compact,
        compact_threshold: DEFAULT_COMPACT_THRESHOLD,
        prompt_rev: 0,
        adopt_session: agent.then(|| SessionId::from(SECRET_VENDOR)),
        replace_count: 0,
        roster_at: 0,
    }
}

fn message(seq: i64, from: &str, to: &[&str], body: &str) -> Message {
    Message {
        room_id: RoomId::from("room-1"),
        seq,
        from: MemberId::from(from),
        to: to.iter().map(|id| MemberId::from(*id)).collect(),
        kind: MessageKind::Task,
        body: body.to_owned(),
        reply_to: None,
        depth: 0,
        urgent: seq == 2,
        routing_state: RoutingState::Addressed,
        sent_in_turn: None,
        created_at: 951_782_401_000,
    }
}

/// A room with the human, the agents `impl` and `review` and the removed
/// agent `old`, two messages, a decision and two room events.
fn export() -> RoomExport {
    let mut old = member("m-old", "old", MemberKind::Agent, 1);
    old.removed_at = Some(951_782_500_000);
    RoomExport {
        room: room(),
        members: vec![
            member("m-human", "human", MemberKind::Human, 0),
            member("m-impl", "impl", MemberKind::Agent, 0),
            member("m-review", "review", MemberKind::Agent, 0),
            old,
        ],
        messages: vec![
            message(
                1,
                "m-human",
                &["m-impl"],
                "Body with ``` three\nand ```` four.",
            ),
            message(2, "m-impl", &["m-human", "m-review"], "done"),
        ],
        decisions: vec![RoutingDecision {
            room_id: RoomId::from("room-1"),
            seq: 2,
            decided_by: MemberId::from("m-review"),
            action: DecisionAction::Route,
            to: vec![MemberId::from("m-human")],
            note: Some("check *this*".to_owned()),
            decided_at: 951_782_402_000,
            notice_seq: None,
        }],
        events: vec![
            RoomEvent {
                id: 1,
                room_id: RoomId::from("room-1"),
                at_seq: 0,
                kind: RoomEventKind::MemberLeft {
                    member: MemberId::from("m-old"),
                },
                created_at: 951_782_400_500,
            },
            RoomEvent {
                id: 2,
                room_id: RoomId::from("room-1"),
                at_seq: 2,
                kind: RoomEventKind::Closed,
                created_at: 951_782_403_000,
            },
        ],
    }
}

fn row(turn: &str, idx: u32, kind: TurnEventKind, payload: Value) -> TurnEventRow {
    TurnEventRow {
        turn: TurnId::from(turn),
        idx,
        kind,
        payload,
    }
}

fn turn(id: &str, member: &str, events: Vec<TurnEventRow>) -> TurnExport {
    TurnExport {
        turn: TurnRow {
            id: TurnId::from(id),
            member: MemberId::from(member),
            session: SessionRowId(SECRET_SESSION_ROW.to_owned()),
            trigger: TurnTrigger::Delivery,
            state: TurnState::Completed,
            input: format!("the input of {id}"),
            usage: Some(TurnUsage {
                context_tokens: 1200,
                context_window: Some(200_000),
                input_tokens: 30,
                output_tokens: 7,
            }),
            started_at: 951_782_401_500,
            ended_at: Some(951_782_401_900),
        },
        events,
    }
}

/// A turn with one row of each kind. The payloads hold the extra fields
/// that the supervisor writes (IDs), which the export leaves out.
fn turn_with_each_kind(id: &str, member: &str) -> TurnExport {
    turn(
        id,
        member,
        vec![
            row(
                id,
                0,
                TurnEventKind::Text,
                json!({ "text": "I read the file." }),
            ),
            row(
                id,
                1,
                TurnEventKind::ToolCall,
                json!({ "id": "call-1", "name": "Bash", "input": { "command": "echo ```` x" } }),
            ),
            row(
                id,
                2,
                TurnEventKind::ToolResult,
                json!({ "id": "call-1", "ok": false, "summary": "exit 1\nline two" }),
            ),
            row(
                id,
                3,
                TurnEventKind::Error,
                json!({ "message": "late", "kind": "other", "recoverable": true }),
            ),
            row(
                id,
                4,
                TurnEventKind::Permission,
                json!({ "approval": SECRET_APPROVAL_ID, "tool": "Write", "decision": "allowed", "by": "user" }),
            ),
            row(
                id,
                5,
                TurnEventKind::Steered,
                json!({ "inputId": SECRET_INPUT_ID, "text": "Stop and check the tests." }),
            ),
        ],
    )
}

fn header() -> Header {
    Header {
        app_version: "1.2.3".to_owned(),
        exported_at: 1_797_240_605_000,
    }
}

/// Renders an export with the turns in these pages.
fn render(format: ExportFormat, export: &RoomExport, pages: &[Vec<TurnExport>]) -> String {
    let mut writer = writer(format, export);
    let mut out = writer.head(export, &header());
    for page in pages {
        out.push_str(&writer.page(page));
    }
    out.push_str(&writer.tail());
    out
}

fn assert_no_secret(text: &str) {
    for marker in [
        SECRET_SESSION_ROW,
        SECRET_VENDOR,
        SECRET_STATUS,
        SECRET_APPROVAL_ID,
        SECRET_INPUT_ID,
        SECRET_PROMPT,
        "call-1",
    ] {
        assert!(!text.contains(marker), "{marker} is in the export");
    }
}

#[test]
fn utc_time_and_the_file_name() {
    assert_eq!(utc_time(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc_time(951_782_400_000), "2000-02-29T00:00:00Z");
    assert_eq!(utc_time(1_797_240_605_999), "2026-12-14T09:30:05Z");
    assert_eq!(utc_time(-1), "1969-12-31T23:59:59Z");
    assert_eq!(slug("Billing \"v2\"\nnext"), "billing-v2-next");
    assert_eq!(slug("  --  "), "room");
    assert_eq!(slug("ÄÖ"), "room");
    assert_eq!(slug(&"a".repeat(200)).len(), 60);
    assert_eq!(
        suggested_file_name("Billing room", ExportFormat::Markdown, 1_797_240_605_000),
        "billing-room-2026-12-14.md"
    );
    assert_eq!(
        suggested_file_name("x", ExportFormat::Json, 0),
        "x-1970-01-01.json"
    );
}

#[test]
fn each_fence_is_longer_than_the_longest_backtick_run() {
    assert_eq!(fenced("plain", ""), "```\nplain\n```\n");
    assert_eq!(fenced("a ``` b", "json"), "````json\na ``` b\n````\n");
    assert_eq!(
        fenced("a ``` b ```` c\n", ""),
        "`````\na ``` b ```` c\n`````\n"
    );
    assert_eq!(fenced("``````", ""), "```````\n``````\n```````\n");
}

#[test]
fn inline_text_makes_no_markdown() {
    assert_eq!(inline("a*b_c|d"), "a\\*b\\_c\\|d");
    assert_eq!(inline("\\\""), "\\\\\"");
    assert_eq!(inline("<b>[x](y)"), "\\<b\\>\\[x\\](y)");
}

#[test]
fn markdown_has_each_part_of_the_export() {
    let export = export();
    let pages = vec![vec![turn_with_each_kind("t1", "m-impl")]];
    let text = render(ExportFormat::Markdown, &export, &pages);
    // The heading: the quoted room name stays one line.
    assert!(
        text.starts_with("# Room \"Billing \\\\\"v2\\\\\"\\\\u{a}next\"\n"),
        "{text}"
    );
    assert!(text.contains(EXPORT_WARNING));
    assert!(text.contains("Format `aichatrooms.room-export`, version 1."));
    assert!(text.contains("1.2.3 at 2026-12-14T09:30:05Z"));
    assert!(text.contains("```\nFix the invoice export.\n```\n"));
    // The member table: a quoted, escaped role; the removed member.
    assert!(text.contains(
        "| \"impl\" | \"the \\*implementer\\*\" | agent | no | \"fake\" | \"fake-model\" | low | full_auto | - | - | #0 | - |"
    ));
    assert!(text.contains("| \"old\" |"));
    assert!(text.contains("| #1 | 2000-02-29T00:01:40Z |"));
    // The messages, with the fence rule on the body.
    assert!(text.contains("### #1 \"human\" to \"impl\" (task)\n"));
    assert!(text.contains("`````\nBody with ``` three\nand ```` four.\n`````\n"));
    assert!(text.contains("### #2 \"impl\" to \"human\", \"review\" (task)\n"));
    assert!(text.contains("depth 0, urgent, routing addressed"));
    // The decision and the events, each one italic line at its seq.
    assert!(text.contains(
        "*#2 decision by \"review\": route to \"human\", note \"check \\*this\\*\" (2000-02-29T00:00:02Z)*"
    ));
    assert!(text.contains("*#0 room event: member\\_left, member \"old\""));
    assert!(text.contains("*#2 room event: closed (2000-02-29T00:00:03Z)*"));
    let left = text.find("member\\_left").unwrap();
    let first = text.find("### #1").unwrap();
    let closed = text.find("room event: closed").unwrap();
    let second = text.find("### #2").unwrap();
    assert!(left < first && second < closed, "{text}");
    // The transcripts.
    assert!(text.contains("## Transcripts\n\n### \"impl\"\n\n#### Turn 1 (delivery, completed, 2000-02-29T00:00:01Z)\n"));
    assert!(text.contains(
        "*ended 2000-02-29T00:00:01Z; context 1200 tokens of 200000, input 30, output 7*"
    ));
    assert!(text.contains("Input:\n\n```\nthe input of t1\n```\n"));
    assert!(text.contains("Text:\n\n```\nI read the file.\n```\n"));
    assert!(text.contains(
        "Tool call \"Bash\":\n\n`````json\n{\n  \"command\": \"echo ```` x\"\n}\n`````\n"
    ));
    assert!(text.contains("Tool result (failed): \"exit 1\\\\u{a}line two\"\n"));
    assert!(text.contains("Error: \"late\"\n"));
    assert!(text.contains("Permission for \"Write\": \"allowed\", by \"user\"\n"));
    assert!(text.contains("Urgent message:\n\n```\nStop and check the tests.\n```\n"));
    // Each agent with no turn, also the removed one.
    assert!(text.contains("### \"review\"\n\n*No turns.*\n\n### \"old\"\n\n*No turns.*\n"));
    assert!(!text.contains("### \"human\""));
    assert_no_secret(&text);
}

#[test]
fn json_has_each_part_of_the_export() {
    let export = export();
    let pages = vec![vec![turn_with_each_kind("t1", "m-impl")]];
    let text = render(ExportFormat::Json, &export, &pages);
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["format"], "aichatrooms.room-export");
    assert_eq!(value["version"], 1);
    assert_eq!(value["appVersion"], "1.2.3");
    assert_eq!(value["exportedAt"], 1_797_240_605_000_i64);
    assert_eq!(value["room"]["name"], "Billing \"v2\"\nnext");
    assert_eq!(value["room"]["state"], "closed");
    assert_eq!(value["room"]["settings"]["depthCap"], 12);
    assert_eq!(value["members"].as_array().unwrap().len(), 4);
    let impl_member = &value["members"][1];
    assert_eq!(impl_member["name"], "impl");
    assert_eq!(impl_member["permissionPreset"], "full_auto");
    let keys: Vec<&String> = impl_member.as_object().unwrap().keys().collect();
    for forbidden in ["tokenHash", "adoptSession", "status", "prompt", "cwd"] {
        assert!(!keys.iter().any(|key| *key == forbidden), "{forbidden}");
    }
    assert_eq!(value["members"][3]["removedAt"], 951_782_500_000_i64);
    assert_eq!(value["messages"][1]["from"], "impl");
    assert_eq!(value["messages"][1]["to"], json!(["human", "review"]));
    assert_eq!(value["messages"][1]["urgent"], true);
    assert_eq!(
        value["messages"][0]["body"],
        "Body with ``` three\nand ```` four."
    );
    assert_eq!(value["routingDecisions"][0]["decidedBy"], "review");
    assert_eq!(value["roomEvents"][0]["kind"]["type"], "member_left");
    assert_eq!(value["roomEvents"][0]["kind"]["member"], "m-old");
    let transcripts = value["transcripts"].as_array().unwrap();
    let names: Vec<&str> = transcripts
        .iter()
        .map(|agent| agent["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["impl", "review", "old"]);
    assert_eq!(transcripts[1]["turns"], json!([]));
    let turn = &transcripts[0]["turns"][0];
    assert_eq!(turn["trigger"], "delivery");
    assert_eq!(turn["state"], "completed");
    assert_eq!(turn["input"], "the input of t1");
    assert_eq!(turn["usage"]["contextWindow"], 200_000);
    assert_eq!(
        turn["events"],
        json!([
            { "kind": "text", "text": "I read the file." },
            { "kind": "tool_call", "name": "Bash", "input": { "command": "echo ```` x" } },
            { "kind": "tool_result", "ok": false, "summary": "exit 1\nline two" },
            { "kind": "error", "message": "late" },
            { "kind": "permission", "tool": "Write", "decision": "allowed", "by": "user" },
            { "kind": "steered", "text": "Stop and check the tests." },
        ])
    );
    assert_no_secret(&text);
}

/// The turns of one agent can span pages, and an agent with no turn sits
/// between two agents with turns. The numbering goes on over the pages.
#[test]
fn pages_keep_the_agents_in_order_in_both_formats() {
    let export = export();
    let pages = vec![
        vec![turn("a1", "m-impl", vec![]), turn("a2", "m-impl", vec![])],
        vec![turn("a3", "m-impl", vec![])],
        Vec::new(),
        vec![
            // A member that joined after the read of the timeline.
            turn("x1", "m-late", vec![]),
            turn("o1", "m-old", vec![]),
        ],
    ];
    let markdown = render(ExportFormat::Markdown, &export, &pages);
    for number in 1..=3 {
        assert_eq!(
            markdown.matches(&format!("#### Turn {number} ")).count(),
            if number == 1 { 2 } else { 1 },
            "{markdown}"
        );
    }
    let review = markdown.find("### \"review\"\n\n*No turns.*").unwrap();
    assert!(markdown.find("the input of a3").unwrap() < review);
    assert!(review < markdown.find("the input of o1").unwrap());
    assert!(!markdown.contains("the input of x1"));

    let json: Value = serde_json::from_str(&render(ExportFormat::Json, &export, &pages)).unwrap();
    let inputs = |index: usize| -> Vec<String> {
        json["transcripts"][index]["turns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|turn| turn["input"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        inputs(0),
        ["the input of a1", "the input of a2", "the input of a3"]
    );
    assert!(inputs(1).is_empty());
    assert_eq!(inputs(2), ["the input of o1"]);
    assert_eq!(json["transcripts"].as_array().unwrap().len(), 3);
}

#[test]
fn an_empty_room_gives_a_valid_file_in_both_formats() {
    let export = RoomExport {
        room: room(),
        members: vec![member("m-human", "human", MemberKind::Human, 0)],
        messages: Vec::new(),
        decisions: Vec::new(),
        events: Vec::new(),
    };
    let markdown = render(ExportFormat::Markdown, &export, &[Vec::new()]);
    assert!(markdown.contains("## Timeline\n\n*No messages.*\n\n## Transcripts\n\n"));
    assert!(markdown.ends_with("## Transcripts\n\n"), "{markdown}");
    let json: Value =
        serde_json::from_str(&render(ExportFormat::Json, &export, &[Vec::new()])).unwrap();
    assert_eq!(json["messages"], json!([]));
    assert_eq!(json["transcripts"], json!([]));
}

/// A row whose payload lacks a field gives an empty field, never a panic.
#[test]
fn a_payload_with_no_field_gives_empty_fields() {
    let event = row("t", 0, TurnEventKind::ToolCall, json!({}));
    assert_eq!(
        Item::from_row(&event),
        Item::ToolCall {
            name: "",
            input: &Value::Null
        }
    );
    let event = row("t", 0, TurnEventKind::ToolResult, json!({ "ok": "yes" }));
    assert_eq!(
        Item::from_row(&event),
        Item::ToolResult {
            ok: None,
            summary: ""
        }
    );
}

/// A page that holds the `after` turn of its own read stops the export: a
/// fault of the keyset read must not write the same turns until the disk is
/// full.
#[test]
fn a_page_that_does_not_move_is_an_error() {
    let full: Vec<TurnExport> = (0..PAGE_TURNS)
        .map(|index| turn(&format!("t{index:03}"), "m-impl", Vec::new()))
        .collect();
    assert_eq!(next_page(&full, None).unwrap(), Some(TurnId::from("t099")));
    assert_eq!(
        next_page(&full[..10], Some(&TurnId::from("x"))).unwrap(),
        None
    );
    assert_eq!(next_page(&[], Some(&TurnId::from("x"))).unwrap(), None);
    for after in ["t000", "t050", "t099"] {
        assert!(matches!(
            next_page(&full, Some(&TurnId::from(after))),
            Err(ExportError::NoProgress(turn)) if turn.as_str() == after
        ));
    }
}
