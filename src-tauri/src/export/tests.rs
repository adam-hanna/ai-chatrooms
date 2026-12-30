//! Tests of the export writers (`docs/design-m4.md`, section 8.1; M5:
//! `docs/design-m5.md`, section 12.1), with rows made in memory. `tests/export.rs` tests the reads, the file write and
//! the commands with a real store.

use serde_json::{Value, json};

use super::markdown::{fenced, inline};
use super::*;
use crate::model::{
    ContextPolicy, ControlKind, DEFAULT_COMPACT_THRESHOLD, DecisionAction, Effort, LaunchEnv,
    Member, MemberError, MemberErrorKind, MemberKind, MemberState, MemberStatus, Message,
    MessageKind, PermissionPreset, ProviderId, Room, RoomEvent, RoomEventKind, RoomState,
    RoutingDecision, RoutingState, SessionId, SessionRowId, TurnEventKind, TurnId, TurnState,
    TurnTrigger,
};
use crate::store::{TurnRow, TurnUsage};

/// A marker for each field that must never be in an export.
const SECRET_SESSION_ROW: &str = "marker-session-row-7f3a";
const SECRET_VENDOR: &str = "marker-vendor-session-91c2";
const SECRET_STATUS: &str = "marker-status-text-55d1";
const SECRET_APPROVAL_ID: &str = "marker-approval-id-2b8e";
const SECRET_INPUT_ID: &str = "marker-input-id-c04f";

/// The prompt of an agent (M5: it is in the export, decision P19). It has a
/// run of three backticks, for the fence rule.
fn prompt_of(name: &str) -> String {
    format!("You are {name}.\n```\nrun the tests\n```")
}

