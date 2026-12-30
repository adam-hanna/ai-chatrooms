//! The room switch "Full auto for every agent" with the real core (issue
//! #500; `docs/design-m3.md`, section 19).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with `FakeProvider` agents, and drives it only through the
//! functions behind the Tauri commands. No test runs a real CLI, and no test
//! sleeps: each wait is for an event, a call of the fake or a row.
//!
//! The two drivers apply a preset in two ways (PRD 6.4, 6.1): Codex changes
//! the preset of a live session (`set_permission_preset` gives `Ok`), and
//! Claude Code needs a new process for a change to or from Full auto
//! (`RestartNeeded`, then a resume of the same session). The agent `codex`
//! of these tests has the first behaviour, and the agent `claude` the
//! second (`FakeStep::SetPresetResult`). The tests of each driver
//! (`claude_driver.rs`, `codex_driver.rs`) prove that a `LaunchConfig` with
//! Full auto gives the flags of Full auto on a start and on a resume.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    add_member_with, answer_approval_with, create_room_with, get_room_with, get_template_with,
    list_approvals_with, list_rooms_with, post_message_with, read_room_events_with,
    room_template_with, save_template_with, set_room_full_auto_with,
};
use ai_chatrooms::drivers::fake::{
    FakeCall, FakeControl, FakeFailure, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{Decision, DriverFactory};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    ApprovalAnswer, ApprovalState, CatchUp, DeliveryState, MemberId, MemberState, MessageDraft,
    ModeratorSettings, NewAgent, NewMember, NewModerator, NewRoom, PermissionId, PermissionPreset,
    ProviderId, RoomEventKind, RoomId, RoomSettings,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use common::{Sink, WAIT, eventually};
use serde_json::json;
use tempfile::TempDir;

const PROVIDER: &str = "fake";

/// The name of the moderator of each room of this file.
const MODERATOR: &str = "moderator";

/// The text of the conflict error (`docs/design-phone.md`, section 11.2).
const CHANGED: &str = "This changed in the meantime. Look at the new values and try again.";

fn moderator() -> NewModerator {
    NewModerator {
        name: MODERATOR.to_owned(),
        settings: ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from(PROVIDER),
            model: None,
            effort: None,
            prompt: "Keep the agents on the brief.".to_owned(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

fn agent(name: &str, preset: PermissionPreset) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(PROVIDER),
        model: None,
        effort: None,
        prompt: prompt_of(name),
        is_moderator: false,
        worktree: false,
        permission_preset: preset,
        context_policy: None,
        compact_threshold: None,
    }
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

struct Harness {
    _dir: TempDir,
    data: PathBuf,
    repo: PathBuf,
    sink: Arc<Sink>,
    fake: FakeControl,
    provider: Arc<FakeProvider>,
}

/// The script of one agent: its name, `live` (the driver changes the
/// preset of a live session, as Codex does) or not (a change needs a new
/// process, as Claude Code needs for a change to or from Full auto), and its
/// turns.
type AgentScript = (&'static str, bool, Vec<FakeTurn>);

impl Harness {
    /// The agent `claude` needs a new process for a change of the preset,
    /// as the Claude driver does for a change to or from Full auto.
    fn new() -> Self {
        Self::with(vec![])
    }

    /// As [`Harness::new`], with a script for each agent of `scripts`. The
    /// agent `claude` keeps its kind (not live) when `scripts` does not
    /// name it.
    fn with(scripts: Vec<AgentScript>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        let h = Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            fake,
            provider,
        };
        let named = scripts.iter().any(|(name, _, _)| *name == "claude");
        for (name, live, turns) in scripts {
            h.script_agent(name, live, turns);
        }
        if !named {
            h.script_agent("claude", false, vec![]);
        }
        h
    }

    /// The script of an agent of the kind `live` (see [`AgentScript`]).
    fn script_agent(&self, name: &str, live: bool, turns: Vec<FakeTurn>) {
        let calls = if live {
            vec![]
        } else {
            vec![FakeStep::SetPresetResult(Err(FakeFailure::RestartNeeded)); 8]
        };
        self.script(
            name,
            FakeScript {
                turns,
                calls,
                ..FakeScript::default()
            },
        );
    }

    /// The script of the agent `name`. The text is the own prompt after its
    /// label (`supervisor/card.rs`): the card of the moderator also holds
    /// the prompt of each agent, but not after this label.
    fn script(&self, name: &str, script: FakeScript) {
        self.fake
            .script_for_text(&format!("Your instructions:\n{}", prompt_of(name)), script);
    }

    async fn start(&self) -> Core {
        let config = CoreConfig::new(
            "test",
            "0",
            &self.data,
            vec![self.provider.clone() as Arc<dyn DriverFactory>],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(PROVIDER)]),
        );
        let core = Core::start_with(config).await.unwrap();
        self.fake.hold_core_token(core.weak_token());
        core
    }

    fn spec(&self, agents: Vec<NewAgent>, full_auto: bool) -> NewRoom {
        NewRoom {
            full_auto,
            name: "full-auto".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents,
            base_branch: None,
            settings: RoomSettings::default(),
            moderator: Some(moderator()),
        }
    }

    /// Creates the room and waits until each agent and the moderator are
    /// idle.
    async fn room(
        &self,
        core: &Core,
        agents: Vec<NewAgent>,
        full_auto: bool,
    ) -> (RoomId, HashMap<String, MemberId>) {
        let snapshot = create_room_with(core, self.spec(agents, full_auto))
            .await
            .unwrap();
        assert_eq!(snapshot.room.full_auto, full_auto);
        let ids: HashMap<String, MemberId> = snapshot
            .members
            .iter()
            .map(|member| (member.name.clone(), member.id.clone()))
            .collect();
        let room = snapshot.room.id;
        for member in &snapshot.members {
            if member.kind == ai_chatrooms::model::MemberKind::Agent {
                wait_state(&self.sink, core, &room, &member.name, MemberState::Idle).await;
            }
        }
        (room, ids)
    }

    /// The preset of each launch of `member`, in order.
    fn launched(&self, member: &MemberId) -> Vec<PermissionPreset> {
        self.fake
            .launches(member)
            .into_iter()
            .map(|launch| launch.permission_preset)
            .collect()
    }

    /// The presets of the `set_permission_preset` calls of `member`.
    fn applied(&self, member: &MemberId) -> Vec<PermissionPreset> {
        self.fake
            .calls(member)
            .into_iter()
            .filter_map(|call| match call {
                FakeCall::SetPermissionPreset(preset) => Some(preset),
                _ => None,
            })
            .collect()
    }

    /// Waits until the last launch of `member` has `preset`.
    async fn wait_launch(&self, member: &MemberId, count: usize, preset: PermissionPreset) {
        eventually(
            &self.sink,
            &format!("launch {count} of {member} has {preset:?}"),
            async || self.launched(member).get(count - 1) == Some(&preset),
        )
        .await;
    }

    /// The preset in force at the first prompt of `member` that holds
    /// `text` (review of PR #516): the last `set_permission_preset` before
    /// that prompt, else the preset of the last launch (start or resume)
    /// before it, whichever came later. A driver that is not `live` refuses
    /// each live change (`RestartNeeded`), so for it only the launches
    /// count. The fake records one launch for each `Start` and `Resume`
    /// call, in the same order.
    fn preset_at_prompt(&self, member: &MemberId, text: &str, live: bool) -> PermissionPreset {
        let launches = self.launched(member);
        let mut launch = 0;
        let mut current = None;
        for call in self.fake.calls(member) {
            match call {
                FakeCall::Start | FakeCall::Resume(_) => {
                    current = launches.get(launch).copied();
                    launch += 1;
                }
                FakeCall::SetPermissionPreset(preset) if live => current = Some(preset),
                FakeCall::Prompt(prompt) if prompt.contains(text) => {
                    return current.unwrap_or_else(|| panic!("no launch before {text:?}"));
                }
                _ => {}
            }
        }
        panic!("{member} got no prompt with {text:?}");
    }

    /// Waits until the new preset of `member` is in force: a live change for
    /// a `live` driver, else launch `launch` with it.
    async fn wait_in_force(
        &self,
        member: &MemberId,
        live: bool,
        launch: usize,
        preset: PermissionPreset,
    ) {
        if live {
            self.wait_applied(member, preset).await;
        } else {
            self.wait_launch(member, launch, preset).await;
        }
    }

    /// Waits until `member` applied `preset` with `set_permission_preset`.
    async fn wait_applied(&self, member: &MemberId, preset: PermissionPreset) {
        eventually(
            &self.sink,
            &format!("{member} applied {preset:?}"),
            async || self.applied(member).last() == Some(&preset),
        )
        .await;
    }

    /// Shuts the core down in its limit, and checks that the fake left no
    /// task and saw no break of the driver contract (a `set_permission_preset`
    /// while a turn runs is a break).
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
        assert_eq!(self.fake.live_tasks(), 0);
        assert_eq!(self.fake.violations(), Vec::<String>::new());
    }
}

