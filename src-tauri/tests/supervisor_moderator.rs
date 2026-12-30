//! The launch of the moderator and the deny of its requests, with the real
//! core (issue #387; `docs/design-m5.md`, sections 10.1 and 10.2):
//!
//! - A member with `is_moderator` starts and
//!   resumes in `<scratch folder of the member>/moderator`, on the preset
//!   Ask, with the trust `NoRepository` (not trusted, and no note about the
//!   files of a repository), and with no worktree step. The rule reads only
//!   `is_moderator`: also a row with a `cwd`, a `worktree_path` and a trusted
//!   repository launches so.
//! - Each permission request of the moderator gets `Deny` with the reason at
//!   once: no tray row, no state `needs_approval`, and a stored "Always
//!   allow" rule with the key of the request changes nothing.
//! - The replace at the supervisor, with rows that the test writes (the
//!   `SetModerator` of the hub is issue 3.1), and the crash table of 10.2.
//! - The card of each launch reads the room and the members again (section
//!   12.3; the P1 of the review of PR #405): after Start fresh and after a
//!   restart with handoff, the card of the new session has the new prompt of
//!   another agent and the prompt of an agent that joined later.
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with two `FakeProvider` providers. No test runs a real CLI
//! and no test sleeps. The order of the request checks has its unit tests
//! in `supervisor/machine/approval.rs`.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    add_member_with, create_room_with, delete_room_with, edit_member_with,
    get_member_settings_with, get_room_with, list_approvals_with, post_message_with,
    restart_member_with, retry_member_with, set_moderator_with, set_room_state_with,
    start_fresh_with, stop_turn_with,
};
use ai_chatrooms::drivers::fake::{
    FakeCall, FakeControl, FakeProvider, FakeResume, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{
    BusUrl, Capabilities, Decision, DriverFactory, LaunchConfig, PermissionRequest, ShellRequest,
};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::SupervisorLink;
use ai_chatrooms::model::{
    ApprovalState, CatchUp, DeliveryState, MemberId, MemberState, MessageDraft, ModeratorSettings,
    NewAgent, NewApproval, NewMember, NewModerator, NewRoom, NewRule, PermissionId,
    PermissionPreset, ProviderId, RepoTrust, RoomAction, RoomId, RoomSettings, TurnEventKind,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR};
use ai_chatrooms::store::DATABASE_FILE;
use ai_chatrooms::supervisor::actor::{UPGRADE_FAILED, Workspace, moderator_temp_root};
use ai_chatrooms::supervisor::machine::approval::MODERATOR_DENY_REASON;
use ai_chatrooms::supervisor::manager::SupervisorOptions;
use ai_chatrooms::worktree::trust::trust_root;
use ai_chatrooms::worktree::{WorktreeError, WorktreePlan};
use async_trait::async_trait;
use common::{Sink, WAIT, call_over_http, eventually};
use serde_json::json;
use tempfile::TempDir;

const PROVIDER_A: &str = "fake-a";
const PROVIDER_B: &str = "fake-b";

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

// ---------------------------------------------------------------------------
// The harness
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

struct Harness {
    _dir: TempDir,
    data: PathBuf,
    repo: PathBuf,
    sink: Arc<Sink>,
    a: FakeControl,
    provider_a: Arc<FakeProvider>,
    b: FakeControl,
    provider_b: Arc<FakeProvider>,
    workspace: Arc<RecordingWorkspace>,
}

impl Harness {
    fn new() -> Self {
        Self::with_data(false)
    }

    /// `in_repo`: the data directory is inside the repository of the room,
    /// as `.dev-data/` of a debug build is inside the repository of the app.
    fn with_data(in_repo: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let real = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
        let repo = real.join("repo");
        let data = if in_repo {
            repo.join(".dev-data")
        } else {
            real.join("data")
        };
        std::fs::create_dir_all(&data).unwrap();
        // A repository: its root is the folder with `.git`.
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let (provider_a, a) = FakeProvider::new(PROVIDER_A);
        let (provider_b, b) = FakeProvider::new(PROVIDER_B);
        for fake in [&a, &b] {
            fake.set_capabilities(Capabilities {
                resume: true,
                compact: true,
                compact_keep: true,
                reports_context_usage: true,
                permission_requests: true,
                interrupt: true,
                ..Capabilities::default()
            });
        }
        Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            a,
            provider_a,
            b,
            provider_b,
            workspace: Arc::new(RecordingWorkspace::default()),
        }
    }

    /// The core with the two fake providers.
    async fn start(&self) -> Core {
        let options = SupervisorOptions {
            workspace: Some(self.workspace.clone() as Arc<dyn Workspace>),
            ..SupervisorOptions::default()
        };
        let config = CoreConfig::new(
            "test",
            "0",
            &self.data,
            vec![
                self.provider_a.clone() as Arc<dyn DriverFactory>,
                self.provider_b.clone() as Arc<dyn DriverFactory>,
            ],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(
                BTreeMap::new(),
                &[ProviderId::from(PROVIDER_A), ProviderId::from(PROVIDER_B)],
            ),
        )
        .with_supervisor(options);
        let core = Core::start_with(config).await.unwrap();
        self.a.hold_core_token(core.weak_token());
        self.b.hold_core_token(core.weak_token());
        core
    }

    /// The user trusts the repository of the room in the app.
    async fn trust_repo(&self, core: &Core) {
        let root = trust_root(&self.repo).unwrap();
        core.store()
            .set_repo_trust(root.to_str().unwrap(), true)
            .await
            .unwrap();
    }

    /// A running room of provider A with these members, each one idle. The
    /// member `lead` is the moderator.
    async fn room(&self, core: &Core, names: &[&str]) -> (RoomId, HashMap<String, MemberId>) {
        let spec = NewRoom {
            full_auto: false,
            name: "moderated".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: names.iter().map(|name| agent(name)).collect(),
            base_branch: None,
            settings: RoomSettings::default(),
            moderator: None,
        };
        // M5 (section 13.1): a create needs `moderator` and at least one
        // other agent. The marked agent `lead` moves to `moderator`
        // (`NewRoom::upgraded`); a room with no `lead` gets the moderator
        // `lead` of provider A, and a room of `lead` only gets the idle agent
        // `helper`.
        let mut spec = spec.upgraded();
        let added_lead = spec.moderator.is_none();
        if added_lead {
            let lead = NewRoom {
                agents: vec![agent("lead")],
                ..spec.clone()
            };
            spec.moderator = lead.upgraded().moderator;
        }
        if spec.agents.is_empty() {
            spec.agents.push(agent("helper"));
        }
        let snapshot = create_room_with(core, spec).await.unwrap();
        let ids: HashMap<String, MemberId> = snapshot
            .members
            .iter()
            .map(|member| (member.name.clone(), member.id.clone()))
            .collect();
        let room = snapshot.room.id;
        for name in names {
            wait_state(&self.sink, core, &room, name, MemberState::Idle).await;
        }
        if added_lead {
            wait_state(&self.sink, core, &room, "lead", MemberState::Idle).await;
        }
        (room, ids)
    }

    /// The working directory of a moderator, in the scratch folder of the
    /// member (section 10.1).
    fn moderator_folder(&self, member: &MemberId) -> PathBuf {
        self.data
            .join(SCRATCH_DIR)
            .join(member.as_str())
            .join("moderator")
    }

    fn workspace_calls(&self) -> Vec<PathBuf> {
        self.workspace.calls.lock().unwrap().clone()
    }

    /// Shuts the core down in its limit, and checks that the fakes left no
    /// task and saw no break of the driver contract.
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

/// An agent of provider A on Full auto. `lead` is the moderator.
fn agent(name: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(PROVIDER_A),
        model: None,
        effort: None,
        prompt: prompt_of(name),
        is_moderator: name == "lead",
        worktree: false,
        permission_preset: PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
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
                .iter()
                .any(|delivery| {
                    delivery.recipient == *member && delivery.state == DeliveryState::Done
                })
        },
    )
    .await;
}

