//! The M5 rules of the supervisor that issue 0.1b builds, with the real core
//! (`docs/design-m5.md`, sections 10.2 and 18):
//!
//! - `member_replaced`: the manager revokes the bus token, stops the old
//!   actor with `end_session: false` and starts one new actor after the old
//!   one ended. The start of the new actor ends the old session row (the
//!   start fact).
//! - The rule of a replaced session in the hub (`SessionReplaced`).
//! - A stop of the app (`DriverEvent::StoppedByApp`): no attempt counted and
//!   no automatic restart used.
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with two `FakeProvider` providers. The hub of 0.1b has no
//! replace yet (issue 3.1), so a test writes the member row of a replace by
//! SQL and calls `SupervisorLink::member_replaced` as the hub does. No test
//! runs a real CLI and no test sleeps. The order of the manager steps has its
//! unit tests in `supervisor/manager.rs`.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    create_room_with, get_room_with, list_rooms_with, post_message_with, retry_member_with,
};
use ai_chatrooms::drivers::fake::{
    FakeCall, FakeControl, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{BusUrl, DriverFactory, ErrorKind};
use ai_chatrooms::error::ErrorKind as CommandErrorKind;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{HubError, PostOrigin, SupervisorLink};
use ai_chatrooms::model::{
    DecisionDraft, DeliveryState, MemberErrorKind, MemberId, MemberState, MessageDraft,
    ModeratorSettings, NewAgent, NewModerator, NewRoom, PermissionPreset, ProviderId, RoomId,
    RoomSettings,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::store::DATABASE_FILE;
use common::{Sink, WAIT, call_over_http, eventually};
use tempfile::TempDir;

const PROVIDER_A: &str = "fake-a";
const PROVIDER_B: &str = "fake-b";

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

struct Harness {
    _dir: TempDir,
    data: PathBuf,
    repo: PathBuf,
    sink: Arc<Sink>,
    a: FakeControl,
    provider_a: Arc<FakeProvider>,
    b: FakeControl,
    provider_b: Arc<FakeProvider>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider_a, a) = FakeProvider::new(PROVIDER_A);
        let (provider_b, b) = FakeProvider::new(PROVIDER_B);
        Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            a,
            provider_a,
            b,
            provider_b,
        }
    }

    async fn start(&self) -> Core {
        self.start_with_gate(false).await
    }

    /// The core with this switch of the gate (section 9.5).
    async fn start_with_gate(&self, gate: bool) -> Core {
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
        .with_gate(gate, &[&self.a, &self.b]);
        let core = Core::start_with(config).await.unwrap();
        self.a.hold_core_token(core.weak_token());
        self.b.hold_core_token(core.weak_token());
        core
    }

    /// A running room with these agents of provider A, each one idle. With
    /// the gate switch on the room also has a moderator of provider A: a
    /// create needs one (issue 3.1).
    async fn room(&self, core: &Core, names: &[&str]) -> (RoomId, HashMap<String, MemberId>) {
        let spec = NewRoom {
            name: "m5".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: names.iter().map(|name| agent(name)).collect(),
            base_branch: None,
            settings: RoomSettings::default(),
            moderator: core
                .store()
                .gate()
                .then(|| new_moderator("moderator", PROVIDER_A)),
        };
        let snapshot = create_room_with(core, spec).await.unwrap();
        let ids: HashMap<String, MemberId> = snapshot
            .members
            .iter()
            .map(|member| (member.name.clone(), member.id.clone()))
            .collect();
        let room = snapshot.room.id;
        for name in names {
            self.wait_state(core, &room, name, MemberState::Idle).await;
        }
        (room, ids)
    }

    async fn wait_state(&self, core: &Core, room: &RoomId, name: &str, state: MemberState) {
        eventually(&self.sink, &format!("{name} is {state:?}"), async || {
            state_of(core, room, name).await == state
        })
        .await;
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

fn agent(name: &str) -> NewAgent {
    NewAgent {
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(PROVIDER_A),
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

/// A connection of the test to the database of the core. It writes the
/// rows of a replace, as `HubWriter::set_moderator` of issue 3.1 will.
async fn db(data: &Path) -> sqlx::SqliteConnection {
    use sqlx::ConnectOptions;
    sqlx::sqlite::SqliteConnectOptions::new()
        .filename(data.join(DATABASE_FILE))
        .busy_timeout(WAIT)
        .connect()
        .await
        .unwrap()
}

/// Writes the member row of a replace: `replace_count`, and the provider.
async fn write_replace(data: &Path, member: &MemberId, count: u32, provider: &str) {
    use sqlx::Connection;
    let mut db = db(data).await;
    sqlx::query("UPDATE members SET replace_count = ?, provider = ? WHERE id = ?")
        .bind(count)
        .bind(provider)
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

/// The bus URL of the last launch of the member on this fake.
fn last_url(fake: &FakeControl, member: &MemberId) -> BusUrl {
    fake.launches(member)
        .last()
        .expect("a launch of the member")
        .bus_url
        .clone()
}

fn starts(fake: &FakeControl, member: &MemberId) -> usize {
    fake.calls(member)
        .iter()
        .filter(|call| matches!(call, FakeCall::Start))
        .count()
}

fn resumes(fake: &FakeControl, member: &MemberId) -> usize {
    fake.calls(member)
        .iter()
        .filter(|call| matches!(call, FakeCall::Resume(_)))
        .count()
}

/// The states of the member in its `MemberChanged` events so far.
fn states(sink: &Sink, member: &MemberId) -> Vec<MemberState> {
    sink.events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::MemberChanged(view) if view.id == *member => Some(view.state),
            _ => None,
        })
        .collect()
}

/// Waits until the member has exactly one open session row, with `count`,
/// and is idle.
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
            let rows = sessions(&h.data, member).await;
            let open: Vec<u32> = rows
                .iter()
                .filter(|(_, open)| *open)
                .map(|(count, _)| *count)
                .collect();
            open == [count] && state_of(core, room, name).await == MemberState::Idle
        },
    )
    .await;
}

