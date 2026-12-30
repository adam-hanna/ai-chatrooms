//! Adoption, the session list, Edit and Start fresh with the real core
//! (issue #280; `docs/design-m3.md`, sections 6.1, 6.5, 9 and 10.1; PRD F3,
//! 8.2, 8.6, 11.6).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with `FakeProvider` agents, and drives it only through the
//! functions behind the Tauri commands. It reads the events of a sink, the
//! calls of the fakes and the rows of the store. No test runs a real CLI,
//! and no test sleeps: each wait is for an event or a row, and the gates of
//! `FakeControl` hold a turn.
//!
//! The rows of the machine (sections 9.4 and 10.1) have their unit tests in
//! `supervisor/machine/session.rs`.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    add_member_with, create_room_with, describe_session_with, edit_member_with,
    get_member_settings_with, get_room_with, list_sessions_with, post_message_with,
    remove_member_with, retry_member_with, start_fresh_with,
};
use ai_chatrooms::drivers::fake::{
    FAKE_MODEL, FakeCall, FakeControl, FakeFailure, FakeProvider, FakeResume, FakeScript, FakeStep,
    FakeTurn,
};
use ai_chatrooms::drivers::{DriverFactory, SessionSummary};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    AdoptSession, AgentSettings, CatchUp, CatchUpKind, DeliveryState, Effort, MemberErrorKind,
    MemberId, MemberState, MessageDraft, NewAgent, NewMember, NewRoom, PermissionPreset,
    ProviderId, RestartReason, RoomEventKind, RoomId, RoomSettings, SessionId, SessionOrigin,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::supervisor::sessions::FIRST_PROMPT_CHARS;
use common::{Sink, WAIT, eventually};
use tempfile::TempDir;

const PROVIDER: &str = "fake";

/// The name of the moderator of each room of this file.
const MODERATOR: &str = "moderator";

/// M5 (`docs/design-m5.md`, section 13.1): the moderator of each room of
/// this file. A create needs one. The fake moderator allows each gate item.
fn moderator() -> ai_chatrooms::model::NewModerator {
    ai_chatrooms::model::NewModerator {
        name: MODERATOR.to_owned(),
        settings: ai_chatrooms::model::ModeratorSettings {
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

/// The first line of the adopted first turn (`templates/adopt_first_turn.txt`).
const ADOPT_TEXT: &str = "You are now a member of this room.";

/// The first line of the Start fresh first turn (`templates/start_fresh.txt`).
const START_FRESH_TEXT: &str = "Your earlier session was lost.";

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

/// The member ID of the driver of a session task (`supervisor/sessions.rs`).
/// The preset that the Edit form loads (`get_member_settings`): the
/// expected preset of `edit_member` (phone issue 1.3;
/// `docs/design-phone.md`, section 11.2).
async fn loaded_preset(core: &Core, member: &MemberId) -> PermissionPreset {
    get_member_settings_with(core, member.clone())
        .await
        .unwrap()
        .permission_preset
}

fn sessions_member() -> MemberId {
    MemberId::from(format!("sessions:{PROVIDER}"))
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

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            fake,
            provider,
        }
    }

    fn repo_text(&self) -> String {
        self.repo.to_string_lossy().into_owned()
    }

    async fn start(&self) -> Core {
        start_core(&self.data, &self.sink, &self.fake, &self.provider).await
    }

    fn script(&self, name: &str, script: FakeScript) {
        self.fake.script_for_text(&prompt_of(name), script);
    }

    /// The calls of the session tasks take these steps.
    fn script_sessions(&self, calls: Vec<FakeStep>) {
        self.fake.script(
            &sessions_member(),
            FakeScript {
                calls,
                ..FakeScript::default()
            },
        );
    }

    async fn room(
        &self,
        core: &Core,
        agents: Vec<NewAgent>,
    ) -> (RoomId, HashMap<String, MemberId>) {
        let names: Vec<String> = agents.iter().map(|agent| agent.name.clone()).collect();
        let spec = NewRoom {
            full_auto: false,
            name: "sessions".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: self.repo_text(),
            agents,
            base_branch: None,
            settings: RoomSettings::default(),
            moderator: Some(moderator()),
        };
        let snapshot = create_room_with(core, spec).await.unwrap();
        let ids: HashMap<String, MemberId> = snapshot
            .members
            .iter()
            .map(|member| (member.name.clone(), member.id.clone()))
            .collect();
        let room = snapshot.room.id;
        for name in &names {
            wait_state(&self.sink, core, &room, name, MemberState::Idle).await;
        }
        (room, ids)
    }
}

fn agent(name: &str) -> NewAgent {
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
        permission_preset: PermissionPreset::EditWorktree,
        context_policy: None,
        compact_threshold: None,
    }
}

