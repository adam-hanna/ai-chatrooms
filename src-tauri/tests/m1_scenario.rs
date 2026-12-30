//! The M1 scenario (issue #75; PRD 13, M1 "done when"; `docs/design.md`,
//! sections 4.4 and 9, "M1 scenario").
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory: the store, the hub, the bus on loopback, the supervisor and the
//! provider service. The agents are two `FakeProvider` values with two
//! provider IDs, so the room mixes providers. The fake agents call the bus
//! over HTTP with an MCP client (`HttpFakeBus`), with the bus URL of their
//! `LaunchConfig`, as a CLI does. The test drives the core only through the
//! functions behind the Tauri commands, and reads the events of a sink and
//! the rows of the store. No test runs a real CLI.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    create_room_with, get_room_with, post_message_with, read_messages_with, retry_member_with,
};
use ai_chatrooms::drivers::fake::{
    FakeBus, FakeCall, FakeControl, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{CredentialState, DriverFactory};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    DeliveryState, MemberErrorKind, MemberId, MemberState, MessageDraft, MessageKind, MessageView,
    NewAgent, NewRoom, ProviderId, RoomId, TurnState,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use common::{HttpFakeBus, Sink, WAIT, call_over_http, eventually};
use serde_json::json;

/// The provider of `impl`.
const PROVIDER_A: &str = "fake-a";
/// The provider of `reviewer`.
const PROVIDER_B: &str = "fake-b";
/// M5 (`docs/design-m5.md`, section 13.1): the provider of the moderator.
/// It has no script: the fake moderator allows each gate item.
const PROVIDER_M: &str = "fake-m";
const MODERATOR: &str = "moderator";
const ROOM: &str = "billing";
const IMPL: &str = "impl";
const REVIEWER: &str = "reviewer";

/// Each start of a core binds a free port for its bus. The kill test holds
/// the write side while it checks that the port of a killed bus gets no
/// connection, so that no other test of this binary takes that port then.
static BIND_GUARD: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// The texts of the scenario. Each body is unique, so a test finds each
/// message by its body.
const TASK: &str = "Add the invoice export.";
const RESULTS: [&str; 3] = [
    "Result 1: the export is done.",
    "Result 2: the totals are fixed.",
    "Result 3: the rounding is fixed.",
];
const REVIEWS: [&str; 2] = [
    "Review 1: the totals are wrong.",
    "Review 2: the rounding is wrong.",
];
const APPROVED: &str = "Approved: the export is correct.";

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

fn send(to: &str, body: &str, kind: MessageKind) -> FakeStep {
    FakeStep::Send {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: Some(kind),
    }
}

fn turn(steps: Vec<FakeStep>) -> FakeTurn {
    FakeTurn::new(steps)
}

/// The script of `impl`: each delivery turn sends the next result to
/// `reviewer`.
fn impl_script(results: &[&str]) -> FakeScript {
    FakeScript {
        turns: results
            .iter()
            .map(|body| turn(vec![send(REVIEWER, body, MessageKind::Result)]))
            .collect(),
        ..FakeScript::default()
    }
}

/// The script of `reviewer`: a review comment back to `impl` for each turn of
/// `reviews`, then a final result to the human.
fn reviewer_script(reviews: Vec<FakeTurn>) -> FakeScript {
    let mut turns = reviews;
    turns.push(turn(vec![send("human", APPROVED, MessageKind::Result)]));
    FakeScript {
        turns,
        ..FakeScript::default()
    }
}

fn review_turn(body: &str) -> FakeTurn {
    turn(vec![send(IMPL, body, MessageKind::Task)])
}

/// One data directory and the fakes of one start of the core.
struct Harness {
    dir: PathBuf,
    sink: Arc<Sink>,
    a: FakeControl,
    provider_a: Arc<FakeProvider>,
    b: FakeControl,
    provider_b: Arc<FakeProvider>,
    m: FakeControl,
    provider_m: Arc<FakeProvider>,
    bus: Arc<HttpFakeBus>,
}

impl Harness {
    fn new(dir: &Path) -> Self {
        let (provider_a, a) = FakeProvider::new(PROVIDER_A);
        let (provider_b, b) = FakeProvider::new(PROVIDER_B);
        let (provider_m, m) = FakeProvider::new(PROVIDER_M);
        let bus = Arc::new(HttpFakeBus::default());
        a.bus(bus.clone() as Arc<dyn FakeBus>);
        b.bus(bus.clone() as Arc<dyn FakeBus>);
        m.bus(bus.clone() as Arc<dyn FakeBus>);
        Self {
            dir: dir.to_path_buf(),
            sink: Arc::new(Sink::default()),
            a,
            provider_a,
            b,
            provider_b,
            m,
            provider_m,
            bus,
        }
    }

    /// The control of the provider of an agent.
    fn control(&self, name: &str) -> &FakeControl {
        if name == IMPL { &self.a } else { &self.b }
    }

    fn scripts(&self, impl_: FakeScript, reviewer: FakeScript) {
        self.a.script_for_text(&prompt_of(IMPL), impl_);
        self.b.script_for_text(&prompt_of(REVIEWER), reviewer);
    }

    async fn start(&self) -> Core {
        let config = CoreConfig::new(
            "test",
            "0",
            &self.dir,
            vec![
                self.provider_a.clone() as Arc<dyn DriverFactory>,
                self.provider_b.clone() as Arc<dyn DriverFactory>,
                self.provider_m.clone() as Arc<dyn DriverFactory>,
            ],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(
                BTreeMap::new(),
                &[
                    ProviderId::from(PROVIDER_A),
                    ProviderId::from(PROVIDER_B),
                    ProviderId::from(PROVIDER_M),
                ],
            ),
        );
        let bind = BIND_GUARD.read().await;
        let core = Core::start_with(config).await.unwrap();
        drop(bind);
        // `Core::abort` then also waits for the turn tasks of the fakes.
        self.a.hold_core_token(core.weak_token());
        self.b.hold_core_token(core.weak_token());
        self.m.hold_core_token(core.weak_token());
        core
    }

    async fn eventually(&self, what: &str, check: impl AsyncFnMut() -> bool) {
        eventually(&self.sink, what, check).await;
    }

    /// Waits until each member is `idle` and has nothing pending.
    ///
    /// The hub commits a claim (`in_turn`) before the actor sets `running`,
    /// so the snapshot alone can show `idle` with nothing pending while a
    /// member holds a claimed delivery. The wait thus also reads the store:
    /// no delivery of the room is `pending` or `in_turn`, and no turn row of
    /// an agent is `running`.
    async fn wait_at_rest(&self, core: &Core, room: &RoomId) {
        self.eventually(
            "each member is idle, no delivery is open and no turn runs",
            async || {
                let snapshot = get_room_with(core, room.clone()).await.unwrap();
                let idle = snapshot.members.iter().all(|member| {
                    member.name == "human"
                        || (member.state == MemberState::Idle && member.pending_deliveries == 0)
                });
                if !idle {
                    return false;
                }
                for message in messages(core, room).await {
                    let deliveries = core.store().deliveries(room, message.seq).await.unwrap();
                    if deliveries.iter().any(|delivery| {
                        matches!(
                            delivery.state,
                            DeliveryState::Pending | DeliveryState::InTurn
                        )
                    }) {
                        return false;
                    }
                }
                for member in &snapshot.members {
                    let turns = core
                        .store()
                        .supervisor()
                        .turns_of(&member.id)
                        .await
                        .unwrap();
                    if turns.iter().any(|turn| turn.state == TurnState::Running) {
                        return false;
                    }
                }
                true
            },
        )
        .await;
    }

    /// Shuts the core down in its limit, and checks that the fakes left no
    /// task and saw no break of the driver contract (one turn at a time is
    /// one of these rules).
    async fn shut_down(&self, core: &Core) {
        tokio::time::timeout(
            CORE_SHUTDOWN_LIMIT + std::time::Duration::from_secs(1),
            core.shutdown(),
        )
        .await
        .expect("the shutdown returns in its limit");
        tokio::time::timeout(WAIT, core.abort())
            .await
            .expect("no task of the core is left after the shutdown");
        for fake in [&self.a, &self.b] {
            assert_eq!(fake.live_tasks(), 0);
            assert_eq!(fake.violations(), Vec::<String>::new());
        }
    }
}

fn data_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn repo(dir: &Path) -> PathBuf {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    repo
}

/// Creates the room with `impl` (provider A) and `reviewer` (provider B).
async fn create_room(core: &Core, repo: &Path) -> (RoomId, HashMap<String, MemberId>) {
    let agent = |name: &str, provider: &str| NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(provider),
        model: None,
        effort: None,
        prompt: prompt_of(name),
        is_moderator: false,
        worktree: false,
        permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    };
    let spec = NewRoom {
        full_auto: false,
        name: ROOM.to_owned(),
        brief: "Build the invoice export.".to_owned(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: vec![agent(IMPL, PROVIDER_A), agent(REVIEWER, PROVIDER_B)],
        base_branch: None,
        settings: Default::default(),
        moderator: Some(ai_chatrooms::model::NewModerator {
            name: MODERATOR.to_owned(),
            settings: ai_chatrooms::model::ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(PROVIDER_M),
                model: None,
                effort: None,
                prompt: prompt_of(MODERATOR),
                context_policy: None,
                compact_threshold: None,
            },
        }),
    };
    let snapshot = create_room_with(core, spec).await.unwrap();
    let ids = snapshot
        .members
        .iter()
        .map(|member| (member.name.clone(), member.id.clone()))
        .collect();
    (snapshot.room.id, ids)
}

