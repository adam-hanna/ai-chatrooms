//! Provider detection and the API-key route (issue #325; `docs/design-m4.md`,
//! sections 6.2 and 6.3; PRD 5 (b) to (e); decision 1).
//!
//! No test runs a real CLI and no test reads a real login or settings file.
//! The CLIs are stand-in shell scripts that print the status output of each
//! case (`claude auth status --json`), or the fake Codex CLI of
//! `tests/fake_cli/codex` (`codex login status`, `codex app-server`). Each
//! key is an obviously fake value.
//!
//! The groups:
//!
//! - The route procedure with the real factories and stand-in CLIs: each
//!   branch of section 6.3, the keyed environment of one provider only, and
//!   no key in a log, a status, an event or a `Debug` output.
//! - The shared Codex process: one process for each route.
//! - The commands with the real core and `FakeProvider`: the opt-in goes
//!   off (the setting first, then the release, then the answer), "Check
//!   again" when the login is back, the CLI path commands with a stand-in
//!   panel, and no command that takes a path.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ai_chatrooms::cli_env::{
    AgentEnv, Probe, ProviderError, ProviderOptions, ProviderService, test_catalog,
};
use ai_chatrooms::commands::{
    choose_cli_path_with, clear_cli_path_with, create_room_with, get_provider_settings_with,
    get_room_with, list_providers_with, post_message_with, set_api_key_fallback_with,
    set_provider_settings_with,
};
use ai_chatrooms::drivers::codex::factory::{CodexOptions, new_factory_with};
use ai_chatrooms::drivers::fake::{
    FakeCall, FakeControl, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{DriverContext, DriverEvent, DriverFactory};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::logging::{self, LogCapture};
use ai_chatrooms::model::{
    CredentialState, DeliveryState, MemberErrorKind, MemberId, MemberState, MessageDraft, NewAgent,
    NewRoom, PermissionPreset, ProviderId, ProviderSettings, RoomEventKind, RoomId, RoomSettings,
    Route,
};
use ai_chatrooms::process::{ProcessManager, ProcessSpawner, platform};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use common::{Sink, WAIT, eventually};
use tempfile::TempDir;
use tokio::sync::mpsc;

/// An obviously fake Anthropic key.
const FAKE_KEY: &str = "sk-ant-INVALID-test-key-325-0000";
/// An obviously fake token of a variable that the app does not support.
const FAKE_TOKEN: &str = "sk-ant-INVALID-test-token-325-1111";
/// An obviously fake OpenAI key.
const FAKE_OPENAI_KEY: &str = "sk-INVALID-openai-test-key-325-2222";

const CLAUDE: &str = ai_chatrooms::drivers::claude::factory::PROVIDER_ID;
const CODEX: &str = ai_chatrooms::drivers::codex::factory::PROVIDER_ID;

// ---------------------------------------------------------------------------
// The route procedure with stand-in CLIs
// ---------------------------------------------------------------------------

/// The stand-in of `claude auth status --json`. `FAKE_CLAUDE_CASE` selects
/// the login: `sub` (the subscription), `none` (no login), `helper` (an
/// `apiKeyHelper`), `token` (an OAuth token), `file` (a key in `env` of a
/// settings file: the same source as the environment). A key in
/// `ANTHROPIC_API_KEY` wins over a login, as the CLI does.
const CLAUDE_STANDIN: &str = r#"#!/bin/sh
[ "$1 $2" = "auth status" ] || exit 2
case "${FAKE_CLAUDE_CASE:-none}" in
helper) printf '%s\n' '{"loggedIn":true,"authMethod":"api_key_helper","apiKeySource":"apiKeyHelper"}'; exit 0 ;;
token) printf '%s\n' '{"loggedIn":true,"authMethod":"oauth_token"}'; exit 0 ;;
file) printf '%s\n' '{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}'; exit 0 ;;
esac
if [ -n "${ANTHROPIC_API_KEY:-}" ]; then
  printf '%s\n' '{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}'
  exit 0
fi
case "${FAKE_CLAUDE_CASE:-none}" in
sub) printf '%s\n' '{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"<plan>"}'; exit 0 ;;
*) printf '%s\n' '{"loggedIn":false,"authMethod":"none"}'; exit 1 ;;
esac
"#;

fn fake_codex() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fake_cli")
        .join("codex")
        .join("codex")
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    platform::set_mode(path, 0o755).unwrap();
}

/// A provider service with the real Claude and Codex factories and the
/// stand-in CLIs. `opt_in` is written before the start.
struct Standins {
    dir: TempDir,
    service: Arc<ProviderService>,
    store: Store,
    sink: Arc<Sink>,
}

impl Standins {
    async fn start(
        claude_case: &str,
        codex_login: &str,
        with_keys: bool,
        opt_in: &[(&str, bool)],
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude-standin");
        write_script(&claude, CLAUDE_STANDIN);
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        store
            .set_provider_settings(&settings(opt_in))
            .await
            .unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let mut env = BTreeMap::from([
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("HOME"), dir.path().as_os_str().to_owned()),
            (
                OsString::from("FAKE_CLAUDE_CASE"),
                OsString::from(claude_case),
            ),
            (
                OsString::from("FAKE_CODEX_LOGIN"),
                OsString::from(codex_login),
            ),
            (
                OsString::from("FAKE_CODEX_DIR"),
                dir.path().as_os_str().to_owned(),
            ),
        ]);
        if with_keys {
            for (name, value) in [
                ("ANTHROPIC_API_KEY", FAKE_KEY),
                ("ANTHROPIC_AUTH_TOKEN", FAKE_TOKEN),
                ("CLAUDE_CODE_OAUTH_TOKEN", FAKE_TOKEN),
                ("OPENAI_API_KEY", FAKE_OPENAI_KEY),
                ("CODEX_API_KEY", FAKE_OPENAI_KEY),
            ] {
                env.insert(OsString::from(name), OsString::from(value));
            }
        }
        let catalog = test_catalog(&[]);
        let factories: Vec<Arc<dyn DriverFactory>> = vec![
            ai_chatrooms::drivers::claude::factory::new_factory(
                catalog.entry(&ProviderId::from(CLAUDE)).unwrap().clone(),
            ),
            new_factory_with(
                catalog.entry(&ProviderId::from(CODEX)).unwrap().clone(),
                CodexOptions::default(),
            ),
        ];
        let options = ProviderOptions {
            probe: Probe::Given(env),
            cli_paths: BTreeMap::from([
                (ProviderId::from(CLAUDE), claude),
                (ProviderId::from(CODEX), fake_codex()),
            ]),
            check_cli: false,
            catalog,
        };
        let sink = Arc::new(Sink::default());
        let service = ProviderService::start_with(
            factories,
            store.clone(),
            sink.clone() as Arc<dyn EventSink>,
            manager as Arc<dyn ProcessSpawner>,
            options,
        )
        .await;
        Self {
            dir,
            service,
            store,
            sink,
        }
    }
}

fn settings(opt_in: &[(&str, bool)]) -> ProviderSettings {
    ProviderSettings {
        api_key_fallback: opt_in
            .iter()
            .map(|(id, on)| (ProviderId::from(*id), *on))
            .collect(),
    }
}

/// Each name of the environment.
fn names(env: &AgentEnv) -> Vec<String> {
    env.iter()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect()
}

/// The route variables of both providers that the environment holds.
fn route_variables_in(env: &AgentEnv) -> Vec<&'static str> {
    [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
    ]
    .into_iter()
    .filter(|name| env.get(name).is_some())
    .collect()
}

