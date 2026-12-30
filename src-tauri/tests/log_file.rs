//! Tests of the rotating log file (issue #319, closes #231; PRD 12, "Logs";
//! `docs/design-m4.md`, section 12).
//!
//! Each test uses a temporary folder as the data directory, never the data
//! directory of the app. Most tests use their own `FileLog` through
//! `logging::file_dispatch`. One test runs the global subscriber of
//! `logging::init` in a child process of this binary.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::{FakeProvider, FakeScript, FakeStep, FakeTurn};
use ai_chatrooms::events::{EventSink, RecordingSink};
use ai_chatrooms::hub::PostOrigin;
use ai_chatrooms::logging::{self, Attach, FileLimits, FileLog, LOG_DIR, LOG_FILE};
use ai_chatrooms::model::{
    DeliveryState, MemberState, MessageDraft, NewAgent, NewRoom, PermissionPreset, ProviderId,
};
use ai_chatrooms::process::platform;
use ai_chatrooms::state::{Core, CoreConfig};
use tracing::dispatcher::DefaultGuard;

const WAIT: Duration = Duration::from_secs(30);
const RECHECK: Duration = Duration::from_millis(25);
const FAKE: &str = "fake";

fn logs(data_dir: &Path) -> PathBuf {
    data_dir.join(LOG_DIR)
}

