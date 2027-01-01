//! Tests of the Claude Code driver process part (issue #66): `launch.rs`,
//! `factory.rs` and `driver.rs`.
//!
//! No test starts the real `claude` CLI. The process tests start the fake CLI
//! `tests/fake_cli/claude/claude`, a POSIX shell script that checks its own
//! arguments and environment and replays the recorded lines of
//! `tests/fixtures/claude-2.1.335/`. `FAKE_CLAUDE_SCENARIO` in the agent
//! environment selects its behaviour (`tests/fake_cli/claude/README.md`).
//!
//! Each test starts at most a few processes, one after the other, and only
//! checks the processes that its own `ProcessManager` started.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ai_chatrooms::cli_env::AgentEnv;
use ai_chatrooms::drivers::claude::driver::Limits;
use ai_chatrooms::drivers::claude::factory::{self, new_factory, new_factory_with_limits};
use ai_chatrooms::drivers::claude::launch::{
    self, FLAGS, LaunchFiles, SessionArg, mcp_config_json, write_launch_files,
};
use ai_chatrooms::drivers::claude::parser::{Parsed, StreamParser, models_from_initialize};
use ai_chatrooms::drivers::claude::protocol::user_message;
use ai_chatrooms::drivers::{
    AgentDriver, BusUrl, CredentialState, Decision, DriverContext, DriverError, DriverEvent,
    DriverFactory, EVENT_CHANNEL_CAPACITY, ErrorKind, LaunchConfig, StartCheck, StopReason,
    TurnInput,
};
use ai_chatrooms::model::{
    Effort, InputId, LaunchEnv, MemberId, PermissionPreset, RepoTrust, Route, SessionId, TurnId,
};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::{
    ChildSpec, ManagedChild, ProcessError, ProcessIdentity, ProcessManager, ProcessSpawner,
};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use tokio::sync::mpsc;

/// The token of the bus URL of each test. Each check for a leak searches it.
const TOKEN: &str = "5ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7";

/// The instruction text of each test. It must never be an argument or be
/// logged.
const INSTRUCTIONS: &str = "INSTRUCTION-TEXT: you are the reviewer in the room.";

/// The e-mail address that the fake puts in the `initialize` reply.
const EMAIL: &str = "fake.user@example.com";

/// The longest wait of a test for one event or one exit. A test with this
/// wait fails instead of hanging.
const WAIT: Duration = Duration::from_secs(20);

/// A time limit of a test with the fake CLI. On Windows the shell of Git for
/// Windows starts each tool of the script much more slowly (Windows has no
/// `fork`). A limit that must be longer than some steps of the fake is
/// `factor` times longer there.
fn fake_time(unix: Duration, factor: u32) -> Duration {
    if platform::UNIX_PROCESSES {
        unix
    } else {
        unix * factor
    }
}

fn bus_url() -> String {
    format!("http://127.0.0.1:4100/mcp/{TOKEN}")
}

fn fake_cli() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fake_cli")
        .join("claude")
        .join("claude")
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("claude-2.1.335")
}

fn member() -> MemberId {
    MemberId::from("member-1")
}

fn cfg(cwd: &Path) -> LaunchConfig {
    LaunchConfig {
        launch_env: LaunchEnv::Native,
        cwd: cwd.to_path_buf(),
        model: None,
        effort: None,
        instructions: INSTRUCTIONS.to_owned(),
        bus_url: BusUrl::new(bus_url()),
        permission_preset: PermissionPreset::FullAuto,
        repo_trust: RepoTrust::Trusted,
    }
}

fn input(id: &str, text: &str) -> TurnInput {
    TurnInput {
        id: InputId::from(id),
        text: text.to_owned(),
    }
}

/// One test: a temporary directory, a process manager with no watchdog, and
/// the paths of the fake.
struct Rig {
    dir: tempfile::TempDir,
    manager: Arc<ProcessManager>,
    _store: Store,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let scratch = dir.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        platform::set_mode(&scratch, 0o700).unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        Self {
            dir,
            manager,
            _store: store,
        }
    }

    fn scratch(&self) -> PathBuf {
        self.dir.path().join("scratch")
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    fn record(&self) -> PathBuf {
        self.dir.path().join("record.txt")
    }

    fn env(&self, scenario: &str) -> Arc<AgentEnv> {
        self.env_with(scenario, &[])
    }

    fn env_with(&self, scenario: &str, extra: &[(&str, &str)]) -> Arc<AgentEnv> {
        let mut vars = BTreeMap::new();
        vars.insert(OsString::from("PATH"), OsString::from("/usr/bin:/bin"));
        vars.insert(
            OsString::from("FAKE_CLAUDE_SCENARIO"),
            OsString::from(scenario),
        );
        vars.insert(
            OsString::from("FAKE_CLAUDE_RECORD"),
            self.record().into_os_string(),
        );
        for (name, value) in extra {
            vars.insert(OsString::from(name), OsString::from(value));
        }
        Arc::new(AgentEnv::from_vars(vars))
    }

    async fn driver(&self, scenario: &str) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
        self.driver_with(
            new_factory(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
            ),
            scenario,
            EVENT_CHANNEL_CAPACITY,
        )
        .await
    }

    async fn driver_with(
        &self,
        factory: Arc<dyn DriverFactory>,
        scenario: &str,
        capacity: usize,
    ) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
        self.driver_on(factory, scenario, capacity, Route::Subscription)
            .await
    }

    /// M4: a driver whose `DriverContext.route` is `route`.
    async fn driver_on(
        &self,
        factory: Arc<dyn DriverFactory>,
        scenario: &str,
        capacity: usize,
        route: Route,
    ) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
        let (events, receiver) = mpsc::channel(capacity);
        let driver = factory
            .create(DriverContext {
                member: member(),
                executable: fake_cli(),
                env: self.env(scenario),
                spawner: Arc::clone(&self.manager) as _,
                scratch_dir: self.scratch(),
                events,
                route,
            })
            .await
            .unwrap();
        (driver, receiver)
    }

    /// The lines of the record of the fake.
    fn recorded(&self) -> Vec<String> {
        std::fs::read_to_string(self.record())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The stdin lines that the fake read.
    fn stdin_lines(&self) -> Vec<String> {
        self.recorded()
            .into_iter()
            .filter_map(|line| line.strip_prefix("IN ").map(str::to_owned))
            .collect()
    }

    /// The failed checks of the fake. Each test asserts that none failed.
    fn fake_failures(&self) -> Vec<String> {
        self.recorded()
            .into_iter()
            .filter(|line| line.starts_with("FAIL "))
            .collect()
    }

    /// The identity of the one live child of this test.
    fn live_child(&self) -> ProcessIdentity {
        let live = self.manager.live_children();
        assert_eq!(live.len(), 1, "{live:?}");
        live[0].leader
    }

    /// The entries of the scratch directory: the launch directories.
    fn launch_dirs(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.scratch())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }
}

/// Waits until the process is gone, with a limit.
async fn assert_gone(identity: ProcessIdentity) {
    let deadline = std::time::Instant::now() + WAIT;
    while platform::check(&identity) == IdentityCheck::Same {
        assert!(
            std::time::Instant::now() < deadline,
            "the process {} is still alive",
            identity.pid
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn next(events: &mut mpsc::Receiver<DriverEvent>) -> DriverEvent {
    tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("an event in time")
        .expect("the channel is open")
}

/// Reads events until `last` matches one, and returns them all.
async fn until(
    events: &mut mpsc::Receiver<DriverEvent>,
    last: impl Fn(&DriverEvent) -> bool,
) -> Vec<DriverEvent> {
    let mut out = Vec::new();
    loop {
        let event = next(events).await;
        let done = last(&event);
        out.push(event);
        if done {
            return out;
        }
    }
}

/// No event arrives in a short time.
async fn assert_quiet(events: &mut mpsc::Receiver<DriverEvent>) {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    let more = tokio::time::timeout(Duration::from_millis(200), events.recv()).await;
    assert!(
        !matches!(more, Ok(Some(_))),
        "an unexpected event: {more:?}"
    );
}

fn is_exited(event: &DriverEvent) -> bool {
    matches!(event, DriverEvent::Exited { .. })
}

fn is_turn_end(event: &DriverEvent) -> bool {
    matches!(event, DriverEvent::TurnCompleted { .. })
}

/// The events that the parser gives for the recorded turn, with the session
/// ID of the driver: the expected events of a replayed turn. The fake CLI
/// sends `command_lifecycle` `started` of the message before the recorded
/// lines, as the real CLI does (issue #201).
fn expected_turn(file: &Path, session: &SessionId, input: &InputId) -> Vec<DriverEvent> {
    let text = std::fs::read_to_string(file).unwrap();
    let recorded = text
        .lines()
        .next()
        .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .and_then(|value| value["session_id"].as_str().map(str::to_owned))
        .unwrap();
    let mut parser = StreamParser::new();
    parser.on_prompt(input).unwrap();
    let started = serde_json::json!({"type": "command_lifecycle",
        "command_uuid": input.as_str(), "state": "started"})
    .to_string();
    let mut events = Vec::new();
    for line in std::iter::once(started.as_str()).chain(text.lines()) {
        for parsed in parser.on_line(&line.replace(&recorded, session.as_str())) {
            if let Parsed::Event(event) = parsed {
                events.push(event);
            }
        }
    }
    events
}

/// Replaces each turn ID with one value, so that two runs compare.
fn normalized(events: &[DriverEvent]) -> Vec<DriverEvent> {
    let fixed = TurnId::from("turn");
    events
        .iter()
        .cloned()
        .map(|event| match event {
            DriverEvent::TurnStarted { .. } => DriverEvent::TurnStarted {
                turn_id: fixed.clone(),
            },
            DriverEvent::TurnCompleted { stop, inputs, .. } => DriverEvent::TurnCompleted {
                turn_id: fixed.clone(),
                stop,
                inputs,
            },
            other => other,
        })
        .collect()
}

/// Starts a session and reads its `SessionReady`.
async fn started(
    rig: &Rig,
    scenario: &str,
) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>, SessionId) {
    let (mut driver, mut events) = rig.driver(scenario).await;
    let id = driver.start(&cfg(&rig.work())).await.unwrap();
    assert_eq!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            session_id: id.clone(),
            route: Route::Subscription
        }
    );
    (driver, events, id)
}

// ---------------------------------------------------------------------------
// launch.rs
// ---------------------------------------------------------------------------

fn files() -> LaunchFiles {
    LaunchFiles {
        mcp_config: PathBuf::from("/scratch/launch/mcp.json"),
        instructions: PathBuf::from("/scratch/launch/instructions.txt"),
    }
}

fn strings(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.to_str().unwrap().to_owned())
        .collect()
}

const SESSION: &str = "550e8400-e29b-41d4-a716-446655440000";

#[test]
fn launch_gives_the_exact_arguments_of_a_start_and_of_a_resume() {
    let id = SessionId::from(SESSION);
    let mut config = cfg(Path::new("/repo"));
    let start = launch::launch(&config, SessionArg::New(&id), &files()).unwrap();
    let common_head = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        // #459, issue 5 (c): the text of a subagent.
        "--forward-subagent-text",
    ];
    let common_tail = [
        "--strict-mcp-config",
        "--mcp-config",
        "/scratch/launch/mcp.json",
        "--allowedTools",
        "mcp__room",
        "--append-system-prompt-file",
        "/scratch/launch/instructions.txt",
        "--system-prompt-snapshot",
        "off",
        "--permission-mode",
        "bypassPermissions",
        "--permission-prompt-tool",
        "stdio",
    ];
    let expected = |session: [&str; 2], extra: &[&str]| -> Vec<String> {
        common_head
            .iter()
            .chain(session.iter())
            .chain(common_tail.iter())
            .chain(extra.iter())
            .map(|text| (*text).to_owned())
            .collect()
    };
    assert_eq!(
        strings(&start.args),
        expected(["--session-id", SESSION], &[])
    );
    assert_eq!(
        start.extra_env,
        vec![("ENABLE_TOOL_SEARCH".to_owned(), "false".to_owned())]
    );

    config.model = Some("model-x".to_owned());
    config.effort = Some(Effort::Max);
    let resume = launch::launch(&config, SessionArg::Resume(&id), &files()).unwrap();
    assert_eq!(
        strings(&resume.args),
        expected(
            ["--resume", SESSION],
            &["--model", "model-x", "--effort", "max"]
        )
    );

    // Issue #370: an untrusted repository, after the permission flags.
    config.repo_trust = RepoTrust::NotTrusted;
    let resume = launch::launch(&config, SessionArg::Resume(&id), &files()).unwrap();
    assert_eq!(
        strings(&resume.args),
        expected(
            ["--resume", SESSION],
            &[
                "--setting-sources",
                "user",
                "--model",
                "model-x",
                "--effort",
                "max"
            ]
        )
    );
}

#[test]
fn launch_never_passes_bare_plan_the_url_or_the_instructions() {
    let id = SessionId::from(SESSION);
    let mut config = cfg(Path::new("/repo"));
    config.model = Some("model-x".to_owned());
    config.effort = Some(Effort::Low);
    for session in [SessionArg::New(&id), SessionArg::Resume(&id)] {
        let args = strings(&launch::launch(&config, session, &files()).unwrap().args);
        assert!(!args.iter().any(|arg| arg == "--bare"), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "plan"), "{args:?}");
        for arg in &args {
            assert!(!arg.contains(TOKEN), "{arg}");
            assert!(!arg.contains("127.0.0.1"), "{arg}");
            assert!(!arg.contains("INSTRUCTION-TEXT"), "{arg}");
        }
        // A different flag follows each variadic flag.
        for variadic in ["--mcp-config", "--allowedTools"] {
            let at = args.iter().position(|arg| arg == variadic).unwrap();
            let after = args.get(at + 2).expect("an argument after the value");
            assert!(after.starts_with("--") && after != variadic, "{args:?}");
        }
    }
}

