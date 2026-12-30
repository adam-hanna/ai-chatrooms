//! End-to-end checks of the exit rule of issue #150 with the real Claude
//! driver (part of issue #75; PR #155; PRD 7.4; `docs/design.md`, sections 2.2
//! and 4.2).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with the real Claude driver factory. The CLI is the fake
//! `tests/fake_cli/claude/claude`: a shell script that replays recorded
//! lines. `FAKE_CLAUDE_SCENARIOS` gives each process start of the member its
//! own scenario, so each test makes exactly one failure and then a normal
//! process. No test runs the real CLI.
//!
//! - A refused prompt after a stop request: the agent never got the input, so
//!   the exit counts no attempt, and the member restarts.
//! - A broken stdin at a prompt: `TurnStarted` went out before the write (the
//!   driver duty of design 2.2), so the exit counts one attempt, and the
//!   member restarts.
//! - A lost `result` line (issue #170): the driver stops the process, the
//!   member resumes the same session, and the message comes again with the
//!   note of PRD 7.4. One attempt counts.
//! - A turn that the CLI starts by itself (issue #195): the recorded lines of
//!   `turn-control/cli-turn`. The turn reaches the store and the UI, and it
//!   finishes no delivery.
//!
//! M5 (`docs/design-m5.md`, section 13.1): each room has a moderator. The
//! moderator runs on a `FakeProvider`, so that it starts no process of the
//! fake CLI, takes no scenario and writes nothing to the record.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::cli_env::{Probe, ProviderOptions};
use ai_chatrooms::commands::{create_room_with, get_room_with, post_message_with};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::claude::driver::Limits;
use ai_chatrooms::drivers::claude::factory::{PROVIDER_ID, new_factory_with_limits};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    ActivityKind, DeliveryState, MemberId, MemberState, MessageDraft, NewAgent, NewRoom,
    ProviderId, RoomId, TurnEventKind, TurnState, TurnTrigger,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::supervisor::turn_input::OUTPUT_LOST_NOTE;
use tokio::sync::watch;

/// The longest real time that a test waits for one condition.
const WAIT: Duration = Duration::from_secs(30);
/// The longest real time between two checks of a condition.
const RECHECK: Duration = Duration::from_millis(25);
const AGENT: &str = "reviewer";
const BODY: &str = "Review the invoice export.";

/// The output of `claude auth status --json` for a subscription login.
const AUTH_SUBSCRIPTION: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","subscriptionType":"<plan>","email":"fake.user@example.com"}"#;

/// An event sink that signals each event.
struct Sink {
    events: Mutex<Vec<UiEvent>>,
    progress: watch::Sender<u64>,
}

impl EventSink for Sink {
    fn emit(&self, event: UiEvent) {
        self.events.lock().unwrap().push(event);
        self.progress
            .send_modify(|count| *count = count.wrapping_add(1));
    }
}

/// The provider of the moderator: a `FakeProvider`, not the fake CLI.
const MODERATOR_PROVIDER: &str = "fake-moderator";

fn fake_cli() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_cli/claude/claude")
}

/// One data directory, the scenario file and the record of the fake CLI.
struct Harness {
    dir: tempfile::TempDir,
    sink: Arc<Sink>,
    limits: Limits,
}

