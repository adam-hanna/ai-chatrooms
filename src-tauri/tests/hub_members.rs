//! The M3 commands of the hub through the real hub (`docs/design-m3.md`,
//! sections 8.5, 9.2, 10.1 and 11; issue #276): `EditMember`,
//! `RequestCompact`, `ResetSeen`, the partial revisions of a turn input,
//! `MemberEvent`, `MeasureCompaction`, and the add of an adopted session.
//!
//! Each test uses the real hub task and the real store on a temporary
//! database, a `RecordingSink` and a recording `SupervisorLink`. The last
//! tests call the command `add_member` with a stub supervisor that answers
//! `DescribeSession`. No test needs a CLI or a network: the hub emits and
//! signals before it answers, so a test that has the answer sees the
//! effects.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::add_member_with;
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::FakeProvider;
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{
    Claim, ContextAction, HubError, HubHandle, PostOrigin, SupervisorLink, TurnBatch, spawn_hub,
};
use ai_chatrooms::model::{
    AdoptSession, AgentSettings, CatchUp, CompactionCause, ContextPolicy, ContextRequest,
    ContextRevs, ContextTrigger, Effort, InputId, Member, MemberId, MemberKind, MessageDraft,
    NewAgent, NewMember, NewRoom, PermissionPreset, ProviderId, RestartReason, Room, RoomAction,
    RoomEventKind, RoomId, RoomPatch, RoomSettings, RoomState, Route, SessionId, SessionOption,
    SessionOrigin, TurnId,
};
use ai_chatrooms::state::{Core, CoreParts};
use ai_chatrooms::store::{DATABASE_FILE, InputOutcome, Store};
use ai_chatrooms::supervisor::{SupervisorCommand, SupervisorError, supervisor_channel};

/// A call of the hub to the supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Signal {
    Added(MemberId),
    Wake(MemberId),
    Stop(MemberId, bool),
    Edited(MemberId),
    Context(MemberId, ContextRequest, ContextTrigger),
}

#[derive(Default)]
struct RecordingLink {
    signals: Mutex<Vec<Signal>>,
}

impl RecordingLink {
    fn take(&self) -> Vec<Signal> {
        std::mem::take(&mut *self.signals.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn push(&self, signal: Signal) {
        self.signals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(signal);
    }
}

impl SupervisorLink for RecordingLink {
    fn member_added(&self, member: MemberId) {
        self.push(Signal::Added(member));
    }

    fn wake(&self, member: MemberId) {
        self.push(Signal::Wake(member));
    }

    fn stop_member(&self, member: MemberId, end_session: bool) {
        self.push(Signal::Stop(member, end_session));
    }

    fn member_edited(&self, member: MemberId) {
        self.push(Signal::Edited(member));
    }

    fn context_request(&self, member: MemberId, request: ContextRequest, trigger: ContextTrigger) {
        self.push(Signal::Context(member, request, trigger));
    }
}

struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    link: Arc<RecordingLink>,
    sink: Arc<RecordingSink>,
    hub: HubHandle,
}

impl Harness {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let writer = store.take_hub_writer().unwrap();
        let link = Arc::new(RecordingLink::default());
        let sink = Arc::new(RecordingSink::new());
        let (hub, _task) = spawn_hub(
            writer,
            store.clone(),
            Arc::clone(&link) as Arc<dyn SupervisorLink>,
            Arc::clone(&sink) as Arc<dyn EventSink>,
        );
        Self {
            dir,
            store,
            link,
            sink,
            hub,
        }
    }

    fn repo(&self) -> String {
        self.dir.path().to_str().unwrap().to_owned()
    }