/// The settings of `agent(name)` as the Edit dialog sends them.
fn settings_of(name: &str) -> AgentSettings {
    AgentSettings {
        role: format!("the {name}"),
        prompt: prompt_of(name),
        ..AgentSettings::default()
    }
}

async fn start_core(
    data: &Path,
    sink: &Arc<Sink>,
    fake: &FakeControl,
    provider: &Arc<FakeProvider>,
) -> Core {
    let config = CoreConfig::new(
        "test",
        "0",
        data,
        vec![provider.clone() as Arc<dyn DriverFactory>],
        sink.clone() as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(PROVIDER)]),
    );
    let core = Core::start_with(config).await.unwrap();
    fake.hold_core_token(core.weak_token());
    core
}

/// Shuts the core down in its limit, and checks that the fake left no task
/// and saw no break of the driver contract.
async fn shut_down(core: &Core, fake: &FakeControl) {
    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + std::time::Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("the shutdown returns in its limit");
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("no task of the core is left after the shutdown");
    assert_eq!(fake.live_tasks(), 0);
    assert_eq!(fake.violations(), Vec::<String>::new());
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

async fn wait_done(sink: &Sink, core: &Core, room: &RoomId, seq: i64, member: &MemberId) {
    eventually(
        sink,
        &format!("the delivery of #{seq} is done"),
        async || {
            core.store()
                .deliveries(room, seq)
                .await
                .unwrap()
                .into_iter()
                .any(|delivery| {
                    delivery.recipient == *member && delivery.state == DeliveryState::Done
                })
        },
    )
    .await;
}

/// The texts of the prompts of `member`, in order.
fn prompts(fake: &FakeControl, member: &MemberId) -> Vec<String> {
    fake.calls(member)
        .into_iter()
        .filter_map(|call| match call {
            FakeCall::Prompt(text) => Some(text),
            _ => None,
        })
        .collect()
}

async fn wait_calls(
    sink: &Sink,
    fake: &FakeControl,
    member: &MemberId,
    what: &str,
    check: impl Fn(&[FakeCall]) -> bool,
) {
    eventually(sink, what, async || check(&fake.calls(member))).await;
}

/// The open session row: its vendor ID, its origin and whether it is ready.
async fn open_session(core: &Core, member: &MemberId) -> Option<(SessionId, SessionOrigin, bool)> {
    let facts = core.store().supervisor().start_facts(member).await.unwrap();
    facts
        .open_session
        .map(|open| (open.vendor, open.origin, open.ready))
}

fn summary(id: &str, first_prompt: &str, cwd: &Path, last_active: i64) -> SessionSummary {
    SessionSummary {
        id: SessionId::from(id),
        first_prompt: first_prompt.to_owned(),
        cwd: cwd.to_path_buf(),
        last_active,
    }
}

fn adopting(name: &str, session: &str, cwd: String, count: u32) -> NewMember {
    NewMember {
        agent: agent(name),
        catch_up: if count == 0 {
            CatchUp {
                kind: CatchUpKind::None,
                count: 0,
            }
        } else {
            CatchUp {
                kind: CatchUpKind::LastMessages,
                count,
            }
        },
        adopt: Some(AdoptSession {
            session_id: SessionId::from(session),
            cwd,
            terminal_closed: true,
        }),
    }
}

fn index_of(calls: &[FakeCall], check: impl Fn(&FakeCall) -> bool) -> usize {
    calls
        .iter()
        .position(check)
        .unwrap_or_else(|| panic!("no such call in {calls:?}"))
}

// ---------------------------------------------------------------------------
// The session list (sections 6.1, 9.1)
// ---------------------------------------------------------------------------

/// The list leaves out each session that the app knows (a session row, an
/// `adopt_session` of an active member), keeps only the folder of the room,
/// and cuts the first prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_list_leaves_out_known_sessions_and_cuts_the_first_prompt() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, vec![agent("lead")]).await;
    let (known, ..) = open_session(&core, &ids["lead"]).await.unwrap();

    // A member that adopts `adopted`: its ID is known before its first
    // resume wrote a row. Its adoption turn waits.
    h.script(
        "adopter",
        FakeScript {
            turns: vec![FakeTurn::new(vec![FakeStep::Wait("adopt".to_owned())])],
            ..FakeScript::default()
        },
    );
    let long = "x".repeat(FIRST_PROMPT_CHARS + 50);
    let other = h.repo.join("other");
    h.script_sessions(vec![
        FakeStep::Describe(Ok(summary("adopted", "hello", &h.repo, 5))),
        FakeStep::Sessions(vec![
            summary(known.as_str(), "known", &h.repo, 1),
            summary("adopted", "adopted", &h.repo, 2),
            summary("free", &long, &h.repo, 3),
            summary("elsewhere", "other folder", &other, 4),
        ]),
    ]);
    add_member_with(
        &core,
        room.clone(),
        adopting("adopter", "adopted", h.repo_text(), 0),
    )
    .await
    .unwrap();

    let list = list_sessions_with(&core, room.clone(), ProviderId::from(PROVIDER))
        .await
        .unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    let free = &list[0];
    assert_eq!(free.id, SessionId::from("free"));
    assert_eq!(free.first_prompt.chars().count(), FIRST_PROMPT_CHARS);
    assert_eq!(free.cwd, h.repo_text());
    assert_eq!(free.last_active, 3);
    let listed = h.fake.calls(&sessions_member());
    assert!(listed.contains(&FakeCall::ListSessions(h.repo.clone())));
    assert!(
        listed.contains(&FakeCall::Shutdown),
        "the task shuts its driver down: {listed:?}"
    );

    h.fake.release("adopt");
    shut_down(&core, &h.fake).await;
}