async fn post_task(core: &Core, room: &RoomId) -> i64 {
    let draft = MessageDraft {
        to: vec![IMPL.to_owned()],
        body: TASK.to_owned(),
        kind: Some(MessageKind::Task),
        reply_to: None,
        urgent: false,
    };
    post_message_with(core, room.clone(), draft)
        .await
        .unwrap()
        .seq
}

async fn messages(core: &Core, room: &RoomId) -> Vec<MessageView> {
    read_messages_with(core, room.clone(), Some(0), None)
        .await
        .unwrap()
}

/// The state and the attempts of the delivery of `seq` to `member`, if it
/// exists.
async fn find_delivery(
    core: &Core,
    room: &RoomId,
    seq: i64,
    member: &MemberId,
) -> Option<(DeliveryState, u32)> {
    core.store()
        .deliveries(room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == *member)
        .map(|delivery| (delivery.state, delivery.attempts))
}

/// The state and the attempts of the delivery of `seq` to `member`.
async fn delivery(core: &Core, room: &RoomId, seq: i64, member: &MemberId) -> (DeliveryState, u32) {
    find_delivery(core, room, seq, member)
        .await
        .unwrap_or_else(|| panic!("message {seq} has no delivery for {member}"))
}

/// The reviewer waits at its gate in the turn of #4: the delivery is
/// `in_turn`, and its turn runs.
async fn reviewer_waits(core: &Core, room: &RoomId, reviewer: &MemberId) -> bool {
    find_delivery(core, room, 4, reviewer).await.map(|d| d.0) == Some(DeliveryState::InTurn)
        && core
            .store()
            .supervisor()
            .turns_of(reviewer)
            .await
            .unwrap()
            .iter()
            .any(|turn| turn.state == TurnState::Running)
}

/// The token of a bus URL: its last path segment.
fn token_of(url: &str) -> &str {
    url.rsplit('/').next().unwrap()
}

/// The path of a bus URL, with the token: all after `host:port`.
fn path_of(url: &str) -> &str {
    let rest = url.strip_prefix("http://").unwrap();
    &rest[rest.find('/').unwrap()..]
}