    /// A room with the agents `impl` and `review` and the moderator
    /// `lead`. The events and signals of the create are forgotten.
    async fn room(&self) -> Room {
        let spec = NewRoom {
            name: "billing".into(),
            brief: "the first brief".into(),
            repo_path: self.repo(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents: vec![
                agent("impl"),
                agent("review"),
                NewAgent {
                    is_moderator: true,
                    ..agent("lead")
                },
            ],
            moderator: None,
        }
        // M5 (`docs/design-m5.md`, section 13.3): the marked agent `lead`
        // moves to `moderator`. Its row stays after the agents.
        .upgraded();
        let snapshot = self.hub.create_room(spec).await.unwrap();
        self.sink.take();
        self.link.take();
        self.room_row(&snapshot.room.id).await
    }

    async fn room_row(&self, id: &RoomId) -> Room {
        self.store.room(id).await.unwrap().unwrap()
    }

    async fn member(&self, room: &Room, name: &str) -> Member {
        self.store
            .members(&room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
    }

    async fn id(&self, room: &Room, name: &str) -> MemberId {
        self.member(room, name).await.id
    }

    async fn post(&self, room: &Room, to: &[&str], body: &str) {
        self.hub
            .post(
                PostOrigin::Human {
                    room: room.id.clone(),
                },
                MessageDraft {
                    to: to.iter().map(|name| (*name).to_owned()).collect(),
                    body: body.into(),
                    kind: None,
                    reply_to: None,
                    urgent: false,
                },
            )
            .await
            .unwrap();
    }

    /// Posts one message to `name` and claims it as `input`.
    async fn turn(&self, room: &Room, name: &str, input: &str) -> TurnBatch {
        self.post(room, &[name], &format!("work {input}")).await;
        let id = self.id(room, name).await;
        match self
            .hub
            .claim_deliveries(id, InputId::from(input))
            .await
            .unwrap()
        {
            Claim::Batch(batch) => batch,
            other => panic!("no batch for {name}: {other:?}"),
        }
    }

    async fn finish(&self, room: &Room, name: &str, input: &str) {
        let id = self.id(room, name).await;
        self.hub
            .finish_inputs(
                id,
                vec![InputId::from(input)],
                Some(TurnId::from(format!("turn-{input}"))),
                InputOutcome::Done,
            )
            .await
            .unwrap();
    }

    async fn new_brief(&self, room: &Room, brief: &str) {
        self.hub
            .update_room(
                room.id.clone(),
                RoomPatch {
                    brief: Some(brief.into()),
                    settings: None,
                },
            )
            .await
            .unwrap();
    }

    async fn add(&self, room: &Room, name: &str) {
        self.hub
            .add_member(room.id.clone(), plain(name))
            .await
            .unwrap();
    }

    async fn edit(&self, room: &Room, name: &str, change: impl FnOnce(&mut AgentSettings)) {
        let member = self.member(room, name).await;
        let mut settings = settings_of(&member);
        change(&mut settings);
        self.hub.edit_member(member.id, settings).await.unwrap();
    }

    async fn compact(&self, caller: &MemberId, target: &str) -> Result<ContextAction, HubError> {
        self.hub
            .request_compact(caller.clone(), target.to_owned())
            .await
    }
}

fn agent(name: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.into(),
        role: format!("the role of {name}"),
        provider: ProviderId::from("test-provider"),
        model: None,
        effort: None,
        prompt: format!("the prompt of {name}"),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::EditWorktree,
        context_policy: None,
        compact_threshold: None,
    }
}

fn plain(name: &str) -> NewMember {
    NewMember {
        agent: agent(name),
        catch_up: CatchUp::default(),
        adopt: None,
    }
}

fn adopting(name: &str, session: &str, cwd: &str) -> NewMember {
    NewMember {
        adopt: Some(AdoptSession {
            session_id: SessionId::from(session),
            cwd: cwd.into(),
            terminal_closed: true,
        }),
        ..plain(name)
    }
}

fn settings_of(member: &Member) -> AgentSettings {
    member.agent_settings()
}

fn room_events_of(events: &[UiEvent]) -> Vec<(i64, RoomEventKind)> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::RoomEvent(view) => Some((view.id, view.kind.clone())),
            _ => None,
        })
        .collect()
}

fn room_changes(events: &[UiEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, UiEvent::RoomChanged(_)))
        .count()
}

fn member_changes(events: &[UiEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, UiEvent::MemberChanged(_)))
        .count()
}

fn revs(roster: u32, brief: u32, prompt: u32) -> ContextRevs {
    ContextRevs {
        roster,
        brief,
        prompt,
    }
}