fn credential_of(error: &ProviderError) -> Option<CredentialState> {
    match error {
        ProviderError::NoSubscription { credential, .. } => Some(*credential),
        ProviderError::LoginNeeded { .. } => Some(CredentialState::LoginNeeded),
        _ => None,
    }
}

/// `logging::capture(TRACE)` with a second registered dispatcher, so that a
/// call site that another test thread hit first is not lost (the method of
/// `cli_env::probe::tests::capture_trace`, PR #85).
struct TraceCapture {
    logs: LogCapture,
    _second: tracing::Dispatch,
}

fn capture_trace() -> TraceCapture {
    let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let logs = logging::capture(tracing::Level::TRACE);
    tracing::callsite::rebuild_interest_cache();
    TraceCapture {
        logs,
        _second: second,
    }
}

/// Design-m4 6.3: the subscription needs no key; with the opt-in off a
/// missing login is an error that names the setting, and no key is used.
#[tokio::test]
async fn with_the_opt_in_off_no_key_reaches_an_agent() {
    // The subscription, with keys in the probe result: they are removed.
    let s = Standins::start("sub", "chatgpt", true, &[]).await;
    let claude = s.service.ready(&ProviderId::from(CLAUDE)).await.unwrap();
    assert_eq!(claude.route, Route::Subscription);
    assert_eq!(route_variables_in(&claude.env), Vec::<&str>::new());
    let codex = s.service.ready(&ProviderId::from(CODEX)).await.unwrap();
    assert_eq!(codex.route, Route::Subscription);
    assert_eq!(route_variables_in(&codex.env), Vec::<&str>::new());

    // No login, a key in the environment, and the opt-in off: the login
    // error, with the name and the login command of the catalog.
    let s = Standins::start("none", "none", true, &[]).await;
    let error = s
        .service
        .ready(&ProviderId::from(CLAUDE))
        .await
        .unwrap_err();
    assert!(
        matches!(error, ProviderError::LoginNeeded { .. }),
        "{error:?}"
    );
    assert_eq!(error.member_error_kind(), MemberErrorKind::LoginNeeded);
    assert_eq!(
        error.to_string(),
        "Claude Code has no subscription login. Run `claude auth login`, or turn on 'Use my \
         API key' in Settings, Providers."
    );
    let error = s.service.ready(&ProviderId::from(CODEX)).await.unwrap_err();
    assert!(error.to_string().contains("Run `codex login`"), "{error}");
    let statuses = s.service.statuses();
    for status in &statuses {
        assert_eq!(status.route, None, "{}", status.id);
        assert!(!status.usable, "{}", status.id);
        assert!(!status.api_key_fallback, "{}", status.id);
        assert_eq!(
            status.credential,
            CredentialState::LoginNeeded,
            "{}",
            status.id
        );
    }
}

/// Design-m4 6.3, step 5: with the opt-in on and a key in the probe result,
/// Claude Code runs on the key with the keyed environment. The keyed
/// environment holds only `ANTHROPIC_API_KEY` of the route variables, and
/// only the Claude drivers get it. No key is in a log, a status, an event or
/// a `Debug` output.
#[tokio::test]
async fn the_opt_in_with_a_key_gives_the_key_route_to_its_provider_only() {
    let capture = capture_trace();
    let s = Standins::start("none", "chatgpt", true, &[(CLAUDE, true), (CODEX, true)]).await;
    let claude = s.service.ready(&ProviderId::from(CLAUDE)).await.unwrap();
    assert_eq!(claude.route, Route::ApiKey);
    assert_eq!(route_variables_in(&claude.env), ["ANTHROPIC_API_KEY"]);
    assert_eq!(
        claude.env.get("ANTHROPIC_API_KEY"),
        Some(std::ffi::OsStr::new(FAKE_KEY))
    );
    // The other names are the names of the shared environment.
    let mut shared = names(&s.service.env());
    shared.push("ANTHROPIC_API_KEY".to_owned());
    shared.sort();
    assert_eq!(names(&claude.env), shared);
    // The shared environment and the other provider hold no key.
    assert_eq!(route_variables_in(&s.service.env()), Vec::<&str>::new());
    let codex = s.service.ready(&ProviderId::from(CODEX)).await.unwrap();
    assert_eq!(codex.route, Route::Subscription);
    assert_eq!(route_variables_in(&codex.env), Vec::<&str>::new());

    let statuses = s.service.refresh().await;
    let status = statuses
        .iter()
        .find(|status| status.id.as_str() == CLAUDE)
        .unwrap();
    assert_eq!(status.credential, CredentialState::LoginNeeded);
    assert_eq!(status.route, Some(Route::ApiKey));
    assert!(status.api_key_fallback && status.usable);

    // No key anywhere the user or a log can see.
    let logs = capture.logs.text();
    assert!(logs.contains("a provider is checked"), "{logs}");
    let checked: Vec<&str> = logs
        .lines()
        .filter(|line| line.contains("a provider is checked"))
        .collect();
    assert!(
        checked
            .iter()
            .all(|line| line.contains("source=") && line.contains("override")),
        "{checked:?}"
    );
    let json = serde_json::to_string(&statuses).unwrap();
    let outputs = [
        logs,
        json,
        format!("{claude:?} {codex:?} {:?}", s.service),
        format!("{:?}", s.sink.events()),
    ];
    for output in &outputs {
        for secret in [FAKE_KEY, FAKE_TOKEN, FAKE_OPENAI_KEY] {
            assert!(!output.contains(secret), "a key leaked: {output}");
        }
        assert!(!output.contains("ANTHROPIC_API_KEY="), "{output}");
    }
    let debug = format!("{claude:?}");
    assert!(debug.contains("variables"), "{debug}");
    assert!(!debug.contains("ANTHROPIC"), "{debug}");
    drop(s.dir);
}

/// Design-m4 6.3, step 5: with the opt-in on and no key variable in the
/// probe result: "no login and no API key".
#[tokio::test]
async fn the_opt_in_with_no_key_is_no_credential() {
    let s = Standins::start("none", "none", false, &[(CLAUDE, true), (CODEX, true)]).await;
    for id in [CLAUDE, CODEX] {
        let error = s.service.ready(&ProviderId::from(id)).await.unwrap_err();
        assert_eq!(
            credential_of(&error),
            Some(CredentialState::NoCredential),
            "{id}"
        );
        assert!(
            error.to_string().contains("has no login and no API key"),
            "{error}"
        );
        assert_eq!(error.member_error_kind(), MemberErrorKind::LoginNeeded);
    }
    // A Codex key in the environment is no route: `codex app-server`
    // ignores it (#32).
    let s = Standins::start("none", "none", true, &[(CODEX, true)]).await;
    let error = s.service.ready(&ProviderId::from(CODEX)).await.unwrap_err();
    assert_eq!(credential_of(&error), Some(CredentialState::NoCredential));
}