/// The texts of each `prompt` of a member, in order.
fn prompts(fake: &FakeControl, member: &MemberId) -> Vec<String> {
    fake.calls(member)
        .into_iter()
        .filter_map(|call| match call {
            FakeCall::Prompt(text) => Some(text),
            _ => None,
        })
        .collect()
}

/// The first turn text (PRD 8.2): the template of the repository, with no
/// line end at the end.
fn first_turn_text() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates/first_turn.txt");
    std::fs::read_to_string(path).unwrap().trim_end().to_owned()
}

/// One message of a turn input.
struct Item<'a> {
    seq: i64,
    from: &'a str,
    kind: MessageKind,
    body: &'a str,
}

/// The marker of a turn input: the hex of `[marker <hex>]` on its first line.
fn marker_of(text: &str) -> String {
    let rest = text
        .strip_prefix("[marker ")
        .unwrap_or_else(|| panic!("no marker at the start of the turn input:\n{text}"));
    let end = rest.find(']').unwrap();
    let marker = &rest[..end];
    assert_eq!(marker.len(), 32, "a marker of 16 bytes as hex");
    assert!(
        marker
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    marker.to_owned()
}

/// The turn input of PRD 7.4 (`docs/design.md`, section 4.2), written from
/// the specification: the first line with the marker, the room and the
/// recipient, each message between two marker lines, and the last line.
fn turn_input(marker: &str, recipient: &str, items: &[Item<'_>]) -> String {
    let count = items.len();
    let noun = if count == 1 { "message" } else { "messages" };
    let mut text = format!(
        "[marker {marker}] [room \"{ROOM}\"] {count} new {noun} for you (\"{recipient}\")."
    );
    for item in items {
        let label = if item.from == "human" {
            " (the human)"
        } else {
            ""
        };
        let kind = match item.kind {
            MessageKind::Message => String::new(),
            other => format!(", {}", other.as_str()),
        };
        text.push_str(&format!(
            "\n\n<<<{marker} #{} from \"{}\"{label}{kind}>>>\n{}\n<<<{marker} end #{}>>>",
            item.seq, item.from, item.body, item.seq
        ));
    }
    text.push_str(
        "\n\nReply with the send tool. If no reply is needed, end your turn without sending.",
    );
    text
}

/// Checks that `text` is the turn input of PRD 7.4 for these messages.
fn assert_turn_input(text: &str, recipient: &str, items: &[Item<'_>]) {
    let marker = marker_of(text);
    assert_eq!(text, turn_input(&marker, recipient, items));
}

/// The states of the `member://changed` events of a member, with each run of
/// one state as one entry.
fn states_of(events: &[UiEvent], member: &MemberId) -> Vec<MemberState> {
    let mut states: Vec<MemberState> = Vec::new();
    for event in events {
        if let UiEvent::MemberChanged(view) = event
            && view.id == *member
            && states.last() != Some(&view.state)
        {
            states.push(view.state);
        }
    }
    states
}

/// The `seq` of each `message://appended` event of the room, in order.
fn appended(events: &[UiEvent], room: &RoomId) -> Vec<i64> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::MessageAppended(view) if view.room_id == *room => Some(view.seq),
            _ => None,
        })
        .collect()
}

/// The expected log of the three round trips: `seq`, sender name, body, kind.
fn expected_log() -> Vec<(i64, &'static str, &'static str, MessageKind)> {
    vec![
        (1, "human", TASK, MessageKind::Task),
        (2, IMPL, RESULTS[0], MessageKind::Result),
        (3, REVIEWER, REVIEWS[0], MessageKind::Task),
        (4, IMPL, RESULTS[1], MessageKind::Result),
        (5, REVIEWER, REVIEWS[1], MessageKind::Task),
        (6, IMPL, RESULTS[2], MessageKind::Result),
        (7, REVIEWER, APPROVED, MessageKind::Result),
    ]
}