// ---------------------------------------------------------------------------
// member_replaced (`docs/design-m5.md`, section 10.2)
// ---------------------------------------------------------------------------

/// Section 10.2, steps 3 and 4: after the replace the old token does not
/// work and the new one does. The old session row ended through the start
/// fact of the new actor, and the new row is open with the count of the
/// member row. The other member keeps its actor and its session.
#[tokio::test]
async fn after_a_replace_the_new_token_works_and_the_new_session_row_stays_open() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead", "other"]).await;
    let lead = ids["lead"].clone();
    let other = ids["other"].clone();
    assert_eq!(sessions(&h.data, &lead).await, [(0, true)]);
    let old_url = last_url(&h.a, &lead);
    let other_url = last_url(&h.a, &other);
    let other_launches = h.a.launches(&other).len();

    write_replace(&h.data, &lead, 1, PROVIDER_A).await;
    core.supervisors().member_replaced(lead.clone());
    wait_open_session(&h, &core, &room, "lead", &lead, 1).await;

    assert_eq!(sessions(&h.data, &lead).await, [(0, false), (1, true)]);
    assert_eq!(starts(&h.a, &lead), 2, "a new session, not a resume");
    assert_eq!(resumes(&h.a, &lead), 0, "the old session is never resumed");
    let new_url = last_url(&h.a, &lead);
    assert_ne!(new_url.expose(), old_url.expose());
    let old = call_over_http(old_url.expose(), "members", serde_json::json!({})).await;
    assert!(old.is_err(), "the old token still works: {old:?}");
    let new = call_over_http(new_url.expose(), "members", serde_json::json!({})).await;
    assert!(new.is_ok(), "the new token does not work: {new:?}");
    // The hub takes a message of the new session.
    let receipt = call_over_http(
        new_url.expose(),
        "send",
        serde_json::json!({ "to": ["human"], "body": "the new session works" }),
    )
    .await;
    assert!(receipt.is_ok(), "{receipt:?}");

    // The other member: the same actor, the same session, the same token.
    assert_eq!(h.a.launches(&other).len(), other_launches);
    assert_eq!(sessions(&h.data, &other).await, [(0, true)]);
    let still = call_over_http(other_url.expose(), "members", serde_json::json!({})).await;
    assert!(still.is_ok(), "{still:?}");
    assert_eq!(state_of(&core, &room, "other").await, MemberState::Idle);
    h.shut_down(&core).await;
}