/// Design-m4 6.3, steps 2 and 3: a helper, a token and a key of a settings
/// file are `OtherCredential`, refused also with the opt-in on, also with a
/// key variable in the environment.
#[tokio::test]
async fn another_credential_is_refused_also_with_the_opt_in_on() {
    for case in ["helper", "token", "file"] {
        for with_keys in [false, true] {
            for opt_in in [false, true] {
                let s = Standins::start(case, "chatgpt", with_keys, &[(CLAUDE, opt_in)]).await;
                let error = s
                    .service
                    .ready(&ProviderId::from(CLAUDE))
                    .await
                    .unwrap_err();
                assert_eq!(
                    credential_of(&error),
                    Some(CredentialState::OtherCredential),
                    "{case} keys={with_keys} opt_in={opt_in}"
                );
                assert!(
                    error
                        .to_string()
                        .contains("uses a credential that the app does not use"),
                    "{error}"
                );
                let status = &s.service.statuses()[0];
                assert_eq!(
                    status.credential,
                    CredentialState::OtherCredential,
                    "{case}"
                );
                assert_eq!(status.route, None);
                assert!(!status.usable);
            }
        }
    }
}

/// Design-m4 6.3, step 3: a key that `codex login --with-api-key` stored is
/// the key route only with the opt-in on. Off, the text names the setting.
/// Each text of `codex login status` for a stored key: 0.158.0 and 0.177.4
/// (the L5 run of 15 December 2026 found the second one).
#[tokio::test]
async fn a_stored_codex_key_needs_the_opt_in() {
    for login in ["apikey", "apikey-0.177"] {
        a_stored_codex_key_needs_the_opt_in_with(login).await;
    }
}

async fn a_stored_codex_key_needs_the_opt_in_with(login: &str) {
    let s = Standins::start("sub", login, false, &[]).await;
    let error = s.service.ready(&ProviderId::from(CODEX)).await.unwrap_err();
    assert_eq!(credential_of(&error), Some(CredentialState::ApiKey));
    assert!(error.to_string().contains("'Use my API key'"), "{error}");
    let status = s
        .service
        .statuses()
        .into_iter()
        .find(|status| status.id.as_str() == CODEX)
        .unwrap();
    assert_eq!(status.credential, CredentialState::ApiKey);
    assert_eq!(status.route, None);

    // The opt-in goes on: `ready` reads it at the call, with no refresh.
    s.store
        .set_provider_settings(&settings(&[(CODEX, true)]))
        .await
        .unwrap();
    let codex = s.service.ready(&ProviderId::from(CODEX)).await.unwrap();
    assert_eq!(codex.route, Route::ApiKey);
    assert!(Arc::ptr_eq(&codex.env, &s.service.env()));
    // Claude is not touched by the opt-in of Codex.
    let claude = s.service.ready(&ProviderId::from(CLAUDE)).await.unwrap();
    assert_eq!(claude.route, Route::Subscription);
}

// ---------------------------------------------------------------------------
// The shared Codex process: one process for each route
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Issue #357: the lock of the provider settings and `set_api_key_fallback`
// ---------------------------------------------------------------------------

/// Writes `text` as the raw value of the provider settings: a BLOB that the
/// store cannot read as text, so each read of the settings fails, and each
/// write still works.
async fn break_the_settings_value(h: &Harness) {
    use sqlx::ConnectOptions;
    let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(h.data.join(DATABASE_FILE))
        .connect()
        .await
        .unwrap();
    sqlx::query("INSERT OR REPLACE INTO app_meta (key, value) VALUES (?, ?)")
        .bind(ai_chatrooms::store::PROVIDER_SETTINGS_KEY)
        .bind(vec![0xff_u8, 0xfe, 0x00])
        .execute(&mut conn)
        .await
        .unwrap();
}

/// The raw value of the provider settings is still the BLOB of
/// [`break_the_settings_value`]: nothing wrote it.
async fn settings_value_is_the_blob(h: &Harness) -> bool {
    use sqlx::ConnectOptions;
    let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(h.data.join(DATABASE_FILE))
        .connect()
        .await
        .unwrap();
    let kind: String = sqlx::query_scalar("SELECT typeof(value) FROM app_meta WHERE key = ?")
        .bind(ai_chatrooms::store::PROVIDER_SETTINGS_KEY)
        .fetch_one(&mut conn)
        .await
        .unwrap();
    kind == "blob"
}

/// A save of the full map and a change of one provider at the same time
/// lose no value. The stored settings are {A: on}. The full map turns A off;
/// at the same time the user turns B on. Each command holds the lock from
/// its read to its refresh, so the result is one of the two orders, and
/// here (the full map first) it is {A: off, B: on}. A one-provider change
/// that read the map before the lock would write A on again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_save_and_a_one_provider_change_at_once_lose_no_value() {
    let h = Harness::new();
    let (core, _second) = h.start_two().await;
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    let stored = settings(&[(PROVIDER, true)]);
    assert_eq!(core.store().provider_settings().await.unwrap(), stored);

    // The test holds the lock: both commands wait for it.
    let lock = core.providers().lock_settings().await;
    let mut full = std::pin::pin!(set_provider_settings_with(
        &core,
        settings(&[(PROVIDER, false)])
    ));
    let mut one = std::pin::pin!(set_api_key_fallback_with(
        &core,
        ProviderId::from(SECOND),
        true
    ));
    // The full map asks for the lock first.
    assert!(futures::poll!(full.as_mut()).is_pending());
    // Both run as far as they can while the lock is held.
    tokio::select! {
        biased;
        _ = full.as_mut() => panic!("the full save ended while the lock was held"),
        _ = one.as_mut() => panic!("the one-provider change ended while the lock was held"),
        () = tokio::time::sleep(Duration::from_millis(300)) => {}
    }
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        stored,
        "a command wrote while the lock was held"
    );
    drop(lock);
    let (full, one) = tokio::join!(full, one);
    full.unwrap();
    let statuses = one.unwrap();
    let expected = settings(&[(PROVIDER, false), (SECOND, true)]);
    assert_eq!(core.store().provider_settings().await.unwrap(), expected);
    // The answer of the last command shows the stored values.
    let on: Vec<(String, bool)> = statuses
        .iter()
        .map(|status| (status.id.to_string(), status.api_key_fallback))
        .collect();
    // The core of `start_two` also has the provider of the moderator (M5),
    // with the opt-in off.
    assert_eq!(
        on,
        [
            (PROVIDER.to_owned(), false),
            (SECOND.to_owned(), true),
            (MODERATOR_PROVIDER.to_owned(), false)
        ]
    );
    h.shut_down(&core).await;
}

/// Issue #357: `set_provider_settings` never turns an opt-in on. A map with
/// `true` where the store has `false` (or no value) is refused with
/// `invalid` and writes nothing. A `true` that equals the stored value, and
/// each "off", is allowed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_map_cannot_turn_a_provider_on() {
    let h = Harness::new();
    let (core, _second) = h.start_two().await;
    // Nothing stored: a map that turns A on is refused.
    let error = set_provider_settings_with(&core, settings(&[(PROVIDER, true)]))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
    assert!(error.message.contains("set_api_key_fallback"), "{error:?}");
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        ProviderSettings::default()
    );
    assert!(!core.providers().statuses()[0].api_key_fallback);

    // A on through its own command; B stays off.
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    // A stale map (or a wrong one) with B on is refused as a whole: A keeps
    // its value, and B stays off.
    let error = set_provider_settings_with(&core, settings(&[(PROVIDER, true), (SECOND, true)]))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");
    // The text names B by its display name.
    let name = core.providers().statuses()[1].display_name.clone();
    assert!(
        error.message.contains(&format!("is off for {name} in")),
        "{error:?}"
    );
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(PROVIDER, true)])
    );
    // An entry of an unknown provider cannot go on either.
    let error = set_provider_settings_with(&core, settings(&[(PROVIDER, true), ("unknown", true)]))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid, "{error:?}");

    // `true` equal to the stored value, with B off: allowed.
    set_provider_settings_with(&core, settings(&[(PROVIDER, true), (SECOND, false)]))
        .await
        .unwrap();
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(PROVIDER, true), (SECOND, false)])
    );
    // Off through the full map: allowed.
    let statuses = set_provider_settings_with(&core, settings(&[]))
        .await
        .unwrap();
    assert!(statuses.iter().all(|status| !status.api_key_fallback));
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        ProviderSettings::default()
    );
    h.shut_down(&core).await;
}