/// M3 (`docs/design-m3.md`, section 5.2): the mode of each preset, with
/// `--permission-prompt-tool stdio`, `--allowedTools mcp__room` and
/// `--strict-mcp-config` on each preset, on a start and on a resume. Never
/// `--bare` or `plan`. A trusted repository (the `cfg` of these tests) gets
/// no `--setting-sources` (issue #370).
#[test]
fn launch_maps_each_preset_to_its_mode_and_the_stdio_route() {
    let id = SessionId::from(SESSION);
    let mut config = cfg(Path::new("/repo"));
    for (preset, mode) in [
        (PermissionPreset::Ask, "default"),
        (PermissionPreset::EditWorktree, "acceptEdits"),
        (PermissionPreset::FullAuto, "bypassPermissions"),
    ] {
        config.permission_preset = preset;
        for session in [SessionArg::New(&id), SessionArg::Resume(&id)] {
            let args = strings(&launch::launch(&config, session, &files()).unwrap().args);
            let after = |flag: &str| {
                let at = args.iter().position(|arg| arg == flag).unwrap();
                args[at + 1].clone()
            };
            assert_eq!(after("--permission-mode"), mode, "{args:?}");
            assert_eq!(after("--permission-prompt-tool"), "stdio", "{args:?}");
            assert_eq!(after("--allowedTools"), "mcp__room", "{args:?}");
            assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
            for refused in [
                "--bare",
                "plan",
                "--setting-sources",
                "--dangerously-skip-permissions",
            ] {
                assert!(!args.iter().any(|arg| arg == refused), "{args:?}");
            }
            // Each flag of a preset is in the flag check of `cli_env`.
            let descriptor = factory::descriptor();
            for flag in args.iter().filter(|arg| arg.starts_with('-')) {
                assert!(
                    descriptor.required_flags.contains(&flag.as_str())
                        || descriptor.undeclared_flags.contains(&flag.as_str()),
                    "{flag}"
                );
            }
        }
    }
}

/// Issue #370: a repository that the user did not trust gets
/// `--setting-sources user` on each preset, on a start and on a resume, and
/// the instruction file ends with the note. A trusted repository gets no
/// `--setting-sources` and the instructions of the app only. The trust never
/// changes the mode of the preset.
#[test]
fn launch_maps_the_trust_of_the_repository_on_each_preset() {
    let id = SessionId::from(SESSION);
    let mut config = cfg(Path::new("/repo"));
    config.instructions = "the card".to_owned();
    let dir = tempfile::tempdir().unwrap();
    // M5 (`docs/design-m5.md`, section 10.1): `NoRepository`, the empty
    // folder of a moderator, loads only the user settings and gets no note.
    for trust in [
        RepoTrust::Trusted,
        RepoTrust::NotTrusted,
        RepoTrust::NoRepository,
    ] {
        config.repo_trust = trust;
        for preset in [
            PermissionPreset::Ask,
            PermissionPreset::EditWorktree,
            PermissionPreset::FullAuto,
        ] {
            config.permission_preset = preset;
            for session in [SessionArg::New(&id), SessionArg::Resume(&id)] {
                let args = strings(&launch::launch(&config, session, &files()).unwrap().args);
                let sources: Vec<usize> = args
                    .iter()
                    .enumerate()
                    .filter(|(_, arg)| arg.starts_with("--setting-sources"))
                    .map(|(at, _)| at)
                    .collect();
                match trust {
                    RepoTrust::Trusted => assert_eq!(sources, [] as [usize; 0], "{args:?}"),
                    RepoTrust::NotTrusted | RepoTrust::NoRepository => {
                        assert_eq!(sources.len(), 1, "{args:?}");
                        assert_eq!(args[sources[0]], "--setting-sources");
                        assert_eq!(args[sources[0] + 1], "user", "{args:?}");
                    }
                }
                let at = args
                    .iter()
                    .position(|arg| arg == "--permission-mode")
                    .unwrap();
                assert_eq!(args[at + 1], launch::permission_mode(preset));
                assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
                assert!(!args.iter().any(|arg| arg == "--bare"));
            }
        }
        let launch_dir = dir.path().join(format!("{trust:?}"));
        let written = write_launch_files(&launch_dir, &config).unwrap();
        let text = std::fs::read_to_string(&written.instructions).unwrap();
        match trust {
            RepoTrust::Trusted | RepoTrust::NoRepository => assert_eq!(text, "the card"),
            RepoTrust::NotTrusted => {
                assert_eq!(text, format!("the card\n\n{}", launch::UNTRUSTED_NOTE));
            }
        }
    }
    // The flag is in the flag check of `cli_env`, and in the recorded help.
    assert!(
        factory::descriptor()
            .required_flags
            .contains(&"--setting-sources")
    );
    let help = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_cli/claude/help-2.1.335.txt"),
    )
    .unwrap();
    assert!(help.contains("--setting-sources <sources>"));
}

#[test]
fn launch_refuses_bad_values() {
    let id = SessionId::from(SESSION);
    let mut config = cfg(Path::new("/repo"));
    config.model = Some("--bare".to_owned());
    assert!(matches!(
        launch::launch(&config, SessionArg::New(&id), &files()),
        Err(DriverError::InvalidConfig(_))
    ));
    config.model = None;
    let bad = SessionId::from("--bare");
    assert!(matches!(
        launch::launch(&config, SessionArg::Resume(&bad), &files()),
        Err(DriverError::UnknownSession(_))
    ));
    assert!(matches!(
        launch::launch(&config, SessionArg::New(&bad), &files()),
        Err(DriverError::InvalidConfig(_))
    ));
}

#[test]
fn the_launch_files_are_private_and_hold_the_content_of_design_5_4() {
    let dir = tempfile::tempdir().unwrap();
    let launch_dir = dir.path().join("launch");
    let config = cfg(Path::new("/repo"));
    let files = write_launch_files(&launch_dir, &config).unwrap();
    let mode = |path: &Path| platform::mode_of(path).unwrap() & 0o777;
    assert_eq!(mode(&launch_dir), 0o700);
    assert_eq!(mode(&files.mcp_config), 0o600);
    assert_eq!(mode(&files.instructions), 0o600);
    assert_eq!(
        std::fs::read_to_string(&files.mcp_config).unwrap(),
        format!(
            r#"{{"mcpServers":{{"room":{{"type":"http","url":"{}"}}}}}}"#,
            bus_url()
        )
    );
    assert_eq!(
        mcp_config_json(&config),
        std::fs::read_to_string(&files.mcp_config).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(&files.instructions).unwrap(),
        INSTRUCTIONS
    );
    // The directory must be new: an existing directory or file is refused.
    assert!(write_launch_files(&launch_dir, &config).is_err());
}

#[test]
fn the_required_flags_are_the_flags_that_launch_passes() {
    let id = SessionId::from(SESSION);
    let mut config = cfg(Path::new("/repo"));
    config.model = Some("model-x".to_owned());
    config.effort = Some(Effort::High);
    let mut passed: Vec<String> = Vec::new();
    for trust in [RepoTrust::Trusted, RepoTrust::NotTrusted] {
        config.repo_trust = trust;
        for session in [SessionArg::New(&id), SessionArg::Resume(&id)] {
            for arg in strings(&launch::launch(&config, session, &files()).unwrap().args) {
                if arg.starts_with('-') && !passed.contains(&arg) {
                    passed.push(arg);
                }
            }
        }
    }
    let descriptor = factory::descriptor();
    for flag in &passed {
        assert!(
            descriptor.required_flags.contains(&flag.as_str()),
            "{flag} is not in required_flags"
        );
    }
    for flag in descriptor.required_flags {
        assert!(
            passed.iter().any(|arg| arg == flag),
            "{flag} is never passed"
        );
    }
    assert_eq!(descriptor.required_flags, FLAGS);
}

/// The flags of `required` that `help_text` does not declare as a whole
/// word, without `undeclared`. A copy of `cli_env::missing_flags` of PR #85,
/// which is not merged: the wave 0 stub reports each flag as missing.
fn missing_flags(help_text: &str, required: &[&str], undeclared: &[&str]) -> Vec<String> {
    let word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    let declares = |flag: &str| {
        help_text.match_indices(flag).any(|(at, _)| {
            let before = help_text[..at].chars().next_back();
            let after = help_text[at + flag.len()..].chars().next();
            !before.is_some_and(word) && !after.is_some_and(word)
        })
    };
    let mut missing: Vec<String> = Vec::new();
    for flag in required {
        if undeclared.contains(flag) || declares(flag) || missing.iter().any(|m| m == flag) {
            continue;
        }
        missing.push((*flag).to_owned());
    }
    missing
}

/// The help text of `claude --help` of 2.1.335, recorded for issue #76
/// (`tests/fake_cli/claude/README.md`). The live test `tests/live_claude.rs`
/// runs the same check on the help text of the installed CLI.
fn recorded_help() -> String {
    let help = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_cli/claude/help-2.1.335.txt"),
    )
    .unwrap();
    assert!(help.starts_with("Usage: claude "));
    help
}

/// A real help text that lacks a required flag makes the provider not
/// usable, and the status names exactly the missing flag (review of PR
/// #125, P1-2).
#[test]
fn a_help_text_with_no_required_flag_names_exactly_that_flag() {
    let descriptor = factory::descriptor();
    let help = recorded_help().replace("--strict-mcp-config", "--no-such-option");
    let missing = missing_flags(
        &help,
        descriptor.required_flags,
        descriptor.undeclared_flags,
    );
    assert_eq!(missing, ["--strict-mcp-config"]);
    let error = ai_chatrooms::cli_env::ProviderError::MissingFlags {
        provider: descriptor.id.clone(),
        flags: missing,
    };
    assert_eq!(
        error.to_string(),
        "the CLI of claude does not have the flags --strict-mcp-config"
    );
}

#[test]
fn the_recorded_help_text_declares_each_required_flag() {
    let help = recorded_help();
    let descriptor = factory::descriptor();
    assert_eq!(
        missing_flags(
            &help,
            descriptor.required_flags,
            descriptor.undeclared_flags
        ),
        Vec::<String>::new()
    );
    // 2.1.335 names `--append-system-prompt-file` only as
    // `--append-system-prompt[-file]` in the text of `--bare`: with no
    // `undeclared_flags`, it is the one missing flag.
    assert_eq!(
        missing_flags(&help, descriptor.required_flags, &[]),
        ["--append-system-prompt-file"]
    );
    // The check itself finds a missing flag, and `--print` does not declare
    // `-p`.
    assert_eq!(missing_flags("  --print  ", &["-p"], &[]), ["-p"]);
    assert_eq!(
        missing_flags(&help, &["--no-such-flag"], &[]),
        ["--no-such-flag"]
    );
}

#[test]
fn no_descriptor_lists_a_login_directory_as_a_route_variable() {
    let descriptors = [
        ai_chatrooms::drivers::claude::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        )
        .descriptor()
        .clone(),
        ai_chatrooms::drivers::codex::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        )
        .descriptor()
        .clone(),
    ];
    for descriptor in descriptors {
        for keep in ["CLAUDE_CONFIG_DIR", "CODEX_HOME"] {
            assert!(
                !descriptor.route_variables.contains(&keep),
                "{} lists {keep}",
                descriptor.id
            );
        }
        // A descriptor with required flags needs help arguments (PR #85).
        if !descriptor.required_flags.is_empty() {
            assert!(!descriptor.help_args.is_empty(), "{}", descriptor.id);
        }
    }
    let claude = factory::descriptor();
    for name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ] {
        assert!(claude.route_variables.contains(&name), "{name}");
    }
}

// ---------------------------------------------------------------------------
// factory.rs: the credential check
// ---------------------------------------------------------------------------

#[tokio::test]
async fn credential_state_reads_the_json_of_auth_status() {
    let rig = Rig::new().await;
    let factory = new_factory(
        ai_chatrooms::catalog::builtin_entry(ai_chatrooms::drivers::claude::factory::PROVIDER_ID)
            .unwrap(),
    );
    let cases: &[(&str, &str, CredentialState)] = &[
        (
            r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","subscriptionType":"<plan>","email":"fake.user@example.com"}"#,
            "0",
            CredentialState::Subscription,
        ),
        (
            r#"{"loggedIn":false,"authMethod":"none","loginExpiresAt":null}"#,
            "1",
            CredentialState::LoginNeeded,
        ),
        (
            r#"{"loggedIn":false,"authMethod":"none","loginExpiresAt":null}"#,
            "0",
            CredentialState::LoginNeeded,
        ),
        (
            r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}"#,
            "0",
            CredentialState::ApiKey,
        ),
        ("Logged in as somebody", "0", CredentialState::Unknown),
    ];
    for (json, code, state) in cases {
        let env = rig.env_with(
            "normal",
            &[
                ("FAKE_CLAUDE_AUTH_JSON", json),
                ("FAKE_CLAUDE_AUTH_CODE", code),
            ],
        );
        assert_eq!(
            factory
                .credential_state(&fake_cli(), &env, rig.manager.as_ref())
                .await,
            *state,
            "{json} {code}"
        );
    }
    // A CLI that cannot start is `Unknown`.
    assert_eq!(
        factory
            .credential_state(
                Path::new("/nonexistent/claude"),
                &rig.env("normal"),
                rig.manager.as_ref()
            )
            .await,
        CredentialState::Unknown
    );
}

/// Issue #361 (F12 of the review): the credential check starts through the
/// spawner of `process/`, like each other child: a recorded child with the
/// owner `provider:claude`, in `/`, that is gone when the check returns.
#[tokio::test]
async fn the_credential_check_is_a_recorded_child_of_the_spawner() {
    let rig = Rig::new().await;
    let factory = new_factory(
        ai_chatrooms::catalog::builtin_entry(ai_chatrooms::drivers::claude::factory::PROVIDER_ID)
            .unwrap(),
    );
    let spawner = RecordingSpawner::new(Arc::clone(&rig.manager));
    let env = rig.env_with(
        "normal",
        &[(
            "FAKE_CLAUDE_AUTH_JSON",
            r#"{"loggedIn":false,"authMethod":"none"}"#,
        )],
    );
    assert_eq!(
        factory.credential_state(&fake_cli(), &env, &spawner).await,
        CredentialState::LoginNeeded
    );
    let specs = spawner.specs();
    assert_eq!(specs.len(), 1, "{specs:?}");
    assert_eq!(specs[0].owner, "provider:claude");
    assert_eq!(specs[0].program, fake_cli());
    assert_eq!(specs[0].args, factory::AUTH_STATUS_ARGS);
    assert_eq!(specs[0].cwd, Path::new("/"));
    assert!(rig.manager.live_children().is_empty());
}