impl Harness {
    /// A harness whose process starts take these scenarios, in order.
    fn new(scenarios: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("repo")).unwrap();
        let mut text = scenarios.join("\n");
        text.push('\n');
        std::fs::write(dir.path().join("scenarios.txt"), text).unwrap();
        Self {
            dir,
            sink: Arc::new(Sink {
                events: Mutex::new(Vec::new()),
                progress: watch::Sender::new(0),
            }),
            // A short grace before the kill of a process that ignores
            // `SIGTERM`, but long enough that the next prompt comes while it
            // lives.
            limits: Limits {
                stop_grace: Duration::from_millis(1500),
                ..Limits::default()
            },
        }
    }

    /// The same harness with this limit of a lost line.
    fn with_lost_line(mut self, lost_line: Duration) -> Self {
        self.limits.lost_line = lost_line;
        self
    }

    /// The user messages that the processes read from their stdin, in order.
    fn user_messages(&self) -> Vec<String> {
        self.record()
            .into_iter()
            .filter(|line| line.starts_with("IN ") && line.contains(r#""type":"user""#))
            .collect()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The lines of the record of the fake CLI.
    fn record(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("record.txt"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The argument line of each process start of the member.
    fn starts(&self) -> Vec<String> {
        self.record()
            .into_iter()
            .filter(|line| line.starts_with("ARGS "))
            .collect()
    }

    /// The count of user messages that a process read from its stdin.
    fn user_lines(&self) -> usize {
        self.record()
            .iter()
            .filter(|line| line.starts_with("IN ") && line.contains(r#""type":"user""#))
            .count()
    }

    async fn start(&self) -> Core {
        let mut env = BTreeMap::new();
        let mut set = |name: &str, value: OsString| {
            env.insert(OsString::from(name), value);
        };
        set("PATH", OsString::from("/usr/bin:/bin"));
        set("FAKE_CLAUDE_SCENARIO", OsString::from("normal"));
        set("FAKE_CLAUDE_SCENARIOS", self.path("scenarios.txt").into());
        set("FAKE_CLAUDE_RECORD", self.path("record.txt").into());
        set("FAKE_CLAUDE_AUTH_JSON", OsString::from(AUTH_SUBSCRIPTION));
        set("FAKE_CLAUDE_AUTH_CODE", OsString::from("0"));
        let moderator = ProviderId::from(MODERATOR_PROVIDER);
        let options = ProviderOptions {
            probe: Probe::Given(env),
            cli_paths: BTreeMap::from([
                (ProviderId::from(PROVIDER_ID), fake_cli()),
                (moderator.clone(), PathBuf::from("/nonexistent/fake-cli")),
            ]),
            check_cli: false,
            catalog: ai_chatrooms::cli_env::test_catalog(std::slice::from_ref(&moderator)),
        };
        let (moderator_factory, _moderator) =
            ai_chatrooms::drivers::fake::FakeProvider::new(MODERATOR_PROVIDER);
        let limits = self.limits.clone();
        let config = CoreConfig::new(
            "test",
            "0",
            self.dir.path(),
            vec![
                new_factory_with_limits(
                    ai_chatrooms::catalog::builtin_entry(
                        ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                    )
                    .unwrap(),
                    limits,
                ) as Arc<dyn DriverFactory>,
                moderator_factory as Arc<dyn DriverFactory>,
            ],
            self.sink.clone() as Arc<dyn EventSink>,
            options,
        );
        Core::start_with(config).await.unwrap()
    }

    /// Waits until `check` is true. Each event checks it again, and at the
    /// latest after [`RECHECK`].
    async fn eventually(&self, what: &str, mut check: impl AsyncFnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let mut progress = self.sink.progress.subscribe();
            if check().await {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no progress in {WAIT:?} while the test waits for: {what}; record: {:#?}",
                self.record()
            );
            let _ = tokio::time::timeout(RECHECK, progress.changed()).await;
        }
    }

    /// Makes the room with one Claude agent and posts a message to it at
    /// once, so that the message is pending before the first turn ends.
    async fn room_with_message(&self, core: &Core) -> (RoomId, MemberId) {
        let spec = NewRoom {
            full_auto: false,
            name: "billing".to_owned(),
            brief: String::new(),
            repo_path: self.path("repo").to_string_lossy().into_owned(),
            agents: vec![NewAgent {
                about: String::new(),
                name: AGENT.to_owned(),
                role: "the reviewer".to_owned(),
                provider: ProviderId::from(PROVIDER_ID),
                model: None,
                effort: None,
                prompt: "Review each result.".to_owned(),
                is_moderator: false,
                worktree: false,
                permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                context_policy: None,
                compact_threshold: None,
            }],
            base_branch: None,
            settings: Default::default(),
            moderator: Some(ai_chatrooms::model::NewModerator {
                name: "moderator".to_owned(),
                settings: ai_chatrooms::model::ModeratorSettings {
                    about: String::new(),
                    provider: ProviderId::from(MODERATOR_PROVIDER),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
        };
        let snapshot = create_room_with(core, spec).await.unwrap();
        let member = snapshot
            .members
            .iter()
            .find(|member| member.name == AGENT)
            .unwrap()
            .id
            .clone();
        let draft = MessageDraft {
            to: vec![AGENT.to_owned()],
            body: BODY.to_owned(),
            kind: None,
            reply_to: None,
            urgent: false,
        };
        let receipt = post_message_with(core, snapshot.room.id.clone(), draft)
            .await
            .unwrap();
        assert_eq!(receipt.seq, 1);
        (snapshot.room.id, member)
    }

    /// Waits until the delivery of the message is `done` and the member is
    /// idle. Returns the attempts of the delivery. Fails at once when the
    /// member is in `error` or the delivery is `failed`: neither ends by
    /// itself, so the test says why it stops instead of waiting for its limit.
    async fn wait_done(&self, core: &Core, room: &RoomId, member: &MemberId) -> u32 {
        self.eventually("the message is done and the member is idle", async || {
            let delivery = core.store().deliveries(room, 1).await.unwrap();
            let (state, attempts) = delivery
                .first()
                .map(|delivery| (delivery.state, delivery.attempts))
                .unwrap();
            let snapshot = get_room_with(core, room.clone()).await.unwrap();
            let view = snapshot.members.iter().find(|m| m.id == *member).unwrap();
            if view.state == MemberState::Error || state == DeliveryState::Failed {
                panic!(
                    "the test cannot end: the member is {:?} ({:?}), and the delivery is \
                     {state:?} with {attempts} attempts; member states {:?}; record: {:#?}",
                    view.state,
                    view.error.as_ref().map(|error| error.kind),
                    member_states(&self.sink, member),
                    self.record()
                );
            }
            state == DeliveryState::Done && view.state == MemberState::Idle
        })
        .await;
        core.store().deliveries(room, 1).await.unwrap()[0].attempts
    }

    /// Shuts the core down in its limit, and checks that no child process of
    /// the core is left.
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
        assert!(core.processes().unwrap().live_children().is_empty());
    }
}

/// The states of the `member://changed` events of the member, with each run
/// of one state as one entry.
fn member_states(sink: &Sink, member: &MemberId) -> Vec<MemberState> {
    let mut states: Vec<MemberState> = Vec::new();
    for event in sink.events.lock().unwrap().iter() {
        if let UiEvent::MemberChanged(view) = event
            && view.id == *member
            && states.last() != Some(&view.state)
        {
            states.push(view.state);
        }
    }
    states
}

/// The count of times that the member went to `running`: once for each
/// prompt of a message (a first turn runs in `starting`).
fn prompts_of_messages(sink: &Sink, member: &MemberId) -> usize {
    member_states(sink, member)
        .iter()
        .filter(|state| **state == MemberState::Running)
        .count()
}

async fn turn_states(core: &Core, member: &MemberId) -> Vec<TurnState> {
    core.store()
        .supervisor()
        .turns_of(member)
        .await
        .unwrap()
        .iter()
        .map(|turn| turn.state)
        .collect()
}

/// The first turn has no readable `system/init`, so the driver ends it
/// `Failed` and asks its process to stop. The process ignores `SIGTERM` for
/// the grace time. The message was pending before the first turn ended, so
/// the member claims it and prompts while the process still lives. The driver
/// refuses the prompt with `Exited` and sends no `TurnStarted`: no attempt
/// counts, and the member resumes. The second process runs the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_prompt_after_a_stop_request_counts_no_attempt_and_restarts() {
    let h = Harness::new(&["init_unreadable_hold", "normal"]);
    let core = h.start().await;
    let (room, member) = h.room_with_message(&core).await;

    let attempts = h.wait_done(&core, &room, &member).await;
    assert_eq!(attempts, 0, "the refused prompt counts no attempt");

    // One restart: the start of the session, then one resume of it.
    let starts = h.starts();
    assert_eq!(starts.len(), 2, "{starts:#?}");
    assert!(starts[0].contains("--session-id"), "{}", starts[0]);
    assert!(starts[1].contains("--resume"), "{}", starts[1]);
    // The member prompted the message two times: the refused prompt on the
    // first process (not an exit before the claim), then the turn on the
    // second process.
    assert_eq!(
        prompts_of_messages(&h.sink, &member),
        2,
        "{:?}",
        member_states(&h.sink, &member)
    );
    // The refused input never reached a CLI: the first process read the
    // first turn only, and the second process read the message.
    assert_eq!(h.user_lines(), 2, "{:#?}", h.record());
    // The first turn failed. The refused prompt has no turn. The message
    // turn completed.
    assert_eq!(
        turn_states(&core, &member).await,
        [TurnState::Failed, TurnState::Completed]
    );
    h.shut_down(&core).await;
}

/// The first process runs the first turn and then closes its stdin. The
/// member prompts the message: the write finds a broken pipe, and the
/// prompt returns `Exited`. The CLI did not get the line, so no
/// `command_lifecycle` `started` line and no `TurnStarted` came (issue
/// #201): no attempt counts, and the member resumes. The second process runs
/// the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_broken_stdin_at_a_prompt_counts_no_attempt_and_restarts() {
    let h = Harness::new(&["close_stdin_after_turn", "normal"]);
    let core = h.start().await;
    let (room, member) = h.room_with_message(&core).await;

    let attempts = h.wait_done(&core, &room, &member).await;
    assert_eq!(
        attempts, 0,
        "the prompt with a broken stdin never started, so it counts no attempt"
    );

    // One restart: a resume of the session.
    let starts = h.starts();
    assert_eq!(starts.len(), 2, "{starts:#?}");
    assert!(starts[0].contains("--session-id"), "{}", starts[0]);
    assert!(starts[1].contains("--resume"), "{}", starts[1]);
    // The member prompted the message two times: on the first process and
    // on the second.
    assert_eq!(
        prompts_of_messages(&h.sink, &member),
        2,
        "{:?}",
        member_states(&h.sink, &member)
    );
    // The first process read the first turn, the second one the message.
    assert_eq!(h.user_lines(), 2, "{:#?}", h.record());
    // The first turn completed. The first prompt of the message has no
    // turn. The turn of the message completed.
    assert_eq!(
        turn_states(&core, &member).await,
        [TurnState::Completed, TurnState::Completed]
    );
    h.shut_down(&core).await;
}

/// Issue #170: the first process runs the first turn, then loses the
/// `result` line of the message turn. After `lost_line` with no output the
/// driver stops it (`OutputLost`). The member resumes the same session, and
/// the second process gets the message again, now with the note of PRD 7.4.
/// The lost turn counts one attempt; the refused prompt to the dying process
/// counts none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_result_resumes_the_session_and_sends_the_note() {
    let h =
        Harness::new(&["lost_second_result", "normal"]).with_lost_line(Duration::from_millis(300));
    let core = h.start().await;
    let (room, member) = h.room_with_message(&core).await;

    let attempts = h.wait_done(&core, &room, &member).await;
    assert_eq!(attempts, 1, "the lost turn counts one attempt");

    // One restart: a resume of the same session.
    let starts = h.starts();
    assert_eq!(starts.len(), 2, "{starts:#?}");
    assert!(starts[0].contains("--session-id"), "{}", starts[0]);
    assert!(starts[1].contains("--resume"), "{}", starts[1]);
    // The first turn, the message, then the message again with the note.
    let users = h.user_messages();
    assert_eq!(users.len(), 3, "{users:#?}");
    assert!(users[1].contains(BODY), "{}", users[1]);
    assert!(!users[1].contains(OUTPUT_LOST_NOTE), "{}", users[1]);
    assert!(users[2].contains(BODY), "{}", users[2]);
    assert!(users[2].contains(OUTPUT_LOST_NOTE), "{}", users[2]);
    assert_eq!(
        turn_states(&core, &member).await,
        [
            TurnState::Completed,
            TurnState::Failed,
            TurnState::Completed
        ]
    );
    h.shut_down(&core).await;
}

/// Issue #195: after the delivery turn, its background task ends and the CLI
/// starts a turn by itself (the recorded lines of `turn-control/cli-turn`).
/// The driver reports the turn, the member is `running` until its end, and
/// the turn gets its `turns` row (trigger `cli`), its transcript and its UI
/// activity. It finishes no delivery and needs no restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_that_the_cli_starts_by_itself_reaches_the_store_and_the_ui() {
    let h = Harness::new(&["cli_turn"]);
    let core = h.start().await;
    let (room, member) = h.room_with_message(&core).await;
    assert_eq!(h.wait_done(&core, &room, &member).await, 0);
    h.eventually("the turn of the CLI ended", async || {
        let turns = core.store().supervisor().turns_of(&member).await.unwrap();
        let snapshot = get_room_with(&core, room.clone()).await.unwrap();
        let view = snapshot.members.iter().find(|m| m.id == member).unwrap();
        // The UI event of the last state can come after the store row.
        turns.len() == 3
            && turns[2].state != TurnState::Running
            && view.state == MemberState::Idle
            && member_states(&h.sink, &member).last() == Some(&MemberState::Idle)
    })
    .await;
    let turns = core.store().supervisor().turns_of(&member).await.unwrap();
    assert_eq!(
        turns.iter().map(|turn| turn.trigger).collect::<Vec<_>>(),
        [TurnTrigger::Start, TurnTrigger::Delivery, TurnTrigger::Cli]
    );
    let cli = &turns[2];
    assert_eq!(cli.state, TurnState::Completed);
    assert_eq!(cli.input, "");
    assert!(cli.usage.is_some(), "the usage of the turn is stored");
    let rows = core
        .store()
        .supervisor()
        .turn_events(&cli.id)
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
        [TurnEventKind::Text]
    );
    assert_eq!(
        rows[0].payload["text"],
        "The background `sleep 8` finished with exit code 0."
    );
    let activity: Vec<ActivityKind> = h
        .sink
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            UiEvent::Activity(activity) if activity.turn_id.as_ref() == Some(&cli.id) => {
                Some(activity.kind)
            }
            _ => None,
        })
        .collect();
    assert_eq!(activity.first(), Some(&ActivityKind::TurnStarted));
    assert_eq!(activity.last(), Some(&ActivityKind::TurnCompleted));
    assert_eq!(
        member_states(&h.sink, &member),
        [
            MemberState::Starting,
            MemberState::Idle,
            MemberState::Running,
            MemberState::Idle,
            MemberState::Running,
            MemberState::Idle
        ]
    );
    // One process: no restart.
    assert_eq!(h.starts().len(), 1, "{:#?}", h.starts());
    h.shut_down(&core).await;
}

/// The triggers and the states of the `turns` rows of the member.
async fn turn_rows(core: &Core, member: &MemberId) -> Vec<(TurnTrigger, TurnState)> {
    core.store()
        .supervisor()
        .turns_of(member)
        .await
        .unwrap()
        .iter()
        .map(|turn| (turn.trigger, turn.state))
        .collect()
}

/// Issue #201 (the known limit of design 5.4 before it): the CLI starts a
/// turn by itself in the moment when the member prompts the message (the
/// recording `turn-control/prompt-race`). That turn is a turn of the CLI: it
/// does not finish the delivery. The message finishes at the end of its own
/// turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_of_the_cli_at_a_prompt_does_not_finish_the_message() {
    let h = Harness::new(&["prompt_race"]);
    let core = h.start().await;
    let (room, member) = h.room_with_message(&core).await;
    assert_eq!(h.wait_done(&core, &room, &member).await, 0);
    assert_eq!(
        turn_rows(&core, &member).await,
        [
            (TurnTrigger::Start, TurnState::Completed),
            (TurnTrigger::Cli, TurnState::Completed),
            (TurnTrigger::Delivery, TurnState::Completed),
        ]
    );
    let turns = core.store().supervisor().turns_of(&member).await.unwrap();
    assert_eq!(turns[1].input, "", "the turn of the CLI has no input text");
    assert!(turns[2].input.contains(BODY));
    assert_eq!(h.starts().len(), 1, "{:#?}", h.starts());
    h.shut_down(&core).await;
}