fn room() -> Room {
    Room {
        full_auto: false,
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
        // Issue #428: a description with Markdown and a line break.
        about: if agent {
            format!("Writes *the* code.\n{name} | owns it.")
        } else {
            String::new()
        },
        id: MemberId::from(id),
        room_id: RoomId::from("room-1"),
        name: name.to_owned(),
        kind,
        role: if agent { "the *implementer*" } else { "" }.to_owned(),
        is_moderator: false,
        provider: agent.then(|| ProviderId::from("fake")),
        model: agent.then(|| "fake-model".to_owned()),
        effort: agent.then_some(Effort::Low),
        prompt: if agent {
            prompt_of(name)
        } else {
            String::new()
        },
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
    assert!(text.contains("Format `aichatrooms.room-export`, version 2."));
    // M5: the prompt of each agent, in a fenced block; none for the human.
    assert!(text.contains(&format!(
        "## Prompts\n\n### \"impl\"\n\n````\n{}\n````\n",
        prompt_of("impl")
    )));
    assert!(text.contains(&format!(
        "### \"old\"\n\n````\n{}\n````\n",
        prompt_of("old")
    )));
    assert!(
        !text[text.find("## Prompts").unwrap()..text.find("## Timeline").unwrap()]
            .contains("\"human\"")
    );
    // The facts of M5: no active moderator in this room, and the counts.
    assert!(text.contains(
        "- Moderator: none. From the gate notice in the timeline on (or from the start of the room when it has no gate notice), each message of an agent to another agent waits for the human.\n"
    ));
    assert!(text.contains("- Turns: 0, of them 0 turns of the moderator\n"));
    assert!(text.contains("routing timeout 300 s, 120 turns of the moderator in an hour, 5 waiting messages for each agent\n"));
    assert!(text.contains("1.2.3 at 2026-12-14T09:30:05Z"));
    assert!(text.contains("```\nFix the invoice export.\n```\n"));
    // The member table: a quoted, escaped role; the removed member.
    assert!(text.contains(
        "| \"impl\" | \"the \\*implementer\\*\" | \"Writes \\*the\\* code.\\\\u{a}impl \\| owns it.\" | agent | no | \"fake\" | \"fake-model\" | low | full_auto | - | - | #0 | - |"
    ));
    // Issue #428: the human has no description.
    assert!(text.contains("| \"human\" | - | - | human |"), "{text}");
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
    assert_eq!(value["version"], 2);
    assert_eq!(value["room"]["turnsUsed"], 0);
    assert_eq!(value["room"]["moderatorTurns"], 0);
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
    for forbidden in ["tokenHash", "adoptSession", "status", "cwd"] {
        assert!(!keys.iter().any(|key| *key == forbidden), "{forbidden}");
    }
    // M5 (decision P19): the prompt of each agent; `null` for the human.
    assert_eq!(impl_member["prompt"], prompt_of("impl"));
    assert_eq!(value["members"][0]["prompt"], Value::Null);
    // Issue #428: the description of each agent; `null` for the human.
    assert_eq!(impl_member["about"], "Writes *the* code.\nimpl | owns it.");
    assert_eq!(value["members"][0]["about"], Value::Null);
    assert_eq!(value["routingDecisions"][0]["noticeSeq"], Value::Null);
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
    let name = |index: usize| format!("t{index:03}");
    let count = usize::try_from(PAGE_TURNS).unwrap();
    let full: Vec<TurnExport> = (0..count)
        .map(|index| turn(&name(index), "m-impl", Vec::new()))
        .collect();
    let last = name(count - 1);
    assert_eq!(
        next_page(&full, None).unwrap(),
        Some(TurnId::from(last.as_str()))
    );
    assert_eq!(
        next_page(&full[..count - 1], Some(&TurnId::from("x"))).unwrap(),
        None
    );
    assert_eq!(next_page(&[], Some(&TurnId::from("x"))).unwrap(), None);
    for after in [name(0), name(count / 2), last] {
        assert!(matches!(
            next_page(&full, Some(&TurnId::from(after.as_str()))),
            Err(ExportError::NoProgress(turn)) if turn.as_str() == after
        ));
    }
}

/// A message of the M5 test: `kind`, `state`, `reply_to` and `depth`.
fn gated(
    seq: i64,
    from: &str,
    to: &[&str],
    kind: MessageKind,
    state: RoutingState,
    body: &str,
) -> Message {
    let mut message = message(seq, from, to, body);
    message.kind = kind;
    message.routing_state = state;
    message.urgent = false;
    message
}

/// A decision of the M5 test.
fn decided(
    seq: i64,
    by: &str,
    action: DecisionAction,
    to: &[&str],
    note: Option<&str>,
    notice_seq: Option<i64>,
) -> RoutingDecision {
    RoutingDecision {
        room_id: RoomId::from("room-1"),
        seq,
        decided_by: MemberId::from(by),
        action,
        to: to.iter().map(|id| MemberId::from(*id)).collect(),
        note: note.map(str::to_owned),
        decided_at: 951_782_402_000 + seq,
        notice_seq,
    }
}

fn room_event(id: i64, at_seq: i64, kind: RoomEventKind) -> RoomEvent {
    RoomEvent {
        id,
        room_id: RoomId::from("room-1"),
        at_seq,
        kind,
        created_at: 951_782_400_000 + id,
    }
}

/// A moderated room (`docs/design-m5.md`, sections 4 and 5): each gate
/// decision of the moderator and of the human with its decision notice,
/// a message in each state of the gate, and the room events of M5.
fn moderated_export() -> RoomExport {
    use MessageKind::{Decision, Fyi, Task};
    use RoutingState::{
        Addressed, Capped, Dismissed, NeedsHuman, NeedsRouting, Routed, StoredOnly,
    };
    let mut lead = member("m-lead", "lead", MemberKind::Agent, 0);
    lead.is_moderator = true;
    lead.permission_preset = Some(PermissionPreset::Ask);
    lead.worktree_path = Some("/work/repo/.aichatrooms/worktrees/lead".to_owned());
    lead.branch = Some("aichatrooms/r/lead".to_owned());
    let mut room = room();
    room.turns_used = 9;
    room.moderator_turns = 4;
    RoomExport {
        room,
        members: vec![
            member("m-human", "human", MemberKind::Human, 0),
            lead,
            member("m-a", "a", MemberKind::Agent, 0),
            member("m-b", "b", MemberKind::Agent, 0),
            member("m-c", "c", MemberKind::Agent, 0),
        ],
        messages: vec![
            gated(1, "m-human", &["m-a"], Task, Addressed, "start"),
            gated(2, "m-a", &["m-b"], Task, Routed, "allowed body"),
            gated(3, "m-a", &["m-b"], Task, Routed, "redirected body"),
            gated(4, "m-lead", &["m-a"], Decision, Addressed, "notice of #3"),
            gated(5, "m-a", &["m-b"], Task, Dismissed, "refused body"),
            gated(6, "m-lead", &["m-a"], Decision, Addressed, "notice of #5"),
            gated(7, "m-a", &["m-b"], Task, Routed, "sent on by the human"),
            gated(8, "m-human", &["m-a"], Decision, Addressed, "notice of #7"),
            gated(
                9,
                "m-a",
                &["m-b"],
                Task,
                Dismissed,
                "dismissed by the human",
            ),
            gated(10, "m-human", &["m-a"], Decision, Addressed, "notice of #9"),
            gated(11, "m-a", &["m-b"], Task, NeedsHuman, "waits for the human"),
            gated(12, "m-a", &["m-b"], Task, NeedsRouting, "waits for lead"),
            gated(13, "m-a", &["m-c"], Task, Capped, "too deep"),
            gated(14, "m-a", &[], Fyi, StoredOnly, "a note"),
        ]
        .into_iter()
        .map(|mut message| {
            if message.kind == Decision {
                message.reply_to = Some(message.seq - 1);
                message.depth = 1;
            }
            message
        })
        .collect(),
        decisions: vec![
            decided(2, "m-lead", DecisionAction::Allow, &["m-b"], None, None),
            decided(
                3,
                "m-lead",
                DecisionAction::Redirect,
                &["m-c"],
                Some("c owns *billing*"),
                Some(4),
            ),
            decided(
                5,
                "m-lead",
                DecisionAction::Refuse,
                &[],
                Some("out of scope"),
                Some(6),
            ),
            decided(
                7,
                "m-human",
                DecisionAction::Redirect,
                &["m-c"],
                None,
                Some(8),
            ),
            decided(9, "m-human", DecisionAction::Refuse, &[], None, Some(10)),
        ],
        events: vec![
            room_event(
                1,
                0,
                RoomEventKind::EarlierModeratorReplaced {
                    member: MemberId::from("m-lead"),
                    worktree_path: Some("/work/repo/.aichatrooms/worktrees/lead".to_owned()),
                    branch: Some("aichatrooms/r/lead".to_owned()),
                },
            ),
            room_event(
                2,
                0,
                RoomEventKind::ModeratorSet {
                    member: MemberId::from("m-lead"),
                    replaced: true,
                },
            ),
            room_event(3, 11, RoomEventKind::RoutingEscalated { seq: 11 }),
        ],
    }
}

/// The text between the heading of message `seq` and the next heading.
fn block_of(text: &str, seq: i64) -> &str {
    let start = text
        .find(&format!("### #{seq} "))
        .unwrap_or_else(|| panic!("no message #{seq}"));
    let rest = &text[start + 4..];
    let end = rest.find("### ").map_or(text.len(), |end| start + 4 + end);
    &text[start..end]
}

/// Issue #447: the export keeps a limit with no value. The JSON has `null`,
/// and the Markdown says "unlimited".
#[test]
fn the_export_keeps_a_limit_with_no_value() {
    let mut export = export();
    export.room.settings = crate::model::RoomSettings {
        depth_cap: None,
        turns_per_agent_per_hour: None,
        ..crate::model::RoomSettings::default()
    };
    let pages = vec![vec![turn_with_each_kind("t1", "m-impl")]];
    let json: Value = serde_json::from_str(&render(ExportFormat::Json, &export, &pages)).unwrap();
    assert!(json["room"]["settings"]["depthCap"].is_null());
    assert!(json["room"]["settings"]["turnsPerAgentPerHour"].is_null());
    assert_eq!(json["room"]["settings"]["concurrentTurns"], 3);
    let text = render(ExportFormat::Markdown, &export, &pages);
    assert!(
        text.contains(
            "- Guardrails: depth cap unlimited, unlimited turns for each agent in an hour, 3 \
             concurrent turns, turn budget unlimited,"
        ),
        "{text}"
    );
}

/// `docs/design-m5.md`, section 12.1: a reader of the Markdown file follows
/// each gate decision with no app. The decision line is in the block of its
/// message, with the decider, the action, the targets, the reason and the
/// number of the decision notice; each waiting state has its meaning; the
/// room events of M5 name the members.
#[test]
fn markdown_shows_each_gate_decision_next_to_its_message() {
    let export = moderated_export();
    let text = render(ExportFormat::Markdown, &export, &[Vec::new()]);
    assert!(text.contains("- Moderator: \"lead\"\n"), "{text}");
    assert!(text.contains("- Turns: 9, of them 4 turns of the moderator\n"));
    assert!(text.contains(super::markdown::LEGEND));
    assert!(text.contains(
        "| \"lead\" | \"the \\*implementer\\*\" | \"Writes \\*the\\* code.\\\\u{a}lead \\| owns it.\" | agent | yes | \"fake\" | \"fake-model\" | low | ask | \"aichatrooms/r/lead\" | \"/work/repo/.aichatrooms/worktrees/lead\" | #0 | - |"
    ));
    assert!(text.contains(&format!(
        "### \"lead\"\n\n````\n{}\n````\n",
        prompt_of("lead")
    )));

    let expect = [
        (
            2,
            "routing routed",
            "*#2 gate decision by \"lead\": allow to \"b\" (",
        ),
        (
            3,
            "routing routed",
            "*#3 gate decision by \"lead\": redirect to \"c\", reason \"c owns \\*billing\\*\", decision notice #4 (",
        ),
        (
            5,
            "routing dismissed",
            "*#5 gate decision by \"lead\": refuse, reason \"out of scope\", decision notice #6 (",
        ),
        (
            7,
            "routing routed",
            "*#7 gate decision by \"human\": redirect to \"c\", no reason, decision notice #8 (",
        ),
        (
            9,
            "routing dismissed",
            "*#9 gate decision by \"human\": refuse, no reason, decision notice #10 (",
        ),
    ];
    for (seq, state, line) in expect {
        let block = block_of(&text, seq);
        assert!(block.contains(state), "#{seq}: {block}");
        assert!(block.contains(line), "#{seq}: {block}");
    }
    // The body of a refused message: the export is the view of the human.
    assert!(block_of(&text, 5).contains("```\nrefused body\n```\n"));
    // Each decision notice names the message that it is about.
    for (seq, from, on) in [
        (4, "lead", 3),
        (6, "lead", 5),
        (8, "human", 7),
        (10, "human", 9),
    ] {
        let block = block_of(&text, seq);
        assert!(
            block.starts_with(&format!("### #{seq} \"{from}\" to \"a\" (decision)\n")),
            "{block}"
        );
        assert!(
            block.contains(&format!("decision notice on #{on}, depth 1")),
            "{block}"
        );
    }
    for (seq, state) in [
        (
            11,
            "routing needs_human (waiting for a decision: the human is asked)",
        ),
        (12, "routing needs_routing (waiting for the moderator)"),
        (13, "routing capped (held by the depth cap)"),
        (14, "routing stored_only (stored only: no agent got it)"),
    ] {
        let block = block_of(&text, seq);
        assert!(block.contains(state), "#{seq}: {block}");
        assert!(!block.contains("decision by"), "#{seq}: {block}");
    }
    assert!(block_of(&text, 1).contains("routing addressed*\n"));
    // The room events of M5, with the names of the members.
    assert!(text.contains(
        "*#0 room event: moderator\\_set, member \"lead\", replaced true. The moderator was replaced: \"lead\" runs in a new session, with the settings of the member table. The file keeps no earlier settings. ("
    ));
    let earlier = text
        .lines()
        .find(|line| line.contains("earlier\\_moderator\\_replaced"))
        .unwrap();
    for part in [
        "member \"lead\"",
        "worktreePath \"/work/repo/.aichatrooms/worktrees/lead\"",
        "branch \"aichatrooms/r/lead\"",
        ". The app replaced the moderator of an earlier version: \"lead\" runs in a new session, with no worktree, on the preset ask. Its earlier worktree and branch stay on disk. The app does not delete them. (",
    ] {
        assert!(earlier.contains(part), "{earlier}");
    }
    assert!(block_of(&text, 11).contains("*#11 room event: routing\\_escalated, seq 11 ("));
    assert_no_secret(&text);
}

/// The JSON form of the same room: version 2, the prompts, each decision
/// with `noticeSeq`, the kind `decision`, and the room events of M5.
#[test]
fn json_has_each_gate_decision_and_the_m5_rows() {
    let export = moderated_export();
    let value: Value =
        serde_json::from_str(&render(ExportFormat::Json, &export, &[Vec::new()])).unwrap();
    assert_eq!(value["version"], 2);
    assert_eq!(value["room"]["turnsUsed"], 9);
    assert_eq!(value["room"]["moderatorTurns"], 4);
    let lead = &value["members"][1];
    assert_eq!(lead["isModerator"], true);
    assert_eq!(lead["permissionPreset"], "ask");
    assert_eq!(lead["prompt"], prompt_of("lead"));
    assert_eq!(lead["branch"], "aichatrooms/r/lead");
    let decisions = value["routingDecisions"].as_array().unwrap();
    let fields = |key: &str| -> Vec<Value> {
        decisions
            .iter()
            .map(|decision| decision[key].clone())
            .collect()
    };
    assert_eq!(
        fields("seq"),
        [json!(2), json!(3), json!(5), json!(7), json!(9)]
    );
    assert_eq!(
        fields("action"),
        [
            json!("allow"),
            json!("redirect"),
            json!("refuse"),
            json!("redirect"),
            json!("refuse")
        ]
    );
    assert_eq!(
        fields("decidedBy"),
        [
            json!("lead"),
            json!("lead"),
            json!("lead"),
            json!("human"),
            json!("human")
        ]
    );
    assert_eq!(
        fields("to"),
        [
            json!(["b"]),
            json!(["c"]),
            json!([]),
            json!(["c"]),
            json!([])
        ]
    );
    assert_eq!(
        fields("note"),
        [
            Value::Null,
            json!("c owns *billing*"),
            json!("out of scope"),
            Value::Null,
            Value::Null
        ]
    );
    assert_eq!(
        fields("noticeSeq"),
        [Value::Null, json!(4), json!(6), json!(8), json!(10)]
    );
    let messages = value["messages"].as_array().unwrap();
    assert_eq!(messages[3]["kind"], "decision");
    assert_eq!(messages[3]["replyTo"], 3);
    assert_eq!(messages[4]["body"], "refused body");
    let states: Vec<&str> = messages
        .iter()
        .map(|message| message["routingState"].as_str().unwrap())
        .collect();
    for state in [
        "needs_human",
        "needs_routing",
        "capped",
        "stored_only",
        "dismissed",
        "routed",
    ] {
        assert!(states.contains(&state), "{state}");
    }
    let events = value["roomEvents"].as_array().unwrap();
    assert_eq!(events[0]["kind"]["type"], "earlier_moderator_replaced");
    assert_eq!(
        events[0]["kind"]["worktreePath"],
        "/work/repo/.aichatrooms/worktrees/lead"
    );
    assert_eq!(
        events[1]["kind"],
        json!({ "type": "moderator_set", "member": "m-lead", "replaced": true })
    );
}

/// Review of PR #420, P2-1: a room of an earlier version. Its message of an
/// agent to another agent before the gate notice was delivered with no gate
/// decision. The file says from which line the gate applies, in the facts
/// of the room, in the line of the gate notice and in the text under the
/// timeline, so that the history does not contradict the facts.
#[test]
fn a_room_of_an_earlier_version_says_where_the_gate_starts() {
    let mut export = export();
    export.events.push(RoomEvent {
        id: 3,
        room_id: RoomId::from("room-1"),
        at_seq: 2,
        kind: RoomEventKind::GateNotice,
        created_at: 951_782_404_000,
    });
    let text = render(ExportFormat::Markdown, &export, &[Vec::new()]);
    assert!(text.contains(
        "- Moderator: none. From the gate notice in the timeline on (or from the start of the room when it has no gate notice), each message of an agent to another agent waits for the human.\n"
    ));
    let line = "*#2 room event: gate\\_notice. From here on, each message of an agent to another agent waits for a gate decision. A message before this line was delivered with no gate decision. (2000-02-29T00:00:04Z)*";
    assert!(text.contains(line), "{text}");
    // The message of `impl` to `review` of the earlier version comes first,
    // with its state and its decision of M4 (no gate decision).
    let message = text
        .find("### #2 \"impl\" to \"human\", \"review\" (task)")
        .unwrap();
    assert!(message < text.find(line).unwrap());
    assert!(text.contains("*#2 decision by \"review\": route to \"human\""));
    assert!(!text.contains("gate decision by"));
    let legend = super::markdown::LEGEND;
    assert!(legend.contains("before the `gate_notice` line"));
    assert!(legend.contains("Deliver, Redirect and Dismiss"));
    assert!(
        legend.contains("Only the sender, the moderator and the human read a decision notice.")
    );
}

/// #459 (`docs/design-agent-view.md`, section 12, issue 1): a reader of the
/// Markdown file sees each control action of the moderator in words. The
/// keep text itself is never in the event.
#[test]
fn the_markdown_says_what_a_control_event_of_the_moderator_did() {
    let mut export = export();
    let cases = [
        (
            ControlKind::StopTurn,
            false,
            "asked to stop the turn of \"impl\".",
        ),
        (
            ControlKind::Compact,
            true,
            "asked to compact the context of \"impl\". The moderator gave a text to keep.",
        ),
        (
            ControlKind::Restart,
            false,
            "asked to restart \"impl\" with a handoff note.",
        ),
    ];
    for (id, (action, keep, _)) in cases.iter().enumerate() {
        export.events.push(room_event(
            10 + i64::try_from(id).unwrap(),
            2,
            RoomEventKind::ModeratorControl {
                member: MemberId::from("m-impl"),
                by: MemberId::from("m-review"),
                action: *action,
                keep: *keep,
            },
        ));
    }
    let text = render(ExportFormat::Markdown, &export, &[]);
    for (action, keep, meaning) in cases {
        // The fields come in the order of the JSON object, by name.
        let line = format!(
            "room event: moderator\\_control, action {}, by \"review\", keep {keep}, member \"impl\". The moderator \"review\" {meaning}",
            inline(&format!("\"{}\"", action.as_str()))
        );
        assert!(text.contains(&line), "{line}\n{text}");
    }
}

/// #459, issue 5 (b) and (c): the export writes a `plan` row and marks the
/// text of a subagent with its tool call, in both formats.
#[test]
fn the_export_writes_a_plan_and_the_text_of_a_subagent() {
    let export = export();
    let rows = vec![
        row(
            "t1",
            0,
            TurnEventKind::Text,
            json!({ "text": "found it", "parent": "toolu_task" }),
        ),
        row(
            "t1",
            1,
            TurnEventKind::Plan,
            json!({ "explanation": "the order", "steps": [
                { "step": "read", "status": "completed" },
                { "step": "write `x`", "status": "in_progress" }] }),
        ),
        row(
            "t1",
            2,
            TurnEventKind::Plan,
            json!({ "explanation": null, "steps": [] }),
        ),
    ];
    let pages = vec![vec![turn("t1", "m-impl", rows)]];
    let text = render(ExportFormat::Markdown, &export, &pages);
    // `inline` escapes each character of Markdown, also `_`.
    assert!(
        text.contains(
            "Text of the subagent of tool call \"toolu\\_task\":\n\n```\nfound it\n```\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "Plan:\n\n```\nthe order\n```\n\n- \"completed\": \"read\"\n- \"in\\_progress\": \"write \\`x\\`\"\n"
        ),
        "{text}"
    );
    assert!(text.contains("Plan:\n\n\n"), "{text}");
    let text = render(ExportFormat::Json, &export, &pages);
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value["transcripts"][0]["turns"][0]["events"],
        json!([
            { "kind": "subagent_text", "text": "found it", "parent": "toolu_task" },
            { "kind": "plan", "explanation": "the order", "steps": [
                { "step": "read", "status": "completed" },
                { "step": "write `x`", "status": "in_progress" }] },
            { "kind": "plan", "explanation": null, "steps": [] },
        ])
    );
}