/// Checks the log of the room against [`expected_log`]: `seq` 1 to 7 with no
/// gap, the sender, the body and the kind of each message, and `depth` one
/// more for each hop. Then checks that each delivery is `done`, with
/// `attempts` from `attempts_of`.
async fn assert_log(
    core: &Core,
    room: &RoomId,
    ids: &HashMap<String, MemberId>,
    attempts_of: impl Fn(i64) -> u32,
) {
    let log = messages(core, room).await;
    let expected = expected_log();
    assert_eq!(
        log.iter().map(|message| message.seq).collect::<Vec<_>>(),
        expected.iter().map(|(seq, ..)| *seq).collect::<Vec<_>>(),
        "seq 1 to n with no gap"
    );
    for (message, (seq, from, body, kind)) in log.iter().zip(&expected) {
        assert_eq!(message.from, ids[*from], "the sender of #{seq}");
        assert_eq!(message.body, *body, "the body of #{seq}");
        assert_eq!(message.kind, *kind, "the kind of #{seq}");
        assert_eq!(i64::from(message.depth), seq - 1, "the depth of #{seq}");
        assert!(message.failed_for.is_empty(), "#{seq} failed for nobody");
        // Each message but the last goes to one agent: the other one, or
        // `impl` for the task of the human.
        let to = match *from {
            "human" | REVIEWER => IMPL,
            _ => REVIEWER,
        };
        if *seq < 7 {
            assert_eq!(
                delivery(core, room, *seq, &ids[to]).await,
                (DeliveryState::Done, attempts_of(*seq)),
                "the delivery of #{seq} to {to}"
            );
        } else {
            // The final result goes to the human, who gets no delivery.
            assert!(
                core.store()
                    .deliveries(room, *seq)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Scenario 1: three review and fix round trips
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_review_and_fix_round_trips_complete_with_no_further_input() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    h.scripts(
        impl_script(&RESULTS),
        reviewer_script(vec![review_turn(REVIEWS[0]), review_turn(REVIEWS[1])]),
    );
    let core = h.start().await;
    let (room, ids) = create_room(&core, &repo).await;
    let (impl_id, reviewer_id) = (ids[IMPL].clone(), ids[REVIEWER].clone());
    h.wait_at_rest(&core, &room).await;

    assert_eq!(post_task(&core, &room).await, 1);
    h.eventually("the final result of the reviewer", async || {
        messages(&core, &room).await.len() == 7
    })
    .await;
    h.wait_at_rest(&core, &room).await;

    // The log, the deliveries and the depths.
    assert_log(&core, &room, &ids, |_| 0).await;

    // The first prompt of each agent is the first turn text. Each later
    // prompt has the exact shape of PRD 7.4.
    let impl_prompts = prompts(&h.a, &impl_id);
    let reviewer_prompts = prompts(&h.b, &reviewer_id);
    assert_eq!(
        impl_prompts.len(),
        4,
        "the first turn and three delivery turns"
    );
    assert_eq!(
        reviewer_prompts.len(),
        4,
        "the first turn and three delivery turns"
    );
    assert_eq!(impl_prompts[0], first_turn_text());
    assert_eq!(reviewer_prompts[0], first_turn_text());
    let log = expected_log();
    let item = |index: usize| {
        let (seq, from, body, kind) = log[index];
        Item {
            seq,
            from,
            kind,
            body,
        }
    };
    for (turn, index) in [(1, 0), (2, 2), (3, 4)] {
        assert_turn_input(&impl_prompts[turn], IMPL, &[item(index)]);
    }
    for (turn, index) in [(1, 1), (2, 3), (3, 5)] {
        assert_turn_input(&reviewer_prompts[turn], REVIEWER, &[item(index)]);
    }
    // Each turn input has a new marker.
    let markers: Vec<String> = impl_prompts[1..]
        .iter()
        .chain(&reviewer_prompts[1..])
        .map(|text| marker_of(text))
        .collect();
    let mut unique = markers.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        markers.len(),
        "a new marker for each turn input"
    );

    // The sink: `message://appended` for each `seq` in order, and
    // `member://changed` with `running` then `idle` for each delivery turn.
    // M5 (`docs/design-m5.md`, sections 4.1 and 5.3): each message of an
    // agent to the other agent (#2 to #6) waits at the gate and comes two
    // times: at the post, and again at the gate decision `allow` of the
    // moderator.
    //
    // `wait_at_rest` reads the state of the room, not the sink. The event
    // of the last `idle` can come to the sink a short time after the state:
    // wait for it (issue #456).
    h.eventually("the sink shows each agent idle", async || {
        let events = h.sink.events();
        [&impl_id, &reviewer_id]
            .iter()
            .all(|id| states_of(&events, id).last() == Some(&MemberState::Idle))
    })
    .await;
    let events = h.sink.events();
    assert_eq!(
        appended(&events, &room),
        [1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7]
    );
    for id in [&impl_id, &reviewer_id] {
        let states = states_of(&events, id);
        let turns = states
            .windows(2)
            .filter(|pair| pair == &[MemberState::Running, MemberState::Idle])
            .count();
        assert_eq!(turns, 3, "three delivery turns: {states:?}");
        assert_eq!(states.last(), Some(&MemberState::Idle), "{states:?}");
    }

    // `from` is the member of the token. The two URLs differ, and each one
    // resolves to its member. A `send` on the URL of the reviewer is a
    // message of the reviewer, whatever the caller is.
    let url_of = |fake: &FakeControl, id: &MemberId| {
        fake.launches(id)
            .last()
            .unwrap()
            .bus_url
            .expose()
            .to_owned()
    };
    let impl_url = url_of(&h.a, &impl_id);
    let reviewer_url = url_of(&h.b, &reviewer_id);
    assert_ne!(impl_url, reviewer_url);
    let bus = core.bus().unwrap();
    for (url, id) in [(&impl_url, &impl_id), (&reviewer_url, &reviewer_id)] {
        let resolved = bus
            .resolve(&ai_chatrooms::drivers::BusUrl::new(url.clone()))
            .unwrap();
        assert_eq!(resolved.member, *id);
        assert_eq!(resolved.room, room);
    }
    let sent = call_over_http(
        &reviewer_url,
        "send",
        json!({"to": ["human"], "body": "sent on the URL of the reviewer"}),
    )
    .await
    .unwrap();
    assert_eq!(sent["seq"], 8);
    let last = messages(&core, &room).await.pop().unwrap();
    assert_eq!((last.seq, &last.from), (8, &reviewer_id));
    // Each `send` of the scenario went over HTTP, with the URL of its agent.
    // M5: the moderator called `allow` over HTTP, with its own URL, one time
    // for each message of an agent to the other agent (#2 to #6).
    let moderator_url = url_of(&h.m, &ids[MODERATOR]);
    let (allows, calls): (Vec<_>, Vec<_>) = h
        .bus
        .calls()
        .into_iter()
        .partition(|(url, ..)| *url == moderator_url);
    assert_eq!(calls.len(), 6, "three sends of each agent");
    for (url, tool, outcome) in &calls {
        assert_eq!(tool, "send");
        assert!(outcome.is_ok(), "{outcome:?}");
        assert!(*url == impl_url || *url == reviewer_url);
    }
    assert_eq!(allows.len(), 5, "one gate decision for each of #2 to #6");
    for (_, tool, outcome) in &allows {
        assert_eq!(tool, "allow");
        assert!(outcome.is_ok(), "{outcome:?}");
    }
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// Scenario 2: a kill of the core in a turn, and a relaunch
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kill_in_a_turn_and_a_relaunch_lose_no_message() {
    let dir = data_dir();
    let repo = repo(dir.path());

    // The first run: the second review waits at a gate, and the core dies
    // there.
    let h = Harness::new(dir.path());
    let held_review = turn(vec![
        FakeStep::Wait("killed here".to_owned()),
        send(IMPL, REVIEWS[1], MessageKind::Task),
    ]);
    h.scripts(
        impl_script(&RESULTS),
        reviewer_script(vec![review_turn(REVIEWS[0]), held_review]),
    );
    let core = h.start().await;
    let (room, ids) = create_room(&core, &repo).await;
    let (impl_id, reviewer_id) = (ids[IMPL].clone(), ids[REVIEWER].clone());
    h.wait_at_rest(&core, &room).await;
    post_task(&core, &room).await;
    // Only the reviewer is in a turn at the kill: `impl` finished the turn
    // that sent #4 (its delivery of #3 is `done`), and is idle.
    h.eventually(
        "the second review waits at its gate, and impl is idle",
        async || {
            find_delivery(&core, &room, 3, &impl_id).await.map(|d| d.0) == Some(DeliveryState::Done)
                && get_room_with(&core, room.clone())
                    .await
                    .unwrap()
                    .members
                    .iter()
                    .any(|m| m.id == impl_id && m.state == MemberState::Idle)
                && reviewer_waits(&core, &room, &reviewer_id).await
        },
    )
    .await;
    let mut sessions = HashMap::new();
    let mut old_urls = HashMap::new();
    for (name, id) in [(IMPL, &impl_id), (REVIEWER, &reviewer_id)] {
        let row = core
            .store()
            .supervisor()
            .open_session_of(id)
            .await
            .unwrap()
            .unwrap();
        sessions.insert(name, row.vendor);
        let url = h.control(name).launches(id).last().unwrap().bus_url.clone();
        old_urls.insert(name, url);
    }
    let addr = core.bus().unwrap().local_addr();

    // The kill: no shutdown step runs. Then the old bus gets no connection.
    {
        let _no_bind = BIND_GUARD.write().await;
        tokio::time::timeout(WAIT, core.abort())
            .await
            .expect("the abort waits for each task of the core");
        assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    }
    drop(core);

    // The relaunch on the same directory, with new fake providers. Their
    // scripts continue the round trips: the reviewer gets the message of the
    // killed turn again.
    let h2 = Harness::new(dir.path());
    h2.scripts(
        impl_script(&RESULTS[2..]),
        reviewer_script(vec![review_turn(REVIEWS[1])]),
    );
    let core = h2.start().await;
    h2.eventually("the final result of the reviewer", async || {
        messages(&core, &room).await.len() == 7
    })
    .await;
    h2.wait_at_rest(&core, &room).await;

    // No message of the first run is lost, and each delivery is `done`. The
    // kill counted one attempt for the delivery of the killed turn (the
    // startup recovery, PRD 7.4), and no delivery is `failed`.
    assert_log(&core, &room, &ids, |seq| u32::from(seq == 4)).await;

    // Each agent resumed the session of the first run, with a new bus URL.
    // The old token does not work on the new bus: the test sends it to the
    // address of the new bus, and the bus answers `404` (an unknown token).
    let new_addr = core.bus().unwrap().local_addr();
    for (name, id) in [(IMPL, &impl_id), (REVIEWER, &reviewer_id)] {
        let calls = h2.control(name).calls(id);
        assert_eq!(
            calls.first(),
            Some(&FakeCall::Resume(sessions[name].clone())),
            "{name}: {calls:?}"
        );
        assert!(!calls.contains(&FakeCall::Start), "{name}: {calls:?}");
        let new_url = h2
            .control(name)
            .launches(id)
            .last()
            .unwrap()
            .bus_url
            .clone();
        assert_ne!(
            token_of(new_url.expose()),
            token_of(old_urls[name].expose()),
            "{name}"
        );
        let old_token_on_new_bus = format!("http://{new_addr}{}", path_of(old_urls[name].expose()));
        let old = call_over_http(
            &old_token_on_new_bus,
            "send",
            json!({"to": ["human"], "body": "an old token"}),
        )
        .await;
        let error = old.expect_err("the new bus refuses the old token");
        assert!(error.message.contains("404"), "{name}: {error}");
    }
    // The message of the killed turn is delivered again: the first prompt of
    // the new reviewer driver carries #4, in the exact shape of PRD 7.4.
    let reviewer_prompts = prompts(&h2.b, &reviewer_id);
    assert_turn_input(
        &reviewer_prompts[0],
        REVIEWER,
        &[Item {
            seq: 4,
            from: IMPL,
            kind: MessageKind::Result,
            body: RESULTS[1],
        }],
    );
    assert_eq!(messages(&core, &room).await.len(), 7, "no old URL posted");
    h2.shut_down(&core).await;
    for fake in [&h.a, &h.b] {
        assert_eq!(fake.violations(), Vec::<String>::new());
    }
}

/// Waits until the member runs a turn: its delivery of `seq` is `in_turn`
/// and it has a `turns` row in `running`. The hub commits `in_turn` before
/// the actor reads the claim, so the turn row is the sign that the turn runs.
async fn wait_turn_runs(h: &Harness, core: &Core, room: &RoomId, seq: i64, member: &MemberId) {
    h.eventually(&format!("the turn of #{seq} runs"), async || {
        find_delivery(core, room, seq, member).await.map(|d| d.0) == Some(DeliveryState::InTurn)
            && core
                .store()
                .supervisor()
                .turns_of(member)
                .await
                .unwrap()
                .iter()
                .any(|turn| turn.state == TurnState::Running)
    })
    .await;
}

/// One turn at a time (PRD 7.4): a message that arrives while its member
/// runs a turn waits, and the member gets it in its next turn. The fake
/// driver records a `prompt` during a running turn as a violation (and
/// panics), so a supervisor that starts a second turn fails here (review of
/// PR #160, P1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_for_a_busy_member_waits_for_its_next_turn() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    let busy = turn(vec![
        FakeStep::Wait("busy".to_owned()),
        send(REVIEWER, RESULTS[0], MessageKind::Result),
    ]);
    h.scripts(
        FakeScript {
            turns: vec![busy, turn(Vec::new())],
            ..FakeScript::default()
        },
        FakeScript::default(),
    );
    let core = h.start().await;
    let (room, ids) = create_room(&core, &repo).await;
    let impl_id = ids[IMPL].clone();
    h.wait_at_rest(&core, &room).await;

    assert_eq!(post_task(&core, &room).await, 1);
    wait_turn_runs(&h, &core, &room, 1, &impl_id).await;
    // A second message for `impl` while its turn runs.
    const SECOND: &str = "Also export the credit notes.";
    let draft = MessageDraft {
        to: vec![IMPL.to_owned()],
        body: SECOND.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    let second = post_message_with(&core, room.clone(), draft)
        .await
        .unwrap()
        .seq;
    assert_eq!(second, 2);
    h.eventually("the second message waits", async || {
        get_room_with(&core, room.clone())
            .await
            .unwrap()
            .members
            .iter()
            .any(|m| m.id == impl_id && m.pending_deliveries == 1)
    })
    .await;
    assert_eq!(
        prompts(&h.a, &impl_id).len(),
        2,
        "no prompt while the turn runs"
    );

    h.a.release("busy");
    h.eventually("the second message is done", async || {
        find_delivery(&core, &room, second, &impl_id)
            .await
            .map(|d| d.0)
            == Some(DeliveryState::Done)
    })
    .await;
    h.wait_at_rest(&core, &room).await;
    // The second message came in the next turn, alone.
    let impl_prompts = prompts(&h.a, &impl_id);
    assert_eq!(
        impl_prompts.len(),
        3,
        "the first turn and two delivery turns"
    );
    assert_turn_input(
        &impl_prompts[2],
        IMPL,
        &[Item {
            seq: second,
            from: "human",
            kind: MessageKind::Message,
            body: SECOND,
        }],
    );
    assert_eq!(h.a.violations(), Vec::<String>::new());
    h.shut_down(&core).await;
}

/// A kill while both agents are in a turn (review of PR #160, P2-1): `impl`
/// waits after its `send` of #4, and `reviewer` waits in its turn of #4. The
/// recovery counts one attempt for each `in_turn` delivery (PRD 7.4: "the app
/// restarts mid-turn"; design 4.4), and each agent gets its message again.
/// Nothing is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kill_while_both_agents_are_in_a_turn_counts_one_attempt_for_each() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    let impl_second = turn(vec![
        send(REVIEWER, RESULTS[1], MessageKind::Result),
        FakeStep::Wait("impl after its send".to_owned()),
    ]);
    let reviewer_second = turn(vec![FakeStep::Wait("reviewer".to_owned())]);
    h.scripts(
        FakeScript {
            turns: vec![
                turn(vec![send(REVIEWER, RESULTS[0], MessageKind::Result)]),
                impl_second,
            ],
            ..FakeScript::default()
        },
        reviewer_script(vec![review_turn(REVIEWS[0]), reviewer_second]),
    );
    let core = h.start().await;
    let (room, ids) = create_room(&core, &repo).await;
    let (impl_id, reviewer_id) = (ids[IMPL].clone(), ids[REVIEWER].clone());
    h.wait_at_rest(&core, &room).await;
    post_task(&core, &room).await;
    wait_turn_runs(&h, &core, &room, 3, &impl_id).await;
    wait_turn_runs(&h, &core, &room, 4, &reviewer_id).await;
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("the abort waits for each task of the core");
    drop(core);

    // The relaunch. Each agent ends its turn with no send.
    let h2 = Harness::new(dir.path());
    h2.scripts(FakeScript::default(), FakeScript::default());
    let core = h2.start().await;
    h2.wait_at_rest(&core, &room).await;

    let log = messages(&core, &room).await;
    assert_eq!(
        log.iter().map(|m| m.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4],
        "nothing is lost, and no message comes twice"
    );
    assert_eq!(
        delivery(&core, &room, 1, &impl_id).await,
        (DeliveryState::Done, 0)
    );
    assert_eq!(
        delivery(&core, &room, 2, &reviewer_id).await,
        (DeliveryState::Done, 0)
    );
    assert_eq!(
        delivery(&core, &room, 3, &impl_id).await,
        (DeliveryState::Done, 1)
    );
    assert_eq!(
        delivery(&core, &room, 4, &reviewer_id).await,
        (DeliveryState::Done, 1)
    );
    // The first prompt of each new driver carries its message again.
    assert_turn_input(
        &prompts(&h2.a, &impl_id)[0],
        IMPL,
        &[Item {
            seq: 3,
            from: REVIEWER,
            kind: MessageKind::Task,
            body: REVIEWS[0],
        }],
    );
    assert_turn_input(
        &prompts(&h2.b, &reviewer_id)[0],
        REVIEWER,
        &[Item {
            seq: 4,
            from: IMPL,
            kind: MessageKind::Result,
            body: RESULTS[1],
        }],
    );
    // The kill ran no shutdown step on the old drivers.
    for (fake, id) in [(&h.a, &impl_id), (&h.b, &reviewer_id)] {
        assert!(!fake.calls(id).contains(&FakeCall::Shutdown));
        assert_eq!(fake.live_tasks(), 0);
        assert_eq!(fake.violations(), Vec::<String>::new());
    }
    h2.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// Scenario 3: one provider needs a login
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_that_needs_a_login_takes_its_message_after_retry() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    // `impl` sends one result to the reviewer. The reviewer ends its turn
    // with no send.
    h.scripts(impl_script(&RESULTS[..1]), FakeScript::default());
    h.b.set_credential_state(CredentialState::LoginNeeded);
    let core = h.start().await;
    let (room, ids) = create_room(&core, &repo).await;
    let (impl_id, reviewer_id) = (ids[IMPL].clone(), ids[REVIEWER].clone());

    h.eventually("the reviewer needs a login", async || {
        let snapshot = get_room_with(&core, room.clone()).await.unwrap();
        let reviewer = snapshot
            .members
            .iter()
            .find(|m| m.id == reviewer_id)
            .unwrap();
        reviewer.state == MemberState::Error
            && reviewer.error.as_ref().map(|error| error.kind) == Some(MemberErrorKind::LoginNeeded)
    })
    .await;
    // No driver of the reviewer started.
    assert!(h.b.calls(&reviewer_id).is_empty());

    // The other agent works: it takes the task and sends its result.
    post_task(&core, &room).await;
    h.eventually("the result of impl", async || {
        messages(&core, &room).await.len() == 2
    })
    .await;
    h.eventually("impl is idle", async || {
        let snapshot = get_room_with(&core, room.clone()).await.unwrap();
        snapshot
            .members
            .iter()
            .any(|m| m.id == impl_id && m.state == MemberState::Idle)
    })
    .await;
    assert_eq!(
        delivery(&core, &room, 1, &impl_id).await,
        (DeliveryState::Done, 0)
    );
    // M5: the result waits at the gate until the moderator allows it.
    h.eventually("the gate decision of the moderator", async || {
        find_delivery(&core, &room, 2, &reviewer_id).await.is_some()
    })
    .await;
    assert_eq!(
        delivery(&core, &room, 2, &reviewer_id).await,
        (DeliveryState::Pending, 0)
    );

    // The login is done. Retry starts the reviewer, and it takes the pending
    // message.
    h.b.set_credential_state(CredentialState::Subscription);
    retry_member_with(&core, reviewer_id.clone()).await.unwrap();
    h.eventually("the reviewer took its message", async || {
        delivery(&core, &room, 2, &reviewer_id).await.0 == DeliveryState::Done
    })
    .await;
    // A login error does not count an attempt (PRD 7.4).
    assert_eq!(
        delivery(&core, &room, 2, &reviewer_id).await,
        (DeliveryState::Done, 0)
    );
    h.wait_at_rest(&core, &room).await;
    let reviewer_prompts = prompts(&h.b, &reviewer_id);
    assert_eq!(reviewer_prompts.len(), 2, "the first turn and the message");
    assert_eq!(reviewer_prompts[0], first_turn_text());
    assert_turn_input(
        &reviewer_prompts[1],
        REVIEWER,
        &[Item {
            seq: 2,
            from: IMPL,
            kind: MessageKind::Result,
            body: RESULTS[0],
        }],
    );
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// Source check (the notes of PR #83 for this issue)
// ---------------------------------------------------------------------------