/// Issue #361: a spawner that records each spec and starts the child
/// through the process manager.
struct RecordingSpawner {
    inner: Arc<ProcessManager>,
    specs: std::sync::Mutex<Vec<ChildSpec>>,
}

impl RecordingSpawner {
    fn new(inner: Arc<ProcessManager>) -> Self {
        Self {
            inner,
            specs: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn specs(&self) -> Vec<ChildSpec> {
        self.specs.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ProcessSpawner for RecordingSpawner {
    async fn spawn(&self, spec: ChildSpec) -> Result<ManagedChild, ProcessError> {
        self.specs.lock().unwrap().push(spec.clone());
        self.inner.spawn(spec).await
    }
}

// ---------------------------------------------------------------------------
// driver.rs: start and resume
// ---------------------------------------------------------------------------

#[tokio::test]
async fn start_sends_initialize_and_mcp_status_then_session_ready_one_time() {
    let rig = Rig::new().await;
    let (mut driver, mut events, id) = started(&rig, "normal").await;
    // The session ID is a UUIDv4, as in each spike (review of PR #125, P2-5).
    assert_eq!(
        uuid::Uuid::parse_str(id.as_str())
            .unwrap()
            .get_version_num(),
        4
    );
    let lines = rig.stdin_lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains(r#""subtype":"initialize""#), "{lines:?}");
    assert!(lines[1].contains(r#""subtype":"mcp_status""#), "{lines:?}");
    let args = rig
        .recorded()
        .into_iter()
        .find(|line| line.starts_with("ARGS "))
        .unwrap();
    assert!(args.contains(&format!("--session-id {id}")), "{args}");
    // The card of each start replaces the recorded system prompt (#196).
    assert!(args.contains("--system-prompt-snapshot off"), "{args}");
    // The fake read the bus URL from the file.
    assert!(
        rig.recorded()
            .iter()
            .any(|line| line.starts_with("MCP ") && line.contains(TOKEN))
    );
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
    // The model list comes from the `initialize` reply.
    let reply: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(fixtures().join("turn-control/initialize/stdout.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let models = models_from_initialize(&reply["response"]["response"]).unwrap();
    assert_eq!(driver.list_models().await.unwrap().models, models);
    let capabilities = driver.capabilities();
    // The tested values of PRD 6.1, with `steer: true` from M4 (design-m4
    // 7.2). The factory gives the same value.
    assert!(capabilities.resume && capabilities.reports_context_usage);
    assert!(capabilities.compact && capabilities.compact_keep && capabilities.permission_requests);
    assert!(capabilities.list_sessions && capabilities.set_model_live && capabilities.interrupt);
    assert!(capabilities.steer);
    assert_eq!(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID
            )
            .unwrap()
        )
        .capabilities(),
        capabilities
    );
    assert_quiet(&mut events).await;
    let child = rig.live_child();
    driver.shutdown().await.unwrap();
    assert_gone(child).await;
    assert!(rig.launch_dirs().is_empty());
}

/// A launch directory that an earlier core left (a crash) goes at the first
/// start of the member. Other entries of the scratch directory stay.
#[tokio::test]
async fn start_removes_old_launch_directories_of_the_member() {
    let rig = Rig::new().await;
    let old = rig
        .scratch()
        .join("claude-00000000-0000-4000-8000-000000000000");
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("mcp.json"), "{}").unwrap();
    let other = rig.scratch().join("other");
    std::fs::create_dir(&other).unwrap();
    let (mut driver, _events, _id) = started(&rig, "normal").await;
    assert!(!old.exists());
    assert!(other.exists());
    driver.shutdown().await.unwrap();
    assert_eq!(rig.launch_dirs(), vec![other]);
}

#[tokio::test]
async fn start_with_a_model_of_the_list_passes_it() {
    let rig = Rig::new().await;
    let (mut driver, mut events) = rig.driver("normal").await;
    let reply: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(fixtures().join("turn-control/initialize/stdout.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let models = models_from_initialize(&reply["response"]["response"]).unwrap();
    let model = models
        .iter()
        .find(|m| !m.effort_levels.is_empty() && !m.is_default)
        .unwrap();
    let mut config = cfg(&rig.work());
    config.model = Some(model.id.clone());
    config.effort = Some(model.effort_levels[0]);
    driver.start(&config).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    let args = rig
        .recorded()
        .into_iter()
        .find(|l| l.starts_with("ARGS "))
        .unwrap();
    assert!(args.contains(&format!("--model {}", model.id)), "{args}");
    driver.shutdown().await.unwrap();
}

/// Each failed start check gives its error, sends no event, stops the
/// process and removes the launch files.
#[tokio::test]
async fn each_failed_start_check_gives_its_error_and_leaves_nothing() {
    let rig = Rig::new().await;
    type Check = fn(&DriverError) -> bool;
    let cases: &[(&str, Check)] = &[
        ("route_api_key", |e| {
            matches!(
                e,
                DriverError::StartCheck {
                    check: StartCheck::Route,
                    ..
                }
            )
        }),
        ("route_bedrock", |e| {
            matches!(
                e,
                DriverError::StartCheck {
                    check: StartCheck::Route,
                    ..
                }
            )
        }),
        ("no_credential", |e| {
            matches!(e, DriverError::LoginNeeded(_))
        }),
        ("bus_failed", |e| {
            matches!(
                e,
                DriverError::StartCheck {
                    check: StartCheck::BusConnection,
                    ..
                }
            )
        }),
        ("isolation", |e| {
            matches!(
                e,
                DriverError::StartCheck {
                    check: StartCheck::McpIsolation,
                    ..
                }
            )
        }),
        ("control_error", |e| matches!(e, DriverError::Protocol(_))),
        ("exit_on_start", |e| {
            matches!(e, DriverError::Exited { code: Some(1) })
        }),
        ("exit_on_init", |e| {
            matches!(e, DriverError::Exited { code: Some(3) })
        }),
        ("login_on_init", |e| {
            matches!(e, DriverError::LoginNeeded(_))
        }),
    ];
    for (scenario, check) in cases {
        let (mut driver, mut events) = rig.driver(scenario).await;
        let error = driver.start(&cfg(&rig.work())).await.unwrap_err();
        assert!(check(&error), "{scenario}: {error:?}");
        let text = format!("{error} {error:?}");
        assert!(!text.contains(TOKEN), "{scenario}: {text}");
        assert!(!text.contains(EMAIL), "{scenario}: {text}");
        assert!(rig.manager.live_children().is_empty(), "{scenario}");
        assert!(rig.launch_dirs().is_empty(), "{scenario}");
        assert_quiet(&mut events).await;
        // The driver is closed: a call returns `NoSession`, `shutdown` works.
        assert!(matches!(
            driver.prompt(input("i1", "hello")).await,
            Err(DriverError::NoSession)
        ));
        driver.shutdown().await.unwrap();
        assert_eq!(rig.fake_failures(), Vec::<String>::new(), "{scenario}");
    }
}

#[tokio::test]
async fn a_model_that_is_not_in_the_list_is_invalid_config() {
    let rig = Rig::new().await;
    let (mut driver, mut events) = rig.driver("normal").await;
    let mut config = cfg(&rig.work());
    config.model = Some("no-such-model".to_owned());
    let error = driver.start(&config).await.unwrap_err();
    assert!(matches!(error, DriverError::InvalidConfig(_)), "{error:?}");
    assert!(rig.manager.live_children().is_empty());
    assert_quiet(&mut events).await;
}

#[tokio::test]
async fn start_waits_while_the_bus_is_pending() {
    let rig = Rig::new().await;
    let (mut driver, _events, _id) = started(&rig, "bus_pending").await;
    let polls = rig
        .stdin_lines()
        .iter()
        .filter(|line| line.contains("mcp_status"))
        .count();
    assert_eq!(polls, 3);
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_slow_answer_inside_the_limit_works_and_stderr_noise_does_not_block() {
    let rig = Rig::new().await;
    let (mut driver, _events, _id) = started(&rig, "slow_init").await;
    driver.shutdown().await.unwrap();

    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::DEBUG);
    let (mut driver, _events, _id) = started(&rig, "stderr_noise").await;
    driver.shutdown().await.unwrap();
    let text = logs.text();
    // The stderr lines are logged at debug level, with the token replaced.
    assert!(text.contains("claude: stderr"), "no stderr line in the log");
    assert!(text.contains("/mcp/<token>"), "the token is not replaced");
    assert!(!text.contains(TOKEN), "the token is in the log");
}

/// Issue #471: the WARN line of a failed start names the working directory
/// (home as `~`) and the kind of the error. The text of the error (here the
/// error of the spawn, with the path of the CLI) goes only to debug.
#[tokio::test]
async fn a_failed_start_logs_the_folder_and_the_kind_and_the_text_only_at_debug() {
    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::DEBUG);
    let (mut driver, _events) = rig.driver("normal").await;
    let gone = rig.dir.path().join("gone-folder");
    let error = driver.start(&cfg(&gone)).await.unwrap_err();
    assert!(error.to_string().contains("cannot start"), "{error}");
    let text = logs.text();
    let folder = format!("folder={}", ai_chatrooms::logging::shown_path(&gone));
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("claude: the start failed"))
        .collect();
    assert!(
        lines.iter().any(|line| line.contains(" WARN ")
            && line.contains(&folder)
            && line.contains("kind=Process")),
        "{text}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains(" DEBUG ") && line.contains("cannot start")),
        "{text}"
    );
    for line in text.lines().filter(|line| line.contains("cannot start")) {
        assert!(
            line.contains(" DEBUG "),
            "the error text above debug: {line}"
        );
    }
}

/// A CLI that never answers: the wait has a limit. The limit is short and
/// real: the process layer writes its record to SQLite at a spawn, and a
/// paused clock would end the waits of the database pool. The test checks
/// the step that timed out (#140).
#[tokio::test]
async fn a_silent_cli_gives_timeout_and_is_stopped() {
    // Long enough for the `initialize` reply of the fake on a loaded
    // machine, so that `silent_mcp` waits at `mcp_status`.
    let limits = Limits {
        control: fake_time(Duration::from_secs(4), 2),
        ..Limits::default()
    };
    for scenario in ["silent_init", "silent_mcp"] {
        let rig = Rig::new().await;
        let (mut driver, mut events) = rig
            .driver_with(
                new_factory_with_limits(
                    ai_chatrooms::catalog::builtin_entry(
                        ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                    )
                    .unwrap(),
                    limits.clone(),
                ),
                scenario,
                EVENT_CHANNEL_CAPACITY,
            )
            .await;
        let error = driver.start(&cfg(&rig.work())).await.unwrap_err();
        assert!(
            matches!(error, DriverError::Timeout(_)),
            "{scenario}: {error:?}"
        );
        // The time limit is the one of the silent step (#140): `silent_mcp`
        // answered `initialize` and the driver sent `mcp_status`.
        let asked_mcp = rig
            .stdin_lines()
            .iter()
            .any(|line| line.contains(r#""subtype":"mcp_status""#));
        assert_eq!(asked_mcp, scenario == "silent_mcp", "{scenario}");
        assert!(rig.manager.live_children().is_empty(), "{scenario}");
        assert!(rig.launch_dirs().is_empty(), "{scenario}");
        assert_quiet(&mut events).await;
    }
    // The bus stays `pending`: short real limits, because the fake answers
    // through real pipes, and a paused clock would end the wait for each
    // answer.
    let rig = Rig::new().await;
    let limits = Limits {
        bus_connect: Duration::from_millis(300),
        bus_poll: Duration::from_millis(50),
        ..Limits::default()
    };
    let (mut driver, _events) = rig
        .driver_with(
            new_factory_with_limits(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
                limits,
            ),
            "bus_pending_forever",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    let error = driver.start(&cfg(&rig.work())).await.unwrap_err();
    assert!(
        matches!(
            error,
            DriverError::StartCheck {
                check: StartCheck::BusConnection,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(rig.manager.live_children().is_empty());
}

/// One deadline holds for the whole `start` (review of PR #125, P2-2). When
/// it ends while the bus is `pending`, the error is the bus check, not a
/// time limit, so that the supervisor gets the specific error. A silent CLI
/// gives `Timeout` at the deadline, not after the longer step limit.
#[tokio::test]
async fn the_deadline_of_start_keeps_the_specific_error() {
    // The deadline is far shorter than the step limits (30 s), and long
    // enough for the first replies of the fake on a loaded machine.
    let limits = Limits {
        open: fake_time(Duration::from_secs(4), 2),
        bus_poll: Duration::from_millis(50),
        ..Limits::default()
    };
    for (scenario, bus) in [("bus_pending_forever", true), ("silent_init", false)] {
        let rig = Rig::new().await;
        let (mut driver, mut events) = rig
            .driver_with(
                new_factory_with_limits(
                    ai_chatrooms::catalog::builtin_entry(
                        ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                    )
                    .unwrap(),
                    limits.clone(),
                ),
                scenario,
                EVENT_CHANNEL_CAPACITY,
            )
            .await;
        let begin = std::time::Instant::now();
        let error = driver.start(&cfg(&rig.work())).await.unwrap_err();
        assert!(
            begin.elapsed() < Duration::from_secs(12),
            "{scenario}: {:?}",
            begin.elapsed()
        );
        if bus {
            assert!(
                matches!(
                    error,
                    DriverError::StartCheck {
                        check: StartCheck::BusConnection,
                        ..
                    }
                ),
                "{scenario}: {error:?}"
            );
        } else {
            assert!(
                matches!(error, DriverError::Timeout(_)),
                "{scenario}: {error:?}"
            );
        }
        assert!(rig.manager.live_children().is_empty(), "{scenario}");
        assert_quiet(&mut events).await;
    }
    // The default deadline and the stop after a failed check fit the limit
    // of 60 s of the supervisor (#72).
    let limits = Limits::default();
    assert!(limits.open + limits.stop_limit + Duration::from_secs(1) < Duration::from_secs(55));
}

#[tokio::test]
async fn resume_passes_the_id_and_sends_session_ready() {
    let rig = Rig::new().await;
    let (mut driver, mut events) = rig.driver("normal").await;
    let id = SessionId::from(SESSION);
    driver.resume(&cfg(&rig.work()), &id).await.unwrap();
    assert_eq!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            session_id: id.clone(),
            route: Route::Subscription
        }
    );
    let args = rig
        .recorded()
        .into_iter()
        .find(|l| l.starts_with("ARGS "))
        .unwrap();
    assert!(args.contains(&format!("--resume {SESSION}")), "{args}");
    assert!(!args.contains("--session-id"), "{args}");
    // With the default `on`, the CLI ignores the card of a resume (#196).
    assert!(args.contains("--system-prompt-snapshot off"), "{args}");
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
    driver.shutdown().await.unwrap();
}

/// #490: each start and each resume asks for the thinking summary. A CLI
/// that refuses the option gets one new start with no option, and the agent
/// runs a turn. The first process and its files are gone.
#[tokio::test]
async fn a_cli_that_refuses_the_thinking_option_still_runs_a_turn() {
    for (scenario, resume) in [
        ("normal", false),
        ("old_cli", false),
        ("old_cli", true),
        ("old_value", false),
    ] {
        let rig = Rig::new().await;
        let (mut driver, mut events) = rig.driver(scenario).await;
        let id = if resume {
            let id = SessionId::from(SESSION);
            driver.resume(&cfg(&rig.work()), &id).await.unwrap();
            id
        } else {
            driver.start(&cfg(&rig.work())).await.unwrap()
        };
        // The refused process sent no event.
        assert_eq!(
            next(&mut events).await,
            DriverEvent::SessionReady {
                session_id: id,
                route: Route::Subscription
            }
        );
        let starts: Vec<String> = rig
            .recorded()
            .into_iter()
            .filter(|line| line.starts_with("ARGS "))
            .collect();
        let option = " --thinking-display summarized";
        let with: Vec<bool> = starts.iter().map(|args| args.contains(option)).collect();
        if scenario == "normal" {
            assert_eq!(with, [true]);
        } else {
            assert_eq!(with, [true, false], "{scenario}");
            assert_eq!(starts[0].replace(option, "").contains("--resume"), resume);
            assert_eq!(starts[1].contains("--resume"), resume);
        }
        assert_eq!(rig.manager.live_children().len(), 1, "{scenario}");
        assert_eq!(rig.launch_dirs().len(), 1, "{scenario}");
        driver.prompt(input("in-1", "hello")).await.unwrap();
        let turn = until(&mut events, is_turn_end).await;
        assert_eq!(turn_stop(&turn), Some(StopReason::Completed), "{scenario}");
        driver.shutdown().await.unwrap();
        assert_eq!(rig.fake_failures(), Vec::<String>::new(), "{scenario}");
    }
}

/// #431, issue #563 (`docs/design-agent-identity.md`, section 7.2): the
/// start binds the token to the CLI process that `process/` started, and
/// seals the record when the bus check passes. R3: the CLI gets the
/// loopback names in `NO_PROXY` and `no_proxy`.
#[tokio::test]
async fn the_start_binds_the_cli_process_and_seals_it_after_the_bus_check() {
    let rig = Rig::new().await;
    let (mut driver, mut events) = rig.driver("normal").await;
    let cfg = cfg(&rig.work());
    assert!(cfg.bus_url.peer().bound().is_none());
    let id = driver.start(&cfg).await.unwrap();
    assert!(
        matches!(next(&mut events).await, DriverEvent::SessionReady { session_id, .. } if session_id == id)
    );
    let bound = cfg
        .bus_url
        .peer()
        .bound()
        .expect("the start binds the token");
    assert_eq!(bound.leader(), rig.live_child());
    assert!(
        bound.is_sealed(),
        "the bus check passed: the record is sealed"
    );
    let proxy: Vec<String> = rig
        .recorded()
        .into_iter()
        .filter(|line| line.starts_with("NO_PROXY "))
        .collect();
    assert_eq!(proxy, [format!("NO_PROXY {}", expected_no_proxy())], "R3");
    driver.shutdown().await.unwrap();
}

/// R3: the line `"<NO_PROXY> <no_proxy>"` that a fake CLI writes when the
/// user has no value, derived from the system (`<unset>` for a name that
/// the system does not have apart: on Windows the two names are one
/// variable, and the shell of the fake sees only `NO_PROXY`).
fn expected_no_proxy() -> String {
    let set = ai_chatrooms::drivers::loopback_no_proxy(&AgentEnv::from_vars(BTreeMap::new()));
    let value_of = |name: &str| {
        set.iter()
            .find(|(known, _)| known == name)
            .map_or_else(|| "<unset>".to_owned(), |(_, value)| value.clone())
    };
    format!("{} {}", value_of("NO_PROXY"), value_of("no_proxy"))
}

/// #431, design 11.1 (review of PR #597, P2-2, M28): the slot is bound
/// before the driver writes its first control request to the CLI.
#[cfg(unix)]
#[tokio::test]
async fn the_bind_comes_before_the_first_control_request() {
    let rig = Rig::new().await;
    let cfg = cfg(&rig.work());
    let relay = StdinRelay::new(
        Arc::clone(&rig.manager) as Arc<dyn ProcessSpawner>,
        &cfg.bus_url,
        "\"control_request\"",
    );
    let (events, mut receiver) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let mut driver = new_factory(
        ai_chatrooms::catalog::builtin_entry(ai_chatrooms::drivers::claude::factory::PROVIDER_ID)
            .unwrap(),
    )
    .create(DriverContext {
        member: member(),
        executable: fake_cli(),
        env: rig.env("normal"),
        spawner: Arc::clone(&relay) as Arc<dyn ProcessSpawner>,
        scratch_dir: rig.scratch(),
        events,
        route: Route::Subscription,
    })
    .await
    .unwrap();
    driver.start(&cfg).await.unwrap();
    assert!(matches!(
        next(&mut receiver).await,
        DriverEvent::SessionReady { .. }
    ));
    let seen = relay.seen();
    assert!(!seen.is_empty(), "the relay saw the control requests");
    assert!(seen.iter().all(|bound| *bound), "{seen:?}");
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

/// #431, design 7.5 and 11.1 (review of PR #597, P2-2, M27): a failed check
/// of a `system/init` after the seal names the cause only when the slot has
/// the mark.
#[tokio::test]
async fn a_system_init_with_no_bus_names_the_cause_only_with_the_mark() {
    for marked in [false, true] {
        let rig = Rig::new().await;
        let (mut driver, mut events) = rig.driver("init_no_bus").await;
        let cfg = cfg(&rig.work());
        driver.start(&cfg).await.unwrap();
        assert!(matches!(
            next(&mut events).await,
            DriverEvent::SessionReady { .. }
        ));
        assert!(cfg.bus_url.peer().bound().unwrap().is_sealed());
        if marked {
            cfg.bus_url.peer().mark_refused();
        }
        driver.prompt(input("i1", "hello")).await.unwrap();
        let got = until(&mut events, is_exited).await;
        let message = got
            .iter()
            .find_map(|event| match event {
                DriverEvent::Error {
                    message,
                    recoverable: false,
                    ..
                } if message.contains("bus MCP server is not") => Some(message.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{got:?}"));
        assert_eq!(
            message.ends_with(ai_chatrooms::bus_mcp::PEER_REFUSED_CAUSE),
            marked,
            "{message}"
        );
        assert!(!message.contains(TOKEN));
        driver.shutdown().await.unwrap();
    }
}

/// #431: a failed bus check does not seal the record. #490: the second
/// process of a CLI that refuses `--thinking-display` gets the bind (the
/// first process ended), and the seal.
#[tokio::test]
async fn a_failed_bus_check_does_not_seal_and_the_thinking_retry_binds_again() {
    let rig = Rig::new().await;
    let (mut driver, _events) = rig.driver("bus_failed").await;
    let failed = cfg(&rig.work());
    driver.start(&failed).await.unwrap_err();
    let bound = failed
        .bus_url
        .peer()
        .bound()
        .expect("the spawn binds the token");
    assert!(!bound.is_sealed());
    driver.shutdown().await.unwrap();

    let rig = Rig::new().await;
    let (mut driver, mut events) = rig.driver("old_cli").await;
    let retried = cfg(&rig.work());
    driver.start(&retried).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    let starts = rig
        .recorded()
        .into_iter()
        .filter(|line| line.starts_with("ARGS "))
        .count();
    assert_eq!(starts, 2, "the retry ran");
    let bound = retried.bus_url.peer().bound().unwrap();
    assert_eq!(bound.leader(), rig.live_child(), "the second process");
    assert!(bound.is_sealed());
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

/// #431 (`docs/design-agent-identity.md`, section 7.5): a failed bus check
/// names the cause and the next step only when the bus refused a request of
/// this CLI (the mark of the bind slot).
#[tokio::test]
async fn a_failed_bus_check_names_the_cause_only_with_the_mark() {
    let limits = Limits {
        bus_connect: Duration::from_millis(600),
        bus_poll: Duration::from_millis(50),
        ..Limits::default()
    };
    for marked in [false, true] {
        let rig = Rig::new().await;
        let (mut driver, _events) = rig
            .driver_with(
                new_factory_with_limits(
                    ai_chatrooms::catalog::builtin_entry(
                        ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                    )
                    .unwrap(),
                    limits.clone(),
                ),
                "bus_pending_forever",
                EVENT_CHANNEL_CAPACITY,
            )
            .await;
        let cfg = cfg(&rig.work());
        // The bus refuses a request of the CLI after the bind, as the bus
        // does while the CLI connects.
        let marker = marked.then(|| {
            let url = cfg.bus_url.clone();
            tokio::spawn(async move {
                // A time limit, so that a start with no bind fails the test
                // and does not hang it.
                let bound = async {
                    while url.peer().bound().is_none() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                };
                tokio::time::timeout(Duration::from_secs(10), bound)
                    .await
                    .expect("the start binds the token");
                url.peer().mark_refused();
            })
        });
        let error = driver.start(&cfg).await.unwrap_err();
        if let Some(marker) = marker {
            marker.await.expect("the bind came before the time limit");
        }
        let DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message,
        } = &error
        else {
            panic!("{error:?}");
        };
        assert_eq!(
            message.ends_with(ai_chatrooms::bus_mcp::PEER_REFUSED_CAUSE),
            marked,
            "{message}"
        );
        assert_eq!(
            message
                .matches(ai_chatrooms::bus_mcp::PEER_REFUSED_CAUSE)
                .count(),
            usize::from(marked)
        );
        assert!(!format!("{error} {error:?}").contains(TOKEN));
        driver.shutdown().await.unwrap();
    }
}

/// #490: each other failure of a start gives no second start.
#[tokio::test]
async fn another_failed_start_gives_no_second_start() {
    for scenario in ["exit_on_start", "bus_failed", "login_on_init"] {
        let rig = Rig::new().await;
        let (mut driver, _events) = rig.driver(scenario).await;
        driver.start(&cfg(&rig.work())).await.unwrap_err();
        let starts = rig
            .recorded()
            .iter()
            .filter(|line| line.starts_with("ARGS "))
            .count();
        assert_eq!(starts, 1, "{scenario}");
    }
}

#[tokio::test]
async fn resume_of_an_unknown_session_is_unknown_session() {
    for scenario in ["unknown_session", "unknown_session_late"] {
        let rig = Rig::new().await;
        let (mut driver, mut events) = rig.driver(scenario).await;
        let id = SessionId::from(SESSION);
        let error = driver.resume(&cfg(&rig.work()), &id).await.unwrap_err();
        assert!(
            matches!(&error, DriverError::UnknownSession(got) if got == SESSION),
            "{scenario}: {error:?}"
        );
        assert!(rig.manager.live_children().is_empty());
        assert!(rig.launch_dirs().is_empty());
        assert_quiet(&mut events).await;
    }
}

// ---------------------------------------------------------------------------
// driver.rs: turns
// ---------------------------------------------------------------------------

#[tokio::test]
async fn prompt_writes_the_exact_line_and_the_turn_events_arrive_in_order() {
    let rig = Rig::new().await;
    let (mut driver, mut events, id) = started(&rig, "normal").await;
    let turn_input = input(
        "0193b2c4-0000-7000-8000-000000000001",
        "Reply with the word ok.\nSecond line \"quoted\"",
    );
    let turn_id = driver.prompt(turn_input.clone()).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert_eq!(
        got[0],
        DriverEvent::TurnStarted {
            turn_id: turn_id.clone()
        }
    );
    let expected = expected_turn(&fixtures().join("stdout.jsonl"), &id, &turn_input.id);
    assert_eq!(normalized(&got), normalized(&expected));
    assert!(
        got.iter()
            .any(|e| matches!(e, DriverEvent::TextDelta { .. }))
    );
    assert!(got.iter().any(|e| matches!(e, DriverEvent::Usage { .. })));
    let DriverEvent::TurnCompleted {
        turn_id: done,
        stop,
        inputs,
    } = got.last().unwrap()
    else {
        unreachable!()
    };
    assert_eq!(
        (done, *stop, inputs),
        (
            &turn_id,
            StopReason::Completed,
            &vec![turn_input.id.clone()]
        )
    );
    // The `uuid` of the message is a UUIDv4 that the driver made, as in
    // each spike. The text is the exact text of the input.
    let user_line = rig.stdin_lines().pop().unwrap();
    let value: serde_json::Value = serde_json::from_str(&user_line).unwrap();
    let wire = value["uuid"].as_str().unwrap();
    assert_eq!(uuid::Uuid::parse_str(wire).unwrap().get_version_num(), 4);
    assert_ne!(wire, turn_input.id.as_str());
    assert_eq!(
        user_line,
        user_message(&InputId::from(wire), &turn_input.text)
    );

    // A second turn on the same process.
    let second = driver.prompt(input("i2", "again")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert_eq!(got[0], DriverEvent::TurnStarted { turn_id: second });
    assert_quiet(&mut events).await;
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

/// The turn starts and ends of a list of events, with `prompt` for the turn
/// ID that `prompt` returned and `cli` for each other ID.
fn turn_marks(events: &[DriverEvent], prompt: &TurnId) -> Vec<String> {
    let name = |id: &TurnId| if id == prompt { "prompt" } else { "cli" };
    events
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TurnStarted { turn_id } => Some(format!("start {}", name(turn_id))),
            DriverEvent::TurnCompleted {
                turn_id,
                stop,
                inputs,
            } => Some(format!(
                "end {} {} {:?}",
                name(turn_id),
                stop.as_str(),
                inputs.iter().map(InputId::as_str).collect::<Vec<_>>()
            )),
            DriverEvent::Exited { .. } => Some("exited".to_owned()),
            _ => None,
        })
        .collect()
}

/// Issue #201: the CLI starts a turn by itself in the moment when the
/// driver writes a prompt (the recording `turn-control/prompt-race`, through
/// the fake CLI). The driver reports that turn as a turn of the CLI with no
/// input. The turn of the prompt starts at its `command_lifecycle` `started`
/// line, with the ID that `prompt` returned, and lists the input. Then the
/// same order when the process exits in the turn of the prompt: that turn
/// ends `Failed` with the input, so the supervisor sends it again.
#[tokio::test]
async fn a_turn_of_the_cli_at_the_write_of_a_prompt_is_not_the_turn_of_the_prompt() {
    for scenario in ["prompt_race", "prompt_race_exit"] {
        let rig = Rig::new().await;
        let (mut driver, mut events, _id) = started(&rig, scenario).await;
        let first = driver.prompt(input("i1", "start a task")).await.unwrap();
        let got = until(&mut events, is_turn_end).await;
        assert_eq!(
            turn_marks(&got, &first),
            ["start prompt", "end prompt completed [\"i1\"]"]
        );
        let turn_id = driver.prompt(input("i2", "second")).await.unwrap();
        if scenario == "prompt_race" {
            let got = until(&mut events, |event| {
                matches!(event, DriverEvent::TurnCompleted { inputs, .. } if !inputs.is_empty())
            })
            .await;
            assert_eq!(
                turn_marks(&got, &turn_id),
                [
                    "start cli",
                    "end cli completed []",
                    "start prompt",
                    "end prompt completed [\"i2\"]"
                ],
                "{scenario}"
            );
            assert!(
                got.iter()
                    .any(|e| matches!(e, DriverEvent::TextDelta { text } if text == "second"))
            );
            assert_quiet(&mut events).await;
        } else {
            let got = until(&mut events, is_exited).await;
            assert_eq!(
                turn_marks(&got, &turn_id),
                [
                    "start cli",
                    "end cli completed []",
                    "start prompt",
                    "end prompt failed [\"i2\"]",
                    "exited"
                ],
                "{scenario}"
            );
        }
        driver.shutdown().await.unwrap();
        assert_eq!(rig.fake_failures(), Vec::<String>::new());
    }
}

/// Issue #201: the CLI takes the prompt into the turn that it started by
/// itself (`command_lifecycle` `started` while that turn runs, and the
/// `uuid` in `user_message_uuids` of its `result`). That turn lists the
/// input, and the turn of the ID that `prompt` returned never starts.
#[tokio::test]
async fn a_turn_of_the_cli_that_takes_the_prompt_lists_the_input() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "prompt_joined").await;
    driver.prompt(input("i1", "start a task")).await.unwrap();
    until(&mut events, is_turn_end).await;
    let turn_id = driver.prompt(input("i2", "second")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert_eq!(
        turn_marks(&got, &turn_id),
        ["start cli", "end cli completed [\"i2\"]"]
    );
    assert_quiet(&mut events).await;
    // The next prompt works: no prompt waits.
    let next_turn = driver.prompt(input("i3", "third")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert_eq!(
        turn_marks(&got, &next_turn),
        ["start cli", "end cli completed [\"i3\"]"]
    );
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

#[tokio::test]
async fn a_turn_with_a_bus_tool_call_gives_tool_events() {
    let rig = Rig::new().await;
    let (mut driver, mut events, id) = started(&rig, "tool").await;
    let turn_input = input("i1", "Call the echo tool.");
    driver.prompt(turn_input.clone()).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    let expected = expected_turn(
        &fixtures().join("bus/mcp-echo/stdout.jsonl"),
        &id,
        &turn_input.id,
    );
    assert_eq!(normalized(&got), normalized(&expected));
    assert!(
        got.iter()
            .any(|e| matches!(e, DriverEvent::ToolCall { name, .. } if name == "mcp__room__echo"))
    );
    assert!(
        got.iter()
            .any(|e| matches!(e, DriverEvent::ToolResult { ok: true, .. }))
    );
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_second_prompt_in_a_turn_is_turn_running() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "hang_turn").await;
    driver.prompt(input("i1", "first")).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        driver.prompt(input("i2", "second")).await,
        Err(DriverError::TurnRunning)
    ));
    // A turn input that starts with `/` is refused.
    assert!(matches!(
        driver.prompt(input("i3", "  /compact")).await,
        Err(DriverError::Protocol(_))
    ));
    driver.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failed_turn_and_a_login_error_end_the_turn_failed() {
    for (scenario, kind) in [
        ("failed_turn", ErrorKind::Other),
        ("login_turn", ErrorKind::LoginNeeded),
    ] {
        let rig = Rig::new().await;
        let (mut driver, mut events, _id) = started(&rig, scenario).await;
        let turn_id = driver.prompt(input("i1", "hello")).await.unwrap();
        let got = until(&mut events, is_turn_end).await;
        let n = got.len();
        assert!(
            matches!(&got[n - 2], DriverEvent::Error { kind: k, recoverable: false, .. } if *k == kind),
            "{scenario}: {got:?}"
        );
        assert_eq!(
            got[n - 1],
            DriverEvent::TurnCompleted {
                turn_id,
                stop: StopReason::Failed,
                inputs: vec![InputId::from("i1")]
            }
        );
        driver.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn the_cli_exits_in_a_turn_the_turn_fails_then_exited_and_nothing_after() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "exit_mid_turn").await;
    let child = rig.live_child();
    let turn_id = driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_exited).await;
    let n = got.len();
    assert!(
        matches!(&got[n - 3], DriverEvent::Error { message, recoverable: false, .. } if message.contains("fake crash in a turn")),
        "{got:?}"
    );
    assert_eq!(
        got[n - 2],
        DriverEvent::TurnCompleted {
            turn_id,
            stop: StopReason::Failed,
            inputs: vec![InputId::from("i1")]
        }
    );
    assert_eq!(got[n - 1], DriverEvent::Exited { code: Some(1) });
    assert_quiet(&mut events).await;
    assert_gone(child).await;
    // Each call after the exit returns `Exited`.
    assert!(matches!(
        driver.prompt(input("i2", "again")).await,
        Err(DriverError::Exited { code: Some(1) })
    ));
    assert!(matches!(
        driver.interrupt().await,
        Err(DriverError::Exited { .. })
    ));
    // The launch files go with the process.
    assert!(rig.launch_dirs().is_empty());
    driver.shutdown().await.unwrap();
}

/// A line that is not JSON and a line of more than 32 MiB: the reader drops
/// them and keeps reading. The debug log shows the bound of the stdout
/// reader (review of PR #125, P2-3).
#[tokio::test]
async fn a_malformed_and_an_over_long_line_do_not_break_the_turn() {
    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::DEBUG);
    let (mut driver, mut events, _id) = started(&rig, "malformed").await;
    driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert!(
        matches!(
            got.last(),
            Some(DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            })
        ),
        "{got:?}"
    );
    driver.shutdown().await.unwrap();
    let text = logs.text();
    assert!(
        text.contains("claude: a stdout line is too long; only its start is read"),
        "the stdout bound is not in the log"
    );
    assert!(
        text.contains("bytes=33554500"),
        "the length of the cut line"
    );
}

/// One stderr line of 100 000 bytes: the stderr reader keeps at most
/// `MAX_STDERR_LINE` bytes of it (review of PR #125, P2-3).
#[tokio::test]
async fn a_long_stderr_line_is_cut() {
    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::DEBUG);
    let (mut driver, _events, _id) = started(&rig, "stderr_long_line").await;
    driver.shutdown().await.unwrap();
    let text = logs.text();
    let line = text
        .lines()
        .find(|line| line.contains("claude: stderr") && line.contains("bytes=100000"))
        .expect("the long stderr line in the log");
    assert!(
        line.contains("cut=true"),
        "{}",
        &line[..200.min(line.len())]
    );
    // The kept text is cut to the error limit: no 100 000 bytes in the log.
    assert!(line.len() < 2 * 1024, "{}", line.len());
    const { assert!(ai_chatrooms::drivers::claude::driver::MAX_STDERR_LINE < 100_000) };
}

/// PRD 8.6: a turn with no event for the silence limit gets one warning, an
/// `Error { recoverable: true }`, and is not stopped. `lost_result` lost no
/// line: the CLI gave no `result`, and no line was dropped. `silent_turn`
/// prints no line at all, so only the prompt arms the timer.
#[tokio::test]
async fn a_silent_turn_gets_one_warning_and_is_not_stopped() {
    // `lost_line` is short too: a timer that stops a turn with no lost line
    // fails this test (review round 2 of PR #125, P1-1).
    // `lost_result` must print its first lines before the warning, so the
    // silence is long enough for a loaded machine (issue #496).
    let silence = fake_time(Duration::from_millis(1500), 2);
    let limits = Limits {
        silence_warning: silence,
        lost_line: Duration::from_millis(100),
        ..Limits::default()
    };
    for scenario in ["lost_result", "silent_turn"] {
        let rig = Rig::new().await;
        let (mut driver, mut events) = rig
            .driver_with(
                new_factory_with_limits(
                    ai_chatrooms::catalog::builtin_entry(
                        ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                    )
                    .unwrap(),
                    limits.clone(),
                ),
                scenario,
                EVENT_CHANNEL_CAPACITY,
            )
            .await;
        driver.start(&cfg(&rig.work())).await.unwrap();
        next(&mut events).await;
        let child = rig.live_child();
        driver.prompt(input("i1", "hello")).await.unwrap();
        let got = until(&mut events, |e| matches!(e, DriverEvent::Error { .. })).await;
        assert!(
            matches!(
                got.last(),
                Some(DriverEvent::Error {
                    recoverable: true,
                    kind: ErrorKind::Other,
                    message,
                }) if message.contains("not stopped")
            ),
            "{scenario}: {got:?}"
        );
        // One warning only, the turn still runs, and the process lives.
        let more = tokio::time::timeout(silence + Duration::from_millis(600), events.recv()).await;
        assert!(more.is_err(), "{scenario}: {more:?}");
        assert_eq!(platform::check(&child), IdentityCheck::Same, "{scenario}");
        assert!(matches!(
            driver.prompt(input("i2", "x")).await,
            Err(DriverError::TurnRunning)
        ));
        driver.shutdown().await.unwrap();
    }
}

/// Review round 2 of PR #125, P1-1: a stray line early in a turn, then the
/// rest of the turn, then a silence longer than `lost_line`, then the
/// `result`. The later lines show that the stray line was not the `result`:
/// the turn completes.
#[tokio::test]
async fn a_stray_line_early_in_a_turn_does_not_stop_a_later_silence() {
    let rig = Rig::new().await;
    let limits = Limits {
        lost_line: Duration::from_millis(300),
        ..Limits::default()
    };
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory_with_limits(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
                limits,
            ),
            "stray_then_slow_result",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    driver.start(&cfg(&rig.work())).await.unwrap();
    next(&mut events).await;
    driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert!(
        matches!(
            got.last(),
            Some(DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            })
        ),
        "{got:?}"
    );
    assert!(
        !got.iter().any(|e| matches!(e, DriverEvent::Error { .. })),
        "{got:?}"
    );
    driver.shutdown().await.unwrap();
}

/// Review round 2 of PR #125, P2-1: the CLI prints a long turn and exits at
/// once. A slow supervisor still gets each line that stayed in the pipe:
/// the drain limit counts only the reading.
#[tokio::test]
async fn a_slow_supervisor_gets_each_line_left_at_the_exit() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "many_deltas_exit").await;
    driver.prompt(input("i1", "hello")).await.unwrap();
    // A slow supervisor: 600 events at 3 ms each take longer than the drain
    // limit (1 s). The CLI exits while its last lines still wait in the
    // pipe, and the reader waits for the supervisor.
    let mut got = Vec::new();
    loop {
        let event = next(&mut events).await;
        tokio::time::sleep(Duration::from_millis(3)).await;
        let last = is_exited(&event);
        got.push(event);
        if last {
            break;
        }
    }
    let deltas = got
        .iter()
        .filter(|e| matches!(e, DriverEvent::TextDelta { .. }))
        .count();
    assert_eq!(deltas, 600);
    assert!(
        got.iter().any(|e| matches!(
            e,
            DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            }
        )),
        "the turn completed"
    );
    assert_eq!(got.last(), Some(&DriverEvent::Exited { code: Some(0) }));
    driver.shutdown().await.unwrap();
}

/// A `result` line that the driver could not read: after a silence of
/// `lost_line`, the turn ends as failed and the process is stopped (PR #91,
/// notes for #66). Only a dropped line arms this timer.
#[tokio::test]
async fn a_cut_result_line_ends_the_turn_after_the_lost_line_limit() {
    let rig = Rig::new().await;
    let limits = Limits {
        lost_line: Duration::from_millis(300),
        ..Limits::default()
    };
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory_with_limits(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
                limits,
            ),
            "lost_result_cut",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    driver.start(&cfg(&rig.work())).await.unwrap();
    next(&mut events).await;
    let child = rig.live_child();
    let turn_id = driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_exited).await;
    let n = got.len();
    assert!(
        matches!(&got[n - 3], DriverEvent::Error {
            message,
            kind: ErrorKind::OutputLost,
            recoverable: false,
        } if message.contains("could not read a line")),
        "{got:?}"
    );
    assert_eq!(
        got[n - 2],
        DriverEvent::TurnCompleted {
            turn_id,
            stop: StopReason::Failed,
            inputs: vec![InputId::from("i1")]
        }
    );
    assert!(is_exited(&got[n - 1]));
    assert!(
        got.iter()
            .any(|e| matches!(e, DriverEvent::TextDelta { .. })),
        "{got:?}"
    );
    assert_gone(child).await;
    driver.shutdown().await.unwrap();
}

/// Issue #170: an `assistant` line of more than 32 MiB, then 1 s of
/// silence, then the `result`. The start of the long line tells its type, so
/// it arms no lost-line timer (300 ms here), and the turn completes with no
/// error.
#[tokio::test]
async fn an_oversize_line_that_is_not_the_result_arms_no_timer() {
    let rig = Rig::new().await;
    let limits = Limits {
        lost_line: Duration::from_millis(300),
        ..Limits::default()
    };
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory_with_limits(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
                limits,
            ),
            "oversize_event_then_slow_result",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    driver.start(&cfg(&rig.work())).await.unwrap();
    next(&mut events).await;
    let child = rig.live_child();
    driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert!(
        matches!(
            got.last(),
            Some(DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            })
        ),
        "{got:?}"
    );
    assert!(
        !got.iter().any(|e| matches!(e, DriverEvent::Error { .. })),
        "{got:?}"
    );
    assert_eq!(platform::check(&child), IdentityCheck::Same);
    driver.shutdown().await.unwrap();
}

/// Issue #170: a `result` line of more than 32 MiB whose start holds
/// `is_error` and `terminal_reason` ends the turn by PRD 6.1, with no stop of
/// the process. The next prompt runs on the same process.
#[tokio::test]
async fn an_oversize_result_with_a_readable_start_ends_the_turn() {
    let rig = Rig::new().await;
    let limits = Limits {
        lost_line: Duration::from_millis(300),
        ..Limits::default()
    };
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory_with_limits(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
                limits,
            ),
            "oversize_result",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    driver.start(&cfg(&rig.work())).await.unwrap();
    next(&mut events).await;
    let child = rig.live_child();
    let turn_id = driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert_eq!(
        got.last(),
        Some(&DriverEvent::TurnCompleted {
            turn_id,
            stop: StopReason::Completed,
            inputs: vec![InputId::from("i1")],
        }),
        "{got:?}"
    );
    assert!(
        !got.iter().any(|e| matches!(e, DriverEvent::Error { .. })),
        "{got:?}"
    );
    // No stop: wait past the lost-line limit, then prompt again.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(platform::check(&child), IdentityCheck::Same);
    driver.prompt(input("i2", "again")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert!(
        matches!(
            got.last(),
            Some(DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            })
        ),
        "{got:?}"
    );
    driver.shutdown().await.unwrap();
}

/// The checks of each `system/init` (review of PR #125, P2-3): another
/// session ID, or an MCP server other than the bus, fails the turn and stops
/// the process.
#[tokio::test]
async fn a_system_init_with_another_session_or_server_fails_the_turn() {
    for (scenario, text) in [
        ("init_other_session", "session ID"),
        ("init_other_server", "MCP server other than the bus"),
        // #140: fail closed when the bus is missing, and when the turn has
        // no readable `system/init`.
        ("init_no_bus", "bus MCP server is not"),
        ("init_unreadable", "no readable `system/init`"),
        // Review round 1 of PR #143, P1-1: the bus and an entry that cannot
        // be read.
        ("init_unreadable_server", "cannot be read"),
    ] {
        let rig = Rig::new().await;
        let (mut driver, mut events, _id) = started(&rig, scenario).await;
        let child = rig.live_child();
        driver.prompt(input("i1", "hello")).await.unwrap();
        let got = until(&mut events, is_exited).await;
        assert!(
            got.iter().any(|e| matches!(
                e,
                DriverEvent::Error { message, recoverable: false, .. } if message.contains(text)
            )),
            "{scenario}: {got:?}"
        );
        // The turn of a failed check ends `Failed`, never `Completed`
        // (review round 1 of PR #143, P2-3).
        let ends: Vec<StopReason> = got
            .iter()
            .filter_map(|e| match e {
                DriverEvent::TurnCompleted { stop, .. } => Some(*stop),
                _ => None,
            })
            .collect();
        assert_eq!(ends, [StopReason::Failed], "{scenario}: {got:?}");
        assert_gone(child).await;
        driver.shutdown().await.unwrap();
    }
}

/// #153: after a failed check the driver asks the process to stop, and the
/// turn ends `Failed`. The process lives on for a moment (here it ignores
/// `SIGTERM` until the stop procedure kills it). A `prompt` in that time gets
/// `Exited`, and no `TurnStarted` goes out: the CLI never gets the input, so
/// the supervisor returns it with no attempt counted (PR #151).
#[tokio::test]
async fn a_prompt_after_a_stop_request_gets_exited_and_no_turn() {
    let rig = Rig::new().await;
    let limits = Limits {
        stop_grace: Duration::from_millis(1500),
        ..Limits::default()
    };
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory_with_limits(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
                limits,
            ),
            "init_unreadable_hold",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    driver.start(&cfg(&rig.work())).await.unwrap();
    next(&mut events).await;
    let child = rig.live_child();
    driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert!(
        matches!(
            got.last(),
            Some(DriverEvent::TurnCompleted {
                stop: StopReason::Failed,
                ..
            })
        ),
        "{got:?}"
    );
    // The process still lives: it ignores SIGTERM for the grace time.
    assert_eq!(platform::check(&child), IdentityCheck::Same);
    assert!(matches!(
        driver.prompt(input("i2", "again")).await,
        Err(DriverError::Exited { code: None })
    ));
    // Only `Exited` follows: no `TurnStarted` for the refused input.
    let rest = until(&mut events, is_exited).await;
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert_quiet(&mut events).await;
    // The fake read one user line only.
    let users = rig
        .stdin_lines()
        .iter()
        .filter(|line| line.contains(r#""type":"user""#))
        .count();
    assert_eq!(users, 1);
    assert_gone(child).await;
    driver.shutdown().await.unwrap();
}

/// #153: a broken stdin at a prompt (the CLI closed its stdin) gives
/// `Exited`, not a process error: the member then restarts. The driver asks
/// the process to stop (a CLI that cannot read stdin is of no use) and waits
/// for the exit, as `control` does. The stop ends the fake by `SIGTERM`, so
/// the exit has no code.
#[tokio::test]
async fn a_broken_stdin_at_a_prompt_gives_exited() {
    if !platform::UNIX_PROCESSES {
        // The shell of Git for Windows starts through a wrapper process
        // that keeps the stdin pipe open, and the stop sends no `SIGTERM`.
        eprintln!("skipped: the fake CLI cannot close its stdin on Windows");
        return;
    }
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "close_stdin").await;
    let child = rig.live_child();
    let error = driver.prompt(input("i1", "hello")).await.unwrap_err();
    assert!(matches!(error, DriverError::Exited { .. }), "{error:?}");
    // `prompt` returned only after the exit (review round 1 of PR #155,
    // P3-3): the process is gone at once, with no poll.
    assert_ne!(platform::check(&child), IdentityCheck::Same);
    // The CLI did not get the line, so no `command_lifecycle` `started`
    // line and no `TurnStarted` came (issue #201): only the exit.
    let got = until(&mut events, is_exited).await;
    assert_eq!(got, [DriverEvent::Exited { code: None }]);
    driver.shutdown().await.unwrap();
}

/// The session ends at the exit of the process, not at the end of stdout: a
/// process that the CLI started keeps a copy of stdout and stderr (review of
/// PR #125, P2-1). The orphan sleeps 8 s; the events come well before. The
/// fake records the pid of the orphan as the system knows it: on Windows a
/// pid of the shell of Git for Windows can be the pid of another process
/// (issue #456).
#[tokio::test]
async fn the_exit_ends_the_session_also_when_an_orphan_holds_stdout() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "orphan_stdout").await;
    let turn_id = driver.prompt(input("i1", "hello")).await.unwrap();
    let begin = std::time::Instant::now();
    let got = until(&mut events, is_exited).await;
    assert!(
        begin.elapsed() < Duration::from_secs(6),
        "{:?}",
        begin.elapsed()
    );
    let n = got.len();
    assert_eq!(
        got[n - 2],
        DriverEvent::TurnCompleted {
            turn_id,
            stop: StopReason::Failed,
            inputs: vec![InputId::from("i1")]
        }
    );
    assert_eq!(got[n - 1], DriverEvent::Exited { code: Some(1) });
    assert!(matches!(
        driver.prompt(input("i2", "x")).await,
        Err(DriverError::Exited { .. })
    ));
    driver.shutdown().await.unwrap();
    // The orphan is a process of this test: wait until it ends by itself.
    let orphan: u32 = rig
        .recorded()
        .iter()
        .find_map(|line| line.strip_prefix("ORPHAN ").map(|pid| pid.parse().unwrap()))
        .unwrap();
    if let Some(facts) = platform::facts(orphan) {
        assert_gone(facts.identity()).await;
    }
}

/// M4 (design-m4 6.3, 6.4): the API-key route on the fake. The start
/// check accepts only the account of `ANTHROPIC_API_KEY`; the subscription
/// login, no credential and another provider fail the route check (no
/// credential is not a login error on this route). A session on the key
/// sends `SessionReady { route: ApiKey }`, and a turn whose `system/init`
/// shows no key (`apiKeySource: "none"`) fails and stops the process.
#[tokio::test]
async fn the_api_key_route_checks_the_start_and_each_turn() {
    let rig = Rig::new().await;
    let factory = || {
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        )
    };
    for scenario in ["normal", "no_credential", "route_bedrock"] {
        let (mut driver, mut events) = rig
            .driver_on(factory(), scenario, EVENT_CHANNEL_CAPACITY, Route::ApiKey)
            .await;
        let error = driver.start(&cfg(&rig.work())).await.unwrap_err();
        assert!(
            matches!(
                error,
                DriverError::StartCheck {
                    check: StartCheck::Route,
                    ..
                }
            ),
            "{scenario}: {error:?}"
        );
        assert!(!format!("{error} {error:?}").contains(EMAIL), "{scenario}");
        assert!(rig.manager.live_children().is_empty(), "{scenario}");
        assert_quiet(&mut events).await;
        driver.shutdown().await.unwrap();
    }
    let (mut driver, mut events) = rig
        .driver_on(
            factory(),
            "route_api_key",
            EVENT_CHANNEL_CAPACITY,
            Route::ApiKey,
        )
        .await;
    let id = driver.start(&cfg(&rig.work())).await.unwrap();
    assert_eq!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            session_id: id,
            route: Route::ApiKey
        }
    );
    // The recorded turn of the fake ran on the subscription login.
    driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_exited).await;
    assert!(
        got.iter().any(
            |e| matches!(e, DriverEvent::Error { message, .. } if message.contains("API key"))
        ),
        "{got:?}"
    );
    assert!(
        got.iter().any(|e| matches!(
            e,
            DriverEvent::TurnCompleted {
                stop: StopReason::Failed,
                ..
            }
        )),
        "{got:?}"
    );
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