// ----- EditMember (section 10.1) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edit_writes_each_field_with_its_revisions_its_events_and_the_link_call() {
    let h = Harness::new().await;
    let room = h.room().await;
    let id = h.id(&room, "impl").await;
    type Change = fn(&mut AgentSettings);
    // (change, roster_rev + 1, prompt_rev + 1)
    let cases: [(&str, Change, bool, bool); 7] = [
        ("role", |s| s.role = "reviewer".into(), true, true),
        // M5 (`docs/design-m5.md`, section 12.3): a new prompt also adds 1
        // to `roster_rev`.
        ("prompt", |s| s.prompt = "new prompt".into(), true, true),
        ("model", |s| s.model = Some("a-model".into()), false, false),
        ("effort", |s| s.effort = Some(Effort::High), false, false),
        (
            "preset",
            |s| s.permission_preset = PermissionPreset::Ask,
            false,
            false,
        ),
        (
            "policy",
            |s| s.context_policy = ContextPolicy::Manual,
            false,
            false,
        ),
        ("threshold", |s| s.compact_threshold = 60, false, false),
    ];
    for (field, change, roster_up, prompt_up) in cases {
        let before = h.member(&room, "impl").await;
        let before_room = h.room_row(&room.id).await;
        let mut settings = settings_of(&before);
        change(&mut settings);
        let view = h
            .hub
            .edit_member(id.clone(), settings.clone())
            .await
            .unwrap();

        let after = h.member(&room, "impl").await;
        assert_eq!(settings_of(&after), settings, "{field}");
        assert_eq!(view.role, settings.role, "{field}");
        assert_eq!(view.model, settings.model, "{field}");
        assert_eq!(view.effort, settings.effort, "{field}");
        assert_eq!(
            view.permission_preset,
            Some(settings.permission_preset),
            "{field}"
        );
        assert_eq!(view.context_policy, settings.context_policy, "{field}");
        assert_eq!(
            view.compact_threshold, settings.compact_threshold,
            "{field}"
        );
        assert_eq!(
            after.prompt_rev,
            before.prompt_rev + u32::from(prompt_up),
            "{field}"
        );
        let after_room = h.room_row(&room.id).await;
        assert_eq!(
            after_room.roster_rev,
            before_room.roster_rev + u32::from(roster_up),
            "{field}"
        );

        let events = h.sink.take();
        assert_eq!(member_changes(&events), 1, "{field}");
        // `RoomChanged` comes for a new role only: a new prompt changes
        // `roster_rev` (M5) and no field of the room summary.
        assert_eq!(
            room_changes(&events),
            usize::from(field == "role"),
            "{field}"
        );
        let kinds: Vec<RoomEventKind> = room_events_of(&events)
            .into_iter()
            .map(|(_, kind)| kind)
            .collect();
        assert_eq!(
            kinds,
            [RoomEventKind::MemberEdited { member: id.clone() }],
            "{field}"
        );
        assert_eq!(h.link.take(), [Signal::Edited(id.clone())], "{field}");
    }
    // The room log has each event.
    let stored = h.store.room_events(&room.id, None, 100).await.unwrap();
    let edits = stored
        .iter()
        .filter(|event| matches!(event.kind, RoomEventKind::MemberEdited { .. }))
        .count();
    assert_eq!(edits, 7);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edit_with_the_same_settings_writes_nothing_and_signals_nothing() {
    let h = Harness::new().await;
    let room = h.room().await;
    let member = h.member(&room, "impl").await;
    let view = h
        .hub
        .edit_member(member.id.clone(), settings_of(&member))
        .await
        .unwrap();
    assert_eq!(view.id, member.id);
    assert!(h.sink.take().is_empty());
    assert!(h.link.take().is_empty());
    assert_eq!(h.member(&room, "impl").await.prompt_rev, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edit_is_refused_for_a_removed_member_a_human_a_closed_room_and_bad_settings() {
    let h = Harness::new().await;
    let room = h.room().await;
    let review = h.member(&room, "review").await;
    let human = h
        .store
        .members(&room.id)
        .await
        .unwrap()
        .into_iter()
        .find(|member| member.kind == MemberKind::Human)
        .unwrap();
    let mut human_settings = settings_of(&review);
    human_settings.role = "x".into();
    let error = h
        .hub
        .edit_member(human.id.clone(), human_settings)
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::MemberNotFound(_)), "{error:?}");

    let mut bad = settings_of(&review);
    bad.compact_threshold = 96;
    let error = h.hub.edit_member(review.id.clone(), bad).await.unwrap_err();
    assert!(matches!(error, HubError::InvalidSettings(_)), "{error:?}");

    // A paused room permits an edit.
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Pause)
        .await
        .unwrap();
    h.edit(&room, "impl", |s| s.prompt = "paused".into()).await;

    h.hub.remove_member(review.id.clone()).await.unwrap();
    let mut settings = settings_of(&review);
    settings.prompt = "after the remove".into();
    let error = h
        .hub
        .edit_member(review.id.clone(), settings)
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::MemberNotFound(_)), "{error:?}");

    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.sink.take();
    h.link.take();
    let member = h.member(&room, "impl").await;
    let mut settings = settings_of(&member);
    settings.prompt = "closed".into();
    let error = h.hub.edit_member(member.id, settings).await.unwrap_err();
    assert!(
        matches!(
            error,
            HubError::InvalidRoomState {
                state: RoomState::Closed
            }
        ),
        "{error:?}"
    );
    assert!(h.sink.take().is_empty());
    assert!(h.link.take().is_empty());
}