/// `NotImplemented` is in the pattern of a match arm: it comes before the
/// `=>` of the line. An arm that returns the variant (`_ => Err(..)`) is not.
fn names_it_in_a_pattern(line: &str) -> bool {
    match (line.find("NotImplemented"), line.find("=>")) {
        (Some(name), Some(arrow)) => name < arrow,
        _ => false,
    }
}

/// The `NotImplemented` variants of wave 0 are permanent, and no code may
/// return them now that M1 is complete. Outside test code and comments, each
/// line that names one is its definition (`StoreError`, `ProcessError`,
/// `BusError`) or a match pattern (`NotImplemented` before the `=>` of the
/// line).
///
/// M2 (issue #213) adds two definitions (`HubError`, `SupervisorError`) and
/// the stubs of wave 0 in the files of [`M2_STUB_FILES`]. Each later M2 issue
/// makes its own list empty (`&[]`) when it builds the code. It does not
/// delete its `const` or edit [`M2_STUB_FILES`], so that two issues of one
/// wave do not edit the same lines.
///
/// M3 (issue #270) adds the stubs of wave 0 in the files of
/// [`M3_STUB_FILES`], with the same rule.
///
/// M4 (issue #314) adds the stubs of wave 0 in the files of
/// [`M4_STUB_FILES`], with the same rule.
///
/// M5 (issue 0.1a, #380) adds the stubs of wave 0 in the files of
/// [`M5_STUB_FILES`], with the same rule.
#[test]
fn no_code_outside_tests_makes_a_not_implemented_value() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![src];
    let mut found = Vec::new();
    let mut definitions = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let relative = path.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
        if relative.is_ok_and(|file| {
            M2_STUB_FILES
                .iter()
                .chain(M3_STUB_FILES)
                .chain(M4_STUB_FILES)
                .chain(M5_STUB_FILES)
                .chain(UPDATER_STUB_FILES)
                .flat_map(|files| files.iter())
                .any(|stub| file == Path::new(stub))
        }) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        // The test module of a file is at its end.
        let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
        for (index, line) in code.lines().enumerate() {
            let line = line.trim();
            if line.starts_with("//") || !line.contains("NotImplemented") {
                continue;
            }
            if line == "NotImplemented," || line == "NotImplemented(&'static str)," {
                definitions += 1;
            } else if !names_it_in_a_pattern(line) {
                found.push(format!("{}:{}: {line}", path.display(), index + 1));
            }
        }
    }
    assert_eq!(
        definitions, 5,
        "the three definitions of M1 wave 0 and the two of M2 wave 0"
    );
    assert_eq!(
        found,
        Vec::<String>::new(),
        "code that makes NotImplemented"
    );
}

