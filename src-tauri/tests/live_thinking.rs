//! The live test of the thinking summary (issue #490;
//! `docs/design-agent-view.md`, section 4.6): the real core runs one room
//! with one Claude agent and one Codex agent. Each agent gets one question
//! that needs some thinking and answers it. Then the store must have
//! a `thinking` row with text for each agent, before a `text` row of the same
//! turn, and the live activity must have the same kind.
//!
//! It runs only when `AICHATROOMS_LIVE_TESTS=1`, with both CLIs logged in on
//! the subscription. `AICHATROOMS_LIVE_MODEL_CLAUDE` and
//! `AICHATROOMS_LIVE_MODEL_CODEX` select the models: use the cheapest ones. A
//! run takes 4 real turns: in the runs of 29 December 2026 each agent took 2
//! turns, not one. The test prints counts, and never the
//! text of the thinking.

mod live_common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_chatrooms::commands::{create_room_with, get_room_with, post_message_with};
use ai_chatrooms::drivers::{DriverFactory, claude, codex};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    ActivityKind, Effort, MemberState, MessageDraft, MessageKind, NewAgent, NewRoom,
    PermissionPreset, ProviderId, TurnEventKind, TurnState,
};
use ai_chatrooms::process::ProcessManager;
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use live_common::{SettingsFiles, Sink, live, model_var, provider_options, work_dir};

/// The longest time of the two turns.
const LIMIT: Duration = Duration::from_secs(300);

const PROMPT: &str = "You are a test agent. Answer each question in your turn, in one sentence. \
Use no tool and send no message.";

// A hard question: Codex gives no summary for an easy one (the first live run).
const QUESTION: &str = "Find every integer n between 1 and 60 such that n*n+n+41 is not prime, \
checking carefully, and then plan how you would prove that no smaller counterexample exists. \
Think step by step before answering. Do not use tools. Give the answer in two sentences.";

/// Stops each child of the core when the test fails.
struct ChildGuard(Arc<ProcessManager>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.0.live_children().is_empty() {
            self.0.stop_all_blocking(Duration::from_secs(3));
        }
    }
}

fn agent(provider: &str) -> NewAgent {
    let model = std::env::var(model_var(provider))
        .ok()
        .filter(|value| !value.is_empty());
    NewAgent {
        about: String::new(),
        name: provider.to_owned(),
        role: "the tester".to_owned(),
        provider: ProviderId::from(provider),
        model,
        // With the effort `low`, a model can answer with no thinking.
        effort: Some(Effort::High),
        prompt: PROMPT.to_owned(),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_thinking_each_cli_gives_a_thinking_row() {
    if !live("live_thinking_each_cli_gives_a_thinking_row") {
        return;
    }
    let providers = [claude::factory::PROVIDER_ID, codex::factory::PROVIDER_ID];
    let settings = SettingsFiles::snapshot();
    let data = tempfile::tempdir().unwrap();
    let repo = work_dir();
    let sink = Arc::new(Sink::default());
    let entry = |id: &str| ai_chatrooms::catalog::builtin_entry(id).unwrap();
    let (moderator, _control) = live_common::moderator::moderator_factory();
    let core = Core::start_with(CoreConfig::new(
        "live",
        "0",
        data.path(),
        vec![
            claude::factory::new_factory(entry(providers[0])) as Arc<dyn DriverFactory>,
            codex::factory::new_factory(entry(providers[1])),
            moderator,
        ],
        Arc::clone(&sink) as Arc<dyn EventSink>,
        live_common::moderator::with_moderator(provider_options(&[]), &[]),
    ))
    .await
    .unwrap();
    let _guard = ChildGuard(Arc::clone(core.processes().unwrap()));
    let spec = NewRoom {
        full_auto: false,
        name: "live".to_owned(),
        brief: "Answer one question.".to_owned(),
        repo_path: repo.path().to_string_lossy().into_owned(),
        agents: providers.map(agent).to_vec(),
        base_branch: None,
        settings: Default::default(),
        moderator: Some(live_common::moderator::moderator()),
    };
    let room = create_room_with(&core, spec).await.unwrap().room.id;
    for provider in providers {
        let draft = MessageDraft {
            to: vec![provider.to_owned()],
            body: QUESTION.to_owned(),
            kind: Some(MessageKind::Message),
            reply_to: None,
            urgent: false,
        };
        post_message_with(&core, room.clone(), draft).await.unwrap();
    }

    let deadline = Instant::now() + LIMIT;
    let members = loop {
        let members = get_room_with(&core, room.clone()).await.unwrap().members;
        let mut done = 0;
        for member in &members {
            assert!(
                member.state != MemberState::Error,
                "{} is in error: {:?}",
                member.name,
                member.error.as_ref().map(|error| error.kind)
            );
            if !providers.contains(&member.name.as_str()) {
                continue;
            }
            let turns = core.store().supervisor().turns_of(&member.id).await;
            let turns = turns.unwrap();
            if !turns.is_empty()
                && turns.iter().all(|turn| turn.state != TurnState::Running)
                && member.pending_deliveries == 0
                && member.state == MemberState::Idle
            {
                done += 1;
            }
        }
        if done == providers.len() {
            break members;
        }
        assert!(
            Instant::now() < deadline,
            "the turns took more than {LIMIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    let mut missing = Vec::new();
    for provider in providers {
        let member = members.iter().find(|one| one.name == provider).unwrap();
        let store = core.store().supervisor();
        let turns = store.turns_of(&member.id).await.unwrap();
        let mut kinds = Vec::new();
        let mut sizes = Vec::new();
        let mut before_text = false;
        for turn in &turns {
            let rows = store.turn_events(&turn.id).await.unwrap();
            let mut thought = false;
            for row in &rows {
                kinds.push(row.kind.as_str());
                let text = row.payload["text"].as_str().unwrap_or_default().trim();
                if row.kind == TurnEventKind::Thinking {
                    assert!(!text.is_empty(), "{provider}: a thinking row with no text");
                    sizes.push(text.len());
                    thought = true;
                }
                before_text |= thought && row.kind == TurnEventKind::Text;
            }
        }
        let live: usize = sink
            .events()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::Activity(activity)
                    if activity.kind == ActivityKind::Thinking
                        && activity.member_id == member.id =>
                {
                    activity.text.map(|text| text.len())
                }
                _ => None,
            })
            .sum();
        println!(
            "LIVE thinking: {provider}: {} turns; rows {kinds:?}; thinking rows of {sizes:?} \
             bytes; {live} bytes live",
            turns.len()
        );
        if sizes.is_empty() || live == 0 || !before_text {
            missing.push(provider);
        }
    }

    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("the shutdown returns in its limit");
    settings.assert_same();
    assert!(
        missing.is_empty(),
        "no thinking summary, live and in the store, from {missing:?}"
    );
}