fn last_launch(fake: &FakeControl, member: &MemberId) -> LaunchConfig {
    fake.launches(member)
        .last()
        .cloned()
        .expect("a launch of the member")
}

fn last_url(fake: &FakeControl, member: &MemberId) -> BusUrl {
    last_launch(fake, member).bus_url
}

fn count(fake: &FakeControl, member: &MemberId, check: impl Fn(&FakeCall) -> bool) -> usize {
    fake.calls(member).iter().filter(|call| check(call)).count()
}

fn starts(fake: &FakeControl, member: &MemberId) -> usize {
    count(fake, member, |call| matches!(call, FakeCall::Start))
}

fn resumes(fake: &FakeControl, member: &MemberId) -> usize {
    count(fake, member, |call| matches!(call, FakeCall::Resume(_)))
}

/// The launch of section 10.1: the empty folder, Ask, and no repository.
/// Neither driver adds its note about the files of a repository.
fn assert_moderator_launch(h: &Harness, cfg: &LaunchConfig, member: &MemberId) {
    assert_eq!(cfg.cwd, h.moderator_folder(member));
    assert!(cfg.cwd.starts_with(h.data.join(SCRATCH_DIR)));
    assert!(!cfg.cwd.starts_with(&h.repo));
    assert_eq!(cfg.permission_preset, PermissionPreset::Ask);
    assert_eq!(cfg.repo_trust, RepoTrust::NoRepository);
    assert!(!cfg.repo_trust.is_trusted());
    for text in [
        ai_chatrooms::drivers::claude::launch::instructions_text(cfg),
        ai_chatrooms::drivers::codex::protocol::instructions_text(cfg),
    ] {
        assert_eq!(text, cfg.instructions, "a note was added");
    }
}