fn file_text(data_dir: &Path) -> String {
    std::fs::read_to_string(logs(data_dir).join(LOG_FILE)).unwrap()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Sets the file layer of `file` as the default of this thread.
fn use_file(rust_log: Option<&str>, file: &Arc<FileLog>) -> DefaultGuard {
    let dispatch = logging::file_dispatch(rust_log, Arc::clone(file));
    let guard = tracing::dispatcher::set_default(&dispatch);
    tracing::callsite::rebuild_interest_cache();
    guard
}

/// One event: one write of the file layer.
fn event(file: &FileLog, text: &str) {
    let mut writer = file;
    writer.write_all(text.as_bytes()).unwrap();
}

#[test]
fn the_default_limits_are_those_of_the_design() {
    assert_eq!(
        FileLimits::default(),
        FileLimits {
            file_bytes: 10 * 1024 * 1024,
            files: 5,
            early_lines: 256,
            early_bytes: 64 * 1024,
        }
    );
}

/// Before a write would pass the limit, the files rotate. At most 5 files
/// exist, each at most at the limit, and no line is lost between them.
#[test]
fn the_files_rotate_at_the_limit_and_at_most_five_stay() {
    let dir = tempfile::tempdir().unwrap();
    let file = FileLog::with_limits(FileLimits {
        file_bytes: 100,
        ..FileLimits::default()
    });
    assert_eq!(file.attach(dir.path()), Attach::Attached);
    // Each event is 10 bytes: 10 events fill one file.
    for index in 0..95 {
        event(&file, &format!("line {index:04}\n"));
    }
    let folder = logs(dir.path());
    assert_eq!(
        names(&folder),
        [
            "aichatrooms.log",
            "aichatrooms.log.1",
            "aichatrooms.log.2",
            "aichatrooms.log.3",
            "aichatrooms.log.4",
        ]
    );
    // From the oldest file to the newest: lines 50 to 94, in order.
    let mut all = String::new();
    for name in [".4", ".3", ".2", ".1", ""] {
        let text = std::fs::read_to_string(folder.join(format!("{LOG_FILE}{name}"))).unwrap();
        assert!(text.len() <= 100, "{name}: {} bytes", text.len());
        all.push_str(&text);
    }
    let expected: String = (50..95).map(|index| format!("line {index:04}\n")).collect();
    assert_eq!(all, expected);
    // The newest file holds the newest lines.
    assert_eq!(
        file_text(dir.path()),
        "line 0090\nline 0091\nline 0092\nline 0093\nline 0094\n"
    );
}

#[test]
fn the_folder_and_the_files_are_private() {
    let dir = tempfile::tempdir().unwrap();
    let file = FileLog::with_limits(FileLimits {
        file_bytes: 10,
        ..FileLimits::default()
    });
    assert_eq!(file.attach(dir.path()), Attach::Attached);
    event(&file, "0123456789\n");
    event(&file, "0123456789\n");
    let folder = logs(dir.path());
    let mode = |path: &Path| platform::mode_of(path).unwrap() & 0o777;
    assert_eq!(mode(&folder), 0o700);
    assert_eq!(names(&folder), ["aichatrooms.log", "aichatrooms.log.1"]);
    for name in names(&folder) {
        assert_eq!(mode(&folder.join(&name)), 0o600, "{name}");
    }
}

/// An older file with a wider mode gets mode 0600 at the next start.
#[test]
fn an_older_file_with_a_wider_mode_becomes_private() {
    let dir = tempfile::tempdir().unwrap();
    let folder = logs(dir.path());
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join(LOG_FILE);
    std::fs::write(&path, "old line\n").unwrap();
    platform::set_mode(&path, 0o644).unwrap();
    let file = FileLog::new();
    assert_eq!(file.attach(dir.path()), Attach::Attached);
    event(&file, "new line\n");
    assert_eq!(platform::mode_of(&path).unwrap() & 0o777, 0o600);
    assert_eq!(file_text(dir.path()), "old line\nnew line\n");
}

/// The app owns the folder of its logs: a wider mode becomes 0700 (PRD 12).
#[test]
fn a_folder_with_a_wider_mode_becomes_private() {
    let dir = tempfile::tempdir().unwrap();
    let folder = logs(dir.path());
    std::fs::create_dir(&folder).unwrap();
    platform::set_mode(&folder, 0o755).unwrap();
    assert_eq!(FileLog::new().attach(dir.path()), Attach::Attached);
    assert_eq!(platform::mode_of(&folder).unwrap() & 0o777, 0o700);
}

/// The lines before `attach` stay in memory, and reach the file at
/// `attach`, in order, before the later lines.
#[test]
fn the_early_lines_reach_the_file_at_attach() {
    let dir = tempfile::tempdir().unwrap();
    let file = Arc::new(FileLog::new());
    let _guard = use_file(None, &file);
    tracing::info!(version = "1.2.3", pid = 42, "the core starts");
    tracing::info!("data directory");
    assert!(!logs(dir.path()).exists(), "no file before attach");
    assert_eq!(file.attach(dir.path()), Attach::Attached);
    tracing::info!("the core is ready");
    let text = file_text(dir.path());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(
        lines[0].contains("the core starts version=\"1.2.3\" pid=42"),
        "{text}"
    );
    assert!(lines[1].contains("data directory"), "{text}");
    assert!(lines[2].contains("the core is ready"), "{text}");
    for line in &lines {
        assert!(line.contains(" INFO log_file: "), "{line}");
    }
    assert!(!text.contains('\u{1b}'), "no colour codes: {text:?}");
}

/// The early buffer keeps at most 256 lines. One line in the format of the
/// file takes the place of the lines that it dropped.
#[test]
fn the_early_buffer_keeps_256_lines_and_counts_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let file = Arc::new(FileLog::new());
    let _guard = use_file(None, &file);
    for index in 0..300 {
        tracing::info!("early line {index}");
    }
    assert_eq!(file.attach(dir.path()), Attach::Attached);
    let text = file_text(dir.path());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 257, "{text}");
    assert!(
        lines[0].ends_with(" WARN ai_chatrooms::logging: 44 early lines were dropped"),
        "{}",
        lines[0]
    );
    // The line has the time stamp of the newest dropped line: the format of
    // the other lines, and no later than the next line.
    let stamp = |line: &str| line.split(' ').next().unwrap().to_owned();
    assert_eq!(stamp(lines[0]).len(), stamp(lines[1]).len());
    assert!(stamp(lines[0]) <= stamp(lines[1]), "{text}");
    assert!(lines[1].ends_with("early line 44"), "{}", lines[1]);
    assert!(lines[256].ends_with("early line 299"), "{}", lines[256]);
}

/// The early buffer keeps at most 64 KiB.
#[test]
fn the_early_buffer_keeps_64_kib() {
    let dir = tempfile::tempdir().unwrap();
    let file = FileLog::new();
    let line = format!("{}\n", "x".repeat(1023));
    for _ in 0..100 {
        event(&file, &line);
    }
    assert_eq!(file.attach(dir.path()), Attach::Attached);
    let text = file_text(dir.path());
    let mut lines = text.lines();
    assert!(
        lines
            .next()
            .unwrap()
            .ends_with("36 early lines were dropped"),
        "{text}"
    );
    assert_eq!(lines.count(), 64);
}