/// Two one-provider changes in a row: each one keeps the value of the
/// other provider. Off of a provider that is off works and releases again.
/// An unknown provider is `not_found` and writes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_provider_changes_in_a_row_keep_the_other_values() {
    let h = Harness::new();
    let (core, _second) = h.start_two().await;
    let statuses = set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    assert!(statuses[0].api_key_fallback && !statuses[1].api_key_fallback);
    let statuses = set_api_key_fallback_with(&core, ProviderId::from(SECOND), true)
        .await
        .unwrap();
    assert!(statuses[0].api_key_fallback && statuses[1].api_key_fallback);
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(PROVIDER, true), (SECOND, true)])
    );
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), false)
        .await
        .unwrap();
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(PROVIDER, false), (SECOND, true)])
    );
    // Off again: no change, no error.
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), false)
        .await
        .unwrap();

    let error = set_api_key_fallback_with(&core, ProviderId::from("unknown"), true)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound, "{error:?}");
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(PROVIDER, false), (SECOND, true)])
    );
    h.shut_down(&core).await;
}

/// Issue #357: when the store cannot read the settings, a one-provider
/// change fails and writes nothing (a write from a failed read would lose
/// the values of the other providers). A full map that turns something on
/// needs the read too. A full map with each provider off needs no read, so
/// the user can still turn each key off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_read_writes_nothing() {
    let h = Harness::new();
    let (core, _second) = h.start_two().await;
    break_the_settings_value(&h).await;
    assert!(core.store().provider_settings().await.is_err());

    for on in [true, false] {
        let error = set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), on)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Database, "{error:?}");
        assert!(settings_value_is_the_blob(&h).await, "the command wrote");
    }
    let error = set_provider_settings_with(&core, settings(&[(PROVIDER, true)]))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Database, "{error:?}");
    assert!(settings_value_is_the_blob(&h).await, "the command wrote");

    // Each provider off: no read, the write repairs the value.
    set_provider_settings_with(&core, settings(&[(PROVIDER, false)]))
        .await
        .unwrap();
    assert!(!settings_value_is_the_blob(&h).await);
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(PROVIDER, false)])
    );
    h.shut_down(&core).await;
}

/// Issue #357 with the order of design-m4 6.3: `set_api_key_fallback(off)`
/// writes the setting first, then releases. The member is idle on the key:
/// the command returns after the key driver is gone, and the new launch
/// reads the setting and gives the error that names it (no second driver
/// on the key).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_one_provider_off_writes_first_then_releases() {
    let h = Harness::new();
    h.fake.set_credential_state(CredentialState::ApiKey);
    h.fake.set_ready_route(Some(Route::ApiKey));
    let core = h.start().await;
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    let (room, member) = h.room(&core).await;
    assert_eq!(h.fake.creates(&member).last().unwrap().route, Route::ApiKey);
    let before = prompts(&h.fake, &member);
    let statuses = set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), false)
        .await
        .unwrap();
    assert!(
        h.fake.calls(&member).contains(&FakeCall::Shutdown),
        "the command returned before the key driver was gone"
    );
    assert!(!statuses[0].api_key_fallback && statuses[0].route.is_none());
    wait_state(&h.sink, &core, &room, MemberState::Error).await;
    let error = worker(&core, &room).await.error.unwrap();
    assert!(
        error.message.contains("'Use my API key'"),
        "{}",
        error.message
    );
    assert_eq!(h.fake.creates(&member).len(), 1, "a second driver started");
    assert_eq!(prompts(&h.fake, &member), before);
    h.shut_down(&core).await;
}

/// Design-m4 6.3, "The login comes back": a driver of another route gets a
/// new shared process, so that the new process reads the changed login. A
/// driver of the same route joins the running process.
#[tokio::test]
async fn the_shared_codex_process_serves_one_route() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let manager = ProcessManager::without_watchdog(store.process_log());
    let env = Arc::new(AgentEnv::from_vars(BTreeMap::from([
        (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
        (
            OsString::from("FAKE_CODEX_DIR"),
            dir.path().as_os_str().to_owned(),
        ),
    ])));
    let factory = new_factory_with(
        test_catalog(&[])
            .entry(&ProviderId::from(CODEX))
            .unwrap()
            .clone(),
        CodexOptions {
            request_timeout: Duration::from_secs(10),
            thread_timeout: Duration::from_secs(10),
            stop_grace: Duration::from_millis(500),
            credential_timeout: Duration::from_secs(10),
            ..CodexOptions::default()
        },
    );
    let scratch = dir.path().join("scratch");
    let context = |route: Route, n: usize| {
        let (events, receiver) = mpsc::channel::<DriverEvent>(64);
        let scratch_dir = scratch.join(format!("m{n}"));
        std::fs::create_dir_all(&scratch_dir).unwrap();
        let ctx = DriverContext {
            member: MemberId::new_v7(),
            executable: fake_codex(),
            env: Arc::clone(&env),
            spawner: Arc::clone(&manager) as Arc<dyn ProcessSpawner>,
            scratch_dir,
            events,
            route,
        };
        (ctx, receiver)
    };
    let (ctx, _a_events) = context(Route::ApiKey, 0);
    let mut a = factory.create(ctx).await.unwrap();
    let key_pid = factory.server_pid().await.unwrap();
    let (ctx, _b_events) = context(Route::ApiKey, 1);
    let mut b = factory.create(ctx).await.unwrap();
    assert_eq!(factory.server_pid().await, Some(key_pid));
    // The login comes back: a driver on the subscription gets a new process.
    let (ctx, _c_events) = context(Route::Subscription, 2);
    let mut c = factory.create(ctx).await.unwrap();
    let sub_pid = factory.server_pid().await.unwrap();
    assert_ne!(sub_pid, key_pid);
    let (ctx, _d_events) = context(Route::Subscription, 3);
    let mut d = factory.create(ctx).await.unwrap();
    assert_eq!(factory.server_pid().await, Some(sub_pid));
    for driver in [&mut a, &mut b, &mut c, &mut d] {
        driver.shutdown().await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + WAIT;
    while !manager.live_children().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "a Codex process is left"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(factory.live_tasks(), 0);
}

// ---------------------------------------------------------------------------
// The commands with the real core and `FakeProvider`
// ---------------------------------------------------------------------------

const PROVIDER: &str = "fake";
/// The second provider of [`Harness::start_two`].
const SECOND: &str = "fake-two";
/// M5 (`docs/design-m5.md`, section 13.1): the provider of the moderator of
/// the room. It is not [`PROVIDER`], so that the route of the moderator
/// changes no count of the provider under test.
const MODERATOR_PROVIDER: &str = "fake-moderator";

struct Harness {
    _dir: TempDir,
    data: PathBuf,
    repo: PathBuf,
    sink: Arc<Sink>,
    fake: FakeControl,
    provider: Arc<FakeProvider>,
    moderator_fake: FakeControl,
    moderator_provider: Arc<FakeProvider>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        let (moderator_provider, moderator_fake) = FakeProvider::new(MODERATOR_PROVIDER);
        Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            fake,
            provider,
            moderator_fake,
            moderator_provider,
        }
    }

    async fn start(&self) -> Core {
        let config = CoreConfig::new(
            "test",
            "0",
            &self.data,
            vec![
                self.provider.clone() as Arc<dyn DriverFactory>,
                self.moderator_provider.clone() as Arc<dyn DriverFactory>,
            ],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(
                BTreeMap::new(),
                &[
                    ProviderId::from(PROVIDER),
                    ProviderId::from(MODERATOR_PROVIDER),
                ],
            ),
        );
        let core = Core::start_with(config).await.unwrap();
        self.fake.hold_core_token(core.weak_token());
        self.moderator_fake.hold_core_token(core.weak_token());
        core
    }

    /// A core with this fake provider and a second one, [`SECOND`].
    async fn start_two(&self) -> (Core, FakeControl) {
        let (second, control) = FakeProvider::new(SECOND);
        let config = CoreConfig::new(
            "test",
            "0",
            &self.data,
            vec![
                self.provider.clone() as Arc<dyn DriverFactory>,
                second as Arc<dyn DriverFactory>,
                self.moderator_provider.clone() as Arc<dyn DriverFactory>,
            ],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(
                BTreeMap::new(),
                &[
                    ProviderId::from(PROVIDER),
                    ProviderId::from(SECOND),
                    ProviderId::from(MODERATOR_PROVIDER),
                ],
            ),
        );
        let core = Core::start_with(config).await.unwrap();
        self.fake.hold_core_token(core.weak_token());
        self.moderator_fake.hold_core_token(core.weak_token());
        control.hold_core_token(core.weak_token());
        (core, control)
    }

    async fn room(&self, core: &Core) -> (RoomId, MemberId) {
        let spec = NewRoom {
            full_auto: false,
            name: "key route".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: vec![NewAgent {
                about: String::new(),
                name: "worker".to_owned(),
                role: "the worker".to_owned(),
                provider: ProviderId::from(PROVIDER),
                model: None,
                effort: None,
                prompt: "agent-prompt-of-worker.".to_owned(),
                is_moderator: false,
                worktree: false,
                permission_preset: PermissionPreset::EditWorktree,
                context_policy: None,
                compact_threshold: None,
            }],
            base_branch: None,
            settings: RoomSettings::default(),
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
        let ids: HashMap<String, MemberId> = snapshot
            .members
            .iter()
            .map(|member| (member.name.clone(), member.id.clone()))
            .collect();
        let room = snapshot.room.id;
        wait_state(&self.sink, core, &room, MemberState::Idle).await;
        (room, ids["worker"].clone())
    }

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
        for fake in [&self.fake, &self.moderator_fake] {
            assert_eq!(fake.live_tasks(), 0);
            assert_eq!(fake.violations(), Vec::<String>::new());
        }
    }
}

