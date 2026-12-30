//! The live M1 scenario (issue #76; PRD 13, M1 "done when"; `docs/design.md`,
//! section 9, "Live tests").
//!
//! The real core (`Core::start_with` with the real Claude and Codex driver
//! factories) runs one room with one Claude agent (`impl`) and one Codex
//! agent (`reviewer`). The human sends one task. The prompts tell the agents
//! to do three review and fix round trips and then stop. While the turn of
//! the first review runs, the test kills the core (`Core::abort`: no shutdown
//! step runs) and starts a new core on the same data directory. The room must
//! continue, and no message is lost.
//!
//! It runs only when `AICHATROOMS_LIVE_TESTS=1`, with both CLIs logged in on
//! the subscription. `AICHATROOMS_LIVE_MODEL_CLAUDE` and
//! `AICHATROOMS_LIVE_MODEL_CODEX` select the models. A run takes about 10 to
//! 14 turns. `live_common` has the rules.

mod live_common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_chatrooms::commands::{
    create_room_with, get_room_with, post_message_with, read_messages_with,
};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::{claude, codex};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    ActivityKind, DeliveryState, Effort, MemberId, MemberState, MessageDraft, MessageKind,
    MessageView, NewAgent, NewRoom, ProviderId, RoomId, TurnState,
};
use ai_chatrooms::process::platform;
use ai_chatrooms::process::{ProcessIdentity, ProcessManager};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use live_common::{SettingsFiles, Sink, live, model_var, provider_options, wait_gone, work_dir};

const IMPL: &str = "impl";
const REVIEWER: &str = "reviewer";
/// The provider of `reviewer`. The provider of `impl` is Claude Code.
const REVIEWER_PROVIDER: &str = "codex";

/// The longest time of the whole scenario after the relaunch.
const SCENARIO_LIMIT: Duration = Duration::from_secs(900);

/// The longest wait for the turn in which the test kills the core.
const KILL_LIMIT: Duration = Duration::from_secs(300);

const IMPL_PROMPT: &str = "You are impl. You write code in the repository. When you get a task \
or a review, make the change in the repository. Then send one short message with kind result to \
reviewer that says what you changed. When reviewer sends a message that starts with APPROVED, do \
not send any message. Never send a message to human.";

const REVIEWER_PROMPT: &str = "You are reviewer. You review each result that impl sends you. \
Count the results that you got. For result 1 and for result 2, read the file and send to impl \
one short review with kind task that asks for one small change. For result 3, send to impl the \
text APPROVED with kind message, and then do not send any message. Never send a message to human.";

const TASK: &str = "Create the file hello.py with a function hello() that returns the text \
hello. Then send your result to reviewer.";

/// Stops each child of a core that is left when the test fails, so that no
/// process of the test outlives it.
struct ChildGuard(Arc<ProcessManager>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.0.live_children().is_empty() {
            self.0.stop_all_blocking(Duration::from_secs(3));
        }
    }
}

/// The model of a provider from its variable, and the effort `low`. The
/// drivers refuse a model or an effort that the CLI does not list.
fn agent(name: &str, provider: &str, prompt: &str) -> NewAgent {
    let model = std::env::var(model_var(provider))
        .ok()
        .filter(|value| !value.is_empty());
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(provider),
        model,
        effort: Some(Effort::Low),
        prompt: prompt.to_owned(),
        is_moderator: false,
        worktree: false,
        permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    }
}

/// The core with the real Claude and Codex drivers and the moderator of the
/// room on a `FakeProvider` (M5, `live_common::moderator`): `impl` sends to
/// `reviewer`, and the fake moderator allows each such message at the gate.
async fn start_core(data: &std::path::Path, sink: &Arc<Sink>) -> (Core, ChildGuard) {
    let (moderator, _control) = live_common::moderator::moderator_factory();
    let config = CoreConfig::new(
        "live",
        "0",
        data,
        vec![
            claude::factory::new_factory(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
            ) as Arc<dyn DriverFactory>,
            codex::factory::new_factory(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
                )
                .unwrap(),
            ),
            moderator,
        ],
        Arc::clone(sink) as Arc<dyn EventSink>,
        live_common::moderator::with_moderator(provider_options(&[]), &[]),
    );
    let core = Core::start_with(config).await.unwrap();
    for status in core.providers().statuses() {
        assert!(
            status.usable,
            "{} is not usable: installed {:?}, missing flags {:?}, credential {:?}",
            status.id, status.install, status.missing_flags, status.credential
        );
    }
    let guard = ChildGuard(Arc::clone(core.processes().unwrap()));
    (core, guard)
}