/// #371 (review of PR #349): through the real driver, a turn on the key whose
/// account has no credit gives `ApiKeyRefused` with the text of the app (the
/// parser of the process has the route of the driver).
#[tokio::test]
async fn a_turn_on_the_key_with_no_credit_gives_api_key_refused() {
    let rig = Rig::new().await;
    let (mut driver, mut events) = rig
        .driver_on(
            new_factory(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
            ),
            "route_api_key_credit",
            EVENT_CHANNEL_CAPACITY,
            Route::ApiKey,
        )
        .await;
    driver.start(&cfg(&rig.work())).await.unwrap();
    driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert!(
        got.iter().any(|e| matches!(
            e,
            DriverEvent::Error { kind: ErrorKind::ApiKeyRefused, message, recoverable: false }
                if message.contains("no credit")
        )),
        "{got:?}"
    );
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

/// M4 (design-m4 5.2, 5.3, 5.4; P1-1 and P2-2 of the review of PR #343): the
/// fallback list of the user file reaches the driver through
/// `catalog::load` and `new_factory(entry)`. The fake CLI gives an
/// `initialize` reply whose model list the parser cannot read
/// (`bad_models`). `list_models` then gives the user list with
/// `from_fallback: true`, with no session (the probe process) and in a
/// session. `start` and `set_model` accept a model of that list. With no
/// fallback list, the M3 errors stay.
#[tokio::test]
async fn the_fallback_list_of_the_user_file_reaches_the_driver() {
    let rig = Rig::new().await;
    let data = tempfile::tempdir().unwrap();
    std::fs::write(
        data.path().join("providers.json"),
        serde_json::json!({"schema": 1, "providers": {"claude": {"fallbackModels": [
            {"id": "user-model", "displayName": "User model", "isDefault": true,
                "effortLevels": ["low", "max"]},
            {"id": "user-other", "displayName": "User other"}
        ]}}})
        .to_string(),
    )
    .unwrap();
    let catalog = ai_chatrooms::catalog::load(data.path()).unwrap();
    assert_eq!(
        catalog.overlay,
        ai_chatrooms::catalog::OverlayState::Applied
    );
    let entry = catalog
        .entry(&ai_chatrooms::model::ProviderId::from(factory::PROVIDER_ID))
        .unwrap()
        .clone();
    let ids: Vec<&str> = entry
        .fallback_models
        .iter()
        .map(|model| model.id.as_str())
        .collect();
    assert_eq!(ids, ["user-model", "user-other"]);
    let expected = ai_chatrooms::drivers::ModelList {
        models: entry.fallback_models.clone(),
        from_fallback: true,
    };

    // No session: the probe process.
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory(entry.clone()),
            "bad_models",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    assert_eq!(driver.list_models().await.unwrap(), expected);
    driver.shutdown().await.unwrap();
    assert_quiet(&mut events).await;

    // A session with a model and an effort of the fallback list.
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory(entry.clone()),
            "bad_models",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    let mut config = cfg(&rig.work());
    config.model = Some("user-model".to_owned());
    config.effort = Some(Effort::Max);
    let id = driver.start(&config).await.unwrap();
    assert_eq!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            session_id: id,
            route: Route::Subscription
        }
    );
    assert_eq!(driver.list_models().await.unwrap(), expected);
    // `set_model` checks against the same list: the current values pass
    // (nothing to change), a model that is not in it does not.
    driver
        .set_model(Some("user-model"), Some(Effort::Max))
        .await
        .unwrap();
    assert!(matches!(
        driver.set_model(Some("opus"), Some(Effort::Max)).await,
        Err(DriverError::InvalidConfig(_))
    ));
    driver.shutdown().await.unwrap();

    // No fallback list: the list fails closed, and so does a start with a
    // model.
    let empty = ai_chatrooms::catalog::ProviderEntry {
        fallback_models: Vec::new(),
        ..entry
    };
    let (mut driver, _events) = rig
        .driver_with(
            new_factory(empty.clone()),
            "bad_models",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    assert!(matches!(
        driver.list_models().await,
        Err(DriverError::Protocol(_))
    ));
    driver.shutdown().await.unwrap();
    let (mut driver, _events) = rig
        .driver_with(new_factory(empty), "bad_models", EVENT_CHANNEL_CAPACITY)
        .await;
    assert!(matches!(
        driver.start(&config).await,
        Err(DriverError::Protocol(_))
    ));
    assert!(rig.manager.live_children().is_empty());
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

#[tokio::test]
async fn a_route_change_in_a_turn_fails_the_turn_and_stops_the_process() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "route_change").await;
    driver.prompt(input("i1", "hello")).await.unwrap();
    let got = until(&mut events, is_exited).await;
    assert!(
        got.iter().any(
            |e| matches!(e, DriverEvent::Error { message, .. } if message.contains("subscription"))
        ),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|e| matches!(e, DriverEvent::TurnCompleted { .. })),
        "{got:?}"
    );
    driver.shutdown().await.unwrap();
}