// ----- The [you] block and the revisions (sections 8.5 and 11.4) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_role_or_prompt_comes_once_in_the_you_block_and_the_role_reaches_the_others() {
    let h = Harness::new().await;
    let room = h.room().await;
    let first = h.turn(&room, "impl", "i0").await;
    assert_eq!(first.you, None);
    assert_eq!(first.roster, None);
    h.finish(&room, "impl", "i0").await;

    h.edit(&room, "impl", |s| {
        s.role = "reviewer".into();
        s.prompt = "review each change".into();
    })
    .await;
    let batch = h.turn(&room, "impl", "i1").await;
    let you = batch.you.expect("a [you] block");
    assert_eq!(you.role, "reviewer");
    assert_eq!(you.prompt, "review each change");
    assert!(batch.roster.is_some(), "the role changed the roster");
    assert_eq!(batch.brief, None);
    h.finish(&room, "impl", "i1").await;
    let seen = h.member(&room, "impl").await.seen;
    assert_eq!(seen.prompt, 1);

    // The next turn has no block: the agent got it.
    let next = h.turn(&room, "impl", "i2").await;
    assert_eq!(next.you, None);
    assert_eq!(next.roster, None);
    h.finish(&room, "impl", "i2").await;

    // The other agent sees the new role in its roster line, and gets no
    // [you] block.
    let other = h.turn(&room, "review", "r0").await;
    assert_eq!(other.you, None);
    let roster = other.roster.expect("a roster line");
    let entry = roster.iter().find(|entry| entry.name == "impl").unwrap();
    assert_eq!(entry.role, "reviewer");
    h.finish(&room, "review", "r0").await;

    // A prompt change alone gives the block. M5 (`docs/design-m5.md`,
    // section 12.3): it also changes the roster, but the reader gets its own
    // prompt only in the [you] block. Issue #428: the other agent is not the
    // moderator, so it gets the description of the entry and no prompt.
    h.edit(&room, "impl", |s| s.prompt = "only the prompt".into())
        .await;
    let batch = h.turn(&room, "impl", "i3").await;
    assert_eq!(batch.you.unwrap().prompt, "only the prompt");
    let roster = batch.roster.expect("a roster line");
    assert!(roster.iter().all(|entry| entry.prompt.is_none()));
    h.finish(&room, "impl", "i3").await;
    let other = h.turn(&room, "review", "r1").await;
    let roster = other.roster.expect("a roster line");
    let abouts: Vec<_> = roster
        .iter()
        .filter_map(|entry| Some((entry.name.as_str(), entry.about.as_deref()?)))
        .collect();
    assert_eq!(abouts, [("impl", "")]);
    assert!(roster.iter().all(|entry| entry.prompt.is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reset_seen_takes_the_smaller_value_and_the_next_batch_carries_each_part() {
    let h = Harness::new().await;
    let room = h.room().await;
    let id = h.id(&room, "impl").await;
    h.new_brief(&room, "the second brief").await;
    h.add(&room, "docs").await;
    h.edit(&room, "impl", |s| s.prompt = "new".into()).await;
    let batch = h.turn(&room, "impl", "i0").await;
    assert!(batch.roster.is_some() && batch.brief.is_some() && batch.you.is_some());
    h.finish(&room, "impl", "i0").await;
    let room_now = h.room_row(&room.id).await;
    let seen = h.member(&room, "impl").await.seen;
    assert_eq!(seen, revs(room_now.roster_rev, room_now.brief_rev, 1));

    h.sink.take();
    // A card that is newer than `seen` raises nothing.
    h.hub
        .reset_seen(id.clone(), revs(99, 99, 99))
        .await
        .unwrap();
    assert_eq!(h.member(&room, "impl").await.seen, seen);
    // The min of each part.
    h.hub
        .reset_seen(id.clone(), revs(0, seen.brief, 0))
        .await
        .unwrap();
    assert_eq!(h.member(&room, "impl").await.seen, revs(0, seen.brief, 0));
    // A reset sends no event.
    assert!(h.sink.take().is_empty());
    h.hub.reset_seen(id.clone(), revs(0, 0, 0)).await.unwrap();
    assert_eq!(h.member(&room, "impl").await.seen, revs(0, 0, 0));

    // The next delivery turn carries the roster, the brief and the [you]
    // block again: a repeat, never a loss.
    let again = h.turn(&room, "impl", "i1").await;
    assert!(again.roster.is_some());
    assert_eq!(again.brief.as_deref(), Some("the second brief"));
    assert_eq!(again.you.unwrap().prompt, "new");

    let error = h
        .hub
        .reset_seen(MemberId::from("nobody"), revs(0, 0, 0))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::MemberNotFound(_)), "{error:?}");
}