/// A connection of the test to the database of the core.
async fn db(data: &Path) -> sqlx::SqliteConnection {
    use sqlx::ConnectOptions;
    sqlx::sqlite::SqliteConnectOptions::new()
        .filename(data.join(DATABASE_FILE))
        .busy_timeout(WAIT)
        .connect()
        .await
        .unwrap()
}

async fn sql(data: &Path, statement: &'static str, member: &MemberId) {
    use sqlx::Connection;
    let mut db = db(data).await;
    sqlx::query(statement)
        .bind(member.as_str())
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
}

/// Each session row of the member: its `replace_count` and whether it is
/// open, in the order of their start.
async fn sessions(data: &Path, member: &MemberId) -> Vec<(u32, bool)> {
    use sqlx::Connection;
    let mut db = db(data).await;
    let rows: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT replace_count, ended_at FROM sessions WHERE member_id = ? \
         ORDER BY started_at, rowid",
    )
    .bind(member.as_str())
    .fetch_all(&mut db)
    .await
    .unwrap();
    db.close().await.unwrap();
    rows.into_iter()
        .map(|(count, ended)| (u32::try_from(count).unwrap(), ended.is_none()))
        .collect()
}

async fn wait_open_session(
    h: &Harness,
    core: &Core,
    room: &RoomId,
    name: &str,
    member: &MemberId,
    count: u32,
) {
    eventually(
        &h.sink,
        &format!("{name} has one open session with the count {count}"),
        async || {
            let open: Vec<u32> = sessions(&h.data, member)
                .await
                .iter()
                .filter(|(_, open)| *open)
                .map(|(count, _)| *count)
                .collect();
            open == [count] && state_of(core, room, name).await == MemberState::Idle
        },
    )
    .await;
}

/// The first `Prompt` of the member after `from` calls.
fn first_prompt_after(fake: &FakeControl, member: &MemberId, from: usize) -> String {
    fake.calls(member)[from..]
        .iter()
        .find_map(|call| match call {
            FakeCall::Prompt(text) => Some(text.clone()),
            _ => None,
        })
        .expect("a prompt")
}

fn request(id: &str, command: &str) -> PermissionRequest {
    PermissionRequest {
        id: PermissionId::from(id),
        tool: "Bash".to_owned(),
        input: json!({ "command": command }),
        key: json!({ "command": command, "tool": "Bash" }).to_string(),
        note: None,
        shell: Some(ShellRequest {
            line: Some(command.to_owned()),
            unsandboxed: false,
        }),
    }
}

/// A request that the turn waits for.
fn ask(id: &str, command: &str) -> FakeStep {
    let PermissionRequest {
        id,
        tool,
        input,
        key,
        note,
        shell,
    } = request(id, command);
    FakeStep::PermissionRequest {
        id,
        tool,
        input,
        key,
        note,
        shell,
    }
}

// ---------------------------------------------------------------------------
// The launch (section 10.1)
// ---------------------------------------------------------------------------

/// Section 10.1: the moderator starts in its empty folder, on Ask, with no
/// repository, and with no worktree step. The agent next to it launches as
/// in M4: in the repository, on its preset, trusted. After a restart of the
/// app, a row that has a `cwd` in the repository, a `worktree_path`, a branch
/// and Full auto (a moderator of an earlier version) gets the same launch:
/// from issue 3.1 the hub replaces it at the start, so it is a new session.
/// The worktree folder is not touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_moderator_starts_in_its_empty_folder_and_an_earlier_one_gets_a_new_session() {
    let h = Harness::new();
    let core = h.start().await;
    h.trust_repo(&core).await;
    let (room, ids) = h.room(&core, &["lead", "dev"]).await;
    let (lead, dev) = (ids["lead"].clone(), ids["dev"].clone());

    let cfg = last_launch(&h.a, &lead);
    assert_moderator_launch(&h, &cfg, &lead);
    let mut entries = std::fs::read_dir(&cfg.cwd).unwrap();
    assert!(entries.next().is_none(), "the folder is not empty");
    assert_eq!(starts(&h.a, &lead), 1);
    let card = &cfg.instructions;
    assert!(card.contains(&prompt_of("dev")), "{card}");

    let dev_cfg = last_launch(&h.a, &dev);
    assert_eq!(dev_cfg.cwd, h.repo);
    assert_eq!(dev_cfg.permission_preset, PermissionPreset::FullAuto);
    assert_eq!(dev_cfg.repo_trust, RepoTrust::Trusted);
    assert!(h.workspace_calls().is_empty());
    h.shut_down(&core).await;

    // A moderator row of an earlier version: a folder, a worktree with a
    // file of the user, a branch and Full auto.
    let worktree = h.repo.join(".aichatrooms/worktrees/moderated/lead");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(worktree.join("work.txt"), "the work").unwrap();
    {
        use sqlx::Connection;
        let mut db = db(&h.data).await;
        sqlx::query(
            "UPDATE members SET cwd = ?, worktree_path = ?, branch = 'aichatrooms/lead', \
             permission_preset = 'full_auto' WHERE id = ?",
        )
        .bind(worktree.to_str().unwrap())
        .bind(worktree.to_str().unwrap())
        .bind(lead.as_str())
        .execute(&mut db)
        .await
        .unwrap();
        db.close().await.unwrap();
    }
    let core = h.start().await;
    wait_state(&h.sink, &core, &room, "lead", MemberState::Idle).await;
    wait_state(&h.sink, &core, &room, "dev", MemberState::Idle).await;
    // Issue 3.1 (section 13.6): the hub replaces a moderator row with a
    // `cwd` at the start, so the actor ends the old session row and starts
    // a new session (the crash table of section 10.2), with no resume.
    assert_eq!(resumes(&h.a, &lead), 0, "the old session is not resumed");
    assert_eq!(starts(&h.a, &lead), 2, "a new session of the moderator");
    assert_moderator_launch(&h, &last_launch(&h.a, &lead), &lead);
    assert!(h.workspace_calls().is_empty(), "{:?}", h.workspace_calls());
    let names: Vec<_> = std::fs::read_dir(&worktree)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["work.txt"]);
    assert_eq!(
        std::fs::read_to_string(worktree.join("work.txt")).unwrap(),
        "the work"
    );
    h.shut_down(&core).await;
}