/// `describe_session` gives one session by its ID; an unknown ID gives a
/// fixed text with no ID.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn describe_session_gives_one_session_or_a_fixed_error() {
    let h = Harness::new();
    let elsewhere = h.repo.join("elsewhere");
    h.script_sessions(vec![
        FakeStep::Describe(Ok(summary("pasted", "the first prompt", &elsewhere, 9))),
        FakeStep::Describe(Err(FakeFailure::UnknownSession)),
    ]);
    let core = h.start().await;
    let option =
        describe_session_with(&core, ProviderId::from(PROVIDER), SessionId::from("pasted"))
            .await
            .unwrap();
    assert_eq!(option.id, SessionId::from("pasted"));
    assert_eq!(option.first_prompt, "the first prompt");
    assert_eq!(option.cwd, elsewhere.to_string_lossy());
    assert_eq!(option.last_active, 9);

    let error = describe_session_with(
        &core,
        ProviderId::from(PROVIDER),
        SessionId::from("missing-id"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(!error.message.contains("missing-id"), "{error:?}");
    shut_down(&core, &h.fake).await;
}

// ---------------------------------------------------------------------------
// Adoption (sections 6.5, 9.3)
// ---------------------------------------------------------------------------

/// The adopted member resumes the session of the CLI, and its first turn
/// holds the instructions and the catch-up. The row is ready after the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_adopt_sends_the_adopt_first_turn_with_the_instructions_and_the_catch_up() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, _) = h.room(&core, vec![agent("lead")]).await;
    post(&core, &room, "lead", "the first task body").await;
    post(&core, &room, "lead", "the second task body").await;

    h.script_sessions(vec![FakeStep::Describe(Ok(summary(
        "vendor-adopt",
        "hello",
        &h.repo,
        5,
    )))]);
    let view = add_member_with(
        &core,
        room.clone(),
        adopting("adopter", "vendor-adopt", h.repo_text(), 5),
    )
    .await
    .unwrap();
    let member = view.id;
    wait_state(&h.sink, &core, &room, "adopter", MemberState::Idle).await;
    eventually(&h.sink, "the adopted row is ready", async || {
        open_session(&core, &member).await
            == Some((
                SessionId::from("vendor-adopt"),
                SessionOrigin::Adopted,
                true,
            ))
    })
    .await;

    let calls = h.fake.calls(&member);
    assert_eq!(
        calls.first(),
        Some(&FakeCall::Resume(SessionId::from("vendor-adopt"))),
        "{calls:?}"
    );
    assert!(!calls.contains(&FakeCall::Start), "{calls:?}");
    let texts = prompts(&h.fake, &member);
    let text = &texts[0];
    assert!(text.contains(ADOPT_TEXT), "{text}");
    assert!(text.contains(&prompt_of("adopter")), "{text}");
    assert!(text.contains("The brief."), "{text}");
    assert!(text.contains("the first task body"), "{text}");
    assert!(text.contains("the second task body"), "{text}");
    // The adopted member works in the folder of the session.
    let launches = h.fake.launches(&member);
    assert_eq!(launches[0].cwd, h.repo);
    shut_down(&core, &h.fake).await;
}