/// A slow consumer: the channel fills, the reader waits, and no event is
/// lost.
#[tokio::test]
async fn a_slow_consumer_loses_no_event() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "many_deltas").await;
    driver.prompt(input("i1", "hello")).await.unwrap();
    // Do not read until the channel is full: the reader then waits.
    let deadline = std::time::Instant::now() + WAIT;
    while events.len() < EVENT_CHANNEL_CAPACITY {
        assert!(
            std::time::Instant::now() < deadline,
            "the channel never filled"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let got = until(&mut events, is_turn_end).await;
    let deltas = got
        .iter()
        .filter(|e| matches!(e, DriverEvent::TextDelta { .. }))
        .count();
    assert_eq!(deltas, 600);
    assert!(matches!(got[0], DriverEvent::TurnStarted { .. }));
    driver.shutdown().await.unwrap();
}

// ---------------------------------------------------------------------------
// Logs and Debug output
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_info_log_of_a_start_and_a_turn_holds_no_secret() {
    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::INFO);
    let (mut driver, mut events, _id) = started(&rig, "tool").await;
    driver
        .prompt(input("i1", "PROMPT-TEXT-7f3a: call the echo tool"))
        .await
        .unwrap();
    until(&mut events, is_turn_end).await;
    let debug = format!("{:?}", cfg(&rig.work()));
    driver.shutdown().await.unwrap();
    let text = logs.text();
    assert!(text.contains("claude: the session is ready"), "{text}");
    assert!(text.contains("claude: the process started"), "{text}");
    for secret in [
        TOKEN,
        "127.0.0.1:4100",
        EMAIL,
        "PROMPT-TEXT-7f3a",
        "INSTRUCTION-TEXT",
        "hello-4",
    ] {
        assert!(!text.contains(secret), "{secret} is in the log: {text}");
    }
    // `LaunchConfig` prints the instructions, but never the bus URL.
    assert!(!debug.contains(TOKEN), "{debug}");
}