async fn messages(core: &Core, room: &RoomId) -> Vec<MessageView> {
    read_messages_with(core, room.clone(), Some(0), None)
        .await
        .unwrap()
}

/// Each live child of the core and its descendants.
fn processes(core: &Core) -> Vec<ProcessIdentity> {
    let mut out = Vec::new();
    for child in core.processes().unwrap().live_children() {
        out.push(child.leader);
        out.extend(platform::descendants(&child.leader));
    }
    out
}

/// The log without bodies: seq, sender name, recipient names and kind.
fn log_lines(log: &[MessageView], names: &BTreeMap<MemberId, String>) -> Vec<String> {
    log.iter()
        .map(|message| {
            let to: Vec<&str> = message
                .to
                .iter()
                .map(|id| names.get(id).map_or("?", String::as_str))
                .collect();
            format!(
                "#{} {} -> {:?} ({})",
                message.seq,
                names.get(&message.from).map_or("?", String::as_str),
                to,
                message.kind.as_str()
            )
        })
        .collect()
}

/// The room is at rest: each agent is idle with nothing pending, no delivery
/// is open, and no turn runs. A member in `error` or a `failed` delivery
/// fails the test at once.
async fn at_rest(core: &Core, room: &RoomId, sink: &Sink) -> bool {
    let snapshot = get_room_with(core, room.clone()).await.unwrap();
    for member in &snapshot.members {
        assert!(
            member.state != MemberState::Error,
            "{} is in error: {:?}; errors: {:?}",
            member.name,
            member.error.as_ref().map(|error| error.kind),
            error_texts(sink)
        );
    }
    if !snapshot.members.iter().all(|member| {
        member.name == "human"
            || (member.state == MemberState::Idle && member.pending_deliveries == 0)
    }) {
        return false;
    }
    for message in messages(core, room).await {
        for delivery in core.store().deliveries(room, message.seq).await.unwrap() {
            assert!(
                delivery.state != DeliveryState::Failed,
                "the delivery of #{} failed; errors: {:?}",
                message.seq,
                error_texts(sink)
            );
            if delivery.state != DeliveryState::Done {
                return false;
            }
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
}

/// The texts of the `Error` activity events, cut to 300 characters, with
/// each bus token replaced. They tell why a turn failed.
fn error_texts(sink: &Sink) -> Vec<String> {
    sink.events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::Activity(activity) if activity.kind == ActivityKind::Error => activity.text,
            _ => None,
        })
        .map(|text| {
            let text: String = text.chars().take(300).collect();
            match text.find("/mcp/") {
                Some(at) => format!("{}/mcp/<token>", &text[..at]),
                None => text,
            }
        })
        .collect()
}

/// The delivery of `seq` to `member` is `in_turn`, and the member has a
/// running turn.
async fn turn_runs(core: &Core, room: &RoomId, seq: i64, member: &MemberId) -> bool {
    let in_turn = core
        .store()
        .deliveries(room, seq)
        .await
        .unwrap()
        .iter()
        .any(|delivery| delivery.recipient == *member && delivery.state == DeliveryState::InTurn);
    in_turn
        && core
            .store()
            .supervisor()
            .turns_of(member)
            .await
            .unwrap()
            .iter()
            .any(|turn| turn.state == TurnState::Running)
}