/// With no dropped line, the file has no "dropped" line.
#[test]
fn a_full_buffer_with_no_drop_has_no_dropped_line() {
    let dir = tempfile::tempdir().unwrap();
    let file = FileLog::new();
    for index in 0..256 {
        event(&file, &format!("line {index}\n"));
    }
    file.attach(dir.path());
    let text = file_text(dir.path());
    assert_eq!(text.lines().count(), 256);
    assert!(!text.contains("dropped"), "{text}");
}

/// A second `attach` does nothing: no second folder, and the lines go on to
/// the first file.
#[test]
fn a_second_attach_does_nothing() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let file = FileLog::new();
    assert_eq!(file.attach(first.path()), Attach::Attached);
    event(&file, "one\n");
    assert_eq!(file.attach(second.path()), Attach::Ignored);
    event(&file, "two\n");
    assert!(!logs(second.path()).exists());
    assert_eq!(file_text(first.path()), "one\ntwo\n");
}

/// A folder that cannot be made turns the file log off with one warning on
/// standard error. The lines that follow go nowhere, and a later `attach`
/// does nothing and gives no second warning.
#[test]
fn a_folder_that_cannot_be_made_turns_the_file_off_with_one_warning() {
    let dir = tempfile::tempdir().unwrap();
    // A file in place of the data directory: `<file>/logs` cannot be made.
    let not_a_folder = dir.path().join("data");
    std::fs::write(&not_a_folder, "").unwrap();
    let file = FileLog::new();
    event(&file, "early\n");
    let capture = logging::capture(tracing::Level::TRACE);
    assert_eq!(file.attach(&not_a_folder), Attach::Failed);
    event(&file, "late\n");
    assert_eq!(file.attach(dir.path()), Attach::Ignored);
    let text = capture.text();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains(" WARN "), "{text}");
    assert!(text.contains("cannot open the log file"), "{text}");
    assert!(!logs(dir.path()).exists());
    assert_eq!(names(dir.path()), ["data"]);
}

/// A copy of the app that does not get `Claim::First` never attaches the
/// file: `state::start` calls `attach_file` only after the arms of the claim
/// that end the start, and no other code calls it. A file log that is not
/// attached writes nothing to the disk.
#[test]
fn a_second_copy_writes_no_file() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let state = std::fs::read_to_string(src.join("state.rs")).unwrap();
    let start = state.find("pub async fn start<R: Runtime>").unwrap();
    let body = &state[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    let at = |needle: &str| {
        let found: Vec<_> = body.match_indices(needle).map(|(index, _)| index).collect();
        assert_eq!(found.len(), 1, "{needle}: {found:?}");
        found[0]
    };
    // The updater (issue U5) waits for the lock after an install.
    let claim = at("instance::claim_with_wait(");
    let first = at("Ok(Claim::First { lock, focus }) => (lock, focus),");
    let focused = at("Ok(Claim::Second { focused: true }) => {");
    let not_focused = at("Ok(Claim::Second { focused: false }) => {");
    let failed = at("Err(error) => return fail(app, &instance_error(&dir, &error)),");
    let attach = at("logging::attach_file(&dir);");
    assert!(claim < first && first < focused && focused < not_focused && not_focused < failed);
    assert!(failed < attach, "attach_file comes after the claim");
    // The updater (review of PR #579, P3-5): the read of `update.json`
    // before the claim changes nothing; the steps that write or delete it
    // come after the arms of a second copy.
    assert!(at("UpdateAtStart::lock_wait(") < claim);
    assert!(failed < at("UpdateAtStart::under_lock("));
    // The hub of the start gets the facts of the last install (issue #585):
    // its "after an update" start comes from the record that `under_lock`
    // read, not from a fixed value.
    assert!(at("UpdateAtStart::under_lock(") < at(".with_hub_start(update_start.hub_start())"));
    // Both arms of a second copy end the start.
    for arm in [&body[focused..not_focused], &body[not_focused..failed]] {
        assert!(arm.contains("return"), "{arm}");
    }
    // No other code of the core calls it.
    let mut callers = Vec::new();
    let mut folders = vec![src.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("attach_file(")
            {
                callers.push(path.strip_prefix(&src).unwrap().display().to_string());
            }
        }
    }
    callers.sort();
    assert_eq!(callers, ["logging.rs", "state.rs"]);

    // A file log with no attach keeps its lines in memory only: they come
    // out only at an attach.
    let dir = tempfile::tempdir().unwrap();
    let file = Arc::new(FileLog::new());
    let _guard = use_file(None, &file);
    tracing::info!("a line in memory");
    assert!(!logs(dir.path()).exists());
    assert_eq!(file.attach(dir.path()), Attach::Attached);
    assert!(file_text(dir.path()).contains("a line in memory"));
}