// ---------------------------------------------------------------------------
// Shutdown, drop, and the rules of the driver contract
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shutdown_with_a_turn_running_stops_the_process_and_is_safe_two_times() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "hang_turn").await;
    let child = rig.live_child();
    assert_eq!(rig.launch_dirs().len(), 1);
    driver.prompt(input("i1", "hello")).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TurnStarted { .. }
    ));
    // The fake obeys `SIGTERM`: the graceful step ends it at once, so the
    // shutdown is short (review of PR #125, P2-3).
    let begin = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(15), driver.shutdown())
        .await
        .expect("shutdown in its limit")
        .unwrap();
    assert!(
        begin.elapsed() < Duration::from_secs(2),
        "{:?}",
        begin.elapsed()
    );
    assert_eq!(platform::check(&child), IdentityCheck::Gone);
    assert!(rig.manager.live_children().is_empty());
    assert!(rig.launch_dirs().is_empty());
    // No event goes out after `shutdown` returned.
    let after = events.len();
    assert_quiet(&mut events).await;
    assert!(after <= 3, "{after}");
    driver.shutdown().await.unwrap();
    assert!(matches!(
        driver.prompt(input("i2", "x")).await,
        Err(DriverError::NoSession)
    ));
}

#[tokio::test]
async fn shutdown_kills_a_cli_that_ignores_sigterm_within_the_limit() {
    let rig = Rig::new().await;
    let limits = Limits {
        stop_grace: Duration::from_millis(200),
        stop_limit: Duration::from_secs(5),
        ..Limits::default()
    };
    let (mut driver, mut events) = rig
        .driver_with(
            new_factory_with_limits(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                )
                .unwrap(),
                limits,
            ),
            "ignore_term",
            EVENT_CHANNEL_CAPACITY,
        )
        .await;
    driver.start(&cfg(&rig.work())).await.unwrap();
    next(&mut events).await;
    let child = rig.live_child();
    driver.prompt(input("i1", "hello")).await.unwrap();
    let begin = std::time::Instant::now();
    driver.shutdown().await.unwrap();
    assert!(
        begin.elapsed() < Duration::from_secs(6),
        "{:?}",
        begin.elapsed()
    );
    assert_eq!(platform::check(&child), IdentityCheck::Gone);
}