async fn state_of(core: &Core, room: &RoomId, name: &str) -> MemberState {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("no member {name}"))
        .state
}

/// The preset that the process of the member runs with, as the supervisor
/// reports it (`MemberView.process_preset`; review of PR #516).
async fn process_preset_of(core: &Core, room: &RoomId, name: &str) -> Option<PermissionPreset> {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("no member {name}"))
        .process_preset
}

/// The member has a context report (a status after a `Usage`).
async fn context_of(core: &Core, room: &RoomId, name: &str) -> bool {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("no member {name}"))
        .context
        .is_some()
}

/// `full_auto_ending` of the last `room://changed` of the room, as the room
/// list of the UI has it.
fn last_room_changed_ending(sink: &Sink, room: &RoomId) -> Option<bool> {
    sink.events().iter().rev().find_map(|event| match event {
        UiEvent::RoomChanged(summary) if summary.id == *room => Some(summary.full_auto_ending),
        _ => None,
    })
}

/// `RoomSummary.full_auto_ending` of the room in the list of rooms.
async fn full_auto_ending(core: &Core, room: &RoomId) -> bool {
    list_rooms_with(core)
        .await
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == *room)
        .unwrap()
        .full_auto_ending
}

async fn wait_state(sink: &Sink, core: &Core, room: &RoomId, name: &str, state: MemberState) {
    eventually(sink, &format!("{name} is {state:?}"), async || {
        state_of(core, room, name).await == state
    })
    .await;
}