/// Section 10.2, "A second replace during a replace", the first form: the
/// second call comes while the old actor stops. One actor runs, its session
/// has the count and the provider of the second replace, and no open
/// session row has a lower count.
#[tokio::test]
async fn two_replaces_in_a_row_give_the_session_of_the_second_while_the_old_actor_stops() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();

    write_replace(&h.data, &lead, 1, PROVIDER_A).await;
    core.supervisors().member_replaced(lead.clone());
    write_replace(&h.data, &lead, 2, PROVIDER_B).await;
    core.supervisors().member_replaced(lead.clone());
    wait_open_session(&h, &core, &room, "lead", &lead, 2).await;

    let rows = sessions(&h.data, &lead).await;
    assert_eq!(rows.first(), Some(&(0, false)), "{rows:?}");
    assert_eq!(rows.last(), Some(&(2, true)), "{rows:?}");
    assert!(
        rows.iter().all(|(count, open)| !open || *count == 2),
        "{rows:?}"
    );
    assert!(starts(&h.b, &lead) >= 1, "the session runs on provider B");
    let new_url = last_url(&h.b, &lead);
    let new = call_over_http(new_url.expose(), "members", serde_json::json!({})).await;
    assert!(new.is_ok(), "{new:?}");
    h.shut_down(&core).await;
}

/// Section 10.2, "A second replace during a replace", the second form: the
/// second call comes after the new actor started. It is a full replace of
/// that actor.
#[tokio::test]
async fn two_replaces_in_a_row_give_the_session_of_the_second_after_the_new_actor_started() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();

    write_replace(&h.data, &lead, 1, PROVIDER_A).await;
    core.supervisors().member_replaced(lead.clone());
    wait_open_session(&h, &core, &room, "lead", &lead, 1).await;
    let first_url = last_url(&h.a, &lead);

    write_replace(&h.data, &lead, 2, PROVIDER_B).await;
    core.supervisors().member_replaced(lead.clone());
    wait_open_session(&h, &core, &room, "lead", &lead, 2).await;

    assert_eq!(
        sessions(&h.data, &lead).await,
        [(0, false), (1, false), (2, true)]
    );
    assert_eq!(starts(&h.a, &lead), 2);
    assert_eq!(starts(&h.b, &lead), 1, "the session runs on provider B");
    let old = call_over_http(first_url.expose(), "members", serde_json::json!({})).await;
    assert!(old.is_err(), "{old:?}");
    let new_url = last_url(&h.b, &lead);
    let new = call_over_http(new_url.expose(), "members", serde_json::json!({})).await;
    assert!(new.is_ok(), "{new:?}");
    h.shut_down(&core).await;
}

/// Section 10.2, the crash table: a start of the core finds an open session
/// row with a lower count than the member row (a crash after the commit of
/// a replace). The actor ends that row and never resumes it. The new session
/// starts with the catch-up of the member row and the count that it read.
#[tokio::test]
async fn the_start_fact_ends_a_replaced_session_and_starts_with_the_catch_up() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();
    let seq = post(&core, &room, "lead", "a message before the replace").await;
    eventually(&h.sink, "the message is done", async || {
        core.store()
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .any(|delivery| delivery.recipient == lead && delivery.state == DeliveryState::Done)
    })
    .await;
    h.shut_down(&core).await;

    // The rows of a replace that no actor saw: a late joiner with the
    // catch-up of the last messages.
    {
        use sqlx::Connection;
        let mut db = db(&h.data).await;
        sqlx::query(
            "UPDATE members SET replace_count = 1, joined_seq = ?, \
             catch_up_json = '{\"kind\":\"last_messages\",\"count\":5}' WHERE id = ?",
        )
        .bind(seq + 1)
        .bind(lead.as_str())
        .execute(&mut db)
        .await
        .unwrap();
        db.close().await.unwrap();
    }
    let prompts_before = h.a.calls(&lead).len();
    let core = h.start().await;
    wait_open_session(&h, &core, &room, "lead", &lead, 1).await;

    assert_eq!(sessions(&h.data, &lead).await, [(0, false), (1, true)]);
    assert_eq!(
        resumes(&h.a, &lead),
        0,
        "the replaced session is never resumed"
    );
    let first = h.a.calls(&lead)[prompts_before..]
        .iter()
        .find_map(|call| match call {
            FakeCall::Prompt(text) => Some(text.clone()),
            _ => None,
        })
        .expect("a first turn of the new session");
    assert!(first.contains("You joined the room."), "{first}");
    assert!(first.contains("a message before the replace"), "{first}");
    h.shut_down(&core).await;
}