/// Issue 3.1 (section 13.6; review of PR #413, P2-4 and P3-7): a failed
/// upgrade of a moderator of an earlier version is visible, and its earlier
/// session never resumes. The moderator is in `error` with the text
/// [`UPGRADE_FAILED`] and launches nothing. The other agent works. Retry
/// runs the upgrade again: then the moderator starts a new session, with no
/// resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_upgrade_shows_an_error_and_never_resumes_the_earlier_session() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead", "dev"]).await;
    let (lead, dev) = (ids["lead"].clone(), ids["dev"].clone());
    assert_eq!(starts(&h.a, &lead), 1);
    h.shut_down(&core).await;

    // A moderator row of an earlier version, and a fault at the write of
    // the replace (the roster revision of the room).
    sql(
        &h.data,
        "UPDATE members SET cwd = '/earlier', worktree_path = '/earlier', \
         permission_preset = 'full_auto' WHERE id = ?1",
        &lead,
    )
    .await;
    {
        use sqlx::Connection;
        let mut db = db(&h.data).await;
        sqlx::query(
            "CREATE TRIGGER test_fault BEFORE UPDATE OF roster_rev ON rooms \
             BEGIN SELECT RAISE(ABORT, 'test fault'); END",
        )
        .execute(&mut db)
        .await
        .unwrap();
        db.close().await.unwrap();
    }
    let core = h.start().await;
    wait_state(&h.sink, &core, &room, "lead", MemberState::Error).await;
    wait_state(&h.sink, &core, &room, "dev", MemberState::Idle).await;
    let snapshot = get_room_with(&core, room.clone()).await.unwrap();
    let row = snapshot
        .members
        .iter()
        .find(|member| member.id == lead)
        .unwrap();
    assert_eq!(
        row.error.as_ref().map(|error| error.message.as_str()),
        Some(UPGRADE_FAILED)
    );
    assert_eq!(resumes(&h.a, &lead), 0, "the earlier session never resumes");
    assert_eq!(starts(&h.a, &lead), 1, "no launch while the upgrade fails");
    assert_eq!(starts(&h.a, &dev) + resumes(&h.a, &dev), 2);

    // A second Retry while the fault holds: the same error, no launch.
    let errors = || {
        h.sink
            .events()
            .iter()
            .filter(|event| {
                matches!(event, UiEvent::MemberChanged(view)
                    if view.id == lead && view.state == MemberState::Error)
            })
            .count()
    };
    let before = errors();
    retry_member_with(&core, lead.clone()).await.unwrap();
    eventually(&h.sink, "the Retry gives the error again", async || {
        errors() > before
    })
    .await;
    assert_eq!(starts(&h.a, &lead) + resumes(&h.a, &lead), 1);

    // The fault goes. Retry runs the upgrade again: a new session.
    {
        use sqlx::Connection;
        let mut db = db(&h.data).await;
        sqlx::query("DROP TRIGGER test_fault")
            .execute(&mut db)
            .await
            .unwrap();
        db.close().await.unwrap();
    }
    retry_member_with(&core, lead.clone()).await.unwrap();
    wait_state(&h.sink, &core, &room, "lead", MemberState::Idle).await;
    assert_eq!(resumes(&h.a, &lead), 0, "the earlier session never resumes");
    assert_eq!(starts(&h.a, &lead), 2, "a new session after the upgrade");
    assert_moderator_launch(&h, &last_launch(&h.a, &lead), &lead);
    let open: Vec<u32> = sessions(&h.data, &lead)
        .await
        .into_iter()
        .filter(|(_, open)| *open)
        .map(|(count, _)| count)
        .collect();
    assert_eq!(open, [1], "one open session, of the replace");
    h.shut_down(&core).await;
}