/// Section 8.5: a compaction inside a turn that carried only the roster.
/// The finish of that turn raises only the roster, so the reset of the
/// brief stays and the next turn carries the brief.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_compaction_inside_a_turn_keeps_the_reset_of_a_part_that_the_turn_did_not_carry() {
    let h = Harness::new().await;
    let room = h.room().await;
    let id = h.id(&room, "impl").await;
    // The card of the process holds the revisions of the start.
    let card = h.member(&room, "impl").await.seen;
    h.new_brief(&room, "the second brief").await;
    let batch = h.turn(&room, "impl", "i0").await;
    assert!(batch.brief.is_some());
    h.finish(&room, "impl", "i0").await;

    h.add(&room, "docs").await;
    let batch = h.turn(&room, "impl", "i1").await;
    assert!(batch.roster.is_some());
    assert_eq!(batch.brief, None, "the turn carries only the roster");
    // The compaction during the turn.
    h.hub.reset_seen(id.clone(), card).await.unwrap();
    h.finish(&room, "impl", "i1").await;

    let room_now = h.room_row(&room.id).await;
    let seen = h.member(&room, "impl").await.seen;
    assert_eq!(
        seen.roster, room_now.roster_rev,
        "the turn carried the roster"
    );
    assert_eq!(seen.brief, card.brief, "the reset of the brief stays");
    let next = h.turn(&room, "impl", "i2").await;
    assert_eq!(next.brief.as_deref(), Some("the second brief"));
    assert_eq!(next.roster, None);
}

/// Section 11.4: an agent that starts a new session gets the prompt of now
/// in its card, so `seen_at_start` sets `seen.prompt` and the first turn has
/// no [you] block.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seen_at_start_sets_the_prompt_part_for_a_new_session() {
    let h = Harness::new().await;
    let room = h.room().await;
    let review = h.id(&room, "review").await;
    // `review` has an open session row: it resumes and keeps its `seen`.
    h.store
        .supervisor()
        .open_session(
            &review,
            &SessionId::from("vendor-review"),
            SessionOrigin::Started,
            Route::Subscription,
            0,
        )
        .await
        .unwrap();
    h.edit(&room, "impl", |s| s.prompt = "p1".into()).await;
    h.edit(&room, "review", |s| s.prompt = "p1".into()).await;
    assert_eq!(h.member(&room, "impl").await.seen.prompt, 0);
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    assert_eq!(h.member(&room, "impl").await.seen.prompt, 1);
    assert_eq!(h.member(&room, "review").await.seen.prompt, 0);
    let batch = h.turn(&room, "impl", "i0").await;
    assert_eq!(batch.you, None);
    let batch = h.turn(&room, "review", "r0").await;
    assert_eq!(batch.you.unwrap().prompt, "p1");
}