/// Section 10.2, the crash table: a member with no open session row and
/// counts above 0 starts a new session, not as a replaced one.
#[tokio::test]
async fn a_member_with_no_open_session_row_starts_a_new_session_with_its_count() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();
    h.shut_down(&core).await;
    {
        use sqlx::Connection;
        let mut db = db(&h.data).await;
        sqlx::query("UPDATE sessions SET ended_at = started_at WHERE member_id = ?")
            .bind(lead.as_str())
            .execute(&mut db)
            .await
            .unwrap();
        sqlx::query("UPDATE members SET replace_count = 3 WHERE id = ?")
            .bind(lead.as_str())
            .execute(&mut db)
            .await
            .unwrap();
        db.close().await.unwrap();
    }
    let core = h.start().await;
    wait_open_session(&h, &core, &room, "lead", &lead, 3).await;
    assert_eq!(sessions(&h.data, &lead).await, [(0, false), (3, true)]);
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// The rule of a replaced session in the hub (`docs/design-m5.md`, 10.2)
// ---------------------------------------------------------------------------

/// Runs one SQL write of the test on the database of the core.
async fn write(data: &Path, sql: &str, value: u32, member: &MemberId) {
    use sqlx::Connection;
    let mut db = db(data).await;
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(value)
        .bind(member.as_str())
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
}

fn draft(to: &str, body: &str) -> MessageDraft {
    MessageDraft {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    }
}

/// Section 10.2, step 2: the hub refuses the messages, the decisions and
/// the close proposals of a session that was replaced, by the two stored
/// counts (set here by SQL). Equal counts, a member with no open session
/// row, another member and the human pass. No row changes for a refusal.
#[tokio::test]
async fn a_replaced_session_cannot_send_decide_or_propose_a_close() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead", "dev"]).await;
    let lead = ids["lead"].clone();
    let dev = ids["dev"].clone();
    let seq = post(&core, &room, "dev", "a message").await;
    assert_eq!(sessions(&h.data, &lead).await, [(0, true)]);
    write(
        &h.data,
        "UPDATE members SET replace_count = ? WHERE id = ?",
        1,
        &lead,
    )
    .await;
    let count = || async {
        get_room_with(&core, room.clone())
            .await
            .unwrap()
            .room
            .last_seq
    };
    let before = count().await;

    let hub = core.hub();
    let posted = hub
        .post(PostOrigin::Member(lead.clone()), draft("dev", "old"))
        .await;
    assert!(
        matches!(posted, Err(HubError::SessionReplaced)),
        "{posted:?}"
    );
    let decided = hub
        .decide(
            PostOrigin::Member(lead.clone()),
            room.clone(),
            seq,
            DecisionDraft::Allow,
        )
        .await;
    assert!(
        matches!(decided, Err(HubError::SessionReplaced)),
        "{decided:?}"
    );
    let close = hub.propose_close(lead.clone(), "done".to_owned()).await;
    assert!(matches!(close, Err(HubError::SessionReplaced)), "{close:?}");
    assert_eq!(
        HubError::SessionReplaced.to_string(),
        "this session was replaced; end your turn"
    );
    assert_eq!(count().await, before, "a refusal writes no message");

    // Another member and the human pass.
    hub.post(PostOrigin::Member(dev.clone()), draft("lead", "from dev"))
        .await
        .unwrap();
    post(&core, &room, "lead", "from the human").await;

    // Equal counts pass.
    write(
        &h.data,
        "UPDATE sessions SET replace_count = ? WHERE member_id = ? AND ended_at IS NULL",
        1,
        &lead,
    )
    .await;
    hub.post(PostOrigin::Member(lead.clone()), draft("dev", "new"))
        .await
        .unwrap();

    // No open session row: the new session before its first `TurnStarted`
    // passes.
    write(
        &h.data,
        "UPDATE members SET replace_count = ? WHERE id = ?",
        2,
        &lead,
    )
    .await;
    write(
        &h.data,
        "UPDATE sessions SET ended_at = started_at + ? WHERE member_id = ?",
        0,
        &lead,
    )
    .await;
    hub.post(PostOrigin::Member(lead.clone()), draft("dev", "first turn"))
        .await
        .unwrap();
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// A stop of the app (`docs/design-m5.md`, section 18)
// ---------------------------------------------------------------------------