#[tokio::test]
async fn a_drop_stops_the_process_removes_the_files_and_sends_nothing_after() {
    let rig = Rig::new().await;
    let (mut driver, events, _id) = started(&rig, "hang_turn").await;
    let child = rig.live_child();
    driver.prompt(input("i1", "hello")).await.unwrap();
    drop(driver);
    let after = events.len();
    assert!(rig.launch_dirs().is_empty());
    assert_gone(child).await;
    assert_eq!(events.len(), after);
}

/// After a dropped call future only `shutdown` is valid, and `shutdown` stops
/// the process that the dropped call started.
#[tokio::test]
async fn after_a_dropped_call_only_shutdown_is_valid_and_it_stops_the_process() {
    let rig = Rig::new().await;
    let (mut driver, mut events) = rig.driver("silent_init").await;
    let config = cfg(&rig.work());
    // Drop the start when the fake got the first request, not after a fixed
    // time: a loaded machine can need longer for the spawn (issue #496).
    tokio::select! {
        result = driver.start(&config) => panic!("the start must still wait: {result:?}"),
        () = async {
            let deadline = std::time::Instant::now() + WAIT;
            while rig.stdin_lines().is_empty() {
                assert!(std::time::Instant::now() < deadline, "no request");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        } => {}
    }
    let child = rig.live_child();
    assert!(matches!(
        driver.prompt(input("i1", "hello")).await,
        Err(DriverError::Protocol(_))
    ));
    assert!(matches!(
        driver.list_models().await,
        Err(DriverError::Protocol(_))
    ));
    driver.shutdown().await.unwrap();
    assert_eq!(platform::check(&child), IdentityCheck::Gone);
    assert!(rig.manager.live_children().is_empty());
    assert!(rig.launch_dirs().is_empty());
    assert_quiet(&mut events).await;
}

/// M4 (design-m4 7.2): a steer with no running turn is `NotSteerable`
/// and writes nothing. An interrupt with no running turn sends nothing. A
/// second start is refused.
#[tokio::test]
async fn an_idle_steer_and_an_idle_interrupt_send_nothing_and_a_second_start_is_refused() {
    let rig = Rig::new().await;
    let (mut driver, mut events, _id) = started(&rig, "normal").await;
    assert!(matches!(
        driver.steer(input("i1", "x")).await,
        Err(DriverError::NotSteerable(_))
    ));
    driver.interrupt().await.unwrap();
    assert!(matches!(
        driver.start(&cfg(&rig.work())).await,
        Err(DriverError::Protocol(_))
    ));
    assert_quiet(&mut events).await;
    assert!(
        !rig.stdin_lines()
            .iter()
            .any(|line| line.contains("interrupt") || line.contains(r#""type":"user""#)),
        "{:?}",
        rig.stdin_lines()
    );
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// M3 (#274) on the fake CLI
// ---------------------------------------------------------------------------

/// Starts a session with a preset.
async fn started_with(
    rig: &Rig,
    scenario: &str,
    preset: PermissionPreset,
) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
    let (mut driver, mut events) = rig.driver(scenario).await;
    let mut config = cfg(&rig.work());
    config.permission_preset = preset;
    driver.start(&config).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    (driver, events)
}

/// The `PermissionRequest` of the next turn of the scenario `permission`.
async fn next_request(
    driver: &mut Box<dyn AgentDriver>,
    events: &mut mpsc::Receiver<DriverEvent>,
    id: &str,
) -> ai_chatrooms::drivers::PermissionRequest {
    driver.prompt(input(id, "touch p.txt")).await.unwrap();
    let got = until(events, |event| {
        matches!(event, DriverEvent::PermissionRequest(_))
    })
    .await;
    let Some(DriverEvent::PermissionRequest(request)) = got.last() else {
        unreachable!()
    };
    (**request).clone()
}

fn turn_stop(events: &[DriverEvent]) -> Option<StopReason> {
    events.iter().find_map(|event| match event {
        DriverEvent::TurnCompleted { stop, .. } => Some(*stop),
        _ => None,
    })
}

/// Ask on the fake: the request goes out with its key; Allow, Stop turn
/// (`DenyAndStop`, then `interrupt`) and an interrupt while a request waits
/// (`control_cancel_request`) each end the turn as the CLI does (C4).
#[tokio::test]
async fn permission_requests_round_trip_on_the_fake() {
    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::INFO);
    let (mut driver, mut events) = started_with(&rig, "permission", PermissionPreset::Ask).await;
    let args = rig
        .recorded()
        .into_iter()
        .find(|line| line.starts_with("ARGS "))
        .unwrap();
    assert!(
        args.contains("--permission-mode default --permission-prompt-tool stdio"),
        "{args}"
    );

    // Allow.
    let request = next_request(&mut driver, &mut events, "i1").await;
    assert_eq!(request.id.as_str(), "req-p1");
    assert_eq!(request.tool, "Bash");
    assert_eq!(
        request.input,
        serde_json::json!({"command": "touch p.txt", "description": "Create p.txt"})
    );
    assert_eq!(
        request.key,
        r#"{"input":{"command":"touch p.txt"},"tool":"Bash"}"#
    );
    driver
        .answer_permission(request.id.clone(), Decision::Allow)
        .await
        .unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert_eq!(turn_stop(&got), Some(StopReason::Completed), "{got:?}");

    // Stop turn: deny and stop, then the interrupt finds no turn.
    let request = next_request(&mut driver, &mut events, "i2").await;
    driver
        .answer_permission(request.id.clone(), Decision::DenyAndStop)
        .await
        .unwrap();
    driver.interrupt().await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert_eq!(turn_stop(&got), Some(StopReason::Interrupted), "{got:?}");
    assert!(!got.iter().any(|e| matches!(e, DriverEvent::Error { .. })));

    // An interrupt while the request waits: the cancel closes it.
    let request = next_request(&mut driver, &mut events, "i3").await;
    driver.interrupt().await.unwrap();
    let got = until(&mut events, is_turn_end).await;
    assert!(
        got.contains(&DriverEvent::PermissionClosed {
            id: request.id.clone()
        }),
        "{got:?}"
    );
    assert_eq!(turn_stop(&got), Some(StopReason::Interrupted), "{got:?}");
    // The answer after the close writes nothing.
    driver
        .answer_permission(request.id, Decision::Allow)
        .await
        .unwrap();
    assert_quiet(&mut events).await;
    driver.shutdown().await.unwrap();

    assert_eq!(rig.fake_failures(), Vec::<String>::new());
    let answers: Vec<String> = rig
        .recorded()
        .into_iter()
        .filter(|line| line.starts_with("ANSWER "))
        .collect();
    assert_eq!(answers, ["ANSWER allow", "ANSWER deny-stop"]);
    for line in rig.stdin_lines() {
        assert!(!line.contains("updatedPermissions"), "{line}");
        if line.contains(r#""interrupt":true"#) {
            assert!(line.contains(r#""behavior":"deny""#), "{line}");
        }
    }
    let text = logs.text();
    assert!(
        !text.contains("touch p.txt"),
        "the tool input is in the log: {text}"
    );
}

/// `set_model` with `get_settings`, `set_permission_mode`, and the window
/// of `get_context_usage` (one request, with the second prompt). No log
/// line holds the settings of the user or a setup list.
#[tokio::test]
async fn model_preset_and_window_controls_on_the_fake() {
    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::DEBUG);
    let (mut driver, mut events) =
        started_with(&rig, "normal", PermissionPreset::EditWorktree).await;
    let models = driver.list_models().await.unwrap().models;
    let model = models
        .iter()
        .find(|m| m.effort_levels.contains(&Effort::High) && !m.is_default)
        .unwrap();
    driver
        .set_model(Some(&model.id), Some(Effort::High))
        .await
        .unwrap();
    assert!(matches!(
        driver
            .set_model(Some("no-such-model"), Some(Effort::High))
            .await,
        Err(DriverError::InvalidConfig(_))
    ));
    driver
        .set_permission_preset(PermissionPreset::Ask)
        .await
        .unwrap();
    assert!(matches!(
        driver
            .set_permission_preset(PermissionPreset::FullAuto)
            .await,
        Err(DriverError::RestartNeeded(_))
    ));
    assert!(matches!(
        driver.set_model(None, Some(Effort::High)).await,
        Err(DriverError::RestartNeeded(_))
    ));
    let mut windows = Vec::new();
    for turn in 0..3 {
        driver
            .prompt(input(&format!("i{turn}"), "hello"))
            .await
            .unwrap();
        let got = until(&mut events, is_turn_end).await;
        windows.extend(got.iter().filter_map(|event| match event {
            DriverEvent::Usage { context_window, .. } => Some(*context_window),
            _ => None,
        }));
    }
    assert_eq!(windows, [None, Some(400_000), Some(400_000)]);
    driver.shutdown().await.unwrap();
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
    let stdin = rig.stdin_lines();
    let subtypes: Vec<String> = stdin
        .iter()
        .filter_map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).ok()?;
            value["request"]["subtype"].as_str().map(str::to_owned)
        })
        .filter(|subtype| subtype != "initialize" && subtype != "mcp_status")
        .collect();
    assert_eq!(
        subtypes,
        [
            "set_model",
            "apply_flag_settings",
            "get_settings",
            "set_permission_mode",
            "get_context_usage"
        ]
    );
    let text = logs.text();
    for secret in ["SETTINGS-SECRET", "SETUP-LIST-SECRET", TOKEN, EMAIL] {
        assert!(!text.contains(secret), "{secret} is in the log: {text}");
    }
}