/// A crash of the core during the adoption turn: the next start resumes the
/// session and sends the adopt first turn again (section 6.5, PRD 8.2 step
/// 3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_in_the_adoption_turn_sends_it_again() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, _) = h.room(&core, vec![agent("lead")]).await;
    h.script(
        "adopter",
        FakeScript {
            turns: vec![FakeTurn::new(vec![FakeStep::Wait("adopt".to_owned())])],
            ..FakeScript::default()
        },
    );
    h.script_sessions(vec![FakeStep::Describe(Ok(summary(
        "vendor-crash",
        "hello",
        &h.repo,
        5,
    )))]);
    let member = add_member_with(
        &core,
        room.clone(),
        adopting("adopter", "vendor-crash", h.repo_text(), 0),
    )
    .await
    .unwrap()
    .id;
    wait_calls(
        &h.sink,
        &h.fake,
        &member,
        "the adoption turn runs",
        |calls| {
            calls
                .iter()
                .any(|call| matches!(call, FakeCall::Prompt(text) if text.contains(ADOPT_TEXT)))
        },
    )
    .await;
    eventually(&h.sink, "the adopted row is open", async || {
        open_session(&core, &member).await
            == Some((
                SessionId::from("vendor-crash"),
                SessionOrigin::Adopted,
                false,
            ))
    })
    .await;
    shut_down(&core, &h.fake).await;

    // A new core on the same data: the row is not ready.
    let (provider, fake) = FakeProvider::new(PROVIDER);
    let sink = Arc::new(Sink::default());
    let core = start_core(&h.data, &sink, &fake, &provider).await;
    wait_state(&sink, &core, &room, "adopter", MemberState::Idle).await;
    eventually(&sink, "the adopted row is ready", async || {
        open_session(&core, &member).await
            == Some((
                SessionId::from("vendor-crash"),
                SessionOrigin::Adopted,
                true,
            ))
    })
    .await;
    let calls = fake.calls(&member);
    assert_eq!(
        calls.first(),
        Some(&FakeCall::Resume(SessionId::from("vendor-crash"))),
        "{calls:?}"
    );
    let texts = prompts(&fake, &member);
    assert!(texts[0].contains(ADOPT_TEXT), "{texts:?}");
    shut_down(&core, &fake).await;
}