/// The script of a member whose delivery turns end with `stops` stops of
/// the app, then complete.
fn stopped_turns(stops: usize) -> FakeScript {
    FakeScript {
        turns: vec![FakeTurn::new(vec![FakeStep::StoppedByApp]); stops],
        ..FakeScript::default()
    }
}

/// Section 18: the open turn ends with no attempt counted and the turn is
/// not counted. The member resumes its session (no automatic restart) and
/// gets the same message again.
#[tokio::test]
async fn a_stop_of_the_app_counts_no_attempt_and_uses_no_automatic_restart() {
    let h = Harness::new();
    h.a.script_for_text(&prompt_of("lead"), stopped_turns(1));
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();

    let seq = post(&core, &room, "lead", "the message of the stopped turn").await;
    eventually(&h.sink, "the message is done", async || {
        core.store()
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .any(|delivery| delivery.recipient == lead && delivery.state == DeliveryState::Done)
    })
    .await;
    h.wait_state(&core, &room, "lead", MemberState::Idle).await;

    let delivery = core
        .store()
        .deliveries(&room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == lead)
        .unwrap();
    assert_eq!(delivery.attempts, 0, "a stop of the app counts no attempt");
    assert_eq!(resumes(&h.a, &lead), 1, "the member resumes its session");
    assert_eq!(starts(&h.a, &lead), 1);
    let prompts: Vec<String> =
        h.a.calls(&lead)
            .into_iter()
            .filter_map(|call| match call {
                FakeCall::Prompt(text) => Some(text),
                _ => None,
            })
            .collect();
    let carried = prompts
        .iter()
        .filter(|text| text.contains("the message of the stopped turn"))
        .count();
    assert_eq!(carried, 2, "the member gets the message again: {prompts:?}");
    let summary = get_room_with(&core, room.clone()).await.unwrap().room;
    assert_eq!(summary.turns_used, 1, "the stopped turn is not counted");
    assert!(!states(&h.sink, &lead).contains(&MemberState::Error));
    assert_eq!(sessions(&h.data, &lead).await, [(0, true)]);
    h.shut_down(&core).await;
}

/// Section 18: more stops of the app in a row than the automatic restarts
/// with no progress fail no delivery and put no member in `error`.
#[tokio::test]
async fn four_stops_of_the_app_fail_no_delivery_and_no_member() {
    let h = Harness::new();
    h.a.script_for_text(&prompt_of("lead"), stopped_turns(4));
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();

    let seq = post(&core, &room, "lead", "four stops").await;
    eventually(&h.sink, "the message is done", async || {
        core.store()
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .any(|delivery| delivery.recipient == lead && delivery.state == DeliveryState::Done)
    })
    .await;
    h.wait_state(&core, &room, "lead", MemberState::Idle).await;

    let delivery = core
        .store()
        .deliveries(&room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == lead)
        .unwrap();
    assert_eq!(delivery.state, DeliveryState::Done);
    assert_eq!(delivery.attempts, 0);
    assert_eq!(resumes(&h.a, &lead), 4);
    assert!(
        !states(&h.sink, &lead).contains(&MemberState::Error),
        "{:?}",
        states(&h.sink, &lead)
    );
    h.shut_down(&core).await;
}