/// The files with the stubs of M2 wave 0 (issue #213), one list for each
/// issue that builds them. An issue makes only its own list empty.
const M2_STUB_FILES: &[&[&str]] = &[STUBS_215, STUBS_218, STUBS_219, STUBS_223];

/// Issue #215: the store.
const STUBS_215: &[&str] = &[];

/// Issue #218: the room lifecycle.
const STUBS_218: &[&str] = &[];

/// Issue #219: the moderator flow.
const STUBS_219: &[&str] = &[];

/// Issue #223: the model list.
const STUBS_223: &[&str] = &[];

/// The files with the stubs of M3 wave 0 (issue #270), one list for each
/// issue that builds them (`docs/design-m3-issues.md`). An issue makes only
/// its own list empty.
const M3_STUB_FILES: &[&[&str]] = &[STUBS_273, STUBS_276, STUBS_278, STUBS_279, STUBS_280];

/// Issue #273: the store.
const STUBS_273: &[&str] = &[];

/// Issue #276: the hub and the bus.
const STUBS_276: &[&str] = &[];

/// Issue #278: approvals and Stop turn.
const STUBS_278: &[&str] = &[];

/// Issue #279: the context.
const STUBS_279: &[&str] = &[];

/// Issue #280: adoption, the session list, Edit and Start fresh.
const STUBS_280: &[&str] = &[];