/// Issue 3.1 (review of PR #413, P3-3): `set_moderator` checks the provider
/// against the catalog, as `create_room` does, and refuses an empty model
/// at a create and at a set. A refused replace changes nothing: the
/// working moderator does not stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn set_moderator_refuses_an_unknown_provider_and_an_empty_model() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead", "dev"]).await;
    let lead = ids["lead"].clone();
    let settings = |provider: &str, model: Option<&str>| NewModerator {
        name: "lead".to_owned(),
        settings: ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from(provider),
            model: model.map(str::to_owned),
            effort: None,
            prompt: "Route the work.".to_owned(),
            context_policy: None,
            compact_threshold: None,
        },
    };
    let error = set_moderator_with(&core, room.clone(), settings("nobody", None))
        .await
        .unwrap_err();
    assert!(
        error.message.contains("not a provider of the app"),
        "{}",
        error.message
    );
    for empty in ["", "  "] {
        let error = set_moderator_with(&core, room.clone(), settings(PROVIDER_A, Some(empty)))
            .await
            .unwrap_err();
        assert!(error.message.contains("is empty"), "{}", error.message);
    }
    assert_eq!(state_of(&core, &room, "lead").await, MemberState::Idle);
    assert_eq!(starts(&h.a, &lead), 1, "the moderator did not stop");

    // The same model rule at a create.
    let mut spec = NewRoom {
        full_auto: false,
        name: "second".to_owned(),
        brief: String::new(),
        repo_path: h.repo.to_string_lossy().into_owned(),
        agents: vec![agent("dev")],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: Some(settings(PROVIDER_A, Some(" "))),
    };
    let error = create_room_with(&core, spec.clone()).await.unwrap_err();
    assert!(error.message.contains("is empty"), "{}", error.message);
    spec.moderator = Some(settings(PROVIDER_A, None));
    create_room_with(&core, spec).await.unwrap();
    h.shut_down(&core).await;
}

/// Section 10.1: the folder is inside the scratch folder of the member, and
/// Delete room removes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_room_removes_the_folder_of_the_moderator() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let folder = h.moderator_folder(&ids["lead"]);
    assert!(folder.is_dir());
    set_room_state_with(&core, room.clone(), RoomAction::Close)
        .await
        .unwrap();
    delete_room_with(&core, room).await.unwrap();
    assert!(!folder.exists());
    assert!(!folder.parent().unwrap().exists());
    h.shut_down(&core).await;
}

/// Section 10.1: the folder of a moderator is in no git repository. With
/// the data directory inside the repository of the room (`.dev-data/` of a
/// debug build), the moderator works in a private folder of the temporary
/// folder of the OS. The next start of the core sweeps that root, and
/// Delete room removes the folder of the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_the_data_directory_in_a_repository_the_moderator_works_outside_it() {
    let h = Harness::with_data(true);
    let root = moderator_temp_root(&h.data.join(SCRATCH_DIR));
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();
    let cfg = last_launch(&h.a, &lead);
    let folder = root.join(lead.as_str());
    assert_eq!(cfg.cwd, folder);
    assert!(!cfg.cwd.starts_with(&h.repo));
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    let real = ai_chatrooms::process::platform::canonicalize(&folder).unwrap();
    assert!(
        real.ancestors().all(|dir| !dir.join(".git").exists()),
        "{real:?} is in a git repository"
    );
    assert_eq!(cfg.permission_preset, PermissionPreset::Ask);
    assert_eq!(cfg.repo_trust, RepoTrust::NoRepository);
    assert!(!h.moderator_folder(&lead).exists());
    h.shut_down(&core).await;

    // The sweep at the next start removes what an earlier core left.
    let left = root.join("left-by-an-old-core");
    std::fs::create_dir_all(&left).unwrap();
    let core = h.start().await;
    wait_state(&h.sink, &core, &room, "lead", MemberState::Idle).await;
    assert!(!left.exists());
    assert_eq!(resumes(&h.a, &lead), 1, "the resume has the same folder");
    assert_eq!(last_launch(&h.a, &lead).cwd, folder);

    set_room_state_with(&core, room.clone(), RoomAction::Close)
        .await
        .unwrap();
    delete_room_with(&core, room).await.unwrap();
    assert!(!folder.exists());
    h.shut_down(&core).await;
    let _ = std::fs::remove_dir_all(&root);
}