/// The filter of the file is the filter of standard error: `RUST_LOG`, the
/// default `info`, and the cap of the `rmcp` lines.
#[test]
fn the_file_has_the_filter_of_standard_error() {
    for (rust_log, debug, rmcp_info) in [
        (None, false, false),
        (Some("debug"), true, false),
        (Some("info,rmcp=info"), false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = Arc::new(FileLog::new());
        let _guard = use_file(rust_log, &file);
        file.attach(dir.path());
        tracing::info!(target: "ai_chatrooms::bus_mcp", "app info line");
        tracing::debug!(target: "ai_chatrooms::bus_mcp", "app debug line");
        tracing::info!(target: "rmcp::service", "rmcp info line");
        tracing::warn!(target: "rmcp::service", "rmcp warn line");
        let text = file_text(dir.path());
        assert!(text.contains("app info line"), "{rust_log:?}: {text}");
        assert!(text.contains("rmcp warn line"), "{rust_log:?}: {text}");
        assert_eq!(
            text.contains("app debug line"),
            debug,
            "{rust_log:?}: {text}"
        );
        assert_eq!(
            text.contains("rmcp info line"),
            rmcp_info,
            "{rust_log:?}: {text}"
        );
    }
}

// ---------------------------------------------------------------------------
// The content rules of PRD 12 in the file

/// A value that is only in the environment of the agents.
const ENV_SECRET: &str = "ENV-VALUE-4711";
const BODY_SECRET: &str = "SECRET-BODY-4711";
const AGENT_TEXT: &str = "AGENT-TEXT-4711";

/// Polls `check` until it is true, at most [`WAIT`].
async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the test waits for: {what}"
        );
        tokio::time::sleep(RECHECK).await;
    }
}