async fn post(core: &Core, room: &RoomId, to: &str, body: &str) -> i64 {
    let draft = MessageDraft {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    post_message_with(core, room.clone(), draft)
        .await
        .unwrap()
        .seq
}

async fn delivery(
    core: &Core,
    room: &RoomId,
    seq: i64,
    member: &MemberId,
) -> Option<DeliveryState> {
    core.store()
        .deliveries(room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == *member)
        .map(|delivery| delivery.state)
}

async fn wait_done(sink: &Sink, core: &Core, room: &RoomId, seq: i64, member: &MemberId) {
    eventually(
        sink,
        &format!("the delivery of #{seq} is done"),
        async || delivery(core, room, seq, member).await == Some(DeliveryState::Done),
    )
    .await;
}

/// The own preset of the member row.
async fn stored_preset(core: &Core, member: &MemberId) -> Option<PermissionPreset> {
    core.store()
        .member(member)
        .await
        .unwrap()
        .unwrap()
        .permission_preset
}

/// The `FullAutoSwitched` events of the room, in order.
async fn switch_events(core: &Core, room: &RoomId) -> Vec<(bool, Vec<MemberId>)> {
    read_room_events_with(core, room.clone(), None, None, None)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|event| match event.kind {
            RoomEventKind::FullAutoSwitched { on, members } => Some((on, members)),
            _ => None,
        })
        .collect()
}

/// The index of the first call that passes `check`.
fn index_of(calls: &[FakeCall], check: impl Fn(&FakeCall) -> bool) -> usize {
    calls
        .iter()
        .position(check)
        .unwrap_or_else(|| panic!("no such call in {calls:?}"))
}

// ---------------------------------------------------------------------------
// On and off (sections 19.2 and 19.3)
// ---------------------------------------------------------------------------

