//! The M5 scenario (issue 5.1, #394; PRD 13, M5 "done when";
//! `docs/design-m5.md`, sections 19.3 and 19.5).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory: the store, the hub, the bus on loopback, the supervisor and
//! the notifier with a recording stand-in desktop. The agents are
//! `FakeProvider` agents of two provider IDs (`fake-a`, `fake-b`). They call
//! the bus over HTTP with an MCP client (`HttpFakeBus`), with the bus URL of
//! their `LaunchConfig`, as a CLI does. Where a step needs one exact send of
//! an agent, the test calls the bus itself with the bus URL of that agent
//! (`send_as`): the same HTTP bus and the same member token.
//!
//! The hub and the supervisor read one manual wall clock
//! (`SupervisorOptions::with_wall_clock`), so the test moves the time limit
//! of the gate and the windows of PRD 7.5. No test sleeps: each wait is for
//! an event, a row, a prompt or a notice, with the time limit of
//! `common::WAIT`, and the gates of `FakeControl` make each interleaving
//! exact. No test runs a real CLI.
//!
//! The first test walks the steps 1 to 9 of section 19.3 in their order,
//! with the limits of section 16 (the waiting limit, the refused resend,
//! the turn limit of the moderator, the time limit and the notice of the
//! gate), the withheld rows of `read_log` (section 7.4), the read of a body
//! over 4 KiB by the moderator, and the rule of a replaced session (section
//! 10.2). Its crash has one gate item in the turn and one pending, and
//! checks that no member gets a message two times. The second test is step
//! 10: a database of the M4 schema (the migrations before `m5_moderated`,
//! rows by SQL), then `Core::start_with`, which runs the M5 migration and
//! the upgrade of each open room (sections 13.5, 13.6 and 13.8), the Reopen
//! of a closed room, and the template rule of section 13.3 on a template of
//! M4.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ai_chatrooms::bus_mcp::tools::already_decided;
use ai_chatrooms::bus_mcp::{PeerLookup, ToolOutcome};
use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::clock::{ManualClock, SystemClock, WallClock};
use ai_chatrooms::commands::{
    add_member_with, create_room_with, decide_message_with, edit_member_with,
    get_member_settings_with, get_room_with, get_template_with, list_approvals_with,
    list_rooms_with, post_message_with, read_messages_with, read_room_events_with,
    retry_member_with, set_moderator_with, set_notification_settings_with, set_room_state_with,
    update_room_with,
};
use ai_chatrooms::drivers::fake::{
    FAKE_MODEL, FakeBus, FakeCall, FakeControl, FakeDecision, FakeProvider, FakeScript, FakeStep,
    FakeTurn,
};
use ai_chatrooms::drivers::{Capabilities, Decision, DriverFactory, LaunchConfig};
use ai_chatrooms::error::CommandError;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{HubError, PostOrigin};
use ai_chatrooms::model::{
    CatchUp, CredentialState, DecisionAction, DecisionDraft, Delivery, DeliveryState, Effort,
    GATE_PREVIEW_BYTES, HoldReason, MemberId, MemberKind, MemberState, MemberView, MessageDraft,
    MessageKind, MessageView, ModeratorSettings, NewAgent, NewMember, NewModerator, NewRoom,
    NotificationSettings, PermissionId, PermissionPreset, PostReceipt, ProviderId, RepoTrust,
    RoomAction, RoomEventKind, RoomId, RoomPatch, RoomSettings, RoomSummary, RoutingState, Seq,
    TemplateId,
};
use ai_chatrooms::notify::rules::Guardrail;
use ai_chatrooms::notify::{Desktop, NotifierOptions, Permission};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR};
use ai_chatrooms::store::{DATABASE_FILE, MIGRATOR};
use ai_chatrooms::supervisor::actor::Workspace;
use ai_chatrooms::supervisor::machine::approval::MODERATOR_DENY_REASON;
use ai_chatrooms::supervisor::manager::SupervisorOptions;
use ai_chatrooms::worktree::{WorktreeError, WorktreePlan};
use async_trait::async_trait;
use common::{HttpFakeBus, Sink, WAIT, call_over_http, eventually_or};
use serde_json::{Value, json};
use tempfile::TempDir;

const P_A: &str = "fake-a";
const P_B: &str = "fake-b";

const MOD: &str = "moderator";
const IMPL: &str = "impl";
const REV: &str = "rev";
const TESTER: &str = "tester";

/// The merge window of the notifier in the test.
const WINDOW: Duration = Duration::from_millis(150);

/// The text of each notice of the gate (`Guardrail::GateWait`): alone
/// ("... waits for your decision") or merged with another guardrail
/// ("(turn limit, waits for you)").
fn gate_notice() -> &'static str {
    Guardrail::GateWait.label()
}

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

// ---------------------------------------------------------------------------
// The stand-ins
// ---------------------------------------------------------------------------

/// A worktree step that records each call and never runs git.
#[derive(Default)]
struct RecordingWorkspace {
    calls: Mutex<Vec<PathBuf>>,
}

#[async_trait]
impl Workspace for RecordingWorkspace {
    async fn ensure(&self, plan: &WorktreePlan, _first_start: bool) -> Result<(), WorktreeError> {
        self.calls.lock().unwrap().push(plan.path.clone());
        Ok(())
    }
}

/// A stand-in desktop that records each notice. The main window never has
/// the focus, and the OS permits notices.
#[derive(Default)]
struct RecordingDesktop {
    shown: Mutex<Vec<String>>,
}

impl RecordingDesktop {
    fn shown(&self) -> Vec<String> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn count(&self, text: &str) -> usize {
        self.shown()
            .iter()
            .filter(|notice| notice.contains(text))
            .count()
    }
}

impl Desktop for RecordingDesktop {
    fn is_focused(&self) -> bool {
        false
    }

    fn permission(&self) -> Result<Permission, String> {
        Ok(Permission::Granted)
    }

    fn request_permission(&self) -> Result<Permission, String> {
        Ok(Permission::Granted)
    }

    fn show(&self, text: &str) -> Result<(), String> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(text.to_owned());
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

struct Harness {
    _dir: TempDir,
    data: PathBuf,
    repo: PathBuf,
    a: FakeControl,
    provider_a: Arc<FakeProvider>,
    b: FakeControl,
    provider_b: Arc<FakeProvider>,
    clock: Arc<ManualClock>,
    /// The bus of the fakes: each call that a fake made.
    bus: Arc<HttpFakeBus>,
    workspace: Arc<RecordingWorkspace>,
    desktop: Arc<RecordingDesktop>,
    /// The sink of the core that runs now.
    sink: Mutex<Arc<Sink>>,
    /// #431, issue #563: the lookup of the peer check of the bus. `None`:
    /// the bus of the product (`BusServer::start`).
    peer_lookup: Option<Arc<dyn PeerLookup>>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The real path, so that each path that the core compares is equal.
        let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
        let repo = root.join("repo");
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        // A repository: its root is the folder with `.git`. No agent has a
        // worktree, so no git command runs.
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let bus = Arc::new(HttpFakeBus::default());
        let (provider_a, a) = FakeProvider::new(P_A);
        let (provider_b, b) = FakeProvider::new(P_B);
        for fake in [&a, &b] {
            fake.bus(Arc::clone(&bus) as Arc<dyn FakeBus>);
            fake.set_capabilities(Capabilities {
                resume: true,
                compact: true,
                compact_keep: true,
                reports_context_usage: true,
                permission_requests: true,
                interrupt: true,
                ..provider_a.capabilities()
            });
        }
        Self {
            _dir: dir,
            data,
            repo,
            a,
            provider_a,
            b,
            provider_b,
            clock: Arc::new(ManualClock::new(SystemClock.now())),
            bus,
            workspace: Arc::new(RecordingWorkspace::default()),
            desktop: Arc::new(RecordingDesktop::default()),
            sink: Mutex::new(Arc::new(Sink::default())),
            peer_lookup: None,
        }
    }

    fn sink(&self) -> Arc<Sink> {
        self.sink.lock().unwrap().clone()
    }

    fn fake(&self, provider: &str) -> &FakeControl {
        match provider {
            P_A => &self.a,
            _ => &self.b,
        }
    }

    /// Starts a core on the data directory, with a new sink, the manual
    /// wall clock, the recording worktree step and the stand-in desktop.
    async fn start(&self) -> Core {
        let sink = Arc::new(Sink::default());
        *self.sink.lock().unwrap() = sink.clone();
        let options = SupervisorOptions {
            workspace: Some(self.workspace.clone() as Arc<dyn Workspace>),
            ..SupervisorOptions::default()
        }
        .with_wall_clock(self.clock.clone() as Arc<dyn WallClock>);
        let config = CoreConfig::new(
            "test",
            "5.0.0",
            &self.data,
            vec![
                self.provider_a.clone() as Arc<dyn DriverFactory>,
                self.provider_b.clone() as Arc<dyn DriverFactory>,
            ],
            sink as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(
                BTreeMap::new(),
                &[ProviderId::from(P_A), ProviderId::from(P_B)],
            ),
        )
        .with_supervisor(options)
        .with_notifier_options(
            Arc::clone(&self.desktop) as Arc<dyn Desktop>,
            NotifierOptions {
                window: WINDOW,
                max_per_window: 100,
                focus_cache: Duration::ZERO,
                ..NotifierOptions::default()
            },
        );
        let config = match &self.peer_lookup {
            Some(lookup) => config.with_bus_peer_lookup(Arc::clone(lookup)),
            None => config,
        };
        let core = Core::start_with(config).await.unwrap();
        for fake in [&self.a, &self.b] {
            fake.hold_core_token(core.weak_token());
        }
        core
    }

    /// A crash of the app: no shutdown step runs. The old store closes
    /// before the next start (as `tests/m4_scenario.rs`).
    async fn crash(&self, core: Core) {
        tokio::time::timeout(WAIT, core.abort())
            .await
            .expect("the abort waits for each task of the core");
        tokio::time::timeout(WAIT, core.store().close())
            .await
            .expect("the old store closes");
        drop(core);
        self.assert_fakes_clean();
    }

    /// Shuts the core down in its limit, and checks that the fakes left no
    /// task and saw no break of the driver contract.
    async fn shut_down(&self, core: &Core) {
        tokio::time::timeout(
            CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
            core.shutdown(),
        )
        .await
        .expect("the shutdown returns in its limit");
        tokio::time::timeout(WAIT, core.abort())
            .await
            .expect("no task of the core is left after the shutdown");
        self.assert_fakes_clean();
    }

    fn assert_fakes_clean(&self) {
        for (id, fake) in [(P_A, &self.a), (P_B, &self.b)] {
            assert_eq!(fake.live_tasks(), 0, "{id}");
            assert_eq!(fake.violations(), Vec::<String>::new(), "{id}");
        }
    }

    async fn until(
        &self,
        core: &Core,
        room: &RoomId,
        what: &str,
        check: impl AsyncFnMut() -> bool,
    ) {
        eventually_or(&self.sink(), what, check, async || {
            describe(core, room).await
        })
        .await;
    }

    async fn wait_state(&self, core: &Core, room: &RoomId, name: &str, state: MemberState) {
        self.until(core, room, &format!("{name} is {state:?}"), async || {
            member(core, room, name).await.state == state
        })
        .await;
    }

    /// Waits until the member has more than `after` prompts, and returns the
    /// prompt with the index `after`.
    async fn next_prompt(
        &self,
        core: &Core,
        room: &RoomId,
        provider: &str,
        member: &MemberId,
        after: usize,
    ) -> String {
        let fake = self.fake(provider);
        self.until(
            core,
            room,
            &format!("prompt {after} of {member}"),
            async || prompts(fake, member).len() > after,
        )
        .await;
        prompts(fake, member)[after].clone()
    }

    /// The moderator folder of section 10.1: the scratch folder of the
    /// member.
    fn moderator_folder(&self, member: &MemberId) -> PathBuf {
        self.data
            .join(SCRATCH_DIR)
            .join(member.as_str())
            .join("moderator")
    }

    /// The launch of section 10.1: the empty folder of the app outside the
    /// repository, Ask, no repository.
    fn assert_moderator_launch(&self, cfg: &LaunchConfig, member: &MemberId) {
        assert_eq!(cfg.cwd, self.moderator_folder(member));
        assert!(!cfg.cwd.starts_with(&self.repo), "{:?}", cfg.cwd);
        assert_eq!(cfg.permission_preset, PermissionPreset::Ask);
        assert_eq!(cfg.repo_trust, RepoTrust::NoRepository);
        assert!(!cfg.repo_trust.is_trusted());
    }