/// The files with the stubs of M4 wave 0 (issue #314), one list for each
/// issue that builds them (`docs/design-m4-issues.md`). An issue makes only
/// its own list empty (`&[]`). It does not delete its `const` or edit
/// [`M4_STUB_FILES`].
const M4_STUB_FILES: &[&[&str]] = &[
    STUBS_M4_320,
    STUBS_M4_321,
    STUBS_M4_324,
    STUBS_M4_325,
    STUBS_M4_327,
    STUBS_M4_328,
];

/// Issue #320 (1.3): `drop_handoff_note`.
const STUBS_M4_320: &[&str] = &[];

/// Issue #321 (2.1): the urgent claim and Delete room of the hub and the
/// store.
const STUBS_M4_321: &[&str] = &[];

/// Issue #324 (3.1): the steer. Its hooks keep the M3 behaviour and return
/// no `NotImplemented`.
const STUBS_M4_324: &[&str] = &[];

/// Issue #325 (3.2): the provider commands.
const STUBS_M4_325: &[&str] = &[];

/// Issue #327 (4.1): the export reads and the data commands.
const STUBS_M4_327: &[&str] = &[];

/// Issue #328 (4.2): the test notification.
const STUBS_M4_328: &[&str] = &[];

/// The files with the stubs of M5 wave 0 (`docs/design-m5-issues.md`), one
/// list for each issue that builds them, in the order of the issues. An
/// issue makes only its own list empty (`&[]`). It does not delete its
/// `const` or edit [`M5_STUB_FILES`]. Issue 0.1b adds the lists of its own
/// stubs. A file can be in two lists: it keeps a stub until both are empty.
const M5_STUB_FILES: &[&[&str]] = &[
    STUBS_M5_0_1B,
    STUBS_M5_1_1,
    STUBS_M5_1_3,
    STUBS_M5_2_1,
    STUBS_M5_2_2,
    STUBS_M5_3_1,
    STUBS_459_4,
];