/// #490: the thinking summary of the model has a kind of its own, in both
/// formats, and Markdown says that it is a summary.
#[test]
fn the_export_writes_the_thinking_summary() {
    let export = export();
    let rows = vec![row(
        "t1",
        0,
        TurnEventKind::Thinking,
        json!({ "text": "**Reading**\n\nI check `a`." }),
    )];
    let pages = vec![vec![turn("t1", "m-impl", rows)]];
    let text = render(ExportFormat::Markdown, &export, &pages);
    assert!(
        text.contains("Thinking (summary):\n\n```\n**Reading**\n\nI check `a`.\n```\n"),
        "{text}"
    );
    let text = render(ExportFormat::Json, &export, &pages);
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value["transcripts"][0]["turns"][0]["events"],
        json!([{ "kind": "thinking", "text": "**Reading**\n\nI check `a`." }])
    );
}

/// Issue #500 (`docs/design-m3.md`, section 19.2): the room switch in both
/// formats. The own preset of each agent stays in the file, next to the
/// preset that the agent runs on. The moderator stays on Ask.
#[test]
fn both_formats_give_the_room_switch_and_the_effective_preset() {
    let mut export = export();
    export.room.full_auto = true;
    for member in &mut export.members {
        if member.id.as_str() == "m-impl" {
            member.permission_preset = Some(PermissionPreset::Ask);
        }
        if member.id.as_str() == "m-review" {
            member.is_moderator = true;
            member.permission_preset = Some(PermissionPreset::Ask);
        }
    }
    export.events.push(room_event(
        3,
        2,
        RoomEventKind::FullAutoSwitched {
            on: true,
            members: vec![MemberId::from("m-impl")],
        },
    ));

    let markdown = render(ExportFormat::Markdown, &export, &[]);
    assert!(
        markdown.contains("- Full auto for every agent: on."),
        "{markdown}"
    );
    assert!(
        markdown.contains("full_auto (room switch; own preset ask)"),
        "{markdown}"
    );
    assert!(
        markdown.contains("turned on \"Full auto for every agent\""),
        "{markdown}"
    );

    let value: Value = serde_json::from_str(&render(ExportFormat::Json, &export, &[])).unwrap();
    assert_eq!(value["room"]["fullAuto"], true);
    let impl_member = &value["members"][1];
    assert_eq!(impl_member["permissionPreset"], "ask");
    assert_eq!(impl_member["effectivePreset"], "full_auto");
    let moderator = &value["members"][2];
    assert_eq!(moderator["effectivePreset"], "ask");
    assert_eq!(value["members"][0]["effectivePreset"], Value::Null);
    // A removed agent does not run (review of PR #516).
    assert_eq!(value["members"][3]["name"], "old");
    assert_eq!(value["members"][3]["effectivePreset"], Value::Null);
    // The moderator and the removed agent show their own preset in Markdown:
    // only `impl` has the text of the switch.
    assert_eq!(
        markdown.matches("room switch; own preset").count(),
        1,
        "{markdown}"
    );

    // Off: the room line says so, and each agent runs on its own preset.
    export.room.full_auto = false;
    let markdown = render(ExportFormat::Markdown, &export, &[]);
    assert!(
        markdown.contains("- Full auto for every agent: off"),
        "{markdown}"
    );
    assert!(!markdown.contains("room switch; own preset"), "{markdown}");
    let value: Value = serde_json::from_str(&render(ExportFormat::Json, &export, &[])).unwrap();
    assert_eq!(value["members"][1]["effectivePreset"], "ask");
}