    fn workspace_calls(&self) -> Vec<PathBuf> {
        self.workspace.calls.lock().unwrap().clone()
    }

    /// Waits until the desktop shows `count` notices that hold `text`.
    async fn wait_notices(&self, core: &Core, room: &RoomId, text: &str, count: usize) {
        self.until(
            core,
            room,
            &format!("{count} notices with {text:?}"),
            async || self.desktop.count(text) >= count,
        )
        .await;
        assert_eq!(
            self.desktop.count(text),
            count,
            "the notices: {:?}",
            self.desktop.shown()
        );
    }
}

// ---------------------------------------------------------------------------
// Inputs and reads
// ---------------------------------------------------------------------------

fn agent(name: &str, provider: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(provider),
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

fn moderator(name: &str, provider: &str) -> NewModerator {
    NewModerator {
        name: name.to_owned(),
        settings: ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from(provider),
            model: Some(FAKE_MODEL.to_owned()),
            effort: Some(Effort::Low),
            prompt: prompt_of(name),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

fn turn(steps: Vec<FakeStep>) -> FakeTurn {
    FakeTurn::new(steps)
}

fn wait(gate: &str) -> FakeStep {
    FakeStep::Wait(gate.to_owned())
}

fn send_step(to: &str, body: &str) -> FakeStep {
    FakeStep::Send {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
    }
}

async fn post(core: &Core, room: &RoomId, to: &str, body: &str) -> PostReceipt {
    let draft = MessageDraft {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    post_message_with(core, room.clone(), draft).await.unwrap()
}

async fn decide(core: &Core, room: &RoomId, seq: Seq, decision: DecisionDraft) -> PostReceipt {
    decide_message_with(core, room.clone(), seq, decision)
        .await
        .unwrap()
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

async fn summary(core: &Core, room: &RoomId) -> RoomSummary {
    list_rooms_with(core)
        .await
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == *room)
        .unwrap()
}

async fn describe(core: &Core, room: &RoomId) -> String {
    let Ok(snapshot) = get_room_with(core, room.clone()).await else {
        return "the room is gone".to_owned();
    };
    snapshot
        .members
        .iter()
        .map(|member| {
            format!(
                "{}: state {:?}, error {:?}, hold {:?}, pending {}",
                member.name, member.state, member.error, member.hold, member.pending_deliveries,
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each message of the room, in `seq` order.
async fn messages(core: &Core, room: &RoomId) -> Vec<MessageView> {
    let mut all: Vec<MessageView> = Vec::new();
    loop {
        let after = all.last().map(|message| message.seq);
        let page = read_messages_with(core, room.clone(), after, None)
            .await
            .unwrap();
        if page.is_empty() {
            return all;
        }
        all.extend(page);
    }
}

async fn message(core: &Core, room: &RoomId, seq: Seq) -> MessageView {
    let page = read_messages_with(core, room.clone(), Some(seq - 1), Some(1))
        .await
        .unwrap();
    assert_eq!(page.len(), 1, "message #{seq}");
    page.into_iter().next().unwrap()
}

async fn deliveries(core: &Core, room: &RoomId, seq: Seq) -> Vec<Delivery> {
    core.store().deliveries(room, seq).await.unwrap()
}

async fn delivery_of(core: &Core, room: &RoomId, seq: Seq, to: &MemberId) -> Option<Delivery> {
    deliveries(core, room, seq)
        .await
        .into_iter()
        .find(|delivery| delivery.recipient == *to)
}

async fn events(core: &Core, room: &RoomId) -> Vec<RoomEventKind> {
    read_room_events_with(core, room.clone(), None, None, Some(500))
        .await
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect()
}

fn prompts(fake: &FakeControl, member: &MemberId) -> Vec<String> {
    fake.calls(member)
        .into_iter()
        .filter_map(|call| match call {
            FakeCall::Prompt(text) => Some(text),
            _ => None,
        })
        .collect()
}

fn count_calls(fake: &FakeControl, member: &MemberId, check: impl Fn(&FakeCall) -> bool) -> usize {
    fake.calls(member).iter().filter(|call| check(call)).count()
}

fn shutdowns(fake: &FakeControl, member: &MemberId) -> usize {
    count_calls(fake, member, |call| matches!(call, FakeCall::Shutdown))
}

fn last_launch(fake: &FakeControl, member: &MemberId) -> LaunchConfig {
    fake.launches(member)
        .last()
        .cloned()
        .expect("a launch of the member")
}

fn url_of(fake: &FakeControl, member: &MemberId) -> String {
    last_launch(fake, member).bus_url.expose().to_owned()
}

/// One call of a bus tool over HTTP with the token of the URL, in the time
/// limit of a wait: a bus that does not answer fails the step with a text.
async fn bus_call(url: &str, tool: &str, args: Value) -> ToolOutcome {
    tokio::time::timeout(WAIT, call_over_http(url, tool, args))
        .await
        .unwrap_or_else(|_| panic!("the bus answers {tool} in {WAIT:?}"))
}

/// The member calls the bus tool `send` over HTTP with its own token.
async fn send_as(url: &str, to: &[&str], body: &str) -> ToolOutcome {
    bus_call(url, "send", json!({ "to": to, "body": body })).await
}

/// The `seq` of each message header in a turn input (`<<<... #N from ...`).
fn seqs_in(input: &str) -> BTreeSet<Seq> {
    input
        .lines()
        .filter(|line| line.starts_with("<<<"))
        .filter_map(|line| {
            let (_, rest) = line.split_once(" #")?;
            let (number, rest) = rest.split_once(' ')?;
            rest.starts_with("from ")
                .then(|| number.parse::<Seq>().ok())
                .flatten()
        })
        .collect()
}

/// The `seq` of a `send` that waits, after a check of its result: no
/// delivery, the wait reason and its note (`docs/design-m5.md`, sections
/// 7.1 and 7.5).
fn waiting_seq(outcome: &ToolOutcome, reason: &str) -> Seq {
    let value = outcome.as_ref().expect("the send is accepted");
    assert_eq!(value["waiting"], json!(reason), "{value}");
    assert_eq!(value["delivered_to"], json!([]), "{value}");
    assert!(
        value["note"]
            .as_str()
            .unwrap()
            .contains("do not send it again")
            || value["note"]
                .as_str()
                .unwrap()
                .contains("Do not send it again"),
        "{value}"
    );
    value["seq"].as_i64().unwrap()
}

/// The rows of `read_log` of the member with this bus URL.
async fn read_log(url: &str, args: Value) -> Vec<Value> {
    let result = bus_call(url, "read_log", args)
        .await
        .expect("read_log answers");
    result["messages"].as_array().unwrap().clone()
}

fn row_of(rows: &[Value], seq: Seq) -> &Value {
    rows.iter()
        .find(|row| row["seq"].as_i64() == Some(seq))
        .unwrap_or_else(|| panic!("no row #{seq} in {rows:?}"))
}

/// The header line of the message `seq` in a turn input.
fn header(input: &str, seq: Seq) -> Option<&str> {
    let mark = format!(" #{seq} from ");
    input
        .lines()
        .find(|line| line.starts_with("<<<") && line.contains(&mark))
}

/// The block of the prompt of `name` in a card or a turn input, between the
/// fence lines (`docs/design-m5.md`, sections 11.1 and 11.3). The start line
/// of a card has the role and the mark of the moderator after the name; the
/// start line of a turn input has the name only.
fn has_member_block(text: &str, name: &str, prompt: &str) -> bool {
    let start = format!(" member \"{name}\"");
    text.match_indices(&start).any(|(at, _)| {
        let rest = &text[at + start.len()..];
        let Some((_, body)) = rest.split_once(">>>\n") else {
            return false;
        };
        body.strip_prefix(prompt)
            .and_then(|tail| tail.strip_prefix("\n<<<"))
            .and_then(|tail| tail.split_once(">>>"))
            .is_some_and(|(end, _)| end.ends_with(" end member"))
    })
}

/// The checks of section 19.1 that each step keeps, on the stored rows: the
/// `seq` of the room has no gap; no message of an agent (not the
/// moderator) reaches another agent (not the moderator) with no gate
/// decision; each redirect and each refusal has its decision notice (kind
/// `decision`, from the decider, to the sender, a reply to the decided
/// message, a higher `seq`); a message has at most one delivery for each
/// recipient (the key of the table) and a gate delivery only for the
/// moderator.
async fn assert_gate_rows(core: &Core, room: &RoomId) {
    let all = messages(core, room).await;
    let seqs: Vec<Seq> = all.iter().map(|message| message.seq).collect();
    let expected: Vec<Seq> = (1..=seqs.len() as Seq).collect();
    assert_eq!(seqs, expected, "the seq of the room has a gap");
    let members = get_room_with(core, room.clone()).await.unwrap().members;
    let kind_of = |id: &MemberId| members.iter().find(|member| member.id == *id).unwrap();
    for message in &all {
        let from = kind_of(&message.from);
        let rows = deliveries(core, room, message.seq).await;
        for row in &rows {
            let to = kind_of(&row.recipient);
            if row.needs_routing {
                assert!(to.is_moderator, "a gate delivery to {}", to.name);
            }
            let gated = from.kind == MemberKind::Agent
                && !from.is_moderator
                && message.kind != MessageKind::Decision
                && !to.is_moderator;
            if gated {
                let decision = message.decision.as_ref().unwrap_or_else(|| {
                    panic!("#{} reached {} with no gate decision", message.seq, to.name)
                });
                assert!(
                    matches!(
                        decision.action,
                        DecisionAction::Allow | DecisionAction::Redirect
                    ),
                    "#{}: {decision:?}",
                    message.seq
                );
            }
        }
        if let Some(decision) = &message.decision
            && matches!(
                decision.action,
                DecisionAction::Redirect | DecisionAction::Refuse
            )
        {
            let notice_seq = decision.notice_seq.expect("a decision notice");
            let notice = all.iter().find(|row| row.seq == notice_seq).unwrap();
            assert_eq!(notice.kind, MessageKind::Decision);
            assert_eq!(notice.from, decision.decided_by);
            assert_eq!(notice.to, vec![message.from.clone()]);
            assert_eq!(notice.reply_to, Some(message.seq));
            assert!(notice_seq > message.seq);
        }
    }
}

/// Each delivery of the room ends `done` or `failed`.
async fn wait_settled(h: &Harness, core: &Core, room: &RoomId) {
    h.until(core, room, "each delivery is done or failed", async || {
        for message in messages(core, room).await {
            for row in deliveries(core, room, message.seq).await {
                if !matches!(row.state, DeliveryState::Done | DeliveryState::Failed) {
                    return false;
                }
            }
        }
        true
    })
    .await;
}

fn notification_settings() -> NotificationSettings {
    NotificationSettings {
        approval: true,
        agent_error: true,
        guardrail: true,
        quiet: false,
        api_key_route: true,
    }
}

// ---------------------------------------------------------------------------
// The texts of the steps
// ---------------------------------------------------------------------------

const TASK_A: &str = "A: please review the parser of the invoice importer.";
const BODY_B: &str = "B: here is a joke that has nothing to do with the brief.";
const BODY_C: &str = "C: please write the test plan of the parser.";
const REASON_REFUSE: &str = "That is off the brief.";
const REASON_REDIRECT: &str = "tester owns the test plan.";
const TESTER_DONE: &str = "tester: the test plan is ready.";
const NEW_REV_PROMPT: &str = "agent-prompt-of-rev, version 2: review the parser and the totals.";
/// The new description of `rev` in step 7 (issue #428).
const NEW_REV_ABOUT: &str = "Reviews the parser and the totals.";

// The first prompt of each session is the first turn of the start
// (`templates/first_turn.txt`): `first_turn` of each script does nothing.

fn impl_script() -> FakeScript {
    FakeScript {
        turns: vec![
            // Step 2: the human asks for a task to rev.
            turn(vec![send_step(REV, TASK_A)]),
            // Step 3: a message that the moderator refuses.
            turn(vec![send_step(REV, BODY_B)]),
            // Step 3: the turn of the decision notice. The test moves the
            // clock past the duplicate window, then the turn sends the same
            // body again.
            turn(vec![wait("resend"), send_step(REV, BODY_B)]),
            // Step 4: a message that the moderator redirects.
            turn(vec![send_step(REV, BODY_C)]),
        ],
        ..FakeScript::default()
    }
}

fn moderator_script() -> FakeScript {
    FakeScript {
        turns: vec![
            // Step 2: the test sees the message wait, then the moderator
            // allows.
            turn(vec![
                wait("allow-a"),
                FakeStep::DecideEach(FakeDecision::Allow),
            ]),
            // Step 3.
            turn(vec![FakeStep::DecideEach(FakeDecision::Refuse {
                reason: REASON_REFUSE.to_owned(),
            })]),
            // Step 4.
            turn(vec![FakeStep::DecideEach(FakeDecision::Redirect {
                to: vec![TESTER.to_owned()],
                reason: REASON_REDIRECT.to_owned(),
            })]),
        ],
        ..FakeScript::default()
    }
}

fn tester_script() -> FakeScript {
    FakeScript {
        // Step 4: the redirected message gives tester a turn; it reports to
        // the human (rule 5: not gated).
        turns: vec![turn(vec![send_step("human", TESTER_DONE)])],
        ..FakeScript::default()
    }
}

// ---------------------------------------------------------------------------
// Steps 1 to 9
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m5_scenario_the_gate_from_create_to_a_crash() {
    let h = Harness::new();
    h.a.script_for_text(&prompt_of(IMPL), impl_script());
    h.a.script_for_text(&prompt_of(MOD), moderator_script());
    h.b.script_for_text(&prompt_of(TESTER), tester_script());
    let core = h.start().await;
    set_notification_settings_with(&core, notification_settings())
        .await
        .unwrap();

    // -- Step 1: create. A create needs a moderator, and an agent cannot be
    // marked as one (section 13.1).
    let spec = NewRoom {
        full_auto: false,
        name: "gated".to_owned(),
        brief: "Build the invoice importer.".to_owned(),
        repo_path: h.repo.to_string_lossy().into_owned(),
        agents: vec![agent(IMPL, P_A), agent(REV, P_B)],
        base_branch: None,
        settings: RoomSettings {
            waiting_per_agent: Some(2),
            ..RoomSettings::default()
        },
        moderator: Some(moderator(MOD, P_A)),
    };
    let no_moderator = NewRoom {
        name: "no moderator".to_owned(),
        moderator: None,
        ..spec.clone()
    };
    assert_eq!(
        create_room_with(&core, no_moderator).await.unwrap_err(),
        CommandError::from(HubError::ModeratorRequired)
    );
    let mut marked = spec.clone();
    marked.name = "marked".to_owned();
    marked.agents[1].is_moderator = true;
    let error = create_room_with(&core, marked).await.unwrap_err();
    assert_eq!(
        error.kind,
        CommandError::from(HubError::InvalidRoom(String::new())).kind
    );
    assert!(
        error
            .message
            .contains(&format!("the agent \"{REV}\" is marked as the moderator")),
        "{error:?}"
    );
    assert!(list_rooms_with(&core).await.unwrap().is_empty());

    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id.clone();
    let ids: HashMap<String, MemberId> = snapshot
        .members
        .iter()
        .map(|member| (member.name.clone(), member.id.clone()))
        .collect();
    let (mod_id, impl_id, rev_id) = (ids[MOD].clone(), ids[IMPL].clone(), ids[REV].clone());
    let human_id = ids["human"].clone();
    let moderators: Vec<&MemberView> = snapshot
        .members
        .iter()
        .filter(|member| member.is_moderator)
        .collect();
    assert_eq!(moderators.len(), 1, "exactly one moderator");
    let row = moderators[0];
    assert_eq!(row.name, MOD);
    assert_eq!(row.provider, Some(ProviderId::from(P_A)));
    assert_eq!(row.model.as_deref(), Some(FAKE_MODEL));
    assert_eq!(row.effort, Some(Effort::Low));
    assert_eq!(row.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!(row.cwd, None);
    assert_eq!(row.worktree_path, None);
    assert!(summary(&core, &room).await.has_moderator);
    for name in [MOD, IMPL, REV] {
        h.wait_state(&core, &room, name, MemberState::Idle).await;
    }
    assert_eq!(
        core.store().member(&mod_id).await.unwrap().unwrap().prompt,
        prompt_of(MOD)
    );
    // The launch of the moderator (section 10.1): its own empty folder,
    // Ask, not trusted, with the model and the effort of the room, and no
    // worktree step.
    let cfg = last_launch(&h.a, &mod_id);
    h.assert_moderator_launch(&cfg, &mod_id);
    assert_eq!(cfg.model.as_deref(), Some(FAKE_MODEL));
    assert_eq!(cfg.effort, Some(Effort::Low));
    assert!(std::fs::read_dir(&cfg.cwd).unwrap().next().is_none());
    assert!(h.workspace_calls().is_empty(), "{:?}", h.workspace_calls());
    // Issue #428: the card of an agent names each other agent with its role
    // and holds no prompt of another member; the card of the moderator holds
    // the full prompt of each agent between the fence lines.
    let impl_card = last_launch(&h.a, &impl_id).instructions;
    let rev_card = last_launch(&h.b, &rev_id).instructions;
    for (card, other) in [(&impl_card, REV), (&impl_card, MOD), (&rev_card, IMPL)] {
        assert!(card.contains(&format!("\n- \"{other}\" (")), "{card}");
        assert!(!card.contains(&prompt_of(other)), "{card}");
        assert!(!card.contains(&format!(" member \"{other}\"")), "{card}");
    }
    assert!(has_member_block(&cfg.instructions, IMPL, &prompt_of(IMPL)));
    assert!(has_member_block(&cfg.instructions, REV, &prompt_of(REV)));
    assert!(!has_member_block(&impl_card, IMPL, &prompt_of(IMPL)));
    assert_eq!(cfg.instructions.matches(&prompt_of(REV)).count(), 1);
    let impl_url = url_of(&h.a, &impl_id);
    let rev_url = url_of(&h.b, &rev_id);

    // -- Step 2: allow. The human is never gated.
    let ask = post(&core, &room, IMPL, "Please send rev the review task.").await;
    assert_eq!(ask.waiting, None);
    assert_eq!(ask.delivered_to, vec![IMPL.to_owned()]);
    let mod_input = h.next_prompt(&core, &room, P_A, &mod_id, 1).await;
    let seq_a = message_with_body(&core, &room, TASK_A).await;
    // While the moderator holds its turn: the message waits, rev has no
    // delivery, the room counts one waiting message.
    let a = message(&core, &room, seq_a).await;
    assert_eq!(a.routing_state, RoutingState::NeedsRouting);
    assert!(delivery_of(&core, &room, seq_a, &rev_id).await.is_none());
    let gate = delivery_of(&core, &room, seq_a, &mod_id).await.unwrap();
    assert!(gate.needs_routing);
    assert_eq!(summary(&core, &room).await.waiting, 1);
    // The fake records a tool result after the HTTP call closes, and the hub
    // commits before it answers: wait for the record before each read.
    wait_fake_calls(&h, &core, &room, Some(&impl_url), "send", 1).await;
    let send_a = fake_calls(&h, Some(&impl_url), "send")[0].clone();
    assert_eq!(waiting_seq(&send_a, "moderator"), seq_a);
    assert!(
        mod_input
            .lines()
            .next()
            .unwrap()
            .ends_with("1 new message for you (\"moderator\"), 1 waits for your decision."),
        "{mod_input}"
    );
    let line = header(&mod_input, seq_a).unwrap();
    assert!(line.contains("to \"rev\""), "{line}");
    assert!(line.ends_with(", waits for your decision>>>"), "{line}");
    h.a.release("allow-a");
    h.until(&core, &room, "rev gets A", async || {
        delivery_of(&core, &room, seq_a, &rev_id)
            .await
            .is_some_and(|row| row.state == DeliveryState::Done)
    })
    .await;
    let a = message(&core, &room, seq_a).await;
    assert_eq!(a.routing_state, RoutingState::Routed);
    let decision = a.decision.clone().unwrap();
    assert_eq!(decision.action, DecisionAction::Allow);
    assert_eq!(decision.decided_by, mod_id);
    assert_eq!(decision.notice_seq, None, "an allow has no decision notice");
    let rev_input = prompts(&h.b, &rev_id)[1].clone();
    let line = header(&rev_input, seq_a).unwrap();
    assert!(
        !line.contains("routed to you"),
        "an allowed message has no label: {line}"
    );
    assert!(rev_input.contains(TASK_A));
    // The timeline event of the message carries the decision.
    assert!(h.sink().events().iter().any(|event| matches!(
        event,
        UiEvent::MessageAppended(view)
            if view.seq == seq_a
                && view.decision.as_ref().map(|d| d.action) == Some(DecisionAction::Allow)
    )));
    wait_fake_calls(&h, &core, &room, None, "allow", 1).await;
    let allow_result = fake_calls(&h, None, "allow");
    assert_eq!(
        allow_result[0].as_ref().unwrap(),
        &json!({"seq": seq_a, "delivered_to": [REV], "to_human": false})
    );
    // A second decision for the same message is a successful answer that
    // names the decider (sections 7.2 and 7.5), and changes nothing.
    let mod_url = url_of(&h.a, &mod_id);
    let again = bus_call(&mod_url, "allow", json!({ "seq": seq_a }))
        .await
        .expect("a second decision is not a tool error");
    assert_eq!(again["seq"], json!(seq_a), "{again}");
    assert_eq!(again["already_decided_by"], json!(MOD), "{again}");
    assert_eq!(again, already_decided(seq_a, MOD));
    assert_eq!(message(&core, &room, seq_a).await.decision, a.decision);
    h.until(&core, &room, "one moderator turn is counted", async || {
        summary(&core, &room).await.moderator_turns == 1
    })
    .await;
    assert_gate_rows(&core, &room).await;

    // -- Step 3: refuse.
    let impl_prompts = prompts(&h.a, &impl_id).len();
    let mod_prompts = prompts(&h.a, &mod_id).len();
    post(&core, &room, IMPL, "Send rev the second message.").await;
    let seq_b = wait_body(&h, &core, &room, BODY_B).await;
    h.until(&core, &room, "B is refused", async || {
        message(&core, &room, seq_b).await.routing_state == RoutingState::Dismissed
    })
    .await;
    let b = message(&core, &room, seq_b).await;
    let decision = b.decision.clone().unwrap();
    assert_eq!(decision.action, DecisionAction::Refuse);
    assert_eq!(decision.note.as_deref(), Some(REASON_REFUSE));
    let notice_b = decision.notice_seq.unwrap();
    let notice = message(&core, &room, notice_b).await;
    assert_eq!(notice.kind, MessageKind::Decision);
    assert_eq!(
        notice.body,
        format!("Your message #{seq_b} to \"rev\" was not delivered. Reason: {REASON_REFUSE}")
    );
    assert!(delivery_of(&core, &room, seq_b, &rev_id).await.is_none());
    wait_fake_calls(&h, &core, &room, None, "refuse", 1).await;
    assert_eq!(
        fake_calls(&h, None, "refuse")[0].as_ref().unwrap(),
        &json!({"seq": seq_b, "notice_seq": notice_b})
    );
    // impl reads the decision notice in its next turn input.
    let notice_input = h
        .next_prompt(&core, &room, P_A, &impl_id, impl_prompts + 1)
        .await;
    let line = header(&notice_input, notice_b).unwrap();
    assert!(
        line.ends_with(&format!(
            "#{notice_b} from \"moderator\", decision, reply to #{seq_b}>>>"
        )),
        "{line}"
    );
    assert!(notice_input.contains(REASON_REFUSE));
    // The same body again, after the duplicate window and inside the hour
    // of the refused resend: `RefusedBefore`, no message, no moderator turn.
    let last = messages(&core, &room).await.len();
    let duplicate_window = i64::from(RoomSettings::default().duplicate_window_secs) * 1000;
    h.clock.advance(duplicate_window + 1_000);
    h.a.release("resend");
    let refused_text = HubError::RefusedBefore { seq: seq_b }.to_string();
    wait_fake_calls(&h, &core, &room, Some(&impl_url), "send", 3).await;
    // The sends of impl: A, B, then B again.
    let resend = fake_calls(&h, Some(&impl_url), "send")[2].clone();
    assert_eq!(resend.unwrap_err().to_string(), refused_text);
    h.wait_state(&core, &room, IMPL, MemberState::Idle).await;
    assert_eq!(messages(&core, &room).await.len(), last);
    assert_eq!(prompts(&h.a, &mod_id).len(), mod_prompts + 1);
    assert_gate_rows(&core, &room).await;

    // -- Step 4: redirect, to an agent that joins now.
    let tester = add_member_with(
        &core,
        room.clone(),
        NewMember {
            agent: agent(TESTER, P_B),
            catch_up: CatchUp::default(),
            adopt: None,
        },
    )
    .await
    .unwrap();
    let tester_id = tester.id.clone();
    h.wait_state(&core, &room, TESTER, MemberState::Idle).await;
    post(&core, &room, IMPL, "Send rev the test plan task.").await;
    let seq_c = wait_body(&h, &core, &room, BODY_C).await;
    h.until(&core, &room, "C is redirected", async || {
        message(&core, &room, seq_c).await.routing_state == RoutingState::Routed
    })
    .await;
    let c = message(&core, &room, seq_c).await;
    let decision = c.decision.clone().unwrap();
    assert_eq!(decision.action, DecisionAction::Redirect);
    assert_eq!(decision.to, vec![tester_id.clone()]);
    let notice_c = decision.notice_seq.unwrap();
    assert_eq!(
        message(&core, &room, notice_c).await.body,
        format!(
            "Your message #{seq_c} to \"rev\" went to \"tester\" and not to \"rev\". Reason: {REASON_REDIRECT}"
        )
    );
    assert!(delivery_of(&core, &room, seq_c, &rev_id).await.is_none());
    assert!(
        delivery_of(&core, &room, notice_c, &impl_id)
            .await
            .is_some(),
        "the sender gets the decision notice"
    );
    wait_fake_calls(&h, &core, &room, None, "redirect", 1).await;
    assert_eq!(
        fake_calls(&h, None, "redirect")[0].as_ref().unwrap(),
        &json!({"seq": seq_c, "delivered_to": [TESTER], "to_human": false, "notice_seq": notice_c})
    );
    let routed = delivery_of(&core, &room, seq_c, &tester_id).await.unwrap();
    assert_eq!(routed.routed_by, Some(mod_id.clone()));
    assert_eq!(routed.route_note.as_deref(), Some(REASON_REDIRECT));
    let tester_input = h.next_prompt(&core, &room, P_B, &tester_id, 1).await;
    assert!(
        tester_input.contains(BODY_C),
        "the original body: {tester_input}"
    );
    let line = header(&tester_input, seq_c).unwrap();
    assert!(
        line.ends_with(&format!(
            "routed to you by \"moderator\" (\"{REASON_REDIRECT}\")>>>"
        )),
        "{line}"
    );
    // The decision notice has a lower seq than each message of tester.
    let tester_seq = wait_body(&h, &core, &room, TESTER_DONE).await;
    assert!(notice_c < tester_seq);
    let tester_report = message(&core, &room, tester_seq).await;
    assert_eq!(tester_report.routing_state, RoutingState::Addressed);
    assert_eq!(
        tester_report.decision, None,
        "a message to the human only is not gated"
    );
    for message in messages(&core, &room).await {
        if message.from == tester_id {
            assert!(message.seq > notice_c);
        }
    }
    h.wait_state(&core, &room, IMPL, MemberState::Idle).await;
    assert_gate_rows(&core, &room).await;

    // -- Step 5: the moderator is down. The human decides.
    h.a.set_credential_state(CredentialState::LoginNeeded);
    assert!(h.a.exit(&mod_id, Some(1)));
    h.wait_state(&core, &room, MOD, MemberState::Error).await;
    let tester_url = url_of(&h.b, &tester_id);
    let seq_d = waiting_seq(
        &send_as(&impl_url, &[REV], "D: please check the totals.").await,
        "moderator_unavailable",
    );
    assert_eq!(summary(&core, &room).await.waiting, 1);
    // `read_log` withholds a waiting message, a refused message and a
    // decision notice for another agent, and not for the sender
    // (section 7.4).
    let rows = read_log(&rev_url, json!({})).await;
    for (seq, why) in [
        (seq_d, "waiting"),
        (seq_b, "refused"),
        (notice_b, "decision"),
    ] {
        let row = row_of(&rows, seq);
        assert_eq!(row["body"], json!(""), "{row}");
        assert_eq!(row["withheld"], json!(why), "{row}");
    }
    assert_eq!(row_of(&rows, seq_a)["body"], json!(TASK_A));
    assert_eq!(row_of(&rows, seq_c)["body"], json!(BODY_C));
    let rows = read_log(&impl_url, json!({})).await;
    assert_eq!(row_of(&rows, seq_b)["body"], json!(BODY_B));
    assert!(row_of(&rows, notice_b).get("withheld").is_none());
    let rows = read_log(&tester_url, json!({})).await;
    assert_eq!(row_of(&rows, seq_d)["withheld"], json!("waiting"));
    // Deliver.
    let receipt = decide(&core, &room, seq_d, DecisionDraft::Allow).await;
    assert_eq!(receipt.delivered_to, vec![REV.to_owned()]);
    assert_eq!(receipt.notice_seq, None);
    let d = message(&core, &room, seq_d).await;
    assert_eq!(d.decision.as_ref().unwrap().decided_by, human_id);
    assert!(delivery_of(&core, &room, seq_d, &rev_id).await.is_some());
    // Redirect with no reason: the sender is told by the text of the human.
    let seq_e = waiting_seq(
        &send_as(&impl_url, &[REV], "E: the totals look wrong.").await,
        "moderator_unavailable",
    );
    let receipt = decide(
        &core,
        &room,
        seq_e,
        DecisionDraft::Redirect {
            to: vec![TESTER.to_owned()],
            reason: None,
        },
    )
    .await;
    let notice_e = receipt.notice_seq.unwrap();
    let notice = message(&core, &room, notice_e).await;
    assert_eq!(notice.from, human_id);
    assert_eq!(notice.to, vec![impl_id.clone()]);
    assert_eq!(
        notice.body,
        format!("The human sent your message #{seq_e} to \"tester\" instead of \"rev\".")
    );
    assert!(delivery_of(&core, &room, seq_e, &rev_id).await.is_none());
    assert!(delivery_of(&core, &room, seq_e, &tester_id).await.is_some());
    assert!(
        delivery_of(&core, &room, notice_e, &impl_id)
            .await
            .is_some()
    );
    // Dismiss with a reason.
    let seq_f = waiting_seq(
        &send_as(&impl_url, &[REV], "F: one more joke.").await,
        "moderator_unavailable",
    );
    let receipt = decide(
        &core,
        &room,
        seq_f,
        DecisionDraft::Refuse {
            reason: Some("No jokes.".to_owned()),
        },
    )
    .await;
    let notice_f = receipt.notice_seq.unwrap();
    assert_eq!(
        message(&core, &room, notice_f).await.body,
        format!("Your message #{seq_f} to \"rev\" was not delivered. Reason: No jokes.")
    );
    assert!(delivery_of(&core, &room, seq_f, &rev_id).await.is_none());
    assert!(
        delivery_of(&core, &room, notice_f, &impl_id)
            .await
            .is_some(),
        "the sender gets the decision notice"
    );
    assert_eq!(summary(&core, &room).await.waiting, 0);
    // The time limit: a message waits for the human.
    let timeout = i64::from(RoomSettings::default().routing_timeout_secs) * 1000;
    let long_body = format!("G: the full review. {}", "g".repeat(5000));
    let seq_g = waiting_seq(
        &send_as(&impl_url, &[REV], &long_body).await,
        "moderator_unavailable",
    );
    h.clock.advance(timeout + 1_000);
    h.until(&core, &room, "G waits for the human", async || {
        message(&core, &room, seq_g).await.routing_state == RoutingState::NeedsHuman
    })
    .await;
    assert!(
        events(&core, &room)
            .await
            .contains(&RoomEventKind::RoutingEscalated { seq: seq_g })
    );
    let counts = summary(&core, &room).await;
    assert_eq!((counts.waiting, counts.needs_routing), (0, 1));
    h.wait_notices(&core, &room, gate_notice(), 1).await;
    let seq_h = waiting_seq(
        &send_as(&impl_url, &[REV], "H: and the export.").await,
        "moderator_unavailable",
    );
    h.clock.advance(timeout + 1_000);
    h.until(&core, &room, "H waits for the human", async || {
        message(&core, &room, seq_h).await.routing_state == RoutingState::NeedsHuman
    })
    .await;
    assert_eq!(summary(&core, &room).await.needs_routing, 2);
    // The waiting limit of the room (2): a third gated message is refused.
    let refused = send_as(&impl_url, &[REV], "I: one too many.").await;
    assert_eq!(
        refused.unwrap_err().to_string(),
        HubError::WaitingLimit { limit: 2 }.to_string()
    );
    let after_limit = messages(&core, &room).await.len();
    assert_eq!(after_limit as Seq, seq_h);
    assert_gate_rows(&core, &room).await;

    // -- Step 6: replace the moderator while a gate delivery is `in_turn`.
    // The old moderator comes back and holds a turn with G and H.
    h.a.set_credential_state(CredentialState::Subscription);
    h.a.script(
        &mod_id,
        FakeScript {
            turns: vec![turn(vec![wait("old-moderator")])],
            ..FakeScript::default()
        },
    );
    let old_prompts = prompts(&h.a, &mod_id).len();
    retry_member_with(&core, mod_id.clone()).await.unwrap();
    h.until(&core, &room, "the old moderator gets G and H", async || {
        prompts(&h.a, &mod_id)[old_prompts..]
            .iter()
            .any(|text| header(text, seq_g).is_some() && header(text, seq_h).is_some())
    })
    .await;
    h.until(
        &core,
        &room,
        "G is in the turn of the old moderator",
        async || {
            delivery_of(&core, &room, seq_g, &mod_id)
                .await
                .is_some_and(|row| row.state == DeliveryState::InTurn)
        },
    )
    .await;
    let old_url = url_of(&h.a, &mod_id);
    let old_shutdowns = shutdowns(&h.a, &mod_id);
    // The new session (on fake-b) holds its gate turn until the late calls
    // of the old session are done, so that only the old session can decide
    // G in that time. With no hold, the new session can allow G before the
    // late calls end on a slow machine (CI run 50278337764).
    h.b.script(
        &mod_id,
        FakeScript {
            turns: vec![turn(vec![
                wait("new-moderator"),
                FakeStep::DecideEach(FakeDecision::Allow),
            ])],
            ..FakeScript::default()
        },
    );
    let replaced = set_moderator_with(&core, room.clone(), moderator(MOD, P_B))
        .await
        .unwrap();
    assert_eq!(replaced.id, mod_id, "a replace keeps the row");
    assert_eq!(replaced.provider, Some(ProviderId::from(P_B)));
    h.until(&core, &room, "the new session holds G and H", async || {
        prompts(&h.b, &mod_id)
            .iter()
            .any(|text| header(text, seq_g).is_some() && header(text, seq_h).is_some())
    })
    .await;
    h.until(
        &core,
        &room,
        "G is in the turn of the new session",
        async || {
            delivery_of(&core, &room, seq_g, &mod_id)
                .await
                .is_some_and(|row| row.state == DeliveryState::InTurn)
        },
    )
    .await;
    // The old session decides, sends and reads nothing: each tool call is
    // refused, and G stays undecided. The supervisor revokes the token of
    // the old session in the replace (section 10.2), before this call, so
    // the bus usually refuses the URL itself (HTTP 404, a transport error
    // here). The `SessionReplaced` refusal of the bus and of the hub is for
    // a call between the commit of the replace and the revoke, which the
    // scenario cannot hold. Both answers are right; any other answer fails
    // the step. The check after step 6 calls each rule with a token that
    // still lives.
    let replaced_text = HubError::SessionReplaced.to_string();
    let last = messages(&core, &room).await.len();
    for (tool, args) in [
        ("allow", json!({ "seq": seq_g })),
        ("send", json!({ "to": [IMPL], "body": "A late message." })),
        ("read_log", json!({})),
    ] {
        let late = bus_call(&old_url, tool, args)
            .await
            .expect_err("a replaced session is refused");
        let text = late.to_string();
        assert!(
            text == replaced_text || (text.starts_with("transport:") && text.contains("404")),
            "{tool}: {text}"
        );
    }
    assert!(message(&core, &room, seq_g).await.decision.is_none());
    assert_eq!(messages(&core, &room).await.len(), last);
    // The new session: the catch-up holds no waiting message; its first
    // delivery turn holds each waiting message once, with no "second time"
    // mark; it allows them.
    h.b.release("new-moderator");
    h.until(
        &core,
        &room,
        "the new moderator decides G and H",
        async || message(&core, &room, seq_h).await.routing_state == RoutingState::Routed,
    )
    .await;
    // The old turn stops with its process: the manager stops the old
    // actor, which shuts its driver down.
    assert_eq!(h.a.calls(&mod_id).last(), Some(&FakeCall::Shutdown));
    assert_eq!(shutdowns(&h.a, &mod_id), old_shutdowns + 1);
    assert_eq!(
        count_calls(&h.b, &mod_id, |call| matches!(call, FakeCall::Start)),
        1
    );
    h.assert_moderator_launch(&last_launch(&h.b, &mod_id), &mod_id);
    let new_prompts = prompts(&h.b, &mod_id);
    let gate_prompts: Vec<&String> = new_prompts
        .iter()
        .filter(|text| header(text, seq_g).is_some() || header(text, seq_h).is_some())
        .collect();
    assert_eq!(gate_prompts.len(), 1, "{new_prompts:#?}");
    let first = gate_prompts[0];
    for seq in [seq_g, seq_h] {
        let line = header(first, seq).unwrap();
        assert!(line.ends_with(", waits for your decision>>>"), "{line}");
    }
    assert!(!first.contains("second time"), "{first}");
    assert!(header(first, seq_g).unwrap().contains(&format!(
        "first {GATE_PREVIEW_BYTES} of {} bytes",
        long_body.len()
    )));
    assert!(!first.contains(&long_body));
    for text in &new_prompts {
        if !std::ptr::eq(text, first) {
            assert!(!text.contains("G: the full review."), "{text}");
        }
    }
    // The moderator reads the full body of a cut gate item.
    let new_url = url_of(&h.b, &mod_id);
    // Each allow of G and H came over the URL of the new session; no fake
    // called `allow` with the URL of the old session.
    wait_fake_calls(&h, &core, &room, Some(&new_url), "allow", 2).await;
    let allowed: Vec<Value> = fake_calls(&h, Some(&new_url), "allow")
        .into_iter()
        .map(|outcome| outcome.unwrap()["seq"].clone())
        .collect();
    assert_eq!(allowed, [json!(seq_g), json!(seq_h)]);
    assert!(fake_calls(&h, Some(&old_url), "allow").is_empty());
    let rows = read_log(&new_url, json!({ "since_seq": seq_g - 1, "limit": 1 })).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["body"], json!(long_body));
    for seq in [seq_g, seq_h] {
        let decided = message(&core, &room, seq).await;
        assert_eq!(decided.decision.as_ref().unwrap().decided_by, mod_id);
        assert_eq!(
            decided.decision.as_ref().unwrap().action,
            DecisionAction::Allow
        );
        // The gate delivery ends with the turn of the new session.
        h.until(&core, &room, "the gate delivery ends", async || {
            delivery_of(&core, &room, seq, &mod_id)
                .await
                .is_some_and(|row| row.state == DeliveryState::Done && !row.reflagged)
        })
        .await;
    }
    assert!(
        events(&core, &room)
            .await
            .contains(&RoomEventKind::ModeratorSet {
                member: mod_id.clone(),
                replaced: true,
            })
    );
    assert_eq!(
        core.store()
            .member(&mod_id)
            .await
            .unwrap()
            .unwrap()
            .replace_count,
        1
    );
    h.a.release("old-moderator");
    assert_eq!(summary(&core, &room).await.needs_routing, 0);
    h.wait_state(&core, &room, MOD, MemberState::Idle).await;
    assert_gate_rows(&core, &room).await;
    // The rule of a replaced session on the stored rows (section 10.2),
    // with a token that still lives: the seam of the unit tests
    // (`tests/supervisor_m5.rs`) sets the count of the member row one higher
    // than the count of its open session row. The bus refuses each tool,
    // and the hub refuses a decision and a message by its own check. Then
    // the count goes back, and nothing changed.
    let counted = |delta: i64| {
        format!(
            "UPDATE members SET replace_count = replace_count + {delta} WHERE id = '{}'",
            mod_id.as_str()
        )
    };
    let last = messages(&core, &room).await.len();
    sql_write(&h.data, &counted(1)).await;
    for (tool, args) in [
        ("allow", json!({ "seq": seq_g })),
        (
            "send",
            json!({ "to": [IMPL], "body": "From a replaced session." }),
        ),
        ("read_log", json!({})),
    ] {
        let refused = bus_call(&new_url, tool, args)
            .await
            .expect_err("the bus refuses a replaced session");
        assert_eq!(refused.to_string(), replaced_text, "{tool}");
    }
    let hub = core.hub();
    let decided = hub
        .decide(
            PostOrigin::Member(mod_id.clone()),
            room.clone(),
            seq_g,
            DecisionDraft::Allow,
        )
        .await;
    assert!(
        matches!(decided, Err(HubError::SessionReplaced)),
        "{decided:?}"
    );
    let posted = hub
        .post(
            PostOrigin::Member(mod_id.clone()),
            MessageDraft {
                to: vec![IMPL.to_owned()],
                body: "From a replaced session.".to_owned(),
                kind: None,
                reply_to: None,
                urgent: false,
            },
        )
        .await;
    assert!(
        matches!(posted, Err(HubError::SessionReplaced)),
        "{posted:?}"
    );
    sql_write(&h.data, &counted(-1)).await;
    assert_eq!(messages(&core, &room).await.len(), last);
    // The replace is a new roster entry of the moderator (section 12.3):
    // the next input of impl has its description line. Issue #428: impl is
    // not the moderator, so the input holds no prompt of another member.
    let impl_from = prompts(&h.a, &impl_id).len();
    post(&core, &room, IMPL, "The moderator was replaced.").await;
    let input = h.next_prompt(&core, &room, P_A, &impl_id, impl_from).await;
    assert!(
        input.contains("\n[member descriptions] 1 member has a new entry."),
        "{input}"
    );
    assert!(input.contains(&format!("\n- \"{MOD}\"")), "{input}");
    assert!(!input.contains("[member prompts]"), "{input}");
    assert!(!input.contains(&prompt_of(MOD)), "{input}");
    h.wait_state(&core, &room, IMPL, MemberState::Idle).await;

    // -- Step 7: a prompt edit reaches each other agent one time.
    let settings = get_member_settings_with(&core, rev_id.clone())
        .await
        .unwrap();
    let loaded = settings.permission_preset;
    edit_member_with(
        &core,
        rev_id.clone(),
        ai_chatrooms::model::AgentSettings {
            prompt: NEW_REV_PROMPT.to_owned(),
            about: NEW_REV_ABOUT.to_owned(),
            ..settings
        },
        loaded,
    )
    .await
    .unwrap();
    let impl_from = prompts(&h.a, &impl_id).len();
    let mod_from = prompts(&h.b, &mod_id).len();
    for round in 0..2 {
        post(&core, &room, IMPL, &format!("Round {round} of step 7.")).await;
        h.next_prompt(&core, &room, P_A, &impl_id, impl_from + round)
            .await;
        h.wait_state(&core, &room, IMPL, MemberState::Idle).await;
        let seq = waiting_seq(
            &send_as(&impl_url, &[REV], &format!("Step 7, message {round}.")).await,
            "moderator",
        );
        h.until(&core, &room, "the moderator decides", async || {
            message(&core, &room, seq).await.routing_state == RoutingState::Routed
        })
        .await;
    }
    // Issue #428: impl gets the new description one time, and no prompt.
    let later: Vec<String> = prompts(&h.a, &impl_id)[impl_from..].to_vec();
    let described: Vec<&String> = later
        .iter()
        .filter(|text| text.contains("[member descriptions]"))
        .collect();
    assert_eq!(described.len(), 1, "{later:#?}");
    assert!(
        described[0].contains(&format!("\n- \"{REV}\": \"{NEW_REV_ABOUT}\"\n")),
        "{}",
        described[0]
    );
    assert!(later.iter().all(|text| !text.contains("[member prompts]")));
    assert!(later.iter().all(|text| !text.contains(NEW_REV_PROMPT)));
    // The moderator gets the description and the new prompt one time.
    {
        let later: Vec<String> = prompts(&h.b, &mod_id)[mod_from..].to_vec();
        assert_eq!(
            later
                .iter()
                .map(|text| text.matches(NEW_REV_ABOUT).count())
                .sum::<usize>(),
            1
        );
        let with_block: Vec<&String> = later
            .iter()
            .filter(|text| text.contains("[member prompts]"))
            .collect();
        assert_eq!(with_block.len(), 1, "{later:#?}");
        assert!(
            has_member_block(with_block[0], REV, NEW_REV_PROMPT),
            "{}",
            with_block[0]
        );
        assert!(
            with_block[0].contains("The prompt of 1 member is new."),
            "{}",
            with_block[0]
        );
        let blocks = with_block[0]
            .lines()
            .filter(|line| line.starts_with("<<<") && line.contains(" member \""))
            .count();
        assert_eq!(blocks, 1, "the block of rev only: {}", with_block[0]);
        assert_eq!(
            later
                .iter()
                .map(|text| text.matches(NEW_REV_PROMPT).count())
                .sum::<usize>(),
            1
        );
    }
    assert_gate_rows(&core, &room).await;

    // -- Step 8: the moderator asks for a permission: denied at once.
    h.b.script(
        &mod_id,
        FakeScript {
            turns: vec![turn(vec![
                FakeStep::PermissionRequest {
                    id: PermissionId::from("deny-1"),
                    tool: "Bash".to_owned(),
                    input: json!({ "command": "rm -rf build" }),
                    key: json!({ "command": "rm -rf build", "tool": "Bash" }).to_string(),
                    note: None,
                    shell: None,
                },
                FakeStep::DecideEach(FakeDecision::Allow),
            ])],
            ..FakeScript::default()
        },
    );
    let seq_8 = waiting_seq(
        &send_as(&impl_url, &[REV], "Step 8: please check the build.").await,
        "moderator",
    );
    h.until(
        &core,
        &room,
        "the moderator decides after the deny",
        async || message(&core, &room, seq_8).await.routing_state == RoutingState::Routed,
    )
    .await;
    let answers: Vec<FakeCall> =
        h.b.calls(&mod_id)
            .into_iter()
            .filter(|call| matches!(call, FakeCall::AnswerPermission(..)))
            .collect();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(
        answers[0],
        FakeCall::AnswerPermission(
            PermissionId::from("deny-1"),
            Decision::Deny {
                reason: Some(MODERATOR_DENY_REASON.to_owned()),
            },
        )
    );
    assert!(
        list_approvals_with(&core).await.unwrap().is_empty(),
        "the tray is empty"
    );
    h.wait_state(&core, &room, MOD, MemberState::Idle).await;
    assert_gate_rows(&core, &room).await;

    // -- Step 9: a crash with two waiting messages and the moderator in a
    // turn. Each earlier delivery ends first, so that each input before the
    // crash is a finished turn.
    wait_settled(&h, &core, &room).await;
    for name in [IMPL, REV, TESTER] {
        h.wait_state(&core, &room, name, MemberState::Idle).await;
    }
    h.b.script(
        &mod_id,
        FakeScript {
            turns: vec![turn(vec![wait("never")])],
            ..FakeScript::default()
        },
    );
    let crash_body = "Step 9: the message of the crash.";
    let seq_9 = waiting_seq(&send_as(&impl_url, &[REV], crash_body).await, "moderator");
    h.until(
        &core,
        &room,
        "the gate delivery is in the turn",
        async || {
            delivery_of(&core, &room, seq_9, &mod_id)
                .await
                .is_some_and(|row| row.state == DeliveryState::InTurn)
        },
    )
    .await;
    h.until(
        &core,
        &room,
        "the moderator has the input of the crash",
        async || {
            prompts(&h.b, &mod_id)
                .last()
                .is_some_and(|text| header(text, seq_9).is_some())
        },
    )
    .await;
    // A second message while the moderator holds its turn: its gate
    // delivery is `pending`, and no turn claimed it.
    let crash_body_2 = "Step 9: the second message of the crash.";
    let seq_9b = waiting_seq(
        &send_as(&impl_url, &[TESTER], crash_body_2).await,
        "moderator",
    );
    assert_eq!(summary(&core, &room).await.waiting, 2);
    // What each member got before the crash: the count of its inputs and
    // the seq of each message in them.
    let members = [
        (&h.a, impl_id.clone()),
        (&h.b, rev_id.clone()),
        (&h.b, tester_id.clone()),
        (&h.b, mod_id.clone()),
    ];
    let before_crash: Vec<(usize, BTreeSet<Seq>)> = members
        .iter()
        .map(|(fake, id)| {
            let inputs = prompts(fake, id);
            let seqs = inputs.iter().flat_map(|text| seqs_in(text)).collect();
            (inputs.len(), seqs)
        })
        .collect();
    for ((_, id), (_, seen)) in members.iter().zip(&before_crash) {
        assert!(!seen.is_empty(), "{id}: {seen:?}");
    }
    assert!(before_crash[1].1.contains(&seq_a), "rev got A");
    assert!(before_crash[3].1.contains(&seq_9));
    assert!(!before_crash[3].1.contains(&seq_9b));
    let mod_before_crash = prompts(&h.b, &mod_id).len();
    h.crash(core).await;
    assert_eq!(
        gate_row_state(&h.data, &room, seq_9, &mod_id).await,
        "in_turn"
    );
    assert_eq!(
        gate_row_state(&h.data, &room, seq_9b, &mod_id).await,
        "pending"
    );
    let core = h.start().await;
    // The new core has a new bus: each agent launches with a new URL.
    h.wait_state(&core, &room, IMPL, MemberState::Idle).await;
    let impl_url = url_of(&h.a, &impl_id);
    for seq in [seq_9, seq_9b] {
        h.until(
            &core,
            &room,
            &format!("the moderator decides #{seq} after the restart"),
            async || message(&core, &room, seq).await.routing_state == RoutingState::Routed,
        )
        .await;
        // The gate delivery ends with the turn that decided it.
        h.until(&core, &room, "the gate delivery ends", async || {
            delivery_of(&core, &room, seq, &mod_id)
                .await
                .is_some_and(|row| row.state == DeliveryState::Done)
        })
        .await;
        // The restart does not start the time limit again from an old
        // time: the message never waited for the human.
        assert!(
            !events(&core, &room)
                .await
                .contains(&RoomEventKind::RoutingEscalated { seq })
        );
    }
    // The turn that the crash stopped counts one attempt (`recover`).
    assert_eq!(
        delivery_of(&core, &room, seq_9, &mod_id)
            .await
            .unwrap()
            .attempts,
        1
    );
    // After the restart, the moderator gets the item of the stopped turn
    // again and the pending item, each one time.
    let after_crash: Vec<String> = prompts(&h.b, &mod_id)[mod_before_crash..].to_vec();
    for seq in [seq_9, seq_9b] {
        assert_eq!(
            after_crash
                .iter()
                .filter(|text| header(text, seq).is_some())
                .count(),
            1,
            "#{seq}: {after_crash:#?}"
        );
    }
    for (seq, to, body) in [
        (seq_9, &rev_id, crash_body),
        (seq_9b, &tester_id, crash_body_2),
    ] {
        h.until(
            &core,
            &room,
            "the recipient gets the message of the crash",
            async || {
                delivery_of(&core, &room, seq, to)
                    .await
                    .is_some_and(|row| row.state == DeliveryState::Done)
            },
        )
        .await;
        assert_eq!(
            prompts(&h.b, to)
                .iter()
                .filter(|text| text.contains(body))
                .count(),
            1,
            "#{seq} reaches its recipient one time"
        );
    }
    h.wait_state(&core, &room, MOD, MemberState::Idle).await;

    // -- The turn limit of the moderator: the claim is held, the time
    // limit sends the message to the human, and the count of the room goes
    // from 0 to 1 again: a second notice of the gate.
    let starts = core.store().turn_starts(&mod_id, 0).await.unwrap().len();
    let settings = summary(&core, &room).await.settings;
    update_room_with(
        &core,
        room.clone(),
        RoomPatch {
            brief: None,
            settings: Some(RoomSettings {
                moderator_turns_per_hour: Some(u32::try_from(starts).unwrap()),
                ..settings
            }),
        },
    )
    .await
    .unwrap();
    let seq_10 = waiting_seq(
        &send_as(&impl_url, &[REV], "Step 10: the last message.").await,
        "moderator",
    );
    h.until(
        &core,
        &room,
        "the moderator is held by its turn limit",
        async || {
            member(&core, &room, MOD)
                .await
                .hold
                .is_some_and(|hold| hold.reason == HoldReason::TurnLimit)
        },
    )
    .await;
    assert!(events(&core, &room).await.iter().any(|event| matches!(
        event,
        RoomEventKind::TurnLimitHit { member, .. } if *member == mod_id
    )));
    assert_eq!(
        message(&core, &room, seq_10).await.routing_state,
        RoutingState::NeedsRouting
    );
    h.clock.advance(timeout + 1_000);
    h.until(
        &core,
        &room,
        "the held message waits for the human",
        async || message(&core, &room, seq_10).await.routing_state == RoutingState::NeedsHuman,
    )
    .await;
    h.wait_notices(&core, &room, gate_notice(), 2).await;
    decide(&core, &room, seq_10, DecisionDraft::Allow).await;
    assert_eq!(
        delivery_of(&core, &room, seq_10, &mod_id)
            .await
            .unwrap()
            .state,
        DeliveryState::Done,
        "a decision ends the gate delivery"
    );

    // The end: each delivery is done or failed, nothing is lost or double.
    wait_settled(&h, &core, &room).await;
    assert_gate_rows(&core, &room).await;
    assert_eq!(summary(&core, &room).await.needs_routing, 0);
    assert_eq!(h.desktop.count(gate_notice()), 2, "{:?}", h.desktop.shown());
    assert!(h.workspace_calls().is_empty());
    // Nothing twice for the room (step 9): no input of a member after the
    // restart holds a message that the member got before the crash. The one
    // exception is the gate item of the turn that the crash stopped, which
    // the moderator gets again one time (asserted above).
    for ((fake, id), (from, seen)) in members.iter().zip(&before_crash) {
        for text in &prompts(fake, id)[*from..] {
            let again: Vec<Seq> = seqs_in(text)
                .intersection(seen)
                .copied()
                .filter(|seq| !(*id == mod_id && *seq == seq_9))
                .collect();
            assert!(
                again.is_empty(),
                "{id} got {again:?} again after the restart: {text}"
            );
        }
    }
    h.shut_down(&core).await;
}

/// The `seq` of the one message with this body, when it exists.
async fn message_with_body(core: &Core, room: &RoomId, body: &str) -> Seq {
    let found: Vec<Seq> = messages(core, room)
        .await
        .iter()
        .filter(|message| message.body == body)
        .map(|message| message.seq)
        .collect();
    assert_eq!(found.len(), 1, "one message {body:?}");
    found[0]
}

/// Waits for the message with this body and returns its `seq`.
async fn wait_body(h: &Harness, core: &Core, room: &RoomId, body: &str) -> Seq {
    h.until(core, room, &format!("the message {body:?}"), async || {
        messages(core, room)
            .await
            .iter()
            .any(|message| message.body == body)
    })
    .await;
    message_with_body(core, room, body).await
}

/// The results of each call of `tool` that a fake made over the bus URL
/// `url` (any URL with `None`), in order. The calls of `send_as` are not in
/// the list.
fn fake_calls(h: &Harness, url: Option<&str>, tool: &str) -> Vec<ToolOutcome> {
    h.bus
        .calls()
        .into_iter()
        .filter(|(at, name, _)| name == tool && url.is_none_or(|url| url == at))
        .map(|(_, _, outcome)| outcome)
        .collect()
}

/// Waits until the fakes have at least `count` results of `tool` (see
/// [`fake_calls`]). The fake records a result after the HTTP call closes,
/// and the hub commits a row before it answers: a row can come first.
async fn wait_fake_calls(
    h: &Harness,
    core: &Core,
    room: &RoomId,
    url: Option<&str>,
    tool: &str,
    count: usize,
) {
    h.until(
        core,
        room,
        &format!("the fakes have {count} results of {tool}"),
        async || fake_calls(h, url, tool).len() >= count,
    )
    .await;
}

/// A connection to the database file, beside the core or with no core.
async fn raw_db(data: &Path) -> sqlx::SqliteConnection {
    use sqlx::ConnectOptions;
    sqlx::sqlite::SqliteConnectOptions::new()
        .filename(data.join(DATABASE_FILE))
        .busy_timeout(WAIT)
        .connect()
        .await
        .unwrap()
}

/// Writes one statement to the database file (the seam of the unit tests).
async fn sql_write(data: &Path, statement: &str) {
    use sqlx::Connection;
    let mut db = raw_db(data).await;
    let done = sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
        .execute(&mut db)
        .await
        .unwrap();
    assert_eq!(done.rows_affected(), 1, "{statement}");
    db.close().await.unwrap();
}

/// `true` when the session row with this vendor session ID has ended.
async fn session_ended(data: &Path, vendor_session: &str) -> bool {
    use sqlx::Connection;
    let mut db = raw_db(data).await;
    let ended: bool =
        sqlx::query_scalar("SELECT ended_at IS NOT NULL FROM sessions WHERE vendor_session_id = ?")
            .bind(vendor_session)
            .fetch_one(&mut db)
            .await
            .unwrap();
    db.close().await.unwrap();
    ended
}

/// The state of a delivery row in the database file, read with no core.
async fn gate_row_state(data: &Path, room: &RoomId, seq: Seq, member: &MemberId) -> String {
    use sqlx::Connection;
    let mut db = raw_db(data).await;
    let state: String = sqlx::query_scalar(
        "SELECT state FROM deliveries WHERE room_id = ? AND seq = ? AND recipient = ?",
    )
    .bind(room.as_str())
    .bind(seq)
    .bind(member.as_str())
    .fetch_one(&mut db)
    .await
    .unwrap();
    db.close().await.unwrap();
    state
}

// ---------------------------------------------------------------------------
// Step 10: a database of the M4 schema
// ---------------------------------------------------------------------------

/// The version of the M5 migration (`m5_moderated`). The database of an
/// earlier version has each migration before it.
fn m5_version() -> i64 {
    MIGRATOR
        .iter()
        .find(|migration| migration.description == "m5 moderated")
        .map(|migration| migration.version)
        .expect("the M5 migration")
}

/// Makes the database of an M4 app: the migrations before `m5_moderated`,
/// then `rows` by SQL. The core opens it with `Store::open`, which runs the
/// M5 migration (the method of the review notes of issue #394).
async fn m4_database(path: &Path, rows: &[String]) {
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
    let m5 = m5_version();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .journal_mode(SqliteJournalMode::Wal)
                .foreign_keys(true)
                .create_if_missing(true),
        )
        .await
        .unwrap();
    sqlx::migrate::Migrator::with_migrations(
        MIGRATOR
            .iter()
            .filter(|migration| migration.version < m5)
            .cloned()
            .collect(),
    )
    .run(&pool)
    .await
    .unwrap();
    for row in rows {
        sqlx::query(sqlx::AssertSqlSafe(row.clone()))
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("{row}: {error}"));
    }
    pool.close().await;
}

/// A template of M4 as its JSON: a `NewRoom` with no `moderator` key, with
/// the room settings of M4 (no setting of M5), and the agents of `agents`.
fn m4_template(repo: &Path, agents: Vec<NewAgent>) -> String {
    let spec = NewRoom {
        full_auto: false,
        name: "earlier template".to_owned(),
        brief: "A template of M4.".to_owned(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents,
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: None,
    };
    let mut json = serde_json::to_value(&spec).unwrap();
    let object = json.as_object_mut().unwrap();
    assert!(object.remove("moderator").is_some());
    let settings = object["settings"].as_object_mut().unwrap();
    assert!(settings.remove("moderatorTurnsPerHour").is_some());
    assert!(settings.remove("waitingPerAgent").is_some());
    json.to_string().replace('\'', "''")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m5_scenario_a_room_of_an_earlier_version() {
    let h = Harness::new();
    let repo = h.repo.to_string_lossy().into_owned();
    let t0 = h.clock.now() - 60_000;
    // Room 1: no moderator (M4 could make it). Its agent message to nobody
    // waits for the human (M2 rule 5).
    let (r1, h1, i1, v1) = (
        RoomId::new_v7(),
        MemberId::new_v7(),
        MemberId::new_v7(),
        MemberId::new_v7(),
    );
    // Room 2: an agent with `is_moderator` that works in a worktree, with an
    // open session (the moderator of M2 to M4). A message of the human and
    // a message of an agent to nobody wait for it (M2 rule 4).
    let (r2, h2, l2, d2, q2) = (
        RoomId::new_v7(),
        MemberId::new_v7(),
        MemberId::new_v7(),
        MemberId::new_v7(),
        MemberId::new_v7(),
    );
    // Room 3: closed, with a marked agent and an open session. The start
    // does not upgrade a closed room; its Reopen does (section 13.6).
    let (r3, h3, c3, e3) = (
        RoomId::new_v7(),
        MemberId::new_v7(),
        MemberId::new_v7(),
        MemberId::new_v7(),
    );
    let worktree = h.repo.join(".aichatrooms/worktrees/earlier/lead");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(worktree.join("work.txt"), "work that is not committed").unwrap();
    let wt = worktree.to_string_lossy().into_owned();
    let agent_row = |id: &MemberId, room: &RoomId, name: &str, provider: &str, extra: &str| {
        let (columns, values) = extra.split_once('|').unwrap_or(("", ""));
        format!(
            "INSERT INTO members (id, room_id, name, kind, role, provider, prompt, \
             permission_preset, cwd, state, status_json, joined_seq{columns}) VALUES ('{id}', \
             '{room}', '{name}', 'agent', 'the {name}', '{provider}', '{prompt}', 'ask', '{repo}', \
             'idle', '{{}}', 0{values})",
            id = id.as_str(),
            room = room.as_str(),
            prompt = prompt_of(name),
        )
    };
    let rows = vec![
        format!(
            "INSERT INTO rooms (id, name, brief, repo_path, state, settings_json, next_seq, \
             created_at) VALUES ('{}', 'earlier open', 'The brief of M4.', '{repo}', 'running', \
             '{{}}', 3, {t0})",
            r1.as_str()
        ),
        format!(
            "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
             VALUES ('{}', '{}', 'human', 'human', '', 'idle', '{{}}', 0)",
            h1.as_str(),
            r1.as_str()
        ),
        agent_row(&i1, &r1, IMPL, P_A, ""),
        agent_row(&v1, &r1, REV, P_B, ""),
        format!(
            "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
             routing_state, created_at) VALUES ('{}', 1, '{}', '[\"{}\"]', 'message', \
             'R1: plan the parser.', 0, 'addressed', {t0})",
            r1.as_str(),
            h1.as_str(),
            i1.as_str()
        ),
        format!(
            "INSERT INTO deliveries (room_id, seq, recipient, state, attempts) \
             VALUES ('{}', 1, '{}', 'done', 1)",
            r1.as_str(),
            i1.as_str()
        ),
        format!(
            "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
             routing_state, created_at) VALUES ('{}', 2, '{}', '[]', 'question', \
             'R1: who takes the parser?', 1, 'needs_human', {t0})",
            r1.as_str(),
            i1.as_str()
        ),
        format!(
            "INSERT INTO rooms (id, name, brief, repo_path, state, settings_json, next_seq, \
             created_at) VALUES ('{}', 'earlier moderated', 'The brief of M4.', '{repo}', \
             'running', '{{}}', 3, {t0})",
            r2.as_str()
        ),
        format!(
            "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
             VALUES ('{}', '{}', 'human', 'human', '', 'idle', '{{}}', 0)",
            h2.as_str(),
            r2.as_str()
        ),
        format!(
            "INSERT INTO members (id, room_id, name, kind, role, is_moderator, provider, prompt, \
             permission_preset, cwd, worktree_path, branch, state, status_json, joined_seq) \
             VALUES ('{}', '{}', 'lead', 'agent', 'moderator', 1, '{P_A}', '{}', 'full_auto', \
             '{wt}', '{wt}', 'aichatrooms/lead', 'idle', '{{}}', 0)",
            l2.as_str(),
            r2.as_str(),
            prompt_of("lead")
        ),
        agent_row(&d2, &r2, "dev", P_B, ""),
        agent_row(&q2, &r2, "qa", P_B, ""),
        format!(
            "INSERT INTO sessions (id, member_id, vendor_session_id, origin, route, started_at, \
             ready_at) VALUES ('{}', '{}', 'earlier-vendor-session', 'started', 'subscription', \
             {t0}, {t0})",
            MemberId::new_v7().as_str(),
            l2.as_str()
        ),
        format!(
            "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
             routing_state, created_at) VALUES ('{}', 1, '{}', '[]', 'message', \
             'R2: what is next?', 0, 'needs_routing', {t0})",
            r2.as_str(),
            h2.as_str()
        ),
        format!(
            "INSERT INTO deliveries (room_id, seq, recipient, state, needs_routing) \
             VALUES ('{}', 1, '{}', 'pending', 1)",
            r2.as_str(),
            l2.as_str()
        ),
        format!(
            "INSERT INTO messages (room_id, seq, from_member, to_json, kind, body, depth, \
             routing_state, created_at) VALUES ('{}', 2, '{}', '[]', 'question', \
             'R2: who reviews the parser?', 1, 'needs_routing', {t0})",
            r2.as_str(),
            d2.as_str()
        ),
        format!(
            "INSERT INTO deliveries (room_id, seq, recipient, state, needs_routing) \
             VALUES ('{}', 2, '{}', 'pending', 1)",
            r2.as_str(),
            l2.as_str()
        ),
        format!(
            "INSERT INTO rooms (id, name, brief, repo_path, state, settings_json, next_seq, \
             created_at) VALUES ('{}', 'earlier closed', 'The brief of M4.', '{repo}', \
             'closed', '{{}}', 1, {t0})",
            r3.as_str()
        ),
        format!(
            "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
             VALUES ('{}', '{}', 'human', 'human', '', 'idle', '{{}}', 0)",
            h3.as_str(),
            r3.as_str()
        ),
        format!(
            "INSERT INTO members (id, room_id, name, kind, role, is_moderator, provider, prompt, \
             permission_preset, cwd, state, status_json, joined_seq) \
             VALUES ('{}', '{}', 'chief', 'agent', 'moderator', 1, '{P_A}', '{}', 'full_auto', \
             '{repo}', 'idle', '{{}}', 0)",
            c3.as_str(),
            r3.as_str(),
            prompt_of("chief")
        ),
        agent_row(&e3, &r3, "dev", P_B, ""),
        format!(
            "INSERT INTO sessions (id, member_id, vendor_session_id, origin, route, started_at, \
             ready_at) VALUES ('{}', '{}', 'closed-vendor-session', 'started', 'subscription', \
             {t0}, {t0})",
            MemberId::new_v7().as_str(),
            c3.as_str()
        ),
        // Two templates of M4: one with a marked agent, one with none.
        format!(
            "INSERT INTO templates (id, name, spec_json, created_at, updated_at) \
             VALUES ('t-marked', 'old marked', '{}', {t0}, {t0})",
            m4_template(
                &h.repo,
                vec![
                    NewAgent {
                        is_moderator: true,
                        ..agent("lead", P_A)
                    },
                    agent("dev", P_B),
                ]
            )
        ),
        format!(
            "INSERT INTO templates (id, name, spec_json, created_at, updated_at) \
             VALUES ('t-none', 'old none', '{}', {t0}, {t0})",
            m4_template(&h.repo, vec![agent("dev", P_B), agent("qa", P_B)])
        ),
    ];
    m4_database(&h.data.join(DATABASE_FILE), &rows).await;
    // The moderator of room 2 redirects the waiting message of dev to qa.
    let redirect = "qa owns the reviews.";
    h.a.set_decision(
        &l2,
        FakeDecision::Redirect {
            to: vec!["qa".to_owned()],
            reason: redirect.to_owned(),
        },
    );

    let core = h.start().await;
    set_notification_settings_with(&core, notification_settings())
        .await
        .unwrap();
    assert_eq!(
        core.store().schema_version().await.unwrap(),
        MIGRATOR
            .iter()
            .map(|migration| migration.version)
            .max()
            .unwrap()
    );

    // -- Room 2: the app replaced its moderator at the start.
    let lead = core.store().member(&l2).await.unwrap().unwrap();
    assert!(lead.is_moderator);
    assert_eq!(lead.cwd, None);
    assert_eq!(lead.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!(lead.replace_count, 1);
    assert_eq!(lead.prompt, prompt_of("lead"));
    assert_eq!(lead.provider, Some(ProviderId::from(P_A)));
    assert_eq!(lead.worktree_path.as_deref(), Some(wt.as_str()));
    assert_eq!(
        std::fs::read_to_string(worktree.join("work.txt")).unwrap(),
        "work that is not committed",
        "the worktree folder stays"
    );
    let replaced = |events: &[RoomEventKind]| {
        events
            .iter()
            .filter(|event| matches!(event, RoomEventKind::EarlierModeratorReplaced { .. }))
            .count()
    };
    let r2_events = events(&core, &r2).await;
    assert_eq!(replaced(&r2_events), 1);
    assert!(
        r2_events.contains(&RoomEventKind::EarlierModeratorReplaced {
            member: l2.clone(),
            worktree_path: Some(wt.clone()),
            branch: Some("aichatrooms/lead".to_owned()),
        })
    );
    // The message of the human is a normal message for the moderator.
    let human_message = message(&core, &r2, 1).await;
    assert_eq!(human_message.routing_state, RoutingState::Addressed);
    assert!(!delivery_of(&core, &r2, 1, &l2).await.unwrap().needs_routing);
    // The new session of the moderator: a start with the catch-up, no
    // resume, the launch of section 10.1. It decides the waiting message of
    // dev as a gate item, and gets the message of the human with no wait.
    h.until(
        &core,
        &r2,
        "the moderator redirects the message of dev",
        async || message(&core, &r2, 2).await.routing_state == RoutingState::Routed,
    )
    .await;
    assert_eq!(
        count_calls(&h.a, &l2, |call| matches!(call, FakeCall::Start)),
        1
    );
    assert_eq!(
        count_calls(&h.a, &l2, |call| matches!(call, FakeCall::Resume(_))),
        0
    );
    h.assert_moderator_launch(&last_launch(&h.a, &l2), &l2);
    assert!(h.workspace_calls().is_empty(), "{:?}", h.workspace_calls());
    // The start of the new session ended the session row of M4 (section
    // 10.2), so nothing resumes it.
    assert!(session_ended(&h.data, "earlier-vendor-session").await);
    let lead_prompts = prompts(&h.a, &l2);
    let gate_input = lead_prompts
        .iter()
        .find(|text| header(text, 2).is_some())
        .unwrap();
    assert!(
        header(gate_input, 2)
            .unwrap()
            .ends_with(", waits for your decision>>>")
    );
    let human_input = lead_prompts
        .iter()
        .find(|text| header(text, 1).is_some())
        .unwrap();
    assert!(
        !header(human_input, 1)
            .unwrap()
            .contains("waits for your decision")
    );
    assert!(
        !lead_prompts[0].contains("R2: who reviews the parser?"),
        "{}",
        lead_prompts[0]
    );
    let decided = message(&core, &r2, 2).await;
    assert_eq!(decided.decision.as_ref().unwrap().decided_by, l2);
    assert_eq!(decided.decision.as_ref().unwrap().to, vec![q2.clone()]);
    assert!(delivery_of(&core, &r2, 2, &q2).await.is_some());
    // It gates the next message of an agent.
    h.a.set_decision(&l2, FakeDecision::Allow);
    h.wait_state(&core, &r2, "dev", MemberState::Idle).await;
    let dev_url = url_of(&h.b, &d2);
    let seq = waiting_seq(
        &send_as(&dev_url, &["qa"], "R2: please review the parser.").await,
        "moderator",
    );
    h.until(&core, &r2, "the moderator allows it", async || {
        message(&core, &r2, seq).await.routing_state == RoutingState::Routed
    })
    .await;
    assert_eq!(
        message(&core, &r2, seq).await.decision.unwrap().decided_by,
        l2
    );
    assert!(delivery_of(&core, &r2, seq, &q2).await.is_some());

    // -- Room 1: no moderator. It opens with its agent message waiting for
    // the human, and asks for a moderator.
    let s1 = summary(&core, &r1).await;
    assert!(!s1.has_moderator);
    assert_eq!((s1.waiting, s1.needs_routing), (0, 1));
    assert!(
        events(&core, &r1)
            .await
            .contains(&RoomEventKind::GateNotice)
    );
    h.wait_state(&core, &r1, IMPL, MemberState::Idle).await;
    let impl_url = url_of(&h.a, &i1);
    let seq_3 = waiting_seq(
        &send_as(&impl_url, &[REV], "R1: please review the parser.").await,
        "no_moderator",
    );
    assert_eq!(
        message(&core, &r1, seq_3).await.routing_state,
        RoutingState::NeedsHuman
    );
    assert!(delivery_of(&core, &r1, seq_3, &v1).await.is_none());
    // The human decides the message of M4: the order rule refuses the later
    // one first, then a redirect delivers the earlier one.
    let order = decide_message_with(&core, r1.clone(), seq_3, DecisionDraft::Allow).await;
    assert_eq!(
        order.unwrap_err(),
        CommandError::from(HubError::DecideEarlierFirst {
            seq: seq_3,
            earlier: 2
        })
    );
    let receipt = decide(
        &core,
        &r1,
        2,
        DecisionDraft::Redirect {
            to: vec![REV.to_owned()],
            reason: None,
        },
    )
    .await;
    let notice = message(&core, &r1, receipt.notice_seq.unwrap()).await;
    assert_eq!(notice.body, "The human sent your message #2 to \"rev\".");
    assert!(delivery_of(&core, &r1, 2, &v1).await.is_some());
    // Add a moderator: the waiting message goes to it, and it decides. It
    // has no model, as the UI sends it (the default model of the CLI).
    let mut no_model = moderator(MOD, P_A);
    no_model.settings.model = None;
    let added = set_moderator_with(&core, r1.clone(), no_model)
        .await
        .unwrap();
    assert!(added.is_moderator);
    assert_eq!(added.model, None);
    assert!(
        events(&core, &r1)
            .await
            .contains(&RoomEventKind::ModeratorSet {
                member: added.id.clone(),
                replaced: false,
            })
    );
    assert!(summary(&core, &r1).await.has_moderator);
    h.until(
        &core,
        &r1,
        "the new moderator allows the waiting message",
        async || message(&core, &r1, seq_3).await.routing_state == RoutingState::Routed,
    )
    .await;
    assert_eq!(
        message(&core, &r1, seq_3)
            .await
            .decision
            .unwrap()
            .decided_by,
        added.id
    );
    let gate_input = prompts(&h.a, &added.id)
        .into_iter()
        .find(|text| header(text, seq_3).is_some())
        .unwrap();
    assert!(
        header(&gate_input, seq_3)
            .unwrap()
            .ends_with(", waits for your decision>>>")
    );
    let added_launch = last_launch(&h.a, &added.id);
    h.assert_moderator_launch(&added_launch, &added.id);
    assert_eq!(added_launch.model, None);
    // The next message goes to the moderator.
    let next = waiting_seq(
        &send_as(&impl_url, &[REV], "R1: one more review.").await,
        "moderator",
    );
    h.until(
        &core,
        &r1,
        "the moderator allows the next message",
        async || message(&core, &r1, next).await.routing_state == RoutingState::Routed,
    )
    .await;
    assert_eq!(summary(&core, &r1).await.needs_routing, 0);

    // -- Room 3: closed at the start, so not upgraded; the Reopen replaces
    // its moderator, as the start does for an open room.
    let chief = core.store().member(&c3).await.unwrap().unwrap();
    assert_eq!(
        (chief.cwd.as_deref(), chief.replace_count),
        (Some(repo.as_str()), 0)
    );
    assert_eq!(replaced(&events(&core, &r3).await), 0);
    assert!(!session_ended(&h.data, "closed-vendor-session").await);
    set_room_state_with(&core, r3.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    let chief = core.store().member(&c3).await.unwrap().unwrap();
    assert!(chief.is_moderator);
    assert_eq!(chief.cwd, None);
    assert_eq!(chief.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!(chief.replace_count, 1);
    assert_eq!(chief.prompt, prompt_of("chief"));
    assert!(
        events(&core, &r3)
            .await
            .contains(&RoomEventKind::EarlierModeratorReplaced {
                member: c3.clone(),
                worktree_path: None,
                branch: None,
            })
    );
    h.wait_state(&core, &r3, "chief", MemberState::Idle).await;
    assert_eq!(
        count_calls(&h.a, &c3, |call| matches!(call, FakeCall::Start)),
        1
    );
    assert_eq!(
        count_calls(&h.a, &c3, |call| matches!(call, FakeCall::Resume(_))),
        0
    );
    h.assert_moderator_launch(&last_launch(&h.a, &c3), &c3);
    assert!(session_ended(&h.data, "closed-vendor-session").await);
    h.wait_state(&core, &r3, "dev", MemberState::Idle).await;

    // -- The template rule (section 13.3): a marked agent of a template of
    // M4 becomes its moderator, so the room gets no second moderator.
    let marked = get_template_with(&core, TemplateId("t-marked".to_owned()))
        .await
        .unwrap();
    let template_moderator = marked.spec.moderator.clone().expect("the marked agent");
    assert_eq!(template_moderator.name, "lead");
    assert_eq!(template_moderator.settings.provider, ProviderId::from(P_A));
    assert_eq!(template_moderator.settings.prompt, prompt_of("lead"));
    let names: Vec<&str> = marked.spec.agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["dev"]);
    assert!(marked.spec.agents.iter().all(|a| !a.is_moderator));
    let none = get_template_with(&core, TemplateId("t-none".to_owned()))
        .await
        .unwrap();
    assert_eq!(none.spec.moderator, None);
    assert_eq!(none.spec.agents.len(), 2);
    let from_template = create_room_with(
        &core,
        NewRoom {
            name: "from an earlier template".to_owned(),
            ..marked.spec
        },
    )
    .await
    .unwrap();
    let moderators: Vec<&str> = from_template
        .members
        .iter()
        .filter(|member| member.is_moderator)
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(moderators, ["lead"]);
    assert_eq!(from_template.members.len(), 3, "lead, dev and the human");

    for room in [&r1, &r2, &r3] {
        wait_settled(&h, &core, room).await;
        assert_gate_rows(&core, room).await;
    }
    h.shut_down(&core).await;

    // -- A second start replaces nothing: the moderator resumes the session
    // of the first start.
    let starts = count_calls(&h.a, &l2, |call| matches!(call, FakeCall::Start));
    let core = h.start().await;
    h.wait_state(&core, &r2, "lead", MemberState::Idle).await;
    assert_eq!(replaced(&events(&core, &r2).await), 1);
    assert_eq!(
        core.store()
            .member(&l2)
            .await
            .unwrap()
            .unwrap()
            .replace_count,
        1
    );
    assert_eq!(
        count_calls(&h.a, &l2, |call| matches!(call, FakeCall::Start)),
        starts
    );
    assert_eq!(
        count_calls(&h.a, &l2, |call| matches!(call, FakeCall::Resume(_))),
        1
    );
    assert!(worktree.join("work.txt").exists());
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// #431, issue #563: the peer check of the bus
// ---------------------------------------------------------------------------

/// The fake lookup of the scenario: the test process holds each connection
/// while `from_bound` is set, and no candidate holds it when it is clear (a
/// request of another process). The fake driver binds each token to the
/// test process (`fake::test_process_peer`).
#[derive(Default)]
struct SwitchLookup {
    from_bound: std::sync::atomic::AtomicBool,
    calls: std::sync::atomic::AtomicUsize,
}

impl PeerLookup for SwitchLookup {
    fn owner(
        &self,
        candidates: &[ai_chatrooms::process::platform::ProcessIdentity],
        _client: std::net::SocketAddrV4,
        _server: std::net::SocketAddrV4,
    ) -> std::io::Result<Option<ai_chatrooms::process::platform::ProcessIdentity>> {
        use std::sync::atomic::Ordering;
        self.calls.fetch_add(1, Ordering::SeqCst);
        let me = ai_chatrooms::drivers::fake::test_process_peer().leader();
        Ok((self.from_bound.load(Ordering::SeqCst) && candidates.contains(&me)).then_some(me))
    }
}

/// Design section 11.1, "Scenario" (`docs/design-agent-identity.md`): the
/// bus runs the peer check with a fake lookup on each system. A request with
/// the token of the moderator from another process gets `404`, and the gate
/// item stays undecided. The same request from the bound process decides
/// the item. So the test fails when the bus has no peer check.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m5_scenario_the_peer_check_of_the_bus() {
    use std::sync::atomic::Ordering;
    let lookup = Arc::new(SwitchLookup::default());
    lookup.from_bound.store(true, Ordering::SeqCst);
    let mut h = Harness::new();
    h.peer_lookup = Some(Arc::clone(&lookup) as Arc<dyn PeerLookup>);
    h.a.script_for_text(
        &prompt_of(IMPL),
        FakeScript {
            turns: vec![turn(vec![send_step(REV, TASK_A)])],
            ..FakeScript::default()
        },
    );
    // The moderator holds its turn while the test sends its decisions.
    h.a.script_for_text(
        &prompt_of(MOD),
        FakeScript {
            turns: vec![turn(vec![wait("peer")])],
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    assert!(core.bus().unwrap().checks_peers());
    let spec = NewRoom {
        full_auto: false,
        name: "peer".to_owned(),
        brief: "Check the bus.".to_owned(),
        repo_path: h.repo.to_string_lossy().into_owned(),
        agents: vec![agent(IMPL, P_A), agent(REV, P_B)],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: Some(moderator(MOD, P_A)),
    };
    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id.clone();
    let id_of = |name: &str| {
        snapshot
            .members
            .iter()
            .find(|member| member.name == name)
            .unwrap()
            .id
            .clone()
    };
    let (mod_id, impl_id, rev_id) = (id_of(MOD), id_of(IMPL), id_of(REV));
    for name in [MOD, IMPL, REV] {
        h.wait_state(&core, &room, name, MemberState::Idle).await;
    }

    // The send of impl from the bound process: it waits for the moderator.
    post(&core, &room, IMPL, "Please send rev the review task.").await;
    h.next_prompt(&core, &room, P_A, &mod_id, 1).await;
    let impl_url = url_of(&h.a, &impl_id);
    wait_fake_calls(&h, &core, &room, Some(&impl_url), "send", 1).await;
    let seq = waiting_seq(&fake_calls(&h, Some(&impl_url), "send")[0], "moderator");

    // Another process holds the connection: `404`, and nothing changes.
    lookup.from_bound.store(false, Ordering::SeqCst);
    let calls = lookup.calls.load(Ordering::SeqCst);
    let mod_url = url_of(&h.a, &mod_id);
    let refused = bus_call(&mod_url, "allow", json!({ "seq": seq })).await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(
        lookup.calls.load(Ordering::SeqCst) > calls,
        "the bus asked the lookup"
    );
    let waiting = message(&core, &room, seq).await;
    assert_eq!(waiting.routing_state, RoutingState::NeedsRouting);
    assert_eq!(waiting.decision, None);
    assert!(delivery_of(&core, &room, seq, &rev_id).await.is_none());

    // The bound process holds the connection: the same request decides.
    lookup.from_bound.store(true, Ordering::SeqCst);
    let allowed = bus_call(&mod_url, "allow", json!({ "seq": seq }))
        .await
        .expect("the request of the bound process passes");
    assert_eq!(allowed["seq"], json!(seq), "{allowed}");
    let decided = message(&core, &room, seq).await;
    assert_eq!(decided.routing_state, RoutingState::Routed);
    assert_eq!(decided.decision.unwrap().decided_by, mod_id);
    h.a.release("peer");
    h.until(&core, &room, "rev gets the message", async || {
        delivery_of(&core, &room, seq, &rev_id)
            .await
            .is_some_and(|row| row.state == DeliveryState::Done)
    })
    .await;
    h.shut_down(&core).await;
}