/// Issue #201, the loss that the fix closes: the same race, and then the
/// process exits in the turn of the message. Before #201 the delivery was
/// `done` at the end of the turn of the CLI, and nothing sent it again. Now
/// the failed turn of the message counts one attempt, the member resumes,
/// and the second process runs the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_in_the_turn_of_a_message_after_a_turn_of_the_cli_sends_it_again() {
    let h = Harness::new(&["prompt_race_exit", "normal"]);
    let core = h.start().await;
    let (room, member) = h.room_with_message(&core).await;
    assert_eq!(h.wait_done(&core, &room, &member).await, 1);
    assert_eq!(
        turn_rows(&core, &member).await,
        [
            (TurnTrigger::Start, TurnState::Completed),
            (TurnTrigger::Cli, TurnState::Completed),
            (TurnTrigger::Delivery, TurnState::Failed),
            (TurnTrigger::Delivery, TurnState::Completed),
        ]
    );
    let users = h.user_messages();
    assert_eq!(users.len(), 3, "{users:#?}");
    assert!(users[1].contains(BODY) && users[2].contains(BODY));
    let starts = h.starts();
    assert_eq!(starts.len(), 2, "{starts:#?}");
    assert!(starts[1].contains("--resume"), "{}", starts[1]);
    h.shut_down(&core).await;
}

