//! The bus tools of the gate (`docs/design-m5.md`, section 7), over the
//! real HTTP MCP server and the real hub task. The moderator test of
//! `tests` checks the tool lists and the common errors.
//!
//! Each test runs the hub on a temporary database. The hub gets a supervisor link that
//! does nothing: no agent runs, and the test calls the tools with the token
//! of each member. Each call must answer in less than `ANSWER_LIMIT`.
//!
//! A stored fact that no tool writes comes from the hub (the state of the
//! moderator) or from the fixture (the `replace_count` 1 of the moderator of
//! `Fixture::with_tester`, which a session row with the count 0 makes a
//! replaced session).

use std::sync::Arc;

use rmcp::RoleClient;
use rmcp::service::RunningService;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::tests::{NoSupervisor, connect, json_of, listed_names, text, timed_call};
use super::{BusServer, tools};
use crate::bus_mcp::tools::testing::Fixture;
use crate::bus_mcp::{BusEndpoints, MemberRef};
use crate::clock::ManualClock;
use crate::hub::{HubError, HubHandle, HubOptions, spawn_hub_with};
use crate::model::{
    MemberId, MemberState, MemberStatus, MessageKind, Route, RoutingState, SessionId,
    SessionOrigin, WaitReason,
};
use crate::store::Store;

type Client = RunningService<RoleClient, ()>;

/// A moderated room: the hub task, the bus server and its store. The members of [`Fixture`].
struct Gate {
    _dir: tempfile::TempDir,
    store: Store,
    room: crate::model::RoomId,
    hub: HubHandle,
    task: JoinHandle<()>,
    bus: Arc<BusServer>,
    /// The wall clock of the hub. A test moves it past the duplicate
    /// window of PRD 7.5.
    clock: Arc<ManualClock>,
}

impl Gate {
    /// Starts the hub and the bus on the room of `fixture`. Returns the members of the fixture too.
    async fn start(fixture: Fixture) -> (Self, Members) {
        let Fixture {
            _dir: dir,
            store,
            writer,
            room,
            human: _,
            implementer,
            reviewer,
            old: _,
            moderator,
            tester,
            tokens: _,
        } = fixture;
        let clock = Arc::new(ManualClock::new(1_800_000_000_000));
        let (hub, task) = spawn_hub_with(
            writer,
            store.clone(),
            Arc::new(NoSupervisor),
            Arc::new(crate::events::RecordingSink::new()),
            HubOptions {
                clock: clock.clone(),
            },
        );
        let bus = BusServer::start(hub.clone(), store.clone()).await.unwrap();
        let gate = Self {
            _dir: dir,
            store,
            room: room.id.clone(),
            hub,
            task,
            bus,
            clock,
        };
        let members = Members {
            implementer: implementer.id,
            reviewer: reviewer.id,
            moderator: moderator.map(|row| row.id),
            tester: tester.map(|row| row.id),
        };
        (gate, members)
    }

    /// A client with the token of a member.
    async fn client(&self, member: &MemberId) -> Client {
        let url = self
            .bus
            .issue(&MemberRef {
                member: member.clone(),
                room: self.room.clone(),
            })
            .unwrap();
        connect(&url).await
    }

    /// The routing state of a message, as the store has it.
    async fn state(&self, seq: i64) -> RoutingState {
        self.store
            .messages(&self.room, Some(seq - 1), 1, None)
            .await
            .unwrap()
            .remove(0)
            .routing_state
    }

    async fn stop(self) {
        self.bus.stop().await;
        drop(self.bus);
        drop(self.hub);
        self.task.await.unwrap();
    }
}

/// The member IDs of the fixture.
struct Members {
    implementer: MemberId,
    reviewer: MemberId,
    moderator: Option<MemberId>,
    tester: Option<MemberId>,
}

/// The structured result of a call that must not be a tool error.
async fn ok(client: &Client, tool: &'static str, args: Value) -> Value {
    let result = timed_call(client, tool, args.clone()).await;
    assert_eq!(
        result.is_error,
        Some(false),
        "{tool} {args}: {}",
        text(&result)
    );
    json_of(&result)
}

/// The text of a call that must be a tool error.
async fn refused(client: &Client, tool: &'static str, args: Value) -> String {
    let result = timed_call(client, tool, args.clone()).await;
    assert_eq!(result.is_error, Some(true), "{tool} {args}");
    text(&result)
}