/// Section 10.1: each Edit of the moderator sees Ask. A moderator row with a
/// stored Full auto (a moderator of an earlier version, or an Edit that set
/// a preset) gets no `set_permission_preset` other than Ask on its live
/// session, and its next launch is on Ask.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edit_of_the_moderator_keeps_ask() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();
    h.shut_down(&core).await;
    sql(
        &h.data,
        "UPDATE members SET permission_preset = 'full_auto' WHERE id = ?",
        &lead,
    )
    .await;
    let core = h.start().await;
    wait_state(&h.sink, &core, &room, "lead", MemberState::Idle).await;

    // An Edit with the stored Full auto, and one that sets Full auto.
    for prompt in ["the-new-prompt-of-lead.", "the-third-prompt-of-lead."] {
        let mut settings = get_member_settings_with(&core, lead.clone()).await.unwrap();
        let loaded = settings.permission_preset;
        settings.prompt = prompt.to_owned();
        settings.permission_preset = PermissionPreset::FullAuto;
        edit_member_with(&core, lead.clone(), settings, loaded)
            .await
            .unwrap();
        // Stop turn goes through the inbox after `Edited`: its reply tells
        // that the actor handled the Edit.
        assert!(stop_turn_with(&core, lead.clone()).await.is_err());
        let seq = post(&core, &room, "lead", prompt).await;
        wait_done(&h.sink, &core, &room, seq, &lead).await;
    }
    let presets: Vec<_> =
        h.a.calls(&lead)
            .into_iter()
            .filter_map(|call| match call {
                FakeCall::SetPermissionPreset(preset) => Some(preset),
                _ => None,
            })
            .collect();
    assert!(
        presets
            .iter()
            .all(|preset| *preset == PermissionPreset::Ask),
        "{presets:?}"
    );
    h.shut_down(&core).await;

    let core = h.start().await;
    wait_state(&h.sink, &core, &room, "lead", MemberState::Idle).await;
    assert_moderator_launch(&h, &last_launch(&h.a, &lead), &lead);
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// The deny (section 10.1)
// ---------------------------------------------------------------------------