/// The error kind of the member `name`.
async fn error_kind_of(core: &Core, room: &RoomId, name: &str) -> Option<MemberErrorKind> {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .and_then(|member| member.error)
        .map(|error| error.kind)
}

/// The count of `resume` and `start` calls of `member`.
fn launches_of(fake: &FakeControl, member: &MemberId) -> (usize, usize) {
    let calls = fake.calls(member);
    (
        calls
            .iter()
            .filter(|call| matches!(call, FakeCall::Resume(_)))
            .count(),
        calls
            .iter()
            .filter(|call| matches!(call, FakeCall::Start))
            .count(),
    )
}

/// #308: another process of the CLI holds the session to adopt. The member
/// goes to `error` (`SessionBusy`) after one resume, with no automatic
/// restart and no new session. The adopted ID stays reserved. Retry resumes
/// the same session when the other process let it go, and the adoption turn
/// runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_session_to_adopt_waits_in_error_and_retry_adopts_it() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, _) = h.room(&core, vec![agent("lead")]).await;
    h.script(
        "adopter",
        FakeScript {
            resumes: vec![FakeResume::SessionBusy],
            ..FakeScript::default()
        },
    );
    h.script_sessions(vec![
        FakeStep::Describe(Ok(summary("vendor-busy", "hello", &h.repo, 5))),
        FakeStep::Describe(Ok(summary("vendor-busy", "hello", &h.repo, 5))),
    ]);
    let member = add_member_with(
        &core,
        room.clone(),
        adopting("adopter", "vendor-busy", h.repo_text(), 0),
    )
    .await
    .unwrap()
    .id;
    wait_state(&h.sink, &core, &room, "adopter", MemberState::Error).await;
    assert_eq!(
        error_kind_of(&core, &room, "adopter").await,
        Some(MemberErrorKind::SessionBusy)
    );
    assert_eq!(launches_of(&h.fake, &member), (1, 0));
    assert_eq!(open_session(&core, &member).await, None);
    // A message to the member in `error` waits: its delivery stays
    // `pending` with no attempt counted.
    let seq = post(&core, &room, "adopter", "the task that waits").await;

    // The member in `error` keeps the ID: a second adopt of it fails.
    let error = add_member_with(
        &core,
        room.clone(),
        adopting("second", "vendor-busy", h.repo_text(), 0),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
    // No automatic restart ran in the meantime.
    assert_eq!(launches_of(&h.fake, &member), (1, 0));
    let waiting: Vec<_> = core
        .store()
        .deliveries(&room, seq)
        .await
        .unwrap()
        .into_iter()
        .filter(|delivery| delivery.recipient == member)
        .map(|delivery| (delivery.state, delivery.attempts))
        .collect();
    assert_eq!(waiting, vec![(DeliveryState::Pending, 0)]);

    // The other process let go: Retry adopts the same session.
    retry_member_with(&core, member.clone()).await.unwrap();
    wait_state(&h.sink, &core, &room, "adopter", MemberState::Idle).await;
    eventually(&h.sink, "the adopted row is ready", async || {
        open_session(&core, &member).await
            == Some((SessionId::from("vendor-busy"), SessionOrigin::Adopted, true))
    })
    .await;
    assert_eq!(launches_of(&h.fake, &member), (2, 0));
    let calls = h.fake.calls(&member);
    assert!(
        calls
            .iter()
            .all(|call| !matches!(call, FakeCall::Resume(id) if id.as_str() != "vendor-busy")),
        "{calls:?}"
    );
    let texts = prompts(&h.fake, &member);
    assert!(texts[0].contains(ADOPT_TEXT), "{texts:?}");
    // The message that waited reaches the member after the Retry.
    wait_done(&h.sink, &core, &room, seq, &member).await;
    shut_down(&core, &h.fake).await;
}