async fn worker(core: &Core, room: &RoomId) -> ai_chatrooms::model::MemberView {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == "worker")
        .unwrap()
}

async fn wait_state(sink: &Sink, core: &Core, room: &RoomId, state: MemberState) {
    eventually(sink, &format!("the worker is {state:?}"), async || {
        worker(core, room).await.state == state
    })
    .await;
}

async fn post(core: &Core, room: &RoomId, body: &str) -> i64 {
    let draft = MessageDraft {
        to: vec!["worker".to_owned()],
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

fn prompts(fake: &FakeControl, member: &MemberId) -> usize {
    fake.calls(member)
        .iter()
        .filter(|call| matches!(call, FakeCall::Prompt(_)))
        .count()
}

fn route_changes(sink: &Sink, member: &MemberId) -> Vec<Route> {
    sink.events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::RoomEvent(view) => match view.kind {
                RoomEventKind::RouteChanged {
                    member: about,
                    route,
                } if about == *member => Some(route),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Design-m4 6.3, "The command": the opt-in goes off while a turn runs on
/// the key and a delivery waits. The command writes the setting first,
/// releases, and returns while the turn still runs (it was paid before).
/// The turn ends; no turn starts on the key driver after it; the new launch
/// reads the setting and gives the error that names the setting; the
/// delivery stays `pending`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turning_the_opt_in_off_ends_the_key_route_after_the_running_turn() {
    let h = Harness::new();
    // A stored key and no subscription login (the Codex form: the fake has
    // no key variables).
    h.fake.set_credential_state(CredentialState::ApiKey);
    h.fake.set_ready_route(Some(Route::ApiKey));
    h.fake.default_script(FakeScript {
        turns: vec![FakeTurn::new(vec![FakeStep::Wait("hold".to_owned())])],
        ..FakeScript::default()
    });
    let core = h.start().await;
    assert!(!core.providers().statuses()[0].usable);
    let statuses = set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    assert_eq!(statuses[0].route, Some(Route::ApiKey));
    assert!(statuses[0].usable && statuses[0].api_key_fallback);
    assert_eq!(
        get_provider_settings_with(&core).await.unwrap(),
        settings(&[(PROVIDER, true)])
    );

    let (room, member) = h.room(&core).await;
    assert_eq!(h.fake.creates(&member).last().unwrap().route, Route::ApiKey);
    assert_eq!(route_changes(&h.sink, &member), [Route::ApiKey]);
    // A turn runs on the key. The state `running` is written before the
    // actor calls `prompt` of the driver: wait also for the prompt of this
    // message, so that `before` counts it (issue #456). Else `prompt` can
    // come after `before`, and the count looks like a turn after the
    // command.
    post(&core, &room, "the long task").await;
    eventually(&h.sink, "the prompt of the long task", async || {
        h.fake
            .calls(&member)
            .iter()
            .any(|call| matches!(call, FakeCall::Prompt(text) if text.contains("the long task")))
    })
    .await;
    wait_state(&h.sink, &core, &room, MemberState::Running).await;
    let before = prompts(&h.fake, &member);

    // The command returns while the turn runs: it does not wait for it.
    let statuses = tokio::time::timeout(
        WAIT,
        set_provider_settings_with(&core, settings(&[(PROVIDER, false)])),
    )
    .await
    .expect("the command returns while the turn runs")
    .unwrap();
    assert_eq!(statuses[0].route, None);
    assert!(!statuses[0].api_key_fallback && !statuses[0].usable);
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(PROVIDER, false)])
    );
    assert_eq!(worker(&core, &room).await.state, MemberState::Running);
    // A delivery waits.
    let waiting = post(&core, &room, "the next task").await;

    h.fake.release("hold");
    eventually(&h.sink, "the key driver is shut down", async || {
        h.fake.calls(&member).contains(&FakeCall::Shutdown)
    })
    .await;
    wait_state(&h.sink, &core, &room, MemberState::Error).await;
    let error = worker(&core, &room).await.error.unwrap();
    assert!(
        error.message.contains("'Use my API key'"),
        "{}",
        error.message
    );
    // No turn started after the one that ran at the command.
    assert_eq!(prompts(&h.fake, &member), before);
    let deliveries = core.store().deliveries(&room, waiting).await.unwrap();
    assert!(
        deliveries
            .iter()
            .all(|delivery| delivery.state == DeliveryState::Pending),
        "{deliveries:?}"
    );
    h.shut_down(&core).await;
}