/// On: each agent that is not the moderator gets Full auto, by its driver's
/// way (a live change, or a resume of the same session), and the rows keep
/// their own presets. Off: each agent gets its own preset again. The
/// moderator never changes. Each change adds one room event with the agents,
/// and `room://changed` carries the switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_gives_each_agent_full_auto_and_off_gives_back_its_own_preset() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h
        .room(
            &core,
            vec![
                agent("codex", PermissionPreset::EditWorktree),
                agent("claude", PermissionPreset::Ask),
            ],
            false,
        )
        .await;
    let (codex, claude, moderator) = (&ids["codex"], &ids["claude"], &ids[MODERATOR]);
    assert_eq!(h.launched(codex), [PermissionPreset::EditWorktree]);
    assert_eq!(h.launched(claude), [PermissionPreset::Ask]);
    assert_eq!(h.launched(moderator), [PermissionPreset::Ask]);

    // On.
    let summary = set_room_full_auto_with(&core, room.clone(), true, false)
        .await
        .unwrap();
    assert!(summary.full_auto);
    assert!(h.sink.events().iter().any(
        |event| matches!(event, UiEvent::RoomChanged(changed) if changed.id == room && changed.full_auto)
    ));
    h.wait_applied(codex, PermissionPreset::FullAuto).await;
    h.wait_launch(claude, 2, PermissionPreset::FullAuto).await;
    let resumed = h.fake.calls(claude);
    assert!(
        resumed
            .iter()
            .any(|call| matches!(call, FakeCall::Resume(_))),
        "the same session resumes: {resumed:?}"
    );
    assert_eq!(
        stored_preset(&core, codex).await,
        Some(PermissionPreset::EditWorktree)
    );
    assert_eq!(
        stored_preset(&core, claude).await,
        Some(PermissionPreset::Ask)
    );
    // A message after the change runs on Full auto, on each kind of driver.
    for (name, member) in [("codex", codex), ("claude", claude)] {
        wait_state(&h.sink, &core, &room, name, MemberState::Idle).await;
        let seq = post(&core, &room, name, "the task on full auto").await;
        wait_done(&h.sink, &core, &room, seq, member).await;
        assert_eq!(
            process_preset_of(&core, &room, name).await,
            Some(PermissionPreset::FullAuto)
        );
    }
    assert_eq!(
        h.preset_at_prompt(codex, "the task on full auto", true),
        PermissionPreset::FullAuto
    );
    assert_eq!(
        h.preset_at_prompt(claude, "the task on full auto", false),
        PermissionPreset::FullAuto
    );

    // Off.
    let summary = set_room_full_auto_with(&core, room.clone(), false, true)
        .await
        .unwrap();
    assert!(!summary.full_auto);
    h.wait_applied(codex, PermissionPreset::EditWorktree).await;
    h.wait_launch(claude, 3, PermissionPreset::Ask).await;
    for (name, member) in [("codex", codex), ("claude", claude)] {
        wait_state(&h.sink, &core, &room, name, MemberState::Idle).await;
        let seq = post(&core, &room, name, "the task after off").await;
        wait_done(&h.sink, &core, &room, seq, member).await;
    }
    assert_eq!(
        h.preset_at_prompt(codex, "the task after off", true),
        PermissionPreset::EditWorktree
    );
    assert_eq!(
        h.preset_at_prompt(claude, "the task after off", false),
        PermissionPreset::Ask
    );
    assert!(!full_auto_ending(&core, &room).await);

    // The moderator: no apply, each launch on Ask.
    assert_eq!(h.applied(moderator), []);
    assert!(
        h.launched(moderator)
            .iter()
            .all(|preset| *preset == PermissionPreset::Ask)
    );
    assert_eq!(
        switch_events(&core, &room).await,
        vec![
            (true, vec![codex.clone(), claude.clone()]),
            (false, vec![codex.clone(), claude.clone()]),
        ]
    );
    h.shut_down(&core).await;
}