/// #308: a remove of the member that waits in `error` (`SessionBusy`) frees
/// the adopted ID: it wrote no session row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remove_of_a_busy_adopter_frees_the_session_id() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, _) = h.room(&core, vec![agent("lead")]).await;
    h.script(
        "adopter",
        FakeScript {
            resume: FakeResume::SessionBusy,
            ..FakeScript::default()
        },
    );
    h.script_sessions(vec![
        FakeStep::Describe(Ok(summary("vendor-free", "hello", &h.repo, 5))),
        FakeStep::Describe(Ok(summary("vendor-free", "hello", &h.repo, 5))),
    ]);
    let member = add_member_with(
        &core,
        room.clone(),
        adopting("adopter", "vendor-free", h.repo_text(), 0),
    )
    .await
    .unwrap()
    .id;
    wait_state(&h.sink, &core, &room, "adopter", MemberState::Error).await;
    assert_eq!(
        error_kind_of(&core, &room, "adopter").await,
        Some(MemberErrorKind::SessionBusy)
    );

    remove_member_with(&core, member.clone()).await.unwrap();
    let next = add_member_with(
        &core,
        room.clone(),
        adopting("next", "vendor-free", h.repo_text(), 0),
    )
    .await
    .unwrap()
    .id;
    wait_state(&h.sink, &core, &room, "next", MemberState::Idle).await;
    eventually(
        &h.sink,
        "the adopted row of the next member is ready",
        async || {
            open_session(&core, &next).await
                == Some((SessionId::from("vendor-free"), SessionOrigin::Adopted, true))
        },
    )
    .await;
    assert_eq!(launches_of(&h.fake, &member), (1, 0));
    shut_down(&core, &h.fake).await;
}

// ---------------------------------------------------------------------------
// Edit (section 10.1)
// ---------------------------------------------------------------------------

/// The model, the effort and the preset reach the driver before the next
/// prompt, with no new process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edit_applies_the_model_the_effort_and_the_preset_before_the_next_prompt() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, vec![agent("worker")]).await;
    let member = ids["worker"].clone();
    let settings = AgentSettings {
        model: Some(FAKE_MODEL.to_owned()),
        effort: Some(Effort::Low),
        permission_preset: PermissionPreset::FullAuto,
        ..settings_of("worker")
    };
    let expected = loaded_preset(&core, &member).await;
    edit_member_with(&core, member.clone(), settings, expected)
        .await
        .unwrap();
    let seq = post(&core, &room, "worker", "the task after the edit").await;
    wait_done(&h.sink, &core, &room, seq, &member).await;

    let calls = h.fake.calls(&member);
    let set_model = index_of(&calls, |call| {
        *call == FakeCall::SetModel(Some(FAKE_MODEL.to_owned()), Some(Effort::Low))
    });
    let set_preset = index_of(&calls, |call| {
        *call == FakeCall::SetPermissionPreset(PermissionPreset::FullAuto)
    });
    let prompt = index_of(
        &calls,
        |call| matches!(call, FakeCall::Prompt(text) if text.contains("the task after the edit")),
    );
    assert!(set_model < set_preset && set_preset < prompt, "{calls:?}");
    // No new process: one start, no resume.
    assert_eq!(h.fake.launches(&member).len(), 1, "{calls:?}");
    shut_down(&core, &h.fake).await;
}