/// Section 10.1: each request of the moderator gets `Deny` with the reason
/// at once. No tray row, no `needs_approval`, and the turn goes on. A stored
/// "Always allow" rule with the key of the request changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_request_of_the_moderator_is_denied_at_once_with_no_tray_row() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();
    // A stored rule with the key of the request (the rule of a replaced
    // moderator of an earlier version).
    let supervisor = core.store().supervisor();
    let rule = supervisor
        .open_approval(&NewApproval {
            member_id: lead.clone(),
            room_id: room.clone(),
            turn_id: None,
            permission_id: PermissionId::from("p0"),
            tool: "Bash".to_owned(),
            input_json: json!({ "command": "touch note.txt" }).to_string(),
            match_key: request("p0", "touch note.txt").key,
            note: None,
            shell_line: None,
            unsandboxed: false,
        })
        .await
        .unwrap();
    supervisor
        .answer_approval(
            &rule.id,
            ApprovalState::Allowed,
            Some(&NewRule::Exact),
            None,
        )
        .await
        .unwrap();
    assert_eq!(core.store().approval_rules(&lead).await.unwrap().len(), 1);
    // The actor reads its rules at its start: a restart of the app.
    h.shut_down(&core).await;
    let core = h.start().await;
    wait_state(&h.sink, &core, &room, "lead", MemberState::Idle).await;
    let events_before = h.sink.events().len();

    h.a.script(
        &lead,
        FakeScript {
            turns: vec![FakeTurn::new(vec![
                ask("p1", "touch note.txt"),
                ask("p2", "rm -rf src"),
                FakeStep::Text("I use the bus tools.".to_owned()),
            ])],
            ..FakeScript::default()
        },
    );
    let seq = post(&core, &room, "lead", "Write the note.").await;
    wait_done(&h.sink, &core, &room, seq, &lead).await;
    wait_state(&h.sink, &core, &room, "lead", MemberState::Idle).await;

    let deny = Decision::Deny {
        reason: Some(MODERATOR_DENY_REASON.to_owned()),
    };
    let answers: Vec<_> =
        h.a.calls(&lead)
            .into_iter()
            .filter_map(|call| match call {
                FakeCall::AnswerPermission(id, decision) => Some((id, decision)),
                _ => None,
            })
            .collect();
    assert_eq!(
        answers,
        [
            (PermissionId::from("p1"), deny.clone()),
            (PermissionId::from("p2"), deny),
        ]
    );
    assert!(list_approvals_with(&core).await.unwrap().is_empty());
    assert!(core.store().open_approvals().await.unwrap().is_empty());
    let later = &h.sink.events()[events_before..];
    assert!(
        !later
            .iter()
            .any(|event| matches!(event, UiEvent::ApprovalChanged(_))),
        "a tray event"
    );
    assert!(!later.iter().any(|event| matches!(
        event,
        UiEvent::MemberChanged(view) if view.id == lead && view.state == MemberState::NeedsApproval
    )));
    // The transcript: one `permission` row for each request, by the app,
    // and the text after the denies.
    let turns = core.store().transcript(&lead, None, 50).await.unwrap();
    let events: Vec<_> = turns.into_iter().flat_map(|(_, events)| events).collect();
    let rows: Vec<(String, String)> = events
        .iter()
        .filter(|event| event.kind == TurnEventKind::Permission)
        .map(|event| {
            (
                event.payload["decision"].as_str().unwrap().to_owned(),
                event.payload["by"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [("denied", "app"), ("denied", "app")].map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    assert!(events.iter().any(|event| event.kind == TurnEventKind::Text
        && event.payload["text"] == "I use the bus tools."));
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// The replace at the supervisor (section 10.2)
// ---------------------------------------------------------------------------

/// Section 10.2, with the rows that the test writes (`SetModerator` is
/// issue 3.1): the bus token of the old session is revoked, the old driver
/// stops, the new driver is of the other provider, the new session has the
/// launch of the moderator, and its first prompt is the catch-up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_stops_the_old_moderator_and_starts_the_new_one_with_the_catch_up() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();
    let seq = post(&core, &room, "lead", "a message before the replace").await;
    wait_done(&h.sink, &core, &room, seq, &lead).await;
    let old_url = last_url(&h.a, &lead);

    {
        use sqlx::Connection;
        let mut db = db(&h.data).await;
        sqlx::query(
            "UPDATE members SET replace_count = 1, provider = ?, joined_seq = ?, \
             catch_up_json = '{\"kind\":\"last_messages\",\"count\":20}' WHERE id = ?",
        )
        .bind(PROVIDER_B)
        .bind(seq + 1)
        .bind(lead.as_str())
        .execute(&mut db)
        .await
        .unwrap();
        db.close().await.unwrap();
    }
    core.supervisors().member_replaced(lead.clone());
    wait_open_session(&h, &core, &room, "lead", &lead, 1).await;

    let old = call_over_http(old_url.expose(), "members", json!({})).await;
    assert!(old.is_err(), "the old token still works: {old:?}");
    assert!(
        h.a.calls(&lead)
            .iter()
            .any(|call| matches!(call, FakeCall::Shutdown)),
        "the old driver did not stop"
    );
    assert_eq!(starts(&h.b, &lead), 1);
    assert_eq!(resumes(&h.b, &lead), 0);
    assert_moderator_launch(&h, &last_launch(&h.b, &lead), &lead);
    let first = first_prompt_after(&h.b, &lead, 0);
    assert!(first.contains("You joined the room."), "{first}");
    assert!(first.contains("a message before the replace"), "{first}");
    let new = call_over_http(last_url(&h.b, &lead).expose(), "members", json!({})).await;
    assert!(new.is_ok(), "{new:?}");
    assert_eq!(sessions(&h.data, &lead).await, [(0, false), (1, true)]);
    h.shut_down(&core).await;
}

/// Section 10.2, the crash table at the supervisor, for a moderator. Each
/// row is a start of the core on stored rows:
///
/// 1. No replace (before the commit), and 4. the open row has the count of
///    the member: a normal resume.
/// 2. The open row has a lower count: the start ends it and starts a new
///    session with the catch-up.
/// 3. No open row and a count above 0: a new session with the count.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_row_of_the_crash_table_gives_the_next_start_of_the_moderator() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();
    let seq = post(&core, &room, "lead", "a message before the crash").await;
    wait_done(&h.sink, &core, &room, seq, &lead).await;
    h.shut_down(&core).await;

    // Rows 1 and 4: a resume of the session.
    let core = h.start().await;
    wait_open_session(&h, &core, &room, "lead", &lead, 0).await;
    assert_eq!(resumes(&h.a, &lead), 1);
    assert_eq!(starts(&h.a, &lead), 1);
    assert_moderator_launch(&h, &last_launch(&h.a, &lead), &lead);
    h.shut_down(&core).await;

    // Row 2: a crash after the commit of a replace.
    sql(
        &h.data,
        "UPDATE members SET replace_count = 1, \
         joined_seq = (SELECT next_seq FROM rooms WHERE rooms.id = members.room_id), \
         catch_up_json = '{\"kind\":\"last_messages\",\"count\":5}' WHERE id = ?",
        &lead,
    )
    .await;
    let calls = h.a.calls(&lead).len();
    let core = h.start().await;
    wait_open_session(&h, &core, &room, "lead", &lead, 1).await;
    assert_eq!(sessions(&h.data, &lead).await, [(0, false), (1, true)]);
    assert_eq!(
        resumes(&h.a, &lead),
        1,
        "the replaced session is never resumed"
    );
    assert_eq!(starts(&h.a, &lead), 2);
    assert_moderator_launch(&h, &last_launch(&h.a, &lead), &lead);
    let first = first_prompt_after(&h.a, &lead, calls);
    assert!(first.contains("You joined the room."), "{first}");
    assert!(first.contains("a message before the crash"), "{first}");
    h.shut_down(&core).await;

    // Row 3: the old row ended, the new one did not open.
    sql(
        &h.data,
        "UPDATE sessions SET ended_at = started_at WHERE member_id = ? AND ended_at IS NULL",
        &lead,
    )
    .await;
    sql(
        &h.data,
        "UPDATE members SET replace_count = 2 WHERE id = ?",
        &lead,
    )
    .await;
    let core = h.start().await;
    wait_open_session(&h, &core, &room, "lead", &lead, 2).await;
    assert_eq!(
        sessions(&h.data, &lead).await,
        [(0, false), (1, false), (2, true)]
    );
    assert_eq!(starts(&h.a, &lead), 3);
    assert_moderator_launch(&h, &last_launch(&h.a, &lead), &lead);
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// The card at each launch (section 12.3; review of PR #405, P1)
// ---------------------------------------------------------------------------

/// Edits the prompt and the description of `member` (issue #428).
async fn edit_prompt(core: &Core, member: &MemberId, prompt: &str) {
    let mut settings = get_member_settings_with(core, member.clone())
        .await
        .unwrap();
    settings.prompt = prompt.to_owned();
    settings.about = NEW_ABOUT.to_owned();
    let loaded = settings.permission_preset;
    edit_member_with(core, member.clone(), settings, loaded)
        .await
        .unwrap();
}

/// Adds the agent `name` to the room, and waits until it is idle.
async fn add_agent(h: &Harness, core: &Core, room: &RoomId, name: &str) {
    add_member_with(
        core,
        room.clone(),
        NewMember {
            agent: agent(name),
            catch_up: CatchUp::default(),
            adopt: None,
        },
    )
    .await
    .unwrap();
    wait_state(&h.sink, core, room, name, MemberState::Idle).await;
}

/// The changes of the roster after the start of the actor of `a`: a new
/// prompt of `b` and the new agent `c`. Returns the new prompt of `b`.
async fn change_the_roster(h: &Harness, core: &Core, room: &RoomId, b: &MemberId) -> String {
    let new_prompt = "the-new-prompt-of-b.".to_owned();
    edit_prompt(core, b, &new_prompt).await;
    add_agent(h, core, room, "c").await;
    new_prompt
}

/// The new description of `b` (issue #428).
const NEW_ABOUT: &str = "the-new-description-of-b.";

/// The card of the new session of the agent `a` holds the new description
/// of `b` and the line of `c`. Issue #428: `a` is not the moderator, so its
/// card holds no prompt of another member, old or new.
fn assert_current_card(cfg: &LaunchConfig, new_prompt: &str) {
    let card = &cfg.instructions;
    assert!(
        card.contains(&format!("- \"b\" (\"the b\"): \"{NEW_ABOUT}\"\n")),
        "{card}"
    );
    assert!(card.contains("\n- \"c\" (\"the c\")\n"), "{card}");
    assert!(!card.contains(new_prompt), "{card}");
    assert!(!card.contains(&prompt_of("c")), "{card}");
    assert!(!card.contains(&prompt_of("b")), "{card}");
}

/// Section 12.3: Start fresh reads the room and the members again for the
/// card of the new session. Start fresh needs the state `error`: the first
/// delivery turn of `a` exits, and the automatic resume fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_fresh_gives_a_card_with_the_current_roster() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a", "b"]).await;
    let a = ids["a"].clone();
    let old = last_launch(&h.a, &a).instructions;
    assert!(old.contains("\n- \"b\" (\"the b\")\n"), "{old}");
    assert!(!old.contains(NEW_ABOUT), "{old}");
    let new_prompt = change_the_roster(&h, &core, &room, &ids["b"]).await;
    h.a.script(
        &a,
        FakeScript {
            turns: vec![FakeTurn::new(vec![FakeStep::Exit(Some(1))])],
            resumes: vec![FakeResume::Fail],
            ..FakeScript::default()
        },
    );
    post(&core, &room, "a", "a task").await;
    wait_state(&h.sink, &core, &room, "a", MemberState::Error).await;

    start_fresh_with(&core, a.clone()).await.unwrap();
    eventually(&h.sink, "a starts a new session", async || {
        starts(&h.a, &a) == 2 && state_of(&core, &room, "a").await == MemberState::Idle
    })
    .await;
    assert_current_card(&last_launch(&h.a, &a), &new_prompt);
    h.shut_down(&core).await;
}

/// Section 12.3: a restart with handoff reads the room and the members
/// again for the card of the new session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_with_handoff_gives_a_card_with_the_current_roster() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a", "b"]).await;
    let a = ids["a"].clone();
    let new_prompt = change_the_roster(&h, &core, &room, &ids["b"]).await;
    // The handoff request turn gives the note.
    h.a.script(
        &a,
        FakeScript {
            turns: vec![FakeTurn::new(vec![FakeStep::Text(
                "The note of the handoff.".to_owned(),
            )])],
            ..FakeScript::default()
        },
    );

    restart_member_with(&core, a.clone()).await.unwrap();
    eventually(&h.sink, "a starts a new session", async || {
        starts(&h.a, &a) == 2 && state_of(&core, &room, "a").await == MemberState::Idle
    })
    .await;
    assert_current_card(&last_launch(&h.a, &a), &new_prompt);
    h.shut_down(&core).await;
}