/// Design-m4 6.3: with the member idle on the key, the command returns
/// after the key driver is gone (the answer of the actor waits for the
/// shutdown of its driver).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turning_the_opt_in_off_returns_after_an_idle_key_driver_is_gone() {
    let h = Harness::new();
    h.fake.set_credential_state(CredentialState::ApiKey);
    h.fake.set_ready_route(Some(Route::ApiKey));
    let core = h.start().await;
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    let (room, member) = h.room(&core).await;
    let before = prompts(&h.fake, &member);
    set_provider_settings_with(&core, settings(&[(PROVIDER, false)]))
        .await
        .unwrap();
    assert!(h.fake.calls(&member).contains(&FakeCall::Shutdown));
    wait_state(&h.sink, &core, &room, MemberState::Error).await;
    post(&core, &room, "a task").await;
    // The member stays in error: no turn, no new driver on the key.
    assert_eq!(prompts(&h.fake, &member), before);
    assert!(
        h.fake
            .creates(&member)
            .iter()
            .all(|create| create.route == Route::ApiKey)
    );
    assert_eq!(h.fake.creates(&member).len(), 1);
    // A write that keeps the opt-in off releases again (no driver is on the
    // key now, so it ends at once) and works.
    set_provider_settings_with(&core, settings(&[]))
        .await
        .unwrap();
    h.shut_down(&core).await;
}

/// Review of PR #349, P2-1: the command releases each provider that is off
/// in the new settings, also when the stored value was off before. A retry
/// after `Timeout(n)`, or a second "off" while the first one waits, thus
/// returns only after the release.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_off_waits_for_the_release() {
    let h = Harness::new();
    h.fake.set_credential_state(CredentialState::ApiKey);
    h.fake.set_ready_route(Some(Route::ApiKey));
    let core = h.start().await;
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    let (_room, member) = h.room(&core).await;
    assert_eq!(h.fake.creates(&member).last().unwrap().route, Route::ApiKey);
    // A first "off" wrote the setting, and its release did not end (a
    // timeout, or it still waits).
    core.store()
        .set_provider_settings(&settings(&[(PROVIDER, false)]))
        .await
        .unwrap();
    assert!(!h.fake.calls(&member).contains(&FakeCall::Shutdown));
    // The second "off" sees "off" before and after, and still releases.
    set_provider_settings_with(&core, settings(&[(PROVIDER, false)]))
        .await
        .unwrap();
    assert!(
        h.fake.calls(&member).contains(&FakeCall::Shutdown),
        "the command returned before the key driver was gone"
    );
    h.shut_down(&core).await;
}

/// Review of PR #366, P2-1: the settings lock never blocks a launch. While
/// a command holds the lock (for example during a long release), a member
/// starts (`ready` reads the store with no lock) and reaches `idle`, and
/// "Check again" returns. A second writer waits for the lock; it is not
/// refused, and it succeeds after the lock goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_settings_lock_never_blocks_a_launch() {
    let h = Harness::new();
    let (core, _second) = h.start_two().await;
    let lock = core.providers().lock_settings().await;
    let (room, member) = tokio::time::timeout(WAIT, h.room(&core))
        .await
        .expect("the launch is not blocked by the settings lock");
    assert_eq!(worker(&core, &room).await.state, MemberState::Idle);
    assert_eq!(h.fake.creates(&member).len(), 1);
    tokio::time::timeout(WAIT, list_providers_with(&core, true))
        .await
        .expect("Check again is not blocked by the settings lock")
        .unwrap();
    let mut second = std::pin::pin!(set_api_key_fallback_with(
        &core,
        ProviderId::from(SECOND),
        true
    ));
    tokio::select! {
        biased;
        _ = second.as_mut() => panic!("a writer ran while the lock was held"),
        () = tokio::time::sleep(Duration::from_millis(300)) => {}
    }
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        ProviderSettings::default()
    );
    drop(lock);
    tokio::time::timeout(WAIT, second)
        .await
        .expect("the writer ends after the lock goes")
        .unwrap();
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(SECOND, true)])
    );
    h.shut_down(&core).await;
}

/// Review of PR #366 (attack test): commands at the same time, in both
/// poll orders, never turn a provider on. A stale map {A: on, B: on} with
/// "A off" is always refused, and A ends off. An equal map {A: on} with
/// "A off": A ends off and B never goes on. Two one-provider changes keep
/// both values.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_commands_never_turn_a_provider_on() {
    let h = Harness::new();
    let (core, _second) = h.start_two().await;
    let a = || ProviderId::from(PROVIDER);
    let b = || ProviderId::from(SECOND);
    for round in 0..12 {
        // Stored {A: on, B: off}.
        set_api_key_fallback_with(&core, a(), true).await.unwrap();
        set_api_key_fallback_with(&core, b(), false).await.unwrap();
        let stale =
            set_provider_settings_with(&core, settings(&[(PROVIDER, true), (SECOND, true)]));
        let off = set_api_key_fallback_with(&core, a(), false);
        let (stale, off) = if round % 2 == 0 {
            tokio::join!(stale, off)
        } else {
            let (off, stale) = tokio::join!(off, stale);
            (stale, off)
        };
        assert_eq!(stale.unwrap_err().kind, ErrorKind::Invalid, "round {round}");
        off.unwrap();
        assert_eq!(
            core.store().provider_settings().await.unwrap(),
            settings(&[(PROVIDER, false), (SECOND, false)]),
            "round {round}"
        );
        // An equal map {A: on} and "A off" at the same time.
        set_api_key_fallback_with(&core, a(), true).await.unwrap();
        let equal = set_provider_settings_with(&core, settings(&[(PROVIDER, true)]));
        let off = set_api_key_fallback_with(&core, a(), false);
        if round % 2 == 0 {
            let (_equal, off) = tokio::join!(equal, off);
            off.unwrap();
        } else {
            let (off, _equal) = tokio::join!(off, equal);
            off.unwrap();
        }
        let stored = core.store().provider_settings().await.unwrap();
        assert_ne!(
            stored.api_key_fallback.get(&a()),
            Some(&true),
            "round {round}"
        );
        assert_ne!(
            stored.api_key_fallback.get(&b()),
            Some(&true),
            "round {round}"
        );
        // Two providers at the same time: both values stay.
        let (x, y) = tokio::join!(
            set_api_key_fallback_with(&core, a(), true),
            set_api_key_fallback_with(&core, b(), true)
        );
        x.unwrap();
        y.unwrap();
        assert_eq!(
            core.store().provider_settings().await.unwrap(),
            settings(&[(PROVIDER, true), (SECOND, true)]),
            "round {round}"
        );
    }
    h.shut_down(&core).await;
}

/// Review of PR #366 (attack test, P3-2): a stored value that does not
/// parse reads as each opt-in off (it is not a failed read). The full map
/// with `true` is refused and the value stays; a one-provider change writes
/// a new map with only its own entry. A stored `true` of an unknown
/// provider does not let a map turn a known provider on, and
/// `set_api_key_fallback` for the unknown provider is `not_found`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_value_that_does_not_parse_or_an_unknown_provider() {
    let key = ai_chatrooms::store::PROVIDER_SETTINGS_KEY;
    let h = Harness::new();
    let (core, _second) = h.start_two().await;
    core.store()
        .set_setting_text(key, "not json")
        .await
        .unwrap();
    let error = set_provider_settings_with(&core, settings(&[(PROVIDER, true)]))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(
        core.store().setting(key).await.unwrap().as_deref(),
        Some("not json")
    );
    set_api_key_fallback_with(&core, ProviderId::from(SECOND), true)
        .await
        .unwrap();
    assert_eq!(
        core.store().provider_settings().await.unwrap(),
        settings(&[(SECOND, true)])
    );
    core.store()
        .set_setting_text(key, r#"{"apiKeyFallback":{"ghost":true}}"#)
        .await
        .unwrap();
    set_provider_settings_with(&core, settings(&[("ghost", true), (PROVIDER, false)]))
        .await
        .unwrap();
    let error = set_provider_settings_with(&core, settings(&[("ghost", true), (PROVIDER, true)]))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    for status in core.providers().statuses() {
        assert!(!status.api_key_fallback, "{}", status.id);
    }
    let error = set_api_key_fallback_with(&core, ProviderId::from("ghost"), true)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    h.shut_down(&core).await;
}