/// Section 18: a delivery turn that ends with two exits after four stops of
/// the app. The stops use no automatic restart, so the two exits restart
/// the member (two of the three automatic restarts), and the next turn
/// completes. Each exit in a turn counts one attempt (design 4.2); the stops
/// count none.
#[tokio::test]
async fn exits_after_stops_of_the_app_still_get_their_automatic_restarts() {
    let h = Harness::new();
    let mut turns = vec![FakeTurn::new(vec![FakeStep::StoppedByApp]); 4];
    turns.extend(vec![FakeTurn::new(vec![FakeStep::Exit(Some(1))]); 2]);
    h.a.script_for_text(
        &prompt_of("lead"),
        FakeScript {
            turns,
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();

    let seq = post(&core, &room, "lead", "stops, then exits").await;
    eventually(&h.sink, "the message is done", async || {
        core.store()
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .any(|delivery| delivery.recipient == lead && delivery.state == DeliveryState::Done)
    })
    .await;
    h.wait_state(&core, &room, "lead", MemberState::Idle).await;

    let delivery = core
        .store()
        .deliveries(&room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == lead)
        .unwrap();
    assert_eq!(delivery.attempts, 2, "each exit counts one attempt");
    assert_eq!(resumes(&h.a, &lead), 6);
    assert!(
        !states(&h.sink, &lead).contains(&MemberState::Error),
        "{:?}",
        states(&h.sink, &lead)
    );
    h.shut_down(&core).await;
}

/// The text of the error of section 18, as the driver of issue 1.2 sends it.
const HELPER_TEXT: &str = "Codex started a helper agent although the app turned them off. The app \
     stopped Codex to end the helper agent. The other Codex agents start again by themselves. \
     Click Retry to start this agent again.";

/// Section 18, the second row: the member whose thread started a helper
/// agent. Its driver sends `Error { HelperAgentStarted, recoverable: false }`
/// and no `Exited`. The member goes to `error` with the text, its delivery
/// returns to `pending` with no attempt, nothing starts it again, and Retry
/// resumes it and delivers the message.
#[tokio::test]
async fn a_helper_agent_puts_its_member_in_error_until_retry() {
    let h = Harness::new();
    h.a.script_for_text(
        &prompt_of("lead"),
        FakeScript {
            turns: vec![FakeTurn::new(vec![
                FakeStep::Error {
                    message: HELPER_TEXT.to_owned(),
                    kind: ErrorKind::HelperAgentStarted,
                    recoverable: false,
                },
                // The process is gone: no event follows. The drop of the
                // driver ends this step.
                FakeStep::Wait("never".to_owned()),
            ])],
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["lead"]).await;
    let lead = ids["lead"].clone();

    let seq = post(&core, &room, "lead", "the message of the helper turn").await;
    h.wait_state(&core, &room, "lead", MemberState::Error).await;
    let member = get_room_with(&core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.id == lead)
        .unwrap();
    let error = member.error.expect("the member has the error");
    assert_eq!(error.kind, MemberErrorKind::Other);
    assert_eq!(error.message, HELPER_TEXT);
    eventually(&h.sink, "the delivery is pending again", async || {
        core.store()
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .any(|delivery| {
                delivery.recipient == lead
                    && delivery.state == DeliveryState::Pending
                    && delivery.attempts == 0
            })
    })
    .await;
    assert_eq!(resumes(&h.a, &lead), 0, "nothing starts the member again");
    assert_eq!(starts(&h.a, &lead), 1);

    retry_member_with(&core, lead.clone()).await.unwrap();
    eventually(&h.sink, "the message is done after Retry", async || {
        core.store()
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .any(|delivery| delivery.recipient == lead && delivery.state == DeliveryState::Done)
    })
    .await;
    h.wait_state(&core, &room, "lead", MemberState::Idle).await;
    let delivery = core
        .store()
        .deliveries(&room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == lead)
        .unwrap();
    assert_eq!(delivery.attempts, 0, "the helper turn counts no attempt");
    assert_eq!(resumes(&h.a, &lead), 1, "Retry resumes the session");
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// The switch of the gate (`docs/design-m5.md`, section 9.5)
// ---------------------------------------------------------------------------

/// The switch of `CoreConfig` reaches the store of the core, the fakes and
/// the hub that the core starts. Only the hub with the switch on sends
/// `RoomChanged` with the new turn count when a counted turn ends (section
/// 16): the hub of M4 sends the count later, with the quiet flag. The unit
/// tests `the_switch_of_the_options_reaches_the_hub_its_writer_and_its_store`
/// (`hub/actor.rs`) and `the_switch_of_the_options_reaches_the_context_of_the_actors`
/// (`supervisor/manager.rs`) check the other places.
#[tokio::test]
async fn the_switch_of_the_core_reaches_the_hub_that_it_starts() {
    for gate in [false, true] {
        let h = Harness::new();
        let core = h.start_with_gate(gate).await;
        assert_eq!(core.store().gate(), gate);
        assert_eq!((h.a.gate(), h.b.gate()), (gate, gate));
        let (room, ids) = h.room(&core, &["lead"]).await;
        let lead = ids["lead"].clone();
        let seq = post(&core, &room, "lead", "a counted turn").await;
        eventually(&h.sink, "the message is done", async || {
            core.store()
                .deliveries(&room, seq)
                .await
                .unwrap()
                .iter()
                .any(|delivery| delivery.recipient == lead && delivery.state == DeliveryState::Done)
        })
        .await;
        h.wait_state(&core, &room, "lead", MemberState::Idle).await;
        let at_the_finish = h
            .sink
            .events()
            .into_iter()
            .filter(|event| {
                matches!(event, UiEvent::RoomChanged(summary)
                    if summary.id == room && summary.turns_used == 1 && !summary.quiet)
            })
            .count();
        assert_eq!(at_the_finish, usize::from(gate), "gate {gate}");
        h.shut_down(&core).await;
    }
}

// ---------------------------------------------------------------------------
// The moderator of a create (`docs/design-m5.md`, section 13.2)
// ---------------------------------------------------------------------------

fn new_moderator(name: &str, provider: &str) -> NewModerator {
    NewModerator {
        name: name.to_owned(),
        settings: ModeratorSettings {
            provider: ProviderId::from(provider),
            model: None,
            effort: None,
            prompt: "Keep the agents on the brief.".to_owned(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

/// `create_room` refuses a spec whose moderator cannot be stored, with
/// `invalid` and a text that tells what to correct, for each value of the
/// switch. No room row stays. A valid moderator makes the room with the
/// moderator row.
#[tokio::test]
async fn create_room_refuses_a_moderator_that_is_not_valid_with_each_switch_value() {
    for gate in [false, true] {
        let h = Harness::new();
        let core = h.start_with_gate(gate).await;
        let spec = |agents: &[&str], moderator: NewModerator| NewRoom {
            name: "m5".to_owned(),
            brief: String::new(),
            repo_path: h.repo.to_string_lossy().into_owned(),
            agents: agents.iter().map(|name| agent(name)).collect(),
            base_branch: None,
            settings: RoomSettings::default(),
            moderator: Some(moderator),
        };
        let mut marked = spec(&["lead"], new_moderator("moderator", PROVIDER_A));
        marked.agents[0].is_moderator = true;
        let cases = [
            (
                spec(
                    &["lead", "moderator"],
                    new_moderator("moderator", PROVIDER_A),
                ),
                "the moderator and an agent have the name \"moderator\"",
            ),
            (
                spec(&["lead"], new_moderator("human", PROVIDER_A)),
                "the moderator name \"human\" is reserved",
            ),
            (
                spec(&["lead"], new_moderator("Bad Name!", PROVIDER_A)),
                "the moderator name \"Bad Name!\" is not valid",
            ),
            (
                spec(&["lead"], new_moderator("moderator", "no-such-provider")),
                "the provider of the moderator is not a provider of the app",
            ),
            (marked, "a room has one moderator"),
        ];
        for (spec, text) in cases {
            let error = create_room_with(&core, spec).await.unwrap_err();
            assert_eq!(
                error.kind,
                CommandErrorKind::Invalid,
                "gate {gate}: {error:?}"
            );
            assert!(error.message.contains(text), "gate {gate}: {error:?}");
        }
        assert!(list_rooms_with(&core).await.unwrap().is_empty());

        let snapshot = create_room_with(
            &core,
            spec(&["lead"], new_moderator("moderator", PROVIDER_B)),
        )
        .await
        .unwrap();
        let moderator = snapshot
            .members
            .iter()
            .find(|member| member.name == "moderator")
            .expect("the moderator row");
        assert!(moderator.is_moderator);
        h.shut_down(&core).await;
    }
}