/// Runs with no variable and no real CLI (review of PR #419, P1-2): the
/// provider of the moderator of a live room passes the CLI check of a live
/// test (`check_cli: true`) with its stand-in `/usr/bin/true`. It is usable
/// on the subscription, as `start_core` asserts for each provider.
#[tokio::test]
async fn live_room_0_the_moderator_provider_passes_the_cli_check() {
    let data = tempfile::tempdir().unwrap();
    let store =
        ai_chatrooms::store::Store::open(&data.path().join(ai_chatrooms::store::DATABASE_FILE))
            .await
            .unwrap();
    let manager = ProcessManager::without_watchdog(store.process_log());
    let (moderator, _control) = live_common::moderator::moderator_factory();
    let env = BTreeMap::from([(
        std::ffi::OsString::from("PATH"),
        std::ffi::OsString::from("/usr/bin:/bin"),
    )]);
    let options = live_common::moderator::with_moderator(
        ai_chatrooms::cli_env::ProviderOptions {
            probe: ai_chatrooms::cli_env::Probe::Given(env),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: ai_chatrooms::cli_env::test_catalog(&[]),
        },
        &[],
    );
    let service = ai_chatrooms::cli_env::ProviderService::start_with(
        vec![moderator],
        store.clone(),
        Arc::new(Sink::default()) as Arc<dyn EventSink>,
        Arc::clone(&manager) as Arc<dyn ai_chatrooms::process::ProcessSpawner>,
        options,
    )
    .await;
    let statuses = service.statuses();
    assert_eq!(statuses.len(), 1);
    let status = &statuses[0];
    assert_eq!(status.id.as_str(), live_common::moderator::LIVE_MODERATOR);
    assert!(
        status.usable && status.credential == ai_chatrooms::drivers::CredentialState::Subscription,
        "{status:?}"
    );
    manager.stop_all(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_room_three_round_trips_with_a_kill_and_a_relaunch() {
    if !live("live_room_three_round_trips_with_a_kill_and_a_relaunch") {
        return;
    }
    let started = Instant::now();
    let settings = SettingsFiles::snapshot();
    let data = tempfile::tempdir().unwrap();
    let repo = work_dir();
    let sink = Arc::new(Sink::default());
    let mut seen: Vec<ProcessIdentity> = Vec::new();

    // The first core: the room, the task, and the kill in the turn of the
    // first review.
    let (core, guard) = start_core(data.path(), &sink).await;
    let spec = NewRoom {
        full_auto: false,
        name: "live".to_owned(),
        brief: "Write a small Python file and review it.".to_owned(),
        repo_path: repo.path().to_string_lossy().into_owned(),
        agents: vec![
            agent(IMPL, claude::factory::PROVIDER_ID, IMPL_PROMPT),
            agent(REVIEWER, REVIEWER_PROVIDER, REVIEWER_PROMPT),
        ],
        base_branch: None,
        settings: Default::default(),
        moderator: Some(live_common::moderator::moderator()),
    };
    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id.clone();
    let names: BTreeMap<MemberId, String> = snapshot
        .members
        .iter()
        .map(|member| (member.id.clone(), member.name.clone()))
        .collect();
    let id_of = |name: &str| {
        names
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .unwrap()
            .0
            .clone()
    };
    let (impl_id, reviewer_id) = (id_of(IMPL), id_of(REVIEWER));
    let draft = MessageDraft {
        to: vec![IMPL.to_owned()],
        body: TASK.to_owned(),
        kind: Some(MessageKind::Task),
        reply_to: None,
        urgent: false,
    };
    post_message_with(&core, room.clone(), draft).await.unwrap();

    // Kill the core while impl runs the turn of the first review (#3).
    let deadline = Instant::now() + KILL_LIMIT;
    loop {
        seen.extend(processes(&core));
        let log = messages(&core, &room).await;
        let review = log
            .iter()
            .find(|message| message.seq >= 3 && message.from == reviewer_id)
            .map(|message| message.seq);
        if let Some(seq) = review
            && turn_runs(&core, &room, seq, &impl_id).await
        {
            break;
        }
        // A member in error fails the test at once.
        let _ = at_rest(&core, &room, &sink).await;
        assert!(
            Instant::now() < deadline,
            "no turn of the first review in {KILL_LIMIT:?}; log {:?}",
            log_lines(&log, &names)
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let before_kill = messages(&core, &room).await;
    let sessions_before = [
        core.store()
            .supervisor()
            .open_session_of(&impl_id)
            .await
            .unwrap()
            .unwrap()
            .vendor,
        core.store()
            .supervisor()
            .open_session_of(&reviewer_id)
            .await
            .unwrap()
            .unwrap()
            .vendor,
    ];
    let killed = processes(&core);
    seen.extend(killed.iter().copied());
    println!(
        "LIVE room: kill in the turn of the first review; log {:?}; {} processes live",
        log_lines(&before_kill, &names),
        killed.len()
    );
    tokio::time::timeout(Duration::from_secs(30), core.abort())
        .await
        .expect("the abort waits for each task of the core");
    // The killed core stops no child: a real crash leaves them to the
    // watchdog and to the startup sweep of the next core.
    std::mem::forget(guard);
    drop(core);

    // The relaunch on the same data directory. Its startup sweep stops the
    // children of the killed core.
    let (core, _guard) = start_core(data.path(), &sink).await;
    wait_gone(&killed).await;
    println!("LIVE room: relaunch; the sweep stopped each process of the killed core");

    let deadline = Instant::now() + SCENARIO_LIMIT;
    loop {
        seen.extend(processes(&core));
        let log = messages(&core, &room).await;
        let between = log
            .iter()
            .filter(|m| {
                (m.from == impl_id && m.to == [reviewer_id.clone()])
                    || (m.from == reviewer_id && m.to == [impl_id.clone()])
            })
            .count();
        let rest = at_rest(&core, &room, &sink).await;
        if between >= 6 && rest {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the scenario did not end in {SCENARIO_LIMIT:?}; log {:?}",
            log_lines(&log, &names)
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // Wait a short time for a late message, then read the end state.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(at_rest(&core, &room, &sink).await);
    let log = messages(&core, &room).await;
    println!("LIVE room: final log {:?}", log_lines(&log, &names));

    // No message is lost: each message before the kill is in the log with
    // the same seq, sender and body, and the seq values have no gap.
    for old in &before_kill {
        let new = log.iter().find(|m| m.seq == old.seq).unwrap();
        assert_eq!((&new.from, &new.body), (&old.from, &old.body));
    }
    for (index, message) in log.iter().enumerate() {
        assert_eq!(message.seq, index as i64 + 1, "no gap in seq");
    }
    let between = log
        .iter()
        .filter(|m| m.from != m.to[0] && names[&m.from] != "human" && names[&m.to[0]] != "human")
        .count();
    let to_human = log
        .iter()
        .filter(|m| names[&m.from] != "human" && m.to.iter().any(|id| names[id] == "human"))
        .count();
    println!("LIVE room: {between} agent messages between the agents, {to_human} to human");
    assert!(between >= 6, "6 agent messages between the agents");

    // Each agent resumed the session of the first core.
    let sessions_after = [
        core.store()
            .supervisor()
            .open_session_of(&impl_id)
            .await
            .unwrap()
            .unwrap()
            .vendor,
        core.store()
            .supervisor()
            .open_session_of(&reviewer_id)
            .await
            .unwrap()
            .unwrap()
            .vendor,
    ];
    assert_eq!(
        sessions_before, sessions_after,
        "each agent resumed its session"
    );

    // The killed turn ran again: the delivery of the first review has two
    // attempts' worth of turns or more, and it is done.
    let review = before_kill
        .iter()
        .find(|m| m.seq >= 3 && m.from == reviewer_id)
        .unwrap()
        .seq;
    let delivery = core
        .store()
        .deliveries(&room, review)
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.recipient == impl_id)
        .unwrap();
    println!(
        "LIVE room: the delivery of the killed turn: {:?} with {} attempts",
        delivery.state, delivery.attempts
    );
    assert_eq!(delivery.state, DeliveryState::Done);

    let mut turns = 0;
    let mut states = Vec::new();
    for member in [&impl_id, &reviewer_id] {
        for turn in core.store().supervisor().turns_of(member).await.unwrap() {
            turns += 1;
            states.push(format!("{}:{:?}", names[member], turn.state));
        }
    }
    println!("LIVE room: {turns} turns: {states:?}");

    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("the shutdown returns in its limit");
    seen.sort_by_key(|identity| identity.pid);
    seen.dedup();
    wait_gone(&seen).await;
    tokio::time::timeout(Duration::from_secs(30), core.abort())
        .await
        .expect("no task of the core is left after the shutdown");
    assert!(core.processes().unwrap().live_children().is_empty());
    settings.assert_same();
    println!(
        "LIVE live_room_three_round_trips_with_a_kill_and_a_relaunch: passed; {turns} turns; {} \
         processes seen, none left; {:.0?}",
        seen.len(),
        started.elapsed()
    );
}