/// Design-m4 6.3, "The login comes back": "Check again" sees the
/// subscription and releases the key route. The member moves back by the
/// same path, with `RouteChanged(Subscription)`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_again_moves_the_member_back_when_the_login_is_back() {
    let h = Harness::new();
    h.fake.set_credential_state(CredentialState::ApiKey);
    h.fake.set_ready_route(Some(Route::ApiKey));
    let core = h.start().await;
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    let (room, member) = h.room(&core).await;
    assert_eq!(route_changes(&h.sink, &member), [Route::ApiKey]);

    // The user logs in again.
    h.fake.set_credential_state(CredentialState::Subscription);
    h.fake.set_ready_route(Some(Route::Subscription));
    let statuses = list_providers_with(&core, true).await.unwrap();
    assert_eq!(statuses[0].credential, CredentialState::Subscription);
    assert_eq!(statuses[0].route, Some(Route::Subscription));
    eventually(
        &h.sink,
        "the member is back on the subscription",
        async || route_changes(&h.sink, &member) == [Route::ApiKey, Route::Subscription],
    )
    .await;
    assert!(h.fake.calls(&member).contains(&FakeCall::Shutdown));
    assert_eq!(
        h.fake.creates(&member).last().unwrap().route,
        Route::Subscription
    );
    wait_state(&h.sink, &core, &room, MemberState::Idle).await;
    assert_eq!(worker(&core, &room).await.route, Some(Route::Subscription));

    // A second "Check again" does not touch the subscription driver.
    let creates = h.fake.creates(&member).len();
    list_providers_with(&core, true).await.unwrap();
    assert_eq!(h.fake.creates(&member).len(), creates);
    h.shut_down(&core).await;
}

/// Design-m4 6.2 and 6.5: `choose_cli_path` opens the panel of the core (a
/// stand-in here), checks the chosen file, and writes the setting.
/// `clear_cli_path` removes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cli_path_commands_check_the_chosen_file() {
    let h = Harness::new();
    let core = h.start().await;
    let key = format!("cli.path.{PROVIDER}");
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("fake-cli");
    write_script(&cli, "#!/bin/sh\nexit 0\n");
    let plain = dir.path().join("plain");
    std::fs::write(&plain, "text").unwrap();

    // A cancel writes nothing.
    let chosen = choose_cli_path_with(&core, ProviderId::from(PROVIDER), || None)
        .await
        .unwrap();
    assert_eq!(chosen, None);
    assert_eq!(core.store().setting(&key).await.unwrap(), None);

    // A file that is not executable is refused.
    let refused = plain.clone();
    let error = choose_cli_path_with(&core, ProviderId::from(PROVIDER), move || Some(refused))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(core.store().setting(&key).await.unwrap(), None);

    // An unknown provider: the panel does not open.
    let opened = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&opened);
    let error = choose_cli_path_with(&core, ProviderId::from("unknown"), move || {
        flag.store(true, Ordering::SeqCst);
        None
    })
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert!(!opened.load(Ordering::SeqCst));

    // One panel at a time: a second click while a panel is open opens no
    // second panel (review of PR #349, P3-4).
    let (open_tx, open_rx) = std::sync::mpsc::channel::<()>();
    let (close_tx, close_rx) = std::sync::mpsc::channel::<()>();
    let first = choose_cli_path_with(&core, ProviderId::from(PROVIDER), move || {
        open_tx.send(()).unwrap();
        close_rx.recv().unwrap();
        None
    });
    let second = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&second);
    let click = async {
        tokio::task::spawn_blocking(move || open_rx.recv().unwrap())
            .await
            .unwrap();
        let result = choose_cli_path_with(&core, ProviderId::from(PROVIDER), move || {
            flag.store(true, Ordering::SeqCst);
            None
        })
        .await;
        close_tx.send(()).unwrap();
        result
    };
    let (first, error) = tokio::join!(first, click);
    assert_eq!(first.unwrap(), None);
    assert_eq!(error.unwrap_err().kind, ErrorKind::Invalid);
    assert!(!second.load(Ordering::SeqCst), "a second panel opened");

    // An executable file is written.
    let chosen_cli = cli.clone();
    let chosen = choose_cli_path_with(&core, ProviderId::from(PROVIDER), move || Some(chosen_cli))
        .await
        .unwrap();
    assert_eq!(chosen.as_deref(), cli.to_str());
    assert_eq!(
        core.store().setting(&key).await.unwrap().as_deref(),
        cli.to_str()
    );
    clear_cli_path_with(&core, ProviderId::from(PROVIDER))
        .await
        .unwrap();
    assert_eq!(core.store().setting(&key).await.unwrap(), None);
    assert_eq!(
        clear_cli_path_with(&core, ProviderId::from("unknown"))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    h.shut_down(&core).await;
}

/// Design-m4 2 and 6.5: no Tauri command takes a path from the UI. The test
/// reads each command of `src/commands/` and checks its arguments.
#[test]
fn no_command_takes_a_path() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let mut commands = 0;
    let mut found: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for part in text.split("#[tauri::command]").skip(1) {
            commands += 1;
            let signature = part.split('{').next().unwrap();
            let args = signature
                .split_once('(')
                .map(|(_, rest)| rest)
                .unwrap()
                .rsplit_once("->")
                .map_or(signature, |(args, _)| args);
            for arg in args.split(',') {
                let arg = arg.trim();
                let Some((name, ty)) = arg.split_once(':') else {
                    continue;
                };
                let (name, ty) = (name.trim(), ty.trim());
                if name.to_lowercase().contains("path")
                    || ty.contains("Path")
                    || ty.contains("OsString")
                {
                    found.push(format!("{}: {arg}", path.display()));
                }
            }
        }
    }
    assert!(commands >= 30, "the test read {commands} commands");
    // `inspect_repo` (M2) reads the repository folder of a new room: the
    // core neither writes that path as a file nor starts it as a program.
    // `get_repo_trust` and `set_repo_trust` (#370) read the folder of a
    // repository the same way: they scan for files and write only the
    // trust record of the app.
    found.retain(|hit| {
        !hit.ends_with("worktrees.rs: path: String") && !hit.ends_with("trust.rs: path: String")
    });
    assert_eq!(found, Vec::<String>::new(), "a command takes a path");
}

// ---------------------------------------------------------------------------
// The attack tests of the review of PR #349 (P1-1). Each one passed
// against the PR; they stay as tests of the process level.
// ---------------------------------------------------------------------------