/// Verify round of PR #516, P2-A: off while the live-change agent is idle,
/// with no next message. The agent row, the room flag and the last
/// `room://changed` all end "Full auto until this turn ends" after the
/// apply. Nothing else must come for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn off_while_idle_ends_the_badge_with_no_next_message() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h
        .room(
            &core,
            vec![agent("codex", PermissionPreset::EditWorktree)],
            true,
        )
        .await;
    let codex = &ids["codex"];
    assert_eq!(
        process_preset_of(&core, &room, "codex").await,
        Some(PermissionPreset::FullAuto)
    );
    let prompts = || {
        h.fake
            .calls(codex)
            .iter()
            .filter(|call| matches!(call, FakeCall::Prompt(_)))
            .count()
    };
    let before = prompts();
    set_room_full_auto_with(&core, room.clone(), false, true)
        .await
        .unwrap();
    h.wait_applied(codex, PermissionPreset::EditWorktree).await;
    eventually(
        &h.sink,
        "the row has the preset of the process",
        async || {
            process_preset_of(&core, &room, "codex").await == Some(PermissionPreset::EditWorktree)
        },
    )
    .await;
    eventually(
        &h.sink,
        "the last room://changed ends the badge",
        async || last_room_changed_ending(&h.sink, &room) == Some(false),
    )
    .await;
    assert!(!full_auto_ending(&core, &room).await);
    // No prompt came after the switch: the apply alone ended the badge.
    assert_eq!(prompts(), before);
    let events = switch_events(&core, &room).await;
    assert_eq!(events.last(), Some(&(false, vec![codex.clone()])));
    h.shut_down(&core).await;
}

/// The stored switch differs from the value that the form loaded: the
/// command gives `conflict` with the text of the phone design, and writes
/// nothing. A switch equal to the stored value is no change: no event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_form_gives_conflict_and_writes_nothing() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h
        .room(
            &core,
            vec![agent("codex", PermissionPreset::EditWorktree)],
            false,
        )
        .await;

    // A form that loaded "on" while the room is off cannot turn it on.
    let error = set_room_full_auto_with(&core, room.clone(), true, true)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(error.message, CHANGED);
    let error = set_room_full_auto_with(&core, room.clone(), false, true)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert!(!core.store().room(&room).await.unwrap().unwrap().full_auto);
    assert_eq!(switch_events(&core, &room).await, vec![]);

    // The same value: no change, no event.
    let summary = set_room_full_auto_with(&core, room.clone(), false, false)
        .await
        .unwrap();
    assert!(!summary.full_auto);
    assert_eq!(switch_events(&core, &room).await, vec![]);

    // After an on, a form that loaded "off" cannot turn it off or on.
    set_room_full_auto_with(&core, room.clone(), true, false)
        .await
        .unwrap();
    let error = set_room_full_auto_with(&core, room.clone(), false, false)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert!(core.store().room(&room).await.unwrap().unwrap().full_auto);
    assert_eq!(switch_events(&core, &room).await.len(), 1);
    h.wait_applied(&ids["codex"], PermissionPreset::FullAuto)
        .await;
    h.shut_down(&core).await;
}

/// The switch and the effective preset survive a restart of the app: each
/// agent resumes on Full auto, the moderator on Ask, and the list of rooms
/// says that the switch is on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_survives_a_restart_of_the_app() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h
        .room(
            &core,
            vec![
                agent("codex", PermissionPreset::EditWorktree),
                agent("claude", PermissionPreset::Ask),
            ],
            false,
        )
        .await;
    set_room_full_auto_with(&core, room.clone(), true, false)
        .await
        .unwrap();
    h.wait_applied(&ids["codex"], PermissionPreset::FullAuto)
        .await;
    h.wait_launch(&ids["claude"], 2, PermissionPreset::FullAuto)
        .await;
    h.shut_down(&core).await;

    let core = h.start().await;
    for name in ["codex", "claude", MODERATOR] {
        wait_state(&h.sink, &core, &room, name, MemberState::Idle).await;
    }
    let rooms = list_rooms_with(&core).await.unwrap();
    assert!(
        rooms
            .iter()
            .any(|summary| summary.id == room && summary.full_auto)
    );
    let last = |member: &MemberId| *h.launched(member).last().unwrap();
    assert_eq!(last(&ids["codex"]), PermissionPreset::FullAuto);
    assert_eq!(last(&ids["claude"]), PermissionPreset::FullAuto);
    assert_eq!(last(&ids[MODERATOR]), PermissionPreset::Ask);
    let calls = h.fake.calls(&ids["codex"]);
    assert!(
        calls.iter().any(|call| matches!(call, FakeCall::Resume(_))),
        "the agent resumes its session: {calls:?}"
    );

    // Off after the restart gives the own presets.
    set_room_full_auto_with(&core, room.clone(), false, true)
        .await
        .unwrap();
    h.wait_applied(&ids["codex"], PermissionPreset::EditWorktree)
        .await;
    h.shut_down(&core).await;
}