/// The rows of `read_log`.
async fn log(client: &Client, args: Value) -> Vec<Value> {
    ok(client, "read_log", args).await["messages"]
        .as_array()
        .unwrap()
        .clone()
}

/// The seqs of rows of `read_log`.
fn seqs(rows: &[Value]) -> Vec<i64> {
    rows.iter()
        .map(|row| row["seq"].as_i64().unwrap())
        .collect()
}

/// The row of `seq`.
fn row(rows: &[Value], seq: i64) -> &Value {
    rows.iter().find(|row| row["seq"] == seq).unwrap()
}

/// `send` of a message of the kind `message`, and its seq.
async fn send(client: &Client, to: &[&str], body: &str) -> Value {
    ok(client, "send", json!({"to": to, "body": body})).await
}

/// The result of `send` for a message that waits for this reason.
fn waits(seq: i64, reason: WaitReason) -> Value {
    json!({"seq": seq, "delivered_to": [], "to_human": false,
           "waiting": reason.as_str(), "note": tools::waiting_note(reason)})
}

/// The whole flow of the gate over HTTP: `send` in each case of section
/// 4.1, `read_log` by the table of section 7.4 (for the sender, another
/// agent, the moderator and the human), its pages across withheld rows, the
/// three decisions with their results, a second decision, each error of the
/// hub that a decision can give, and the token rules.
#[tokio::test]
async fn the_gate_tools_work_over_http_with_the_real_hub() {
    let (gate, ids) = Gate::start(Fixture::with_tester().await).await;
    let lead_id = ids.moderator.clone().unwrap();
    let moderator = gate.client(&lead_id).await;
    let implementer = gate.client(&ids.implementer).await;
    let reviewer = gate.client(&ids.reviewer).await;
    let tester = gate.client(ids.tester.as_ref().unwrap()).await;

    // The tool lists: the moderator gets the decision tools, an agent not.
    assert_eq!(listed_names(&moderator).await, tools::MODERATOR_TOOL_NAMES);
    for agent in [&implementer, &reviewer, &tester] {
        assert_eq!(listed_names(agent).await, tools::TOOL_NAMES);
    }

    // `send` in each case (section 4.1 and 7.1).
    let review_a = "review A: the parser";
    assert_eq!(
        send(&implementer, &["reviewer"], review_a).await,
        waits(1, WaitReason::Moderator)
    );
    assert_eq!(
        send(&implementer, &["reviewer"], "review B: the lexer").await,
        waits(2, WaitReason::Moderator)
    );
    // Rule 2: `fyi` does not wait.
    assert_eq!(
        ok(
            &implementer,
            "send",
            json!({"to": ["reviewer"], "body": "status: building", "kind": "fyi"})
        )
        .await,
        json!({"seq": 3, "delivered_to": [], "to_human": false})
    );
    // Rule 5: to the human only, and to the moderator only.
    assert_eq!(
        send(&implementer, &["human"], "a note for the human").await,
        json!({"seq": 4, "delivered_to": [], "to_human": true})
    );
    assert_eq!(
        send(&implementer, &["lead"], "a question for the moderator").await,
        json!({"seq": 5, "delivered_to": ["lead"], "to_human": false})
    );
    assert_eq!(
        send(&reviewer, &["impl"], "r1: fix the test").await,
        waits(6, WaitReason::Moderator)
    );
    // Rule 6: a message to nobody waits too.
    assert_eq!(
        send(&reviewer, &[], "who owns the flaky test?").await,
        waits(7, WaitReason::Moderator)
    );

    // `read_log` before the decisions (section 7.4).
    let waiting = |seq: i64, from: &str, to: &[&str]| {
        json!({"seq": seq, "from": from, "to": to, "kind": "message", "reply_to": null,
               "body": "", "withheld": "waiting"})
    };
    // Another agent: each waiting body is withheld, each row is there.
    let rows = log(&tester, json!({"since_seq": 0})).await;
    assert_eq!(seqs(&rows), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(rows[0], waiting(1, "impl", &["reviewer"]));
    assert_eq!(rows[1], waiting(2, "impl", &["reviewer"]));
    assert_eq!(rows[5], waiting(6, "reviewer", &["impl"]));
    assert_eq!(rows[6], waiting(7, "reviewer", &[]));
    assert_eq!(rows[2]["body"], "status: building");
    assert_eq!(rows[3]["body"], "a note for the human");
    assert_eq!(rows[4]["body"], "a question for the moderator");
    for seq in [3, 4, 5] {
        assert!(row(&rows, seq).get("withheld").is_none(), "{seq}");
    }
    // The pages go across the withheld rows with no hole.
    let mut paged = Vec::new();
    let mut since = 0;
    loop {
        let page = log(&tester, json!({"since_seq": since, "limit": 2})).await;
        let Some(last) = page.last() else { break };
        since = last["seq"].as_i64().unwrap();
        paged.extend(page);
    }
    assert_eq!(paged, rows);
    // `from` also keeps the withheld rows.
    assert_eq!(
        seqs(&log(&tester, json!({"from": "reviewer"})).await),
        [6, 7]
    );
    // The sender reads its own messages, not the waiting ones of others.
    let rows = log(&implementer, json!({})).await;
    assert_eq!(row(&rows, 1)["body"], review_a);
    assert!(row(&rows, 1).get("withheld").is_none());
    assert_eq!(row(&rows, 6)["withheld"], "waiting");
    let rows = log(&reviewer, json!({})).await;
    assert_eq!(row(&rows, 1)["withheld"], "waiting");
    assert_eq!(row(&rows, 6)["body"], "r1: fix the test");
    // The moderator reads each body. The card tells it to read a cut gate
    // item with `read_log(since_seq: seq - 1, limit: 1)`.
    let rows = log(&moderator, json!({})).await;
    assert!(rows.iter().all(|row| row.get("withheld").is_none()));
    assert_eq!(
        log(&moderator, json!({"since_seq": 0, "limit": 1})).await,
        [
            json!({"seq": 1, "from": "impl", "to": ["reviewer"], "kind": "message",
                "reply_to": null, "body": review_a})
        ]
    );

    // Only the moderator decides (`NotModerator`), also with a valid seq.
    for agent in [&implementer, &tester] {
        for (tool, args) in [
            ("allow", json!({"seq": 1})),
            (
                "redirect",
                json!({"seq": 1, "to": ["tester"], "reason": "x"}),
            ),
            ("refuse", json!({"seq": 1, "reason": "x"})),
        ] {
            assert_eq!(
                refused(agent, tool, args).await,
                HubError::NotModerator.to_string(),
                "{tool}"
            );
        }
    }
    // The M2 tools are unknown tools.
    for tool in ["route", "dismiss"] {
        assert_eq!(
            refused(&moderator, tool, json!({"seq": 1, "to": ["reviewer"]})).await,
            format!(
                "unknown tool \"{tool}\"; the tools are: {}",
                tools::MODERATOR_TOOL_NAMES.join(", ")
            )
        );
    }
    // The order rule names the earlier message.
    assert_eq!(
        refused(&moderator, "allow", json!({"seq": 2})).await,
        HubError::DecideEarlierFirst { seq: 2, earlier: 1 }.to_string()
    );
    // A reason is required.
    for args in [json!({"seq": 1}), json!({"seq": 1, "reason": ""})] {
        assert_eq!(
            refused(&moderator, "refuse", args).await,
            HubError::ReasonRequired.to_string()
        );
    }

    // `allow`, then a second call: a result, not an error.
    assert_eq!(
        ok(&moderator, "allow", json!({"seq": 1})).await,
        json!({"seq": 1, "delivered_to": ["reviewer"], "to_human": false})
    );
    for (tool, args) in [
        ("allow", json!({"seq": 1})),
        ("refuse", json!({"seq": 1, "reason": "x"})),
    ] {
        assert_eq!(
            ok(&moderator, tool, args).await,
            tools::already_decided(1, "lead")
        );
    }
    // `redirect`: the decision notice to the sender comes first (#8).
    assert_eq!(
        ok(
            &moderator,
            "redirect",
            json!({"seq": 2, "to": ["tester"], "reason": "tester owns the lexer"})
        )
        .await,
        json!({"seq": 2, "delivered_to": ["tester"], "to_human": false, "notice_seq": 8})
    );
    // The errors of the hub, each with its text (section 9.4).
    assert_eq!(
        refused(&moderator, "allow", json!({"seq": 4})).await,
        HubError::NotUndecided {
            seq: 4,
            state: RoutingState::Addressed
        }
        .to_string()
    );
    assert_eq!(
        refused(&moderator, "allow", json!({"seq": 99})).await,
        HubError::UnknownSeq(99).to_string()
    );
    assert_eq!(
        refused(&moderator, "allow", json!({"seq": 7})).await,
        HubError::DecideEarlierFirst { seq: 7, earlier: 6 }.to_string()
    );
    assert_eq!(
        refused(
            &moderator,
            "redirect",
            json!({"seq": 6, "to": ["reviewer"], "reason": "x"})
        )
        .await,
        HubError::NoRouteTarget.to_string()
    );
    assert!(
        refused(
            &moderator,
            "redirect",
            json!({"seq": 6, "to": ["nobody"], "reason": "x"})
        )
        .await
        .starts_with("unknown member \"nobody\"")
    );
    assert_eq!(
        refused(
            &moderator,
            "refuse",
            json!({"seq": 6, "reason": "x".repeat(crate::model::MAX_NOTE_CHARS + 1)})
        )
        .await,
        HubError::NoteTooLong {
            limit: crate::model::MAX_NOTE_CHARS
        }
        .to_string()
    );
    // `refuse` (#9 is its decision notice).
    assert_eq!(
        ok(
            &moderator,
            "refuse",
            json!({"seq": 6, "reason": "the test is fine"})
        )
        .await,
        json!({"seq": 6, "notice_seq": 9})
    );
    // An `allow` of a message to nobody.
    assert_eq!(
        refused(&moderator, "allow", json!({"seq": 7})).await,
        HubError::NothingToAllow { seq: 7 }.to_string()
    );
    // A redirect to the human only gives no turn (#10).
    assert_eq!(
        ok(
            &moderator,
            "redirect",
            json!({"seq": 7, "to": ["human"], "reason": "the human owns the CI"})
        )
        .await,
        json!({"seq": 7, "delivered_to": [], "to_human": true, "notice_seq": 10})
    );

    // `read_log` after the decisions.
    // Another agent: an allowed and a redirected message are readable, a
    // refused message is withheld.
    let rows = log(&tester, json!({"since_seq": 0})).await;
    assert_eq!(seqs(&rows), (1..=10).collect::<Vec<_>>());
    assert_eq!(row(&rows, 1)["body"], review_a);
    assert_eq!(row(&rows, 2)["body"], "review B: the lexer");
    assert_eq!(row(&rows, 7)["body"], "who owns the flaky test?");
    assert_eq!(row(&rows, 6)["body"], "");
    assert_eq!(row(&rows, 6)["withheld"], "refused");
    // A decision notice is readable only by its addressee, the moderator
    // and the human (section 7.5): another agent gets the row with its `seq`
    // and the mark `decision`.
    for (seq, to, reply_to) in [(8, "impl", 2), (9, "reviewer", 6), (10, "reviewer", 7)] {
        assert_eq!(
            row(&rows, seq),
            &json!({"seq": seq, "from": "lead", "to": [to], "kind": "decision",
                    "reply_to": reply_to, "body": "", "withheld": "decision"}),
            "{seq}"
        );
    }
    // Its addressee (the sender of the decided message) reads it, with the
    // reason; another agent does not.
    let rows = log(&implementer, json!({})).await;
    assert!(
        row(&rows, 8)["body"]
            .as_str()
            .unwrap()
            .ends_with("Reason: tester owns the lexer")
    );
    assert_eq!(row(&rows, 9)["withheld"], "decision");
    assert_eq!(row(&rows, 10)["withheld"], "decision");
    let rows = log(&reviewer, json!({})).await;
    assert_eq!(row(&rows, 8)["withheld"], "decision");
    assert!(
        row(&rows, 9)["body"]
            .as_str()
            .unwrap()
            .ends_with("Reason: the test is fine")
    );
    assert!(
        row(&rows, 10)["body"]
            .as_str()
            .unwrap()
            .contains("the human owns the CI")
    );
    // The catch-up read (`Store::messages_before`, the reader of a new
    // session or a late joiner) leaves out each decision notice to another
    // member and the refused message. A message with a live delivery for the
    // reader comes as a delivery: `tester` has #2, `impl` has #8, the
    // moderator has #5 (the test has no supervisor, so they stay `pending`).
    // `store/read.rs` tests the decision notice of the addressee with no
    // delivery.
    let catch_up = async |reader: &MemberId| -> Vec<i64> {
        gate.store
            .messages_before(&gate.room, reader, 11, 50)
            .await
            .unwrap()
            .iter()
            .map(|message| message.seq)
            .collect()
    };
    assert_eq!(
        catch_up(ids.tester.as_ref().unwrap()).await,
        [1, 3, 4, 5, 7]
    );
    assert_eq!(catch_up(&ids.implementer).await, [1, 2, 3, 4, 5, 7]);
    assert_eq!(catch_up(&lead_id).await, [1, 2, 3, 4, 6, 7, 8, 9, 10]);
    // The member that a redirect left out reads the redirected message.
    let rows = log(&reviewer, json!({})).await;
    assert_eq!(row(&rows, 2)["body"], "review B: the lexer");
    // The sender reads its refused message; its named recipient does not.
    assert_eq!(row(&rows, 6)["body"], "r1: fix the test");
    let rows = log(&implementer, json!({})).await;
    assert_eq!(row(&rows, 6)["withheld"], "refused");
    assert_eq!(row(&rows, 6)["body"], "");
    // The moderator reads each body, also of each decision notice.
    let rows = log(&moderator, json!({})).await;
    assert_eq!(row(&rows, 6)["body"], "r1: fix the test");
    assert!(
        row(&rows, 9)["body"]
            .as_str()
            .unwrap()
            .ends_with("Reason: the test is fine")
    );
    assert!(rows.iter().all(|row| row.get("withheld").is_none()));
    // The view of the human (`read_messages` reads `Store::messages`) has
    // each body.
    let stored = gate
        .store
        .messages(&gate.room, None, 100, None)
        .await
        .unwrap();
    assert_eq!(stored[5].body, "r1: fix the test");
    assert_eq!(stored[5].routing_state, RoutingState::Dismissed);
    assert_eq!(stored[1].routing_state, RoutingState::Routed);
    assert_eq!(stored[7].kind, MessageKind::Decision);

    // A resend of the refused message (section 5.1), after the duplicate
    // window of PRD 7.5.
    gate.clock.advance(61_000);
    assert_eq!(
        refused(
            &reviewer,
            "send",
            json!({"to": ["impl"], "body": "r1: fix the test"})
        )
        .await,
        HubError::RefusedBefore { seq: 6 }.to_string()
    );
    // A `send` with `reply_to` decides nothing (decision P3).
    assert_eq!(
        send(&implementer, &["reviewer"], "review C: the docs").await,
        waits(11, WaitReason::Moderator)
    );
    assert_eq!(
        ok(
            &moderator,
            "send",
            json!({"to": ["impl"], "body": "I look at it now", "reply_to": 11})
        )
        .await,
        json!({"seq": 12, "delivered_to": ["impl"], "to_human": false})
    );
    assert_eq!(gate.state(11).await, RoutingState::NeedsRouting);
    assert_eq!(
        ok(&moderator, "allow", json!({"seq": 11})).await,
        json!({"seq": 11, "delivered_to": ["reviewer"], "to_human": false})
    );

    // A moderator that cannot run (section 5.1, step 6).
    gate.hub
        .set_member_status(lead_id.clone(), MemberStatus::new(MemberState::Stopped))
        .await
        .unwrap();
    assert_eq!(
        send(&implementer, &["reviewer"], "review D").await,
        waits(13, WaitReason::ModeratorUnavailable)
    );
    // The waiting limit (section 16): 5 by default.
    for (index, body) in ["review E", "review F", "review G", "review H"]
        .into_iter()
        .enumerate()
    {
        let seq = 14 + i64::try_from(index).unwrap();
        assert_eq!(
            send(&implementer, &["reviewer"], body).await,
            waits(seq, WaitReason::ModeratorUnavailable)
        );
    }
    assert_eq!(
        refused(
            &implementer,
            "send",
            json!({"to": ["reviewer"], "body": "review I"})
        )
        .await,
        HubError::WaitingLimit { limit: 5 }.to_string()
    );

    // A session that was replaced decides nothing and sends nothing
    // (section 10.2): its open session row has `replace_count` 0, and the
    // member row of the fixture 1. Its token still reaches the bus here: the supervisor
    // revokes it at a replace, and this test has no supervisor.
    gate.store
        .supervisor()
        .open_session(
            &lead_id,
            &SessionId::from("old-session"),
            SessionOrigin::Started,
            Route::Subscription,
            0,
        )
        .await
        .unwrap();
    let replaced = HubError::SessionReplaced.to_string();
    for (tool, args) in [
        ("allow", json!({"seq": 13})),
        (
            "redirect",
            json!({"seq": 13, "to": ["tester"], "reason": "x"}),
        ),
        ("refuse", json!({"seq": 13, "reason": "x"})),
        ("send", json!({"to": ["impl"], "body": "still here"})),
        ("close_room", json!({"summary": "done"})),
        // The bus refuses the tools that only read too (section 7.5), and
        // the tools of #459 (`docs/design-agent-view.md`, section 5.4).
        ("read_log", json!({"since_seq": 0})),
        ("members", json!({"prompts": true})),
        ("read_turns", json!({"member": "impl"})),
        ("stop_turn", json!({"member": "impl"})),
        ("compact", json!({"member": "impl"})),
        ("restart", json!({"member": "impl"})),
    ] {
        assert_eq!(refused(&moderator, tool, args).await, replaced, "{tool}");
    }
    // An unknown tool gets no check of the session
    // (`docs/design-agent-view.md`, section 6.8).
    assert!(
        refused(&moderator, "request_compact", json!({"member": "impl"}))
            .await
            .starts_with("unknown tool \"request_compact\"; the tools are: "),
    );
    // Another member is not refused.
    assert_eq!(
        seqs(&log(&tester, json!({"since_seq": 12})).await),
        [13, 14, 15, 16, 17]
    );
    assert_eq!(gate.state(13).await, RoutingState::NeedsRouting);

    for client in [moderator, implementer, reviewer, tester] {
        client.cancel().await.unwrap();
    }
    gate.stop().await;
}

/// `send` in a room with no moderator (rule 7): the message waits for the
/// human, and the result says so.
#[tokio::test]
async fn send_in_a_room_with_no_moderator_waits_for_the_human() {
    let (gate, ids) = Gate::start(Fixture::new().await).await;
    let implementer = gate.client(&ids.implementer).await;
    assert_eq!(
        send(&implementer, &["reviewer"], "please review").await,
        waits(1, WaitReason::NoModerator)
    );
    assert_eq!(gate.state(1).await, RoutingState::NeedsHuman);
    // Another agent reads no body of it; the sender does.
    let reviewer = gate.client(&ids.reviewer).await;
    assert_eq!(log(&reviewer, json!({})).await[0]["withheld"], "waiting");
    assert_eq!(
        log(&implementer, json!({})).await[0]["body"],
        "please review"
    );
    implementer.cancel().await.unwrap();
    reviewer.cancel().await.unwrap();
    gate.stop().await;
}

/// The moderator reads the whole body of a waiting message that the turn
/// input cuts (`GATE_PREVIEW_BYTES`), with exactly the call that its card
/// names: `read_log(since_seq: seq - 1, limit: 1)` (review of PR #405 and of
/// PR #412). Another agent gets the row with `withheld`.
#[tokio::test]
async fn the_moderator_reads_a_long_waiting_body_whole() {
    let (gate, ids) = Gate::start(Fixture::with_tester().await).await;
    let moderator = gate.client(ids.moderator.as_ref().unwrap()).await;
    let implementer = gate.client(&ids.implementer).await;
    let tester = gate.client(ids.tester.as_ref().unwrap()).await;
    // Two messages first, so that `seq - 1` is not 0.
    send(&implementer, &["human"], "a note").await;
    send(&implementer, &["lead"], "a question").await;
    let body: String = (0..crate::model::GATE_PREVIEW_BYTES + 1000)
        .map(|index| char::from(b'a' + u8::try_from(index % 26).unwrap()))
        .collect::<String>()
        + "\nthe end";
    assert!(body.len() > crate::model::GATE_PREVIEW_BYTES + 1000);
    let seq = send(&implementer, &["reviewer"], &body).await["seq"]
        .as_i64()
        .unwrap();
    assert_eq!(seq, 3);
    let rows = log(&moderator, json!({"since_seq": seq - 1, "limit": 1})).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["seq"], seq);
    assert_eq!(rows[0]["body"].as_str().unwrap(), body);
    assert!(rows[0].get("withheld").is_none());
    let rows = log(&tester, json!({"since_seq": seq - 1, "limit": 1})).await;
    assert_eq!(rows[0]["body"], "");
    assert_eq!(rows[0]["withheld"], "waiting");
    for client in [moderator, implementer, tester] {
        client.cancel().await.unwrap();
    }
    gate.stop().await;
}