/// Issue 0.1b: `waiting_count` and `open_session_replace_count` (built).
const STUBS_M5_0_1B: &[&str] = &[];

/// Issue 1.1: `waiting_of`, `undecided_of` and `refused_of`.
const STUBS_M5_1_1: &[&str] = &[];

/// Issue 1.3: the gate forms of `hub/batch.rs` (`ItemRouting::Waits` with
/// `to` and `cut`, `RosterEntry.prompt`). Its hooks keep the M4 text and
/// return no `NotImplemented`.
const STUBS_M5_1_3: &[&str] = &[];

/// Issue 2.1: `decide_gate` and `escalate`, and the decision `allow` of the
/// hub.
const STUBS_M5_2_1: &[&str] = &[];

/// Issue 2.2: `approval::on_request_denied` and the launch rule of the
/// moderator. The hook answers nothing and returns no `NotImplemented`.
const STUBS_M5_2_2: &[&str] = &[];

/// Issue 3.1: `set_moderator` of the store, and `members::set_moderator` of
/// the hub (issue 0.1b) (built).
const STUBS_M5_3_1: &[&str] = &[];

/// #459, issue 4 (`docs/design-agent-view.md`, section 12): the hub step
/// `ModeratorControl` (issue 1 adds the stub).
const STUBS_459_4: &[&str] = &[];

/// The files with the stubs of the updater (`docs/design-updater.md`,
/// section 16; issue U1, #504), one list for each issue that builds them.
/// An issue makes only its own list empty (`&[]`). It does not delete its
/// `const` or edit [`UPDATER_STUB_FILES`].
const UPDATER_STUB_FILES: &[&[&str]] = &[STUBS_UPD_U2, STUBS_UPD_U4, STUBS_UPD_U5];

/// Issue U2: `store::copy::{list_copies, delete_copies}`.
const STUBS_UPD_U2: &[&str] = &["store/copy.rs"];

/// Issue U4: the hub step `SetUpdateHold`.
const STUBS_UPD_U4: &[&str] = &["hub/actor.rs"];

/// Issue U5: `ProcessManager::end_watchdog`.
const STUBS_UPD_U5: &[&str] = &["process/manager.rs"];

/// Each file of a non-empty M4, M5 or updater stub list exists and still has a stub,
/// so that the issue that builds it also empties its list.
#[test]
fn each_m4_stub_file_still_has_a_stub() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in M4_STUB_FILES
        .iter()
        .chain(M5_STUB_FILES)
        .chain(UPDATER_STUB_FILES)
        .flat_map(|files| files.iter())
    {
        let text = std::fs::read_to_string(src.join(file)).unwrap();
        let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
        assert!(
            code.lines()
                .any(|line| !line.trim().starts_with("//") && line.contains("NotImplemented")),
            "{file} has no stub: empty its list"
        );
    }
}

/// The issues of M2 and of M3 waves 1 to 3 built each stub of wave 0, so
/// each list is empty now (issue #284). A new stub needs a new list.
#[test]
fn each_stub_list_of_m2_and_m3_is_empty() {
    for (index, list) in M2_STUB_FILES.iter().chain(M3_STUB_FILES).enumerate() {
        assert_eq!(*list, &[] as &[&str], "stub list {index}");
    }
}

/// The rule of the source check itself: a pattern passes, and an arm that
/// returns the variant does not (review of PR #160, P2-3).
#[test]
fn the_source_check_refuses_an_arm_that_returns_not_implemented() {
    assert!(names_it_in_a_pattern(
        "| StoreError::NotImplemented) => CommandError::from(other),"
    ));
    assert!(names_it_in_a_pattern(
        "StoreError::NotImplemented => ErrorKind::Unavailable,"
    ));
    assert!(!names_it_in_a_pattern(
        "_ => Err(StoreError::NotImplemented),"
    ));
    assert!(!names_it_in_a_pattern("Err(StoreError::NotImplemented)"));
}