// ----- RequestCompact (section 11.3) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_compact_gives_the_action_of_the_policy_and_calls_the_link() {
    let h = Harness::new().await;
    let room = h.room().await;
    let lead = h.id(&room, "lead").await;
    let implementer = h.id(&room, "impl").await;
    let moderated = ContextRequest::ByPolicy;

    assert_eq!(
        h.compact(&lead, "impl").await.unwrap(),
        ContextAction::Compact
    );
    assert_eq!(
        h.link.take(),
        [Signal::Context(
            implementer.clone(),
            moderated.clone(),
            ContextTrigger::Moderator
        )]
    );
    // A leading `@` is permitted, and the moderator can name itself: its
    // default policy is `restart`.
    assert_eq!(
        h.compact(&lead, "@lead").await.unwrap(),
        ContextAction::Restart
    );
    assert_eq!(
        h.link.take(),
        [Signal::Context(
            lead.clone(),
            moderated.clone(),
            ContextTrigger::Moderator
        )]
    );
    h.edit(&room, "impl", |s| s.context_policy = ContextPolicy::Restart)
        .await;
    h.link.take();
    assert_eq!(
        h.compact(&lead, "impl").await.unwrap(),
        ContextAction::Restart
    );
    h.link.take();
    // A second request answers the same action again: the supervisor
    // queues at most one.
    assert_eq!(
        h.compact(&lead, "impl").await.unwrap(),
        ContextAction::Restart
    );
    assert_eq!(h.link.take().len(), 1);
    // A paused room permits it.
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Pause)
        .await
        .unwrap();
    h.sink.take();
    let before = h.member(&room, "impl").await;
    assert!(h.compact(&lead, "impl").await.is_ok());
    // No event and no write.
    assert!(h.sink.take().is_empty());
    assert_eq!(h.member(&room, "impl").await, before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_compact_gives_each_error_in_order() {
    let h = Harness::new().await;
    let room = h.room().await;
    let lead = h.id(&room, "lead").await;
    let implementer = h.id(&room, "impl").await;

    // Not the moderator: also with a name that does not exist.
    let error = h.compact(&implementer, "nobody").await.unwrap_err();
    assert!(matches!(error, HubError::NotModerator), "{error:?}");

    // An unknown name, the human, and a removed agent.
    h.hub
        .remove_member(h.id(&room, "review").await)
        .await
        .unwrap();
    for name in ["nobody", "human", "review"] {
        let error = h.compact(&lead, name).await.unwrap_err();
        match error {
            HubError::UnknownMember {
                name: echoed,
                members,
            } => {
                assert_eq!(echoed, name);
                assert_eq!(members, ["impl", "lead"]);
            }
            other => panic!("{name}: {other:?}"),
        }
    }

    // The policy `manual`.
    h.edit(&room, "impl", |s| s.context_policy = ContextPolicy::Manual)
        .await;
    let error = h.compact(&lead, "impl").await.unwrap_err();
    assert!(matches!(error, HubError::ContextManual(ref name) if name == "impl"));
    assert_eq!(
        error.to_string(),
        "\"impl\" has the context policy manual; ask the human to compact it"
    );

    // A closed room, before the name check.
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.link.take();
    let error = h.compact(&lead, "nobody").await.unwrap_err();
    assert!(
        matches!(
            error,
            HubError::InvalidRoomState {
                state: RoomState::Closed
            }
        ),
        "{error:?}"
    );
    assert!(
        h.link
            .take()
            .iter()
            .all(|signal| !matches!(signal, Signal::Context(..)))
    );

    // A removed moderator is no moderator. M5 (`docs/design-m5.md`, section
    // 13.1): the hub never removes the moderator, so only the M4 hub wrote
    // such a row. The test writes it on a second connection.
    let h = Harness::new().await;
    let room = h.room().await;
    let lead = h.id(&room, "lead").await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(h.dir.path().join(DATABASE_FILE))
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
    sqlx::query("UPDATE members SET removed_at = 1 WHERE id = ?")
        .bind(lead.as_str())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let error = h.compact(&lead, "impl").await.unwrap_err();
    assert!(matches!(error, HubError::NotModerator), "{error:?}");
}

// ----- MemberEvent and MeasureCompaction (section 11.2) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn member_event_appends_only_the_four_kinds_about_the_member_itself() {
    let h = Harness::new().await;
    let room = h.room().await;
    let id = h.id(&room, "impl").await;
    let other = h.id(&room, "review").await;
    let kinds = [
        RoomEventKind::Compacted {
            member: id.clone(),
            cause: CompactionCause::Requested,
            trigger: Some(ContextTrigger::Human),
            before_tokens: Some(1000),
            after_tokens: None,
        },
        RoomEventKind::CompactionFailed {
            member: id.clone(),
            trigger: ContextTrigger::Threshold,
        },
        RoomEventKind::Restarted {
            member: id.clone(),
            reason: RestartReason::Handoff,
            trigger: Some(ContextTrigger::Moderator),
        },
        RoomEventKind::RestartFailed { member: id.clone() },
    ];
    for kind in kinds {
        let event = h.hub.member_event(id.clone(), kind.clone()).await.unwrap();
        assert_eq!(event.kind, kind);
        assert_eq!(event.room_id, room.id);
        assert_eq!(room_events_of(&h.sink.take()), [(event.id, kind)]);
    }
    for kind in [
        RoomEventKind::MemberEdited { member: id.clone() },
        RoomEventKind::BriefChanged,
        RoomEventKind::FullAutoNotice {
            members: vec![id.clone()],
        },
        RoomEventKind::RestartFailed {
            member: other.clone(),
        },
    ] {
        let error = h.hub.member_event(id.clone(), kind).await.unwrap_err();
        assert!(matches!(error, HubError::InvalidArguments(_)), "{error:?}");
    }
    assert!(h.sink.take().is_empty());
    let stored = h.store.room_events(&room.id, None, 100).await.unwrap();
    assert_eq!(
        stored
            .iter()
            .filter(|event| matches!(
                event.kind,
                RoomEventKind::Compacted { .. }
                    | RoomEventKind::CompactionFailed { .. }
                    | RoomEventKind::Restarted { .. }
                    | RoomEventKind::RestartFailed { .. }
            ))
            .count(),
        4
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn measure_compaction_emits_the_same_event_again_with_the_tokens() {
    let h = Harness::new().await;
    let room = h.room().await;
    let id = h.id(&room, "impl").await;
    // No compaction: nothing changes and nothing is emitted.
    h.hub.measure_compaction(id.clone(), 10).await.unwrap();
    assert!(h.sink.take().is_empty());

    let compacted = RoomEventKind::Compacted {
        member: id.clone(),
        cause: CompactionCause::Provider,
        trigger: None,
        before_tokens: Some(9000),
        after_tokens: None,
    };
    let event = h.hub.member_event(id.clone(), compacted).await.unwrap();
    h.sink.take();
    h.hub.measure_compaction(id.clone(), 1200).await.unwrap();
    let emitted = room_events_of(&h.sink.take());
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].0, event.id, "the same id");
    match &emitted[0].1 {
        RoomEventKind::Compacted {
            after_tokens,
            before_tokens,
            ..
        } => {
            assert_eq!(*after_tokens, Some(1200));
            assert_eq!(*before_tokens, Some(9000));
        }
        other => panic!("{other:?}"),
    }
    // A second value does not change the event.
    h.hub.measure_compaction(id.clone(), 5).await.unwrap();
    assert!(h.sink.take().is_empty());
    let error = h
        .hub
        .measure_compaction(MemberId::from("nobody"), 1)
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::MemberNotFound(_)), "{error:?}");
}