/// Runs a core with one fake agent, posts one message to it, and returns
/// the log file. The tasks of the core run on the current thread, so the
/// file layer of this thread gets their lines.
async fn one_turn_logged(rust_log: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let file = Arc::new(FileLog::new());
    let _guard = use_file(Some(rust_log), &file);
    file.attach(dir.path());
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let env: BTreeMap<OsString, OsString> = [(
        OsString::from("AICHATROOMS_TEST_SECRET"),
        OsString::from(ENV_SECRET),
    )]
    .into();
    let (provider, fake) = FakeProvider::new(FAKE);
    let config = CoreConfig::new(
        "test",
        "0",
        dir.path(),
        vec![Arc::clone(&provider) as Arc<dyn DriverFactory>],
        Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(env, &[ProviderId::from(FAKE)]),
    );
    let core = Core::start_with(config).await.unwrap();
    fake.hold_core_token(core.weak_token());
    fake.default_script(FakeScript {
        turns: vec![FakeTurn::new(vec![FakeStep::Text(AGENT_TEXT.into())])],
        ..FakeScript::default()
    });
    let snapshot = core
        .hub()
        .create_room(NewRoom {
            full_auto: false,
            name: "room".into(),
            brief: String::new(),
            repo_path: repo.to_string_lossy().into_owned(),
            agents: vec![NewAgent {
                about: String::new(),
                name: "a".into(),
                role: "worker".into(),
                provider: ProviderId::from(FAKE),
                model: None,
                effort: None,
                prompt: String::new(),
                is_moderator: false,
                worktree: false,
                permission_preset: PermissionPreset::FullAuto,
                context_policy: None,
                compact_threshold: None,
            }],
            base_branch: None,
            settings: Default::default(),
            // M5 (`docs/design-m5.md`, section 13.1): each room has a
            // moderator.
            moderator: Some(ai_chatrooms::model::NewModerator {
                name: "moderator".into(),
                settings: ai_chatrooms::model::ModeratorSettings {
                    about: String::new(),
                    provider: ProviderId::from(FAKE),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
        })
        .await
        .unwrap();
    let room = snapshot.room.id.clone();
    let a = snapshot
        .members
        .iter()
        .find(|member| member.name == "a")
        .unwrap()
        .id
        .clone();
    let store = core.store().clone();
    eventually("a is idle", async || {
        store.member(&a).await.unwrap().unwrap().status.state == MemberState::Idle
    })
    .await;
    let seq = core
        .hub()
        .post(
            PostOrigin::Human { room: room.clone() },
            MessageDraft {
                to: vec!["a".into()],
                body: BODY_SECRET.into(),
                kind: None,
                reply_to: None,
                urgent: false,
            },
        )
        .await
        .unwrap()
        .seq;
    eventually("the delivery is done", async || {
        store
            .deliveries(&room, seq)
            .await
            .unwrap()
            .iter()
            .all(|delivery| delivery.state == DeliveryState::Done)
    })
    .await;
    drop(store);
    tokio::time::timeout(WAIT, core.shutdown()).await.unwrap();
    tokio::time::timeout(WAIT, core.abort()).await.unwrap();
    assert_eq!(fake.violations(), Vec::<String>::new());
    file_text(dir.path())
}

/// The M1 content rules hold in the file: no environment value at any
/// level, and a message body only at debug level.
#[tokio::test]
async fn the_file_holds_no_environment_value_and_bodies_only_at_debug() {
    let info = one_turn_logged("info").await;
    assert!(info.contains("the member actor starts"), "{info}");
    assert!(!info.contains(" DEBUG "), "{info}");
    for secret in [ENV_SECRET, BODY_SECRET, AGENT_TEXT] {
        assert!(!info.contains(secret), "{secret} is in the file:\n{info}");
    }
    // At debug level the file holds the body: the check above is not empty.
    let debug = one_turn_logged("debug").await;
    assert!(debug.contains(BODY_SECRET), "{debug}");
    assert!(!debug.contains(ENV_SECRET), "{debug}");
}

// ---------------------------------------------------------------------------
// The global subscriber of `logging::init`

/// Set in the child process of the `init` test: the data directory.
const INIT_CHILD: &str = "AICHATROOMS_LOG_FILE_CHILD";

/// `logging::init` installs the file layer: the lines before
/// `attach_file` reach the file, standard error gets the same lines, and
/// the file has the filter of `RUST_LOG`. The test runs in a child process
/// of this binary, because the global subscriber lives as long as the
/// process.
#[test]
fn init_writes_the_file_after_attach_file() {
    if let Some(dir) = std::env::var_os(INIT_CHILD) {
        logging::init();
        // A span with a field: the standard error layer formats its fields
        // with colour codes, the file layer with none.
        let span = tracing::info_span!("member", name = "alpha");
        let _entered = span.enter();
        tracing::info!("child line before attach");
        logging::attach_file(Path::new(&dir));
        tracing::info!("child line after attach");
        tracing::debug!("child debug line");
        tracing::info!(target: "rmcp::service", "child rmcp info line");
        tracing::warn!(target: "rmcp::service", "child rmcp warn line");
        // A second call does nothing.
        logging::attach_file(&Path::new(&dir).join("second"));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "init_writes_the_file_after_attach_file",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(INIT_CHILD, dir.path())
        .env("RUST_LOG", "info")
        .env_remove("NO_COLOR")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let text = file_text(dir.path());
    let before = text.find("child line before attach").unwrap();
    let after = text.find("child line after attach").unwrap();
    assert!(before < after, "{text}");
    assert!(text.contains("child rmcp warn line"), "{text}");
    assert!(!text.contains("child debug line"), "{text}");
    assert!(!text.contains("child rmcp info line"), "{text}");
    assert!(!text.contains('\u{1b}'), "no colour codes: {text:?}");
    assert!(text.contains("member{name=\"alpha\"}: "), "{text}");
    assert!(!dir.path().join("second").exists());
    assert_eq!(names(&logs(dir.path())), [LOG_FILE]);
    // Standard error gets the same lines, with colour codes (the test
    // proves that the file has none of them).
    assert!(stderr.contains('\u{1b}'), "{stderr:?}");
    assert!(stderr.contains("child line before attach"), "{stderr}");
    assert!(stderr.contains("child line after attach"), "{stderr}");
}