/// Issue #201: the CLI takes the message into the turn that it started by
/// itself. That turn lists the message, so the delivery is `done` at its
/// end, and the member is `idle` with no second turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_of_the_cli_that_takes_the_message_finishes_it() {
    let h = Harness::new(&["prompt_joined"]);
    let core = h.start().await;
    let (room, member) = h.room_with_message(&core).await;
    assert_eq!(h.wait_done(&core, &room, &member).await, 0);
    assert_eq!(
        turn_rows(&core, &member).await,
        [
            (TurnTrigger::Start, TurnState::Completed),
            (TurnTrigger::Cli, TurnState::Completed),
        ]
    );
    let done = core.store().deliveries(&room, 1).await.unwrap();
    let turns = core.store().supervisor().turns_of(&member).await.unwrap();
    assert_eq!(done[0].turn_id.as_ref(), Some(&turns[1].id));
    h.shut_down(&core).await;
}

/// `FAKE_CLAUDE_SCENARIOS` with 20 processes that start at the same time
/// (review of PR #163, P2-1): each line goes to exactly one start, and no
/// line is lost. The test starts the fake CLI directly. Each process takes
/// its line, notes it in the record, and then stops at the check of its
/// arguments (it gets none).
#[test]
fn concurrent_starts_take_each_scenario_line_exactly_one_time() {
    const STARTS: usize = 20;
    for round in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        let scenarios = dir.path().join("scenarios.txt");
        let record = dir.path().join("record.txt");
        let lines: Vec<String> = (0..STARTS).map(|n| format!("scenario-{n}")).collect();
        std::fs::write(&scenarios, format!("{}\n", lines.join("\n"))).unwrap();
        let children: Vec<std::process::Child> = (0..STARTS)
            .map(|_| {
                // On Windows the script starts through its shell.
                let (program, first_args) =
                    ai_chatrooms::process::platform::test_program_command(&fake_cli());
                std::process::Command::new(program)
                    .args(first_args)
                    .arg("--no-such-flag")
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("FAKE_CLAUDE_SCENARIOS", &scenarios)
                    .env("FAKE_CLAUDE_RECORD", &record)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut child in children {
            // Each start stops at the check of its arguments (code 97).
            assert_eq!(child.wait().unwrap().code(), Some(97), "round {round}");
        }
        let mut taken: Vec<String> = std::fs::read_to_string(&record)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("SCENARIO ").map(str::to_owned))
            .collect();
        taken.sort();
        let mut expected = lines.clone();
        expected.sort();
        assert_eq!(
            taken, expected,
            "round {round}: each line goes to one start"
        );
        assert_eq!(
            std::fs::read_to_string(&scenarios).unwrap(),
            "",
            "round {round}"
        );
        assert!(
            !dir.path().join("scenarios.txt.lock").exists(),
            "round {round}"
        );
    }
}