/// The CLI ignores an effort value that it does not apply: `get_settings`
/// shows it, and `set_model` fails.
#[tokio::test]
async fn an_effort_that_the_cli_does_not_apply_fails() {
    let rig = Rig::new().await;
    let (mut driver, _events) = started_with(&rig, "effort_ignored", PermissionPreset::Ask).await;
    let models = driver.list_models().await.unwrap().models;
    let model = models
        .iter()
        .find(|m| m.effort_levels.contains(&Effort::Max) && !m.is_default)
        .unwrap();
    assert!(matches!(
        driver.set_model(Some(&model.id), Some(Effort::Max)).await,
        Err(DriverError::Protocol(_))
    ));
    // Review round 1 of PR #291, P2-2: the CLI can have the new model now.
    // The process started with no `--model`, but the default of the CLI needs
    // a new process, and so does each later change.
    assert!(matches!(
        driver.set_model(None, None).await,
        Err(DriverError::RestartNeeded(_))
    ));
    assert!(matches!(
        driver.set_model(Some(&model.id), Some(Effort::Max)).await,
        Err(DriverError::RestartNeeded(_))
    ));
    driver.shutdown().await.unwrap();
}

/// `/compact` on the fake: the recorded step of #6 gives `Compacted
/// { Requested }` before the return, and no turn. #458: one
/// `get_context_usage` request follows the step, and its `Usage` (the
/// `totalTokens` of the reply, no spend) comes after `Compacted` and before
/// the return. A missing reply (`context_silent`) does not fail the
/// compaction. A `/compact` that does nothing is an error, and sends no
/// request.
#[tokio::test]
async fn compact_on_the_fake() {
    for (scenario, compacts) in [
        ("normal", true),
        ("context_silent", true),
        ("compact_noop", false),
    ] {
        let rig = Rig::new().await;
        let limits = if scenario == "context_silent" {
            Limits {
                context_after_compact: Duration::from_millis(300),
                ..Limits::default()
            }
        } else {
            Limits::default()
        };
        let (mut driver, mut events) = rig
            .driver_with(
                new_factory_with_limits(
                    ai_chatrooms::catalog::builtin_entry(
                        ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
                    )
                    .unwrap(),
                    limits,
                ),
                scenario,
                EVENT_CHANNEL_CAPACITY,
            )
            .await;
        let mut config = cfg(&rig.work());
        config.permission_preset = PermissionPreset::EditWorktree;
        driver.start(&config).await.unwrap();
        assert!(matches!(
            next(&mut events).await,
            DriverEvent::SessionReady { .. }
        ));
        let result = driver.compact(Some("Keep the port.".to_owned())).await;
        let mut got = Vec::new();
        while let Ok(event) = events.try_recv() {
            got.push(event);
        }
        if compacts {
            result.unwrap();
            let [
                DriverEvent::Compacted {
                    cause: ai_chatrooms::drivers::CompactionCause::Requested,
                    before_tokens: Some(_),
                },
                rest @ ..,
            ] = got.as_slice()
            else {
                panic!("{scenario}: {got:?}");
            };
            let measured = DriverEvent::Usage {
                context_tokens: 4242,
                // No turn ran in this process: no window yet.
                context_window: None,
                input: 0,
                output: 0,
            };
            if scenario == "context_silent" {
                assert!(rest.is_empty(), "{scenario}: {got:?}");
            } else {
                assert_eq!(rest, [measured], "{scenario}");
            }
        } else {
            assert!(
                matches!(result, Err(DriverError::Protocol(_))),
                "{result:?}"
            );
            assert!(got.is_empty(), "{got:?}");
        }
        // The process stays usable: a turn after the step.
        driver.prompt(input("i1", "hello")).await.unwrap();
        let got = until(&mut events, is_turn_end).await;
        assert_eq!(turn_stop(&got), Some(StopReason::Completed), "{scenario}");
        driver.shutdown().await.unwrap();
        assert_eq!(rig.fake_failures(), Vec::<String>::new());
        let stdin = rig.stdin_lines();
        let compact = stdin
            .iter()
            .position(|line| line.contains("/compact"))
            .unwrap();
        assert!(
            stdin[compact].contains(r#""content":"/compact Keep the port.""#),
            "{}",
            stdin[compact]
        );
        // One request, after the `/compact` line, and none for the turn
        // after it (no turn ended before that turn).
        let asks: Vec<usize> = stdin
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(r#""subtype":"get_context_usage""#))
            .map(|(index, _)| index)
            .collect();
        if compacts {
            assert_eq!(asks.len(), 1, "{scenario}: {stdin:?}");
            assert!(asks[0] > compact, "{scenario}: {stdin:?}");
        } else {
            assert!(asks.is_empty(), "{scenario}: {stdin:?}");
        }
    }
}

/// The session scan on a temporary config folder (`CLAUDE_CONFIG_DIR`):
/// newest first, only the sessions of the working directory, and
/// `describe_session` across projects. It needs no process, and no log line
/// holds a prompt or a personal line.
#[tokio::test]
async fn the_session_scan_reads_a_temporary_config_folder() {
    let rig = Rig::new().await;
    let logs = ai_chatrooms::logging::capture(tracing::Level::TRACE);
    let config = rig.dir.path().join("config");
    let work = ai_chatrooms::process::platform::canonicalize(rig.work()).unwrap();
    let name: String = work
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let project = config.join("projects").join(&name);
    let other = config.join("projects").join("-other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let ids = [
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
        "33333333-3333-4333-8333-333333333333",
    ];
    let file = |dir: &Path, id: &str, cwd: &Path, prompt: &str| {
        let lines = [
            serde_json::json!({"type": "session-owner", "accountUuid": "ACCOUNT-SECRET"}),
            serde_json::json!({"type": "attachment", "attachment": {"type": "session_context",
                "email": EMAIL}, "cwd": cwd}),
            serde_json::json!({"type": "user", "cwd": cwd, "sessionId": id,
                "message": {"role": "user", "content": prompt}}),
        ];
        let text: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        std::fs::write(
            dir.join(format!("{id}.jsonl")),
            text.join(
                "
",
            ),
        )
        .unwrap();
    };
    file(&project, ids[0], &work, "PROMPT-OLD fix the parser");
    std::thread::sleep(Duration::from_millis(20));
    file(&project, ids[1], &work, "PROMPT-NEW add a test");
    // Same directory name, another working directory: not listed.
    file(
        &project,
        ids[2],
        Path::new("/somewhere/else"),
        "PROMPT-ELSE",
    );
    file(
        &other,
        "44444444-4444-4444-8444-444444444444",
        Path::new("/x"),
        "PROMPT-X",
    );
    std::fs::write(project.join("not-a-session.jsonl"), "{}").unwrap();

    let env = rig.env_with("normal", &[("CLAUDE_CONFIG_DIR", config.to_str().unwrap())]);
    let (sender, _events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let mut driver = new_factory(
        ai_chatrooms::catalog::builtin_entry(ai_chatrooms::drivers::claude::factory::PROVIDER_ID)
            .unwrap(),
    )
    .create(DriverContext {
        member: member(),
        executable: fake_cli(),
        env,
        spawner: Arc::clone(&rig.manager) as _,
        scratch_dir: rig.scratch(),
        events: sender,
        route: ai_chatrooms::model::Route::Subscription,
    })
    .await
    .unwrap();
    let sessions = driver.list_sessions(&rig.work()).await.unwrap();
    let got: Vec<(&str, &str)> = sessions
        .iter()
        .map(|s| (s.id.as_str(), s.first_prompt.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (ids[1], "PROMPT-NEW add a test"),
            (ids[0], "PROMPT-OLD fix the parser")
        ]
    );
    assert!(sessions.iter().all(|s| s.cwd == work && s.last_active > 0));
    let one = driver
        .describe_session(&SessionId::from("44444444-4444-4444-8444-444444444444"))
        .await
        .unwrap();
    assert_eq!(one.cwd, Path::new("/x"));
    assert_eq!(one.first_prompt, "PROMPT-X");
    for unknown in ["55555555-5555-4555-8555-555555555555", "--bare", "../x"] {
        assert!(
            matches!(
                driver.describe_session(&SessionId::from(unknown)).await,
                Err(DriverError::UnknownSession(_))
            ),
            "{unknown}"
        );
    }
    assert!(
        rig.manager.live_children().is_empty(),
        "the scan starts no process"
    );
    driver.shutdown().await.unwrap();
    let text = logs.text();
    for secret in ["PROMPT-", "ACCOUNT-SECRET", EMAIL] {
        assert!(!text.contains(secret), "{secret} is in the log: {text}");
    }
}

#[tokio::test]
async fn list_models_with_no_session_runs_a_short_process_and_stops_it() {
    let rig = Rig::new().await;
    let (mut driver, mut events) = rig.driver("normal").await;
    let models = driver.list_models().await.unwrap().models;
    assert!(!models.is_empty());
    assert!(models.iter().any(|model| model.is_default));
    assert!(rig.manager.live_children().is_empty());
    let args = rig
        .recorded()
        .into_iter()
        .find(|l| l.starts_with("ARGS "))
        .unwrap();
    assert!(
        !args.contains("--session-id") && !args.contains("--resume"),
        "{args}"
    );
    assert_quiet(&mut events).await;
    assert_eq!(rig.fake_failures(), Vec::<String>::new());
    // The driver can still start a session.
    driver.start(&cfg(&rig.work())).await.unwrap();
    driver.shutdown().await.unwrap();
}

/// The drop rule of design 2.2 on a multi-thread runtime: no event arrives
/// after the drop returned, also while the reader sends a long turn on
/// another worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_event_arrives_after_the_drop_returned_under_stress() {
    let rig = Rig::new().await;
    for round in 0..12_usize {
        let (mut driver, mut events) = rig.driver("many_deltas").await;
        driver.start(&cfg(&rig.work())).await.unwrap();
        driver.prompt(input("i1", "hello")).await.unwrap();
        for _ in 0..(round * 37 % 300) {
            next(&mut events).await;
        }
        drop(driver);
        let after = events.len();
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            events.len(),
            after,
            "round {round}: an event after the drop"
        );
        let deadline = std::time::Instant::now() + WAIT;
        while !rig.manager.live_children().is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: a live child"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// The same for `shutdown`: no event after it returned.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_event_arrives_after_shutdown_returned_under_stress() {
    let rig = Rig::new().await;
    for round in 0..8_usize {
        let (mut driver, mut events) = rig.driver("many_deltas").await;
        driver.start(&cfg(&rig.work())).await.unwrap();
        driver.prompt(input("i1", "hello")).await.unwrap();
        for _ in 0..(round * 53 % 300) {
            next(&mut events).await;
        }
        driver.shutdown().await.unwrap();
        let after = events.len();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            events.len(),
            after,
            "round {round}: an event after shutdown"
        );
        assert!(rig.manager.live_children().is_empty(), "round {round}");
    }
}

/// #431 (review of PR #597, P2-2): a spawner that puts a relay in front of
/// the stdin of the child. For each line with `marker` that the driver
/// writes, the relay records if the token of `url` is bound, before the
/// child gets the line. So a bind that comes after the answer of the child
/// is seen as "not bound". Unix only (a pipe of the test process).
#[cfg(unix)]
struct StdinRelay {
    inner: Arc<dyn ProcessSpawner>,
    url: BusUrl,
    marker: &'static str,
    seen: Arc<std::sync::Mutex<Vec<bool>>>,
}

#[cfg(unix)]
impl StdinRelay {
    fn new(inner: Arc<dyn ProcessSpawner>, url: &BusUrl, marker: &'static str) -> Arc<Self> {
        Arc::new(Self {
            inner,
            url: url.clone(),
            marker,
            seen: Arc::default(),
        })
    }

    /// For each line with the marker so far: the token was bound.
    fn seen(&self) -> Vec<bool> {
        self.seen.lock().unwrap().clone()
    }
}

#[cfg(unix)]
#[async_trait::async_trait]
impl ProcessSpawner for StdinRelay {
    async fn spawn(&self, spec: ChildSpec) -> Result<ManagedChild, ProcessError> {
        use std::io::{BufRead as _, Write as _};
        let ManagedChild {
            stdin,
            stdout,
            stderr,
            control,
        } = self.inner.spawn(spec).await?;
        let mut real = std::fs::File::from(stdin.into_owned_fd().unwrap());
        let (reader, writer) = std::io::pipe().unwrap();
        let stdin = tokio::process::ChildStdin::from_std(std::process::ChildStdin::from(
            std::os::fd::OwnedFd::from(writer),
        ))
        .unwrap();
        let (url, marker, seen) = (self.url.clone(), self.marker, Arc::clone(&self.seen));
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(reader);
            let mut line = Vec::new();
            while matches!(reader.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                if String::from_utf8_lossy(&line).contains(marker) {
                    seen.lock().unwrap().push(url.peer().bound().is_some());
                }
                // The fd of tokio can be in the non-blocking mode.
                let mut rest = &line[..];
                while !rest.is_empty() {
                    match real.write(rest) {
                        Ok(0) => return,
                        Ok(n) => rest = &rest[n..],
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => return,
                    }
                }
                line.clear();
            }
        });
        Ok(ManagedChild {
            stdin,
            stdout,
            stderr,
            control,
        })
    }
}