const ATK_STANDIN: &str = r#"#!/bin/sh
[ -n "${ANTHROPIC_API_KEY:-}" ] && : > "$HOME/saw-key"
[ -n "${ANTHROPIC_AUTH_TOKEN:-}${CLAUDE_CODE_OAUTH_TOKEN:-}${OPENAI_API_KEY:-}${CODEX_API_KEY:-}" ] && : > "$HOME/saw-other"
[ "$1 $2" = "auth status" ] || exit 2
if [ -n "${ANTHROPIC_API_KEY:-}" ]; then
  printf '%s\n' '{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}'
  exit 0
fi
case "${FAKE_CLAUDE_CASE:-none}" in
sub) printf '%s\n' '{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"<plan>"}'; exit 0 ;;
*) printf '%s\n' '{"loggedIn":false,"authMethod":"none"}'; exit 1 ;;
esac
"#;

async fn atk_start(case: &str, stored: Option<&str>) -> (TempDir, Arc<ProviderService>, Store) {
    let dir = tempfile::tempdir().unwrap();
    let claude = dir.path().join("claude-standin");
    write_script(&claude, ATK_STANDIN);
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    if let Some(text) = stored {
        store
            .set_setting_text("settings.providers", text)
            .await
            .unwrap();
    }
    let manager = ProcessManager::without_watchdog(store.process_log());
    let mut env = BTreeMap::from([
        (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
        (OsString::from("HOME"), dir.path().as_os_str().to_owned()),
        (OsString::from("FAKE_CLAUDE_CASE"), OsString::from(case)),
        (OsString::from("FAKE_CODEX_LOGIN"), OsString::from("none")),
        (
            OsString::from("FAKE_CODEX_DIR"),
            dir.path().as_os_str().to_owned(),
        ),
    ]);
    for (name, value) in [
        ("ANTHROPIC_API_KEY", FAKE_KEY),
        ("ANTHROPIC_AUTH_TOKEN", FAKE_TOKEN),
        ("CLAUDE_CODE_OAUTH_TOKEN", FAKE_TOKEN),
        ("OPENAI_API_KEY", FAKE_OPENAI_KEY),
        ("CODEX_API_KEY", FAKE_OPENAI_KEY),
    ] {
        env.insert(OsString::from(name), OsString::from(value));
    }
    let catalog = test_catalog(&[]);
    let factories: Vec<Arc<dyn DriverFactory>> = vec![
        ai_chatrooms::drivers::claude::factory::new_factory(
            catalog.entry(&ProviderId::from(CLAUDE)).unwrap().clone(),
        ),
        new_factory_with(
            catalog.entry(&ProviderId::from(CODEX)).unwrap().clone(),
            CodexOptions::default(),
        ),
    ];
    let options = ProviderOptions {
        probe: Probe::Given(env),
        cli_paths: BTreeMap::from([
            (ProviderId::from(CLAUDE), claude),
            (ProviderId::from(CODEX), fake_codex()),
        ]),
        check_cli: false,
        catalog,
    };
    let service = ProviderService::start_with(
        factories,
        store.clone(),
        Arc::new(Sink::default()) as Arc<dyn EventSink>,
        manager as Arc<dyn ProcessSpawner>,
        options,
    )
    .await;
    (dir, service, store)
}

#[tokio::test]
async fn atk_default_off_no_process_sees_the_key() {
    for stored in [
        None,
        Some("{}"),
        Some("not json"),
        Some(r#"{"apiKeyFallback":{"claude":"true"}}"#),
        Some(r#"{"apiKeyFallback":{"claude":1}}"#),
        Some(r#"{"apiKeyFallback":{"Claude":true}}"#),
        Some(r#"{"api_key_fallback":{"claude":true}}"#),
        Some(r#"{"apiKeyFallback":{"claude":false,"codex":true}}"#),
        Some(r#"{"apiKeyFallback":true}"#),
        Some(r#"[true]"#),
    ] {
        let (dir, service, _store) = atk_start("none", stored).await;
        let error = service.ready(&ProviderId::from(CLAUDE)).await.unwrap_err();
        assert!(
            matches!(error, ProviderError::LoginNeeded { .. }),
            "{stored:?} {error:?}"
        );
        service.refresh().await;
        service.refresh_now().await;
        let _ = service.ready(&ProviderId::from(CLAUDE)).await;
        assert!(
            !dir.path().join("saw-key").exists(),
            "{stored:?}: a process saw the key"
        );
        assert!(!dir.path().join("saw-other").exists(), "{stored:?}");
        let status = &service.statuses()[0];
        assert_eq!(status.route, None, "{stored:?}");
        assert!(!status.api_key_fallback && !status.usable, "{stored:?}");
    }
}

#[tokio::test]
async fn atk_opt_in_on_subscription_wins_and_off_again() {
    let on = r#"{"apiKeyFallback":{"claude":true}}"#;
    // The subscription wins: no keyed check runs.
    let (dir, service, _store) = atk_start("sub", Some(on)).await;
    let ready = service.ready(&ProviderId::from(CLAUDE)).await.unwrap();
    assert_eq!(ready.route, Route::Subscription);
    assert_eq!(route_variables_in(&ready.env), Vec::<&str>::new());
    service.refresh().await;
    assert!(!dir.path().join("saw-key").exists());
    assert!(!dir.path().join("saw-other").exists());

    // No login: the key route; only the key variable.
    let (dir, service, store) = atk_start("none", Some(on)).await;
    let ready = service.ready(&ProviderId::from(CLAUDE)).await.unwrap();
    assert_eq!(ready.route, Route::ApiKey);
    assert!(dir.path().join("saw-key").exists());
    assert!(!dir.path().join("saw-other").exists());
    // The database holds no key.
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(FAKE_KEY), "{} holds the key", path.display());
            assert!(
                !text.contains(&FAKE_KEY[4..20]),
                "{} holds a part",
                path.display()
            );
        }
    }
    // Off again: no process sees the key from now on.
    std::fs::remove_file(dir.path().join("saw-key")).unwrap();
    store
        .set_provider_settings(&settings(&[(CLAUDE, false)]))
        .await
        .unwrap();
    let error = service.ready(&ProviderId::from(CLAUDE)).await.unwrap_err();
    assert!(
        matches!(error, ProviderError::LoginNeeded { .. }),
        "{error:?}"
    );
    service.refresh().await;
    assert!(!dir.path().join("saw-key").exists());
}

/// The app stops between the write of the setting and the release.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn atk_a_stop_between_the_write_and_the_release() {
    let h = Harness::new();
    h.fake.set_credential_state(CredentialState::ApiKey);
    h.fake.set_ready_route(Some(Route::ApiKey));
    let core = h.start().await;
    set_api_key_fallback_with(&core, ProviderId::from(PROVIDER), true)
        .await
        .unwrap();
    let (room, member) = h.room(&core).await;
    assert_eq!(h.fake.creates(&member).last().unwrap().route, Route::ApiKey);
    let creates = h.fake.creates(&member).len();
    let before = prompts(&h.fake, &member);
    // Only the write.
    core.store()
        .set_provider_settings(&settings(&[(PROVIDER, false)]))
        .await
        .unwrap();
    h.shut_down(&core).await;
    drop(core);
    let core = h.start().await;
    assert_eq!(core.providers().statuses()[0].route, None);
    post(&core, &room, "a task after the restart").await;
    wait_state(&h.sink, &core, &room, MemberState::Error).await;
    assert_eq!(
        h.fake.creates(&member).len(),
        creates,
        "a driver started after the restart"
    );
    assert_eq!(prompts(&h.fake, &member), before);
    h.shut_down(&core).await;
}