/// `set_model` to the default of the CLI with `RestartNeeded`, and a preset
/// with `RestartNeeded`: the member resumes the same session with the new
/// settings (the reload of section 6.4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_needed_resumes_the_same_session_with_the_new_settings() {
    let h = Harness::new();
    h.script(
        "model",
        FakeScript {
            calls: vec![FakeStep::SetModelResult(Err(FakeFailure::RestartNeeded))],
            ..FakeScript::default()
        },
    );
    h.script(
        "preset",
        FakeScript {
            calls: vec![FakeStep::SetPresetResult(Err(FakeFailure::RestartNeeded))],
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let with_model = NewAgent {
        model: Some(FAKE_MODEL.to_owned()),
        ..agent("model")
    };
    let (room, ids) = h.room(&core, vec![with_model, agent("preset")]).await;

    // The model goes back to the default of the CLI.
    let model = ids["model"].clone();
    let (vendor, ..) = open_session(&core, &model).await.unwrap();
    let expected = loaded_preset(&core, &model).await;
    edit_member_with(&core, model.clone(), settings_of("model"), expected)
        .await
        .unwrap();
    // The fake writes the launch after it records the call: wait for the
    // launch.
    eventually(&h.sink, "the model member resumes", async || {
        h.fake.launches(&model).len() == 2
    })
    .await;
    assert!(
        h.fake
            .calls(&model)
            .contains(&FakeCall::Resume(vendor.clone()))
    );
    let calls = h.fake.calls(&model);
    assert!(calls.contains(&FakeCall::SetModel(None, None)), "{calls:?}");
    let launches = h.fake.launches(&model);
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[0].model.as_deref(), Some(FAKE_MODEL));
    assert_eq!(launches[1].model, None);

    // The preset changes to Full auto.
    let preset = ids["preset"].clone();
    let (vendor, ..) = open_session(&core, &preset).await.unwrap();
    let settings = AgentSettings {
        permission_preset: PermissionPreset::FullAuto,
        ..settings_of("preset")
    };
    let expected = loaded_preset(&core, &preset).await;
    edit_member_with(&core, preset.clone(), settings, expected)
        .await
        .unwrap();
    // The fake writes the launch after it records the call: wait for the
    // launch.
    eventually(&h.sink, "the preset member resumes", async || {
        h.fake.launches(&preset).len() == 2
    })
    .await;
    assert!(
        h.fake
            .calls(&preset)
            .contains(&FakeCall::Resume(vendor.clone()))
    );
    let launches = h.fake.launches(&preset);
    assert_eq!(launches.len(), 2);
    assert_eq!(
        launches[0].permission_preset,
        PermissionPreset::EditWorktree
    );
    assert_eq!(launches[1].permission_preset, PermissionPreset::FullAuto);

    // Both work on in the same session: a message after the reload
    // reaches each one.
    for name in ["model", "preset"] {
        wait_state(&h.sink, &core, &room, name, MemberState::Idle).await;
        let seq = post(&core, &room, name, &format!("work for {name}")).await;
        wait_done(&h.sink, &core, &room, seq, &ids[name]).await;
        let calls = h.fake.calls(&ids[name]);
        assert_eq!(
            calls
                .iter()
                .filter(|call| **call == FakeCall::Start)
                .count(),
            1,
            "{calls:?}"
        );
    }
    shut_down(&core, &h.fake).await;
}

// ---------------------------------------------------------------------------
// Start fresh (section 9.4)
// ---------------------------------------------------------------------------