// ----- Add of an adopted session (section 9.2) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_adopted_session_joins_with_no_worktree_in_the_folder_of_the_cli() {
    let h = Harness::new().await;
    let room = h.room().await;
    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().to_str().unwrap().to_owned();
    let mut member = adopting("old", "vendor-1", &cwd);
    member.agent.permission_preset = PermissionPreset::Ask;
    let view = h.hub.add_member(room.id.clone(), member).await.unwrap();
    assert_eq!(view.cwd.as_deref(), Some(cwd.as_str()));
    assert_eq!(view.worktree_path, None);
    assert_eq!(view.branch, None);
    assert_eq!(view.permission_preset, Some(PermissionPreset::Ask));
    let row = h.member(&room, "old").await;
    assert_eq!(row.adopt_session, Some(SessionId::from("vendor-1")));
    assert_eq!(row.cwd.as_deref(), Some(cwd.as_str()));
    let joined: Vec<RoomEventKind> = room_events_of(&h.sink.take())
        .into_iter()
        .map(|(_, kind)| kind)
        .collect();
    assert!(
        joined.contains(&RoomEventKind::MemberJoined {
            member: row.id.clone(),
            catch_up: ai_chatrooms::model::CatchUpKind::None,
            adopted: true,
        }),
        "{joined:?}"
    );
    assert!(h.link.take().contains(&Signal::Added(row.id.clone())));

    // A member with no adopt keeps `adopted: false`.
    h.add(&room, "fresh").await;
    let fresh = h.id(&room, "fresh").await;
    let joined: Vec<RoomEventKind> = room_events_of(&h.sink.take())
        .into_iter()
        .map(|(_, kind)| kind)
        .collect();
    assert!(joined.contains(&RoomEventKind::MemberJoined {
        member: fresh,
        catch_up: ai_chatrooms::model::CatchUpKind::None,
        adopted: false,
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_that_a_member_uses_is_refused_with_session_in_use() {
    let h = Harness::new().await;
    let room = h.room().await;
    let cwd = h.repo();
    // An active member that adopts the ID, with no session row yet.
    h.hub
        .add_member(room.id.clone(), adopting("first", "vendor-1", &cwd))
        .await
        .unwrap();
    let error = h
        .hub
        .add_member(room.id.clone(), adopting("second", "vendor-1", &cwd))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::SessionInUse), "{error:?}");
    assert_eq!(
        error.to_string(),
        "the app already uses this session; choose another session"
    );

    // A session row of another member, also an ended one, also in another
    // room.
    let implementer = h.id(&room, "impl").await;
    let sessions = h.store.supervisor();
    let row = sessions
        .open_session(
            &implementer,
            &SessionId::from("vendor-2"),
            SessionOrigin::Started,
            Route::Subscription,
            0,
        )
        .await
        .unwrap();
    let error = h
        .hub
        .add_member(room.id.clone(), adopting("third", "vendor-2", &cwd))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::SessionInUse), "{error:?}");
    sessions.end_session(&row).await.unwrap();
    let error = h
        .hub
        .add_member(room.id.clone(), adopting("third", "vendor-2", &cwd))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::SessionInUse), "{error:?}");

    // The adopter is removed and never wrote a session row: the ID is free.
    h.hub
        .remove_member(h.id(&room, "first").await)
        .await
        .unwrap();
    h.hub
        .add_member(room.id.clone(), adopting("fourth", "vendor-1", &cwd))
        .await
        .unwrap();
    // A refused add takes no name.
    h.hub
        .add_member(room.id.clone(), adopting("second", "vendor-3", &cwd))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_adopted_session_needs_the_confirmation_and_no_worktree() {
    let h = Harness::new().await;
    let room = h.room().await;
    let cwd = h.repo();
    let mut open = adopting("old", "vendor-1", &cwd);
    open.adopt.as_mut().unwrap().terminal_closed = false;
    let error = h.hub.add_member(room.id.clone(), open).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "confirm that the session is closed in the terminal"
    );
    let mut tree = adopting("old", "vendor-1", &cwd);
    tree.agent.worktree = true;
    let error = h.hub.add_member(room.id.clone(), tree).await.unwrap_err();
    assert!(matches!(error, HubError::InvalidRoom(_)), "{error:?}");
    assert!(h.link.take().is_empty());
}