/// A new agent while the switch is on starts on Full auto, and its row has
/// the preset of its form (the default of the settings). After off it runs
/// on that preset. A new agent after off starts on its own preset. On each
/// kind of driver.
async fn a_new_agent_case(live: bool) {
    let h = Harness::with(vec![("late", live, vec![])]);
    let core = h.start().await;
    let (room, _) = h
        .room(
            &core,
            vec![agent("codex", PermissionPreset::EditWorktree)],
            true,
        )
        .await;
    let new = NewMember {
        agent: agent("late", PermissionPreset::EditWorktree),
        catch_up: CatchUp::default(),
        adopt: None,
    };
    let view = add_member_with(&core, room.clone(), new).await.unwrap();
    assert_eq!(view.permission_preset, Some(PermissionPreset::EditWorktree));
    wait_state(&h.sink, &core, &room, "late", MemberState::Idle).await;
    assert_eq!(h.launched(&view.id), [PermissionPreset::FullAuto]);
    assert_eq!(
        stored_preset(&core, &view.id).await,
        Some(PermissionPreset::EditWorktree)
    );
    let seq = post(&core, &room, "late", "the late task on").await;
    wait_done(&h.sink, &core, &room, seq, &view.id).await;
    assert_eq!(
        h.preset_at_prompt(&view.id, "the late task on", live),
        PermissionPreset::FullAuto
    );

    set_room_full_auto_with(&core, room.clone(), false, true)
        .await
        .unwrap();
    h.wait_in_force(&view.id, live, 2, PermissionPreset::EditWorktree)
        .await;
    wait_state(&h.sink, &core, &room, "late", MemberState::Idle).await;
    let seq = post(&core, &room, "late", "the late task off").await;
    wait_done(&h.sink, &core, &room, seq, &view.id).await;
    assert_eq!(
        h.preset_at_prompt(&view.id, "the late task off", live),
        PermissionPreset::EditWorktree
    );

    let after = NewMember {
        agent: agent("later", PermissionPreset::Ask),
        catch_up: CatchUp::default(),
        adopt: None,
    };
    let later = add_member_with(&core, room.clone(), after).await.unwrap();
    wait_state(&h.sink, &core, &room, "later", MemberState::Idle).await;
    assert_eq!(h.launched(&later.id), [PermissionPreset::Ask]);
    h.shut_down(&core).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_agent_while_on_runs_on_full_auto_and_after_off_on_its_own_preset_live() {
    a_new_agent_case(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_agent_while_on_runs_on_full_auto_and_after_off_on_its_own_preset_restart() {
    a_new_agent_case(false).await;
}

/// A room made with the switch on (the wizard or a template) starts each
/// agent on Full auto, and the moderator on Ask.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_made_with_the_switch_on_starts_each_agent_on_full_auto() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h
        .room(
            &core,
            vec![
                agent("codex", PermissionPreset::EditWorktree),
                agent("claude", PermissionPreset::Ask),
            ],
            true,
        )
        .await;
    assert_eq!(h.launched(&ids["codex"]), [PermissionPreset::FullAuto]);
    assert_eq!(h.launched(&ids["claude"]), [PermissionPreset::FullAuto]);
    assert_eq!(h.launched(&ids[MODERATOR]), [PermissionPreset::Ask]);
    // The create is not a switch: no room event.
    assert_eq!(switch_events(&core, &room).await, vec![]);
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// A running turn and a waiting request (sections 19.4 and 19.5)
// ---------------------------------------------------------------------------

/// A turn that runs when the switch changes ends on the preset of its
/// start, with its delivery done. The new preset applies after it, before
/// the next prompt. (The fake records a `set_permission_preset` during a
/// turn as a break of the contract: `shut_down` checks it.) Off while the
/// turn runs: until the turn ends, the member reports the process preset
/// Full auto, and the list of rooms says "Full auto until the turns end".
async fn a_running_turn_case(live: bool, turn_off: bool) {
    let name = if live { "codex" } else { "claude" };
    // Verify round of PR #516, P2-A: the turn sends a status (a `Usage`)
    // after the switch changed and before it ends.
    let hold = vec![FakeTurn::new(vec![
        FakeStep::Wait("hold".to_owned()),
        FakeStep::Usage {
            context_tokens: 10,
            context_window: Some(100),
            input: 1,
            output: 1,
        },
        FakeStep::Wait("hold2".to_owned()),
        FakeStep::Text("done".to_owned()),
    ])];
    let h = Harness::with(vec![(name, live, hold)]);
    let core = h.start().await;
    let (room, ids) = h
        .room(
            &core,
            vec![agent(name, PermissionPreset::EditWorktree)],
            turn_off,
        )
        .await;
    let member = &ids[name];
    let (old, new) = if turn_off {
        (PermissionPreset::FullAuto, PermissionPreset::EditWorktree)
    } else {
        (PermissionPreset::EditWorktree, PermissionPreset::FullAuto)
    };
    let task = post(&core, &room, name, "the long task").await;
    wait_state(&h.sink, &core, &room, name, MemberState::Running).await;

    set_room_full_auto_with(&core, room.clone(), !turn_off, turn_off)
        .await
        .unwrap();
    assert_eq!(
        delivery(&core, &room, task, member).await,
        Some(DeliveryState::InTurn)
    );
    assert_eq!(state_of(&core, &room, name).await, MemberState::Running);
    // The process keeps the preset of its start until the turn ends.
    assert_eq!(process_preset_of(&core, &room, name).await, Some(old));
    assert_eq!(full_auto_ending(&core, &room).await, turn_off);

    // A status in the turn, after the change: it still names the process.
    h.fake.release("hold");
    eventually(&h.sink, "the status of the usage is stored", async || {
        context_of(&core, &room, name).await
    })
    .await;
    assert_eq!(state_of(&core, &room, name).await, MemberState::Running);
    assert_eq!(process_preset_of(&core, &room, name).await, Some(old));
    assert_eq!(full_auto_ending(&core, &room).await, turn_off);

    h.fake.release("hold2");
    wait_done(&h.sink, &core, &room, task, member).await;
    h.wait_in_force(member, live, 2, new).await;
    wait_state(&h.sink, &core, &room, name, MemberState::Idle).await;
    let next = post(&core, &room, name, "the next task").await;
    wait_done(&h.sink, &core, &room, next, member).await;

    assert_eq!(h.preset_at_prompt(member, "the long task", live), old);
    assert_eq!(h.preset_at_prompt(member, "the next task", live), new);
    let calls = h.fake.calls(member);
    let held = index_of(
        &calls,
        |call| matches!(call, FakeCall::Prompt(text) if text.contains("the long task")),
    );
    let change = index_of(&calls, |call| {
        *call == FakeCall::SetPermissionPreset(new)
            || (!live && matches!(call, FakeCall::Resume(_)))
    });
    assert!(held < change, "{calls:?}");
    if live {
        // One process: the change needed no restart on this driver.
        assert_eq!(h.launched(member), [old]);
    }
    eventually(&h.sink, "the process has the new preset", async || {
        process_preset_of(&core, &room, name).await == Some(new)
    })
    .await;
    assert!(!full_auto_ending(&core, &room).await);
    h.shut_down(&core).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_turn_ends_on_its_preset_and_on_applies_after_it_live() {
    a_running_turn_case(true, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_turn_ends_on_its_preset_and_on_applies_after_it_restart() {
    a_running_turn_case(false, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_turn_keeps_full_auto_until_it_ends_after_off_live() {
    a_running_turn_case(true, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_turn_keeps_full_auto_until_it_ends_after_off_restart() {
    a_running_turn_case(false, true).await;
}

/// A request that waits in the tray when the switch goes on stays there:
/// the switch answers nothing (as an Edit of the preset of one agent). The
/// human answers it, the turn ends, and then the agent runs on Full auto.
/// On each kind of driver.
async fn a_waiting_request_case(live: bool) {
    let name = if live { "codex" } else { "claude" };
    let turns = vec![FakeTurn::new(vec![
        FakeStep::PermissionRequest {
            id: PermissionId::from("p1"),
            tool: "Bash".to_owned(),
            input: json!({ "command": "ls" }),
            key: json!({ "command": "ls", "tool": "Bash" }).to_string(),
            note: None,
            shell: None,
        },
        FakeStep::Text("done".to_owned()),
    ])];
    let h = Harness::with(vec![(name, live, turns)]);
    let core = h.start().await;
    let (room, ids) = h
        .room(
            &core,
            vec![agent(name, PermissionPreset::EditWorktree)],
            false,
        )
        .await;
    let member = &ids[name];
    let task = post(&core, &room, name, "List the files.").await;
    wait_state(&h.sink, &core, &room, name, MemberState::NeedsApproval).await;

    set_room_full_auto_with(&core, room.clone(), true, false)
        .await
        .unwrap();
    let open = list_approvals_with(&core).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].state, ApprovalState::Open);
    assert_eq!(
        state_of(&core, &room, name).await,
        MemberState::NeedsApproval
    );

    answer_approval_with(&core, open[0].id.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    wait_done(&h.sink, &core, &room, task, member).await;
    h.wait_in_force(member, live, 2, PermissionPreset::FullAuto)
        .await;
    let calls = h.fake.calls(member);
    let answered = index_of(&calls, |call| {
        *call == FakeCall::AnswerPermission(PermissionId::from("p1"), Decision::Allow)
    });
    let change = index_of(&calls, |call| {
        *call == FakeCall::SetPermissionPreset(PermissionPreset::FullAuto)
            || (!live && matches!(call, FakeCall::Resume(_)))
    });
    assert!(answered < change, "{calls:?}");
    assert_eq!(
        h.preset_at_prompt(member, "List the files.", live),
        PermissionPreset::EditWorktree
    );
    wait_state(&h.sink, &core, &room, name, MemberState::Idle).await;
    let next = post(&core, &room, name, "the next task").await;
    wait_done(&h.sink, &core, &room, next, member).await;
    assert_eq!(
        h.preset_at_prompt(member, "the next task", live),
        PermissionPreset::FullAuto
    );
    h.shut_down(&core).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiting_request_stays_in_the_tray_when_the_switch_goes_on_live() {
    a_waiting_request_case(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiting_request_stays_in_the_tray_when_the_switch_goes_on_restart() {
    a_waiting_request_case(false).await;
}

// ---------------------------------------------------------------------------
// Templates (section 19.8)
// ---------------------------------------------------------------------------

/// "Save as template" of a room with the switch on holds the switch and the
/// own preset of each agent. The saved template gives them back, and a room
/// made from it has the switch on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_template_holds_the_switch() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, _) = h
        .room(&core, vec![agent("codex", PermissionPreset::Ask)], true)
        .await;
    let spec = room_template_with(&core, room.clone()).await.unwrap();
    assert!(spec.full_auto);
    assert_eq!(spec.agents[0].permission_preset, PermissionPreset::Ask);
    let saved = save_template_with(&core, "switch".to_owned(), spec.clone(), false)
        .await
        .unwrap();
    let template = get_template_with(&core, saved.id).await.unwrap();
    assert!(template.spec.full_auto);
    assert_eq!(
        template.spec.agents[0].permission_preset,
        PermissionPreset::Ask
    );
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// No agent can turn the switch on (section 19.3)
// ---------------------------------------------------------------------------

/// The hub command of the switch has one sender: the Tauri command. No file
/// of the bus (the tools of the agents and of the moderator) names it.
#[test]
fn no_bus_tool_can_change_the_switch() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![root.join("bus_mcp.rs")];
    let mut folders = vec![root.join("bus_mcp")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let mut read = 0;
    for file in files.iter().filter(|file| file.exists()) {
        let text = std::fs::read_to_string(file).unwrap();
        read += 1;
        for name in ["SetRoomFullAuto", "set_room_full_auto"] {
            assert!(!text.contains(name), "{} names {name}", file.display());
        }
    }
    assert!(read > 1, "the bus files were not found");

    // The only callers of the switch: the Tauri command (to the handle of
    // the hub), the dispatch of the hub task and its method (to the
    // writer).
    let mut senders = Vec::new();
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && std::fs::read_to_string(&path)
                    .unwrap()
                    .contains(".set_room_full_auto(")
            {
                senders.push(
                    path.strip_prefix(&root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    senders.sort();
    assert_eq!(
        senders,
        ["commands/lifecycle.rs", "hub/actor.rs", "hub/lifecycle.rs"]
    );
}