/// Start fresh ends the session, starts a new one whose first turn holds
/// the last messages, and adds the room event `Restarted { StartFresh }`.
/// Outside `error` it is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_fresh_ends_the_session_and_sends_the_start_fresh_first_turn() {
    let h = Harness::new();
    // The first delivery turn exits, and the automatic resume fails: the
    // member goes to `error`.
    h.script(
        "worker",
        FakeScript {
            turns: vec![FakeTurn::new(vec![FakeStep::Exit(Some(1))])],
            resumes: vec![FakeResume::Fail],
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, vec![agent("worker")]).await;
    let member = ids["worker"].clone();
    let (old, ..) = open_session(&core, &member).await.unwrap();

    let refused = start_fresh_with(&core, member.clone()).await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Invalid);

    let seq = post(&core, &room, "worker", "the lost task body").await;
    wait_state(&h.sink, &core, &room, "worker", MemberState::Error).await;

    start_fresh_with(&core, member.clone()).await.unwrap();
    wait_done(&h.sink, &core, &room, seq, &member).await;
    eventually(&h.sink, "the new row is ready", async || {
        matches!(
            open_session(&core, &member).await,
            Some((vendor, SessionOrigin::Restarted, true)) if vendor != old
        )
    })
    .await;

    let calls = h.fake.calls(&member);
    let starts = calls
        .iter()
        .filter(|call| **call == FakeCall::Start)
        .count();
    assert_eq!(starts, 2, "{calls:?}");
    let texts = prompts(&h.fake, &member);
    let at = texts
        .iter()
        .position(|text| text.contains(START_FRESH_TEXT))
        .unwrap_or_else(|| panic!("no Start fresh first turn in {texts:?}"));
    // M5 (`docs/design-m5.md`, section 7.4): the catch-up of the first turn
    // leaves out a message that is a `pending` delivery of the reader. The
    // lost task comes once, as the delivery of the next turn.
    assert!(!texts[at].contains("the lost task body"), "{}", texts[at]);
    assert!(
        texts[at + 1..]
            .iter()
            .any(|text| text.contains("the lost task body")),
        "{texts:?}"
    );

    eventually(&h.sink, "the room event Restarted", async || {
        h.sink.events().iter().any(|event| {
            matches!(
                event,
                UiEvent::RoomEvent(view) if matches!(
                    &view.kind,
                    RoomEventKind::Restarted { member: about, reason: RestartReason::StartFresh, .. }
                        if *about == member
                )
            )
        })
    })
    .await;
    shut_down(&core, &h.fake).await;
}

/// Review round 2 of PR #299: an Edit and a message at the same time. Each
/// prompt that the driver gets after the Edit command returned comes after
/// the new preset (design-m3 10.1). Both orders, several rounds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_prompt_after_the_edit_returned_has_the_old_preset() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, vec![agent("worker")]).await;
    let member = ids["worker"].clone();
    for round in 0..16 {
        let preset = if round % 2 == 0 {
            PermissionPreset::Ask
        } else {
            PermissionPreset::EditWorktree
        };
        let before = h.fake.calls(&member).len();
        let settings = AgentSettings {
            permission_preset: preset,
            ..settings_of("worker")
        };
        let body = format!("the task of round {round}");
        let expected = loaded_preset(&core, &member).await;
        let edit = async {
            edit_member_with(&core, member.clone(), settings, expected)
                .await
                .unwrap();
            // The count of calls when the command returned.
            h.fake.calls(&member).len()
        };
        let post = post(&core, &room, "worker", &body);
        let (returned_at, seq) = if round % 4 < 2 {
            tokio::join!(edit, post)
        } else {
            let (seq, returned_at) = tokio::join!(post, edit);
            (returned_at, seq)
        };
        wait_done(&h.sink, &core, &room, seq, &member).await;
        wait_calls(
            &h.sink,
            &h.fake,
            &member,
            "the preset is applied",
            |calls| calls[before..].contains(&FakeCall::SetPermissionPreset(preset)),
        )
        .await;
        let calls = h.fake.calls(&member);
        let applied = before
            + calls[before..]
                .iter()
                .position(|call| *call == FakeCall::SetPermissionPreset(preset))
                .unwrap_or_else(|| panic!("no preset call in {calls:?}"));
        for (index, call) in calls.iter().enumerate().skip(returned_at) {
            if matches!(call, FakeCall::Prompt(_)) {
                assert!(
                    index > applied,
                    "round {round}: a prompt after the Edit returned came before the new preset: {:?}",
                    &calls[before..]
                );
            }
        }
    }
    shut_down(&core, &h.fake).await;
}