// ----- The command `add_member` with an adopted session -----

/// A core with the real hub and a supervisor that answers each
/// `DescribeSession` with a session in `cwd`.
async fn core_with_sessions(h: &Harness, cwd: String) -> Core {
    let (supervisors, mut rx) = supervisor_channel();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            if let SupervisorCommand::DescribeSession { id, reply, .. } = command {
                let answer = if id.as_str() == "unknown" {
                    Err(SupervisorError::NotImplemented)
                } else {
                    Ok(SessionOption {
                        id,
                        first_prompt: "fix the build".into(),
                        cwd: cwd.clone(),
                        last_active: 1,
                    })
                };
                let _ = reply.send(answer);
            }
        }
    });
    let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let (factory, _control) = FakeProvider::new("test-provider");
    let factories: Vec<Arc<dyn DriverFactory>> = vec![factory];
    let options =
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from("test-provider")]);
    let providers = ProviderService::start_with(
        factories,
        h.store.clone(),
        Arc::clone(&events),
        ai_chatrooms::process::ProcessManager::without_watchdog(h.store.process_log()),
        options,
    )
    .await;
    let parts = CoreParts::new(
        "AI Chatrooms test",
        "0.0.0",
        h.store.clone(),
        h.hub.clone(),
        supervisors,
        providers,
        events,
    );
    Core::from_parts(parts)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_command_refuses_a_folder_that_differs_from_the_cli_or_does_not_exist() {
    let h = Harness::new().await;
    let room = h.room().await;
    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().to_str().unwrap().to_owned();
    let core = core_with_sessions(&h, cwd.clone()).await;

    // Another folder than the one of the CLI.
    let error = add_member_with(
        &core,
        room.id.clone(),
        adopting("old", "vendor-1", &h.repo()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(
        error.message,
        "the session works in another folder now; select the session again"
    );
    // An error of the supervisor keeps its kind.
    let error = add_member_with(&core, room.id.clone(), adopting("old", "unknown", &cwd))
        .await
        .unwrap_err();
    assert_ne!(error.kind, ErrorKind::Invalid);
    assert!(h.link.take().is_empty(), "the hub got no add");

    // The folder of the CLI.
    let view = add_member_with(&core, room.id.clone(), adopting("old", "vendor-1", &cwd))
        .await
        .unwrap();
    assert_eq!(view.cwd.as_deref(), Some(cwd.as_str()));

    // A folder that does not exist any more.
    drop(folder);
    let error = add_member_with(&core, room.id.clone(), adopting("gone", "vendor-2", &cwd))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(
        error.message,
        "the folder of the session does not exist; select another session"
    );
}
