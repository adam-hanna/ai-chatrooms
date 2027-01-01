//! Helpers of the live tests (issue #76; `docs/design.md`, section 9, "Live
//! tests"). The live tests run the real `claude` and `codex` CLIs on the
//! subscription login of the user. They run only when
//! `AICHATROOMS_LIVE_TESTS=1`. CI never sets it.
//!
//! Rules of each live test:
//!
//! - The environment of the agents comes from `cli_env`: the probe result is
//!   the environment of the test process (a test build refuses the shell
//!   probe), then `ProviderService` removes each route variable. Each test
//!   asserts the subscription route.
//! - Each agent works in a new temporary directory with `git init`, outside
//!   the repository.
//! - Each test stops the processes that it started, also on a failure, and
//!   checks at the end that none is left.
//! - Each test checks that the settings files of the CLIs have the same size
//!   and modification time at the end. It never reads them.
//! - No output holds a message body of an agent, a token, a bus URL, an
//!   e-mail address or a home directory path.

#![allow(dead_code, reason = "Each test binary uses a part of the helpers.")]

pub mod filter;
pub mod groups;
pub mod guard;
pub mod moderator;
pub mod record;
pub mod refusals;
pub mod stand_in_bus;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use ai_chatrooms::bus_mcp::{BusEndpoints, BusServer, MemberRef};
use ai_chatrooms::cli_env::{AgentEnv, Probe, ProviderOptions, ProviderService};
use ai_chatrooms::drivers::{
    AgentDriver, BusUrl, CredentialState, DriverContext, DriverEvent, DriverFactory,
    EVENT_CHANNEL_CAPACITY, LaunchConfig, ModelInfo, StopReason, TurnInput,
};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{HubHandle, SupervisorLink, spawn_hub};
use ai_chatrooms::model::{
    Effort, InputId, LaunchEnv, MemberId, NewAgent, NewRoom, PermissionPreset, ProviderInstall,
    RoomId, Route, SessionId,
};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::{ProcessIdentity, ProcessManager, ProcessSpawner, Signal};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use tokio::sync::{mpsc, watch};

/// The variable that turns the live tests on.
pub const LIVE_VAR: &str = "AICHATROOMS_LIVE_TESTS";

/// The prefix of the variable that selects the model of a provider:
/// `AICHATROOMS_LIVE_MODEL_<PROVIDER ID>`, for example
/// `AICHATROOMS_LIVE_MODEL_CLAUDE`. With no variable, the CLI uses its
/// default model. Model names never go in the source.
pub const MODEL_VAR_PREFIX: &str = "AICHATROOMS_LIVE_MODEL_";

/// The longest wait for one turn of a real agent.
pub const TURN_LIMIT: Duration = Duration::from_secs(240);

/// The longest wait for one event that is not the end of a turn.
pub const EVENT_LIMIT: Duration = Duration::from_secs(90);

/// The longest wait for a process to go after its stop.
pub const GONE_LIMIT: Duration = Duration::from_secs(15);

/// The longest wait for the start of a tool command and its record by the
/// descendant recorder of the process manager (each 2 s).
pub const RECORD_LIMIT: Duration = Duration::from_secs(20);

/// The variables of a Claude Code session that runs the tests. The app does
/// not run inside such a session, so the tests remove them before the probe
/// result goes to `cli_env`, as `spikes/README.md` does. Prefixes end with
/// `_`.
const NESTED_SESSION_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "AI_AGENT",
];

/// The settings files of the CLIs, relative to the home directory. The tests
/// compare their size and modification time before and after a run. They
/// never read them.
const SETTINGS_FILES: &[&str] = &[
    ".codex/config.toml",
    ".claude/settings.json",
    ".claude/settings.local.json",
];

/// Tells if the live tests run. Without the variable it prints "skipped" and
/// returns `false` at once, so the test starts no process.
pub fn live(test: &str) -> bool {
    if std::env::var_os(LIVE_VAR).is_some_and(|value| value == "1") {
        println!("LIVE {test}: start");
        true
    } else {
        println!("skipped: {test} (set {LIVE_VAR}=1 to run the live tests)");
        false
    }
}

/// The probe result of the live tests: the environment of the test process,
/// without the variables of a Claude Code session that runs the tests, and
/// with `extra` (for example a stray API key).
pub fn probe_env(extra: &[(&str, &str)]) -> BTreeMap<OsString, OsString> {
    let mut env: BTreeMap<OsString, OsString> = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !NESTED_SESSION_VARS.iter().any(|nested| {
                if nested.ends_with('_') {
                    name.starts_with(nested)
                } else {
                    name == *nested
                }
            })
        })
        .collect();
    env.remove(&OsString::from(LIVE_VAR));
    for (name, value) in extra {
        env.insert(OsString::from(name), OsString::from(value));
    }
    env
}

/// The provider options of the live tests: the probe result of
/// [`probe_env`], discovery on its `PATH`, and each check of the CLI
/// (`--version`, `--help`, the credential check).
pub fn provider_options(extra: &[(&str, &str)]) -> ProviderOptions {
    ProviderOptions {
        probe: Probe::Given(probe_env(extra)),
        cli_paths: BTreeMap::new(),
        check_cli: true,
        catalog: ai_chatrooms::cli_env::test_catalog(&[]),
    }
}

/// The value of the variable `name` of `env`. On a system whose variable
/// names ignore the case (Windows: `Path`), each case of the name matches.
pub fn env_value<'a>(env: &'a BTreeMap<OsString, OsString>, name: &str) -> Option<&'a OsString> {
    env.get(&OsString::from(name)).or_else(|| {
        let wanted = platform::normalize_env_name(OsString::from(name));
        env.iter()
            .find(|(key, _)| platform::normalize_env_name((*key).clone()) == wanted)
            .map(|(_, value)| value)
    })
}

/// A command that starts the executable file `path`. The system starts the
/// file itself on Unix. On Windows the file can be a script, which needs its
/// interpreter as the program.
pub fn cli_command(path: &Path) -> std::process::Command {
    let (program, first) = platform::test_program_command(path);
    let mut command = std::process::Command::new(program);
    command.args(first);
    command
}

/// The home folder of the user of the test process: `HOME`, else the
/// profile variable of the system (Windows: `USERPROFILE`).
pub fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| platform::PROFILE_VARIABLE.and_then(std::env::var_os))
        .map(PathBuf::from)
}

/// The path of the real CLI of a provider, found in the same way as
/// `cli_env` finds it: the override variable, then `PATH` of the probe
/// result, then the fallback paths. A test that wraps the CLI (for example
/// with [`record::recording_cli`]) gives the wrapper to `cli_env` as a
/// configured path. Fails with a clear text when the CLI is not found.
pub fn real_cli(factory: &Arc<dyn DriverFactory>) -> PathBuf {
    let env = probe_env(&[]);
    let catalog = ai_chatrooms::catalog::builtin().unwrap();
    let entry = catalog.entry(&factory.descriptor().id).unwrap();
    let name = entry.executable_name.as_str();
    let override_path = env
        .get(&OsString::from(
            ai_chatrooms::cli_env::discover::override_variable(name),
        ))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let home = env_value(&env, "HOME")
        .or_else(|| platform::PROFILE_VARIABLE.and_then(|profile| env_value(&env, profile)))
        .map(PathBuf::from)
        .unwrap_or_default();
    ai_chatrooms::cli_env::discover(
        name,
        override_path.as_deref(),
        None,
        env_value(&env, "PATH").map(OsString::as_os_str),
        &home,
    )
    .unwrap_or_else(|error| {
        panic!("the CLI `{name}` is not found ({error:?}); install it and log in")
    })
    .path
}

/// A new working directory with `git init`, outside the repository.
pub fn work_dir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("aichatrooms-live-")
        .tempdir()
        .unwrap();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let canonical = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
    assert!(
        !canonical.starts_with(ai_chatrooms::process::platform::canonicalize(repo_root).unwrap()),
        "the working directory must be outside the repository"
    );
    // No API key of a live run reaches a helper process.
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git init failed");
    dir
}

/// The state files of the CLIs, relative to the home directory. The CLIs
/// themselves write them at each start (Claude Code keeps its state in
/// `~/.claude.json`). The test code never writes them. The M2 live test
/// reports whether they changed, and does not fail on a change.
pub const STATE_FILES: &[&str] = &[".claude.json"];

/// The facts of one file that tell a change with no read of its content: the
/// size, the modification time, the change time of the inode (a write or a
/// change of the metadata) and the inode (a new file in its place, for
/// example after an atomic rename).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified: SystemTime,
    pub changed: (i64, i64),
    pub inode: u64,
}

impl FileStamp {
    /// The stamp of a file from its metadata. It never opens the file.
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let (changed, inode) = platform::change_stamp(&meta);
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            changed,
            inode,
        })
    }
}

/// The [`FileStamp`] of each settings file of the CLIs. The test code never
/// reads their content (the coder rules forbid it), so a hash of the content
/// is not possible; the stamp tells each write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsFiles(Vec<(&'static str, Option<FileStamp>)>);

impl SettingsFiles {
    /// Reads the metadata of each settings file. It never opens a file.
    pub fn snapshot() -> Self {
        Self::snapshot_of(SETTINGS_FILES)
    }

    /// The names of the files that changed (size or modification time).
    pub fn changed(&self) -> Vec<&'static str> {
        let files: Vec<&'static str> = self.0.iter().map(|(file, _)| *file).collect();
        let now = Self::snapshot_of_list(&files);
        self.0
            .iter()
            .zip(&now.0)
            .filter(|((_, before), (_, after))| before != after)
            .map(|((file, _), _)| *file)
            .collect()
    }

    /// Reads the metadata of each file of `files`. It never opens a file.
    pub fn snapshot_of(files: &'static [&'static str]) -> Self {
        Self::snapshot_of_list(files)
    }

    fn snapshot_of_list(files: &[&'static str]) -> Self {
        let home = user_home();
        Self(
            files
                .iter()
                .map(|file| {
                    let stamp = home
                        .as_ref()
                        .and_then(|home| FileStamp::of(&home.join(file)));
                    (*file, stamp)
                })
                .collect(),
        )
    }

    /// Fails when a file changed. The text names the file relative to the
    /// home directory, never the full path.
    pub fn assert_same(&self) {
        let now = Self::snapshot();
        for ((file, before), (_, after)) in self.0.iter().zip(&now.0) {
            assert_eq!(
                before, after,
                "~/{file} changed in the live test (size, modification time, change time or \
                 inode)"
            );
        }
        let present = self.0.iter().filter(|(_, meta)| meta.is_some()).count();
        println!("LIVE settings files: {present} present, none changed");
    }
}

/// A supervisor link that does nothing: the driver tests have no supervisor.
pub struct NoLink;

impl SupervisorLink for NoLink {
    fn member_added(&self, _member: MemberId) {}
    fn wake(&self, _member: MemberId) {}
    fn stop_member(&self, _member: MemberId, _end_session: bool) {}
}

/// An event sink that keeps each event and signals each one.
pub struct Sink {
    events: Mutex<Vec<UiEvent>>,
    progress: watch::Sender<u64>,
}

impl Default for Sink {
    fn default() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            progress: watch::Sender::new(0),
        }
    }
}

impl Sink {
    pub fn events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }

    pub fn progress(&self) -> watch::Receiver<u64> {
        self.progress.subscribe()
    }
}

impl EventSink for Sink {
    fn emit(&self, event: UiEvent) {
        self.events.lock().unwrap().push(event);
        self.progress
            .send_modify(|count| *count = count.wrapping_add(1));
    }
}

/// The name of the model variable of a provider.
pub fn model_var(provider: &str) -> String {
    let id: String = provider
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{MODEL_VAR_PREFIX}{id}")
}

/// The model and the effort of the live tests for a provider, from the model
/// list of the driver. The model is the value of [`model_var`], which must be
/// in the list, else the default of the CLI. The effort is `low` when the
/// model has it, else the default of the CLI. It prints the IDs of the list.
pub fn choose_model(provider: &str, models: &[ModelInfo]) -> (Option<String>, Option<Effort>) {
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    println!("LIVE {provider}: model list IDs: {ids:?}");
    let var = model_var(provider);
    let wanted = std::env::var(&var).ok().filter(|value| !value.is_empty());
    let model = match &wanted {
        Some(id) => Some(
            models
                .iter()
                .find(|model| &model.id == id)
                .unwrap_or_else(|| panic!("{var}={id} is not in the model list {ids:?}")),
        ),
        None => models.iter().find(|model| model.is_default),
    };
    let effort = model
        .filter(|model| model.effort_levels.contains(&Effort::Low))
        .map(|_| Effort::Low);
    println!(
        "LIVE {provider}: model {}, effort {}",
        wanted.as_deref().unwrap_or("<default of the CLI>"),
        effort.map_or("<default of the CLI>", |effort| effort.as_str())
    );
    (wanted, effort)
}

/// A wrapper script that records the stdout of the real CLI in a file and
/// then runs the CLI in its own place (`exec`): the CLI keeps the pid and the
/// process group of the start. Only the recording tests use it. The record
/// can hold a bus URL with a token: it stays in the temporary directory of
/// the test, and the test prints only facts from it.
///
/// The script runs `bash -p` (review of PR #615, verify round 2, P3-3): bash
/// then reads no `BASH_ENV` file and imports no shell function from the
/// environment, so no file of the shell of the run can change the
/// environment that the product gives the CLI. The environment passes to the
/// CLI unchanged (an exported `SHELLOPTS` gets the option `privileged`).
/// `-p` also keeps the effective user ID when it differs from the real one;
/// in a test both are the same, so that changes nothing.
pub fn recorder(dir: &Path, real: &Path) -> (PathBuf, PathBuf) {
    let record = dir.join("stdout.jsonl");
    let script = dir.join("record-cli");
    let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"));
    let text = format!(
        "#!/bin/bash -p\nexec > >(exec /usr/bin/tee -a {} )\nexec {} \"$@\"\n",
        quote(&record),
        quote(real)
    );
    std::fs::write(&script, text).unwrap();
    ai_chatrooms::process::platform::set_mode(&script, 0o700).unwrap();
    (script, record)
}

/// The lines of a record file of [`recorder`], as JSON values. Lines that are
/// not JSON are skipped.
pub fn recorded_lines(record: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(record)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The top-level keys of a JSON line, in the order of the text.
pub fn key_order(line: &str) -> Vec<String> {
    // `serde_json` with no `preserve_order` sorts the keys, so read them from
    // the text with a small scanner of the top level.
    let mut keys = Vec::new();
    let bytes = line.as_bytes();
    let (mut depth, mut i) = (0usize, 0usize);
    let mut expect_key = false;
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                expect_key = depth == 1 && bytes[i] == b'{';
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 1 => expect_key = true,
            b'"' => {
                let start = i + 1;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if depth == 1 && expect_key {
                    keys.push(line[start..i].to_owned());
                    expect_key = false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    keys
}

/// A short form of an event for the output: the kind and the facts that hold
/// no text of the agent.
pub fn brief(event: &DriverEvent) -> String {
    match event {
        DriverEvent::SessionReady { route, .. } => format!("SessionReady({route:?})"),
        DriverEvent::TurnStarted { .. } => "TurnStarted".to_owned(),
        DriverEvent::TextDelta { .. } => "TextDelta".to_owned(),
        DriverEvent::ToolCall { name, .. } => format!("ToolCall({name})"),
        DriverEvent::ToolResult { ok, .. } => format!("ToolResult(ok={ok})"),
        DriverEvent::PermissionRequest(request) => {
            format!("PermissionRequest({})", request.tool)
        }
        DriverEvent::PermissionClosed { .. } => "PermissionClosed".to_owned(),
        DriverEvent::Usage { .. } => "Usage".to_owned(),
        DriverEvent::TurnCompleted { stop, .. } => format!("TurnCompleted({stop:?})"),
        DriverEvent::Compacted { cause, .. } => format!("Compacted({cause:?})"),
        DriverEvent::Error {
            kind, recoverable, ..
        } => format!("Error({kind:?}, recoverable={recoverable})"),
        DriverEvent::Exited { code } => format!("Exited({code:?})"),
        DriverEvent::StoppedByApp => "StoppedByApp".to_owned(),
        DriverEvent::InputsCancelled { inputs } => format!("InputsCancelled({})", inputs.len()),
        DriverEvent::Plan { steps, .. } => format!("Plan({} steps)", steps.len()),
        DriverEvent::SubagentText { .. } => "SubagentText".to_owned(),
        DriverEvent::ThinkingDelta { .. } => "ThinkingDelta".to_owned(),
    }
}

/// The brief forms of a list of events, with each run of text deltas as one
/// entry.
pub fn briefs(events: &[DriverEvent]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for event in events {
        let entry = brief(event);
        if entry == "TextDelta" && out.last().is_some_and(|last| last == "TextDelta") {
            continue;
        }
        out.push(entry);
    }
    out
}

/// The text of the text deltas of a list of events.
pub fn text_of(events: &[DriverEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The next event, with a limit.
pub async fn next(events: &mut mpsc::Receiver<DriverEvent>, limit: Duration) -> DriverEvent {
    tokio::time::timeout(limit, events.recv())
        .await
        .unwrap_or_else(|_| panic!("no driver event in {limit:?}"))
        .expect("the event channel is open")
}

/// Reads events until `last` matches one, and returns them all.
pub async fn until(
    events: &mut mpsc::Receiver<DriverEvent>,
    limit: Duration,
    last: impl Fn(&DriverEvent) -> bool,
) -> Vec<DriverEvent> {
    let deadline = Instant::now() + limit;
    let mut out = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = tokio::time::timeout(left, events.recv())
            .await
            .unwrap_or_else(|_| panic!("no end in {limit:?}; events so far: {:?}", briefs(&out)))
            .expect("the event channel is open");
        let done = last(&event);
        out.push(event);
        if done {
            return out;
        }
    }
}

pub fn is_turn_end(event: &DriverEvent) -> bool {
    matches!(event, DriverEvent::TurnCompleted { .. })
}

/// A turn input.
pub fn input(id: &str, text: &str) -> TurnInput {
    TurnInput {
        id: InputId::from(id),
        text: text.to_owned(),
    }
}

/// The `ToolCall` of the tool `name` has a `ToolResult` with `ok: true`.
pub fn assert_tool_ok(events: &[DriverEvent], name: &str) {
    assert_eq!(
        tool_ok(events, name),
        Some(true),
        "the result of {name}: {:?}",
        briefs(events)
    );
}

/// The `ok` of the `ToolResult` of the first call of the tool `name`, if the
/// call and its result are in the events.
pub fn tool_ok(events: &[DriverEvent], name: &str) -> Option<bool> {
    let call = events.iter().find_map(|event| match event {
        DriverEvent::ToolCall { id, name: n, .. } if n == name => Some(id.clone()),
        _ => None,
    })?;
    events.iter().find_map(|event| match event {
        DriverEvent::ToolResult { id, ok, .. } if *id == call => Some(*ok),
        _ => None,
    })
}

/// A started driver of the member: the session ID. It prints the time to
/// `SessionReady`.
pub async fn started(
    rig: &Rig,
    member: &MemberId,
    cfg: &LaunchConfig,
    executable: Option<&Path>,
) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>, SessionId) {
    let (mut driver, mut events) = rig.driver(member, executable).await;
    let begin = Instant::now();
    let id = driver.start(cfg).await.unwrap();
    let ready = next(&mut events, EVENT_LIMIT).await;
    assert_eq!(
        ready,
        DriverEvent::SessionReady {
            session_id: id.clone(),
            route: Route::Subscription
        }
    );
    println!(
        "LIVE {}: start to SessionReady in {:.1?}",
        rig.provider,
        begin.elapsed()
    );
    rig.note_processes();
    (driver, events, id)
}

/// Resumes the session on the driver and reads its `SessionReady`. It prints
/// the time.
pub async fn resumed(
    rig: &Rig,
    driver: &mut Box<dyn AgentDriver>,
    events: &mut mpsc::Receiver<DriverEvent>,
    cfg: &LaunchConfig,
    id: &SessionId,
) {
    let begin = Instant::now();
    driver.resume(cfg, id).await.unwrap();
    assert_eq!(
        next(events, EVENT_LIMIT).await,
        DriverEvent::SessionReady {
            session_id: id.clone(),
            route: Route::Subscription
        }
    );
    println!(
        "LIVE {}: resume to SessionReady in {:.1?}",
        rig.provider,
        begin.elapsed()
    );
    rig.note_processes();
}

/// Runs one turn and returns its events. It prints their brief forms.
pub async fn turn(
    rig: &Rig,
    driver: &mut Box<dyn AgentDriver>,
    events: &mut mpsc::Receiver<DriverEvent>,
    id: &str,
    text: &str,
) -> Vec<DriverEvent> {
    rig.count_turn();
    driver.prompt(input(id, text)).await.unwrap();
    let out = until(events, TURN_LIMIT, is_turn_end).await;
    rig.note_processes();
    println!("LIVE {}: turn {id}: {:?}", rig.provider, briefs(&out));
    out
}

/// The model and the effort of a test, from the model list of a driver with
/// no session.
pub async fn model(rig: &Rig, member: &MemberId) -> (Option<String>, Option<Effort>) {
    let (mut driver, _events) = rig.driver(member, None).await;
    let models = driver.list_models().await.unwrap().models;
    driver.shutdown().await.unwrap();
    choose_model(&rig.provider, &models)
}

/// The stop reason of the last `TurnCompleted` of a list of events.
pub fn stop_of(events: &[DriverEvent]) -> Option<StopReason> {
    events.iter().rev().find_map(|event| match event {
        DriverEvent::TurnCompleted { stop, .. } => Some(*stop),
        _ => None,
    })
}

/// One live test of one driver: a store, a hub with one room, the real bus
/// server, a process manager with no watchdog, the provider service of the
/// real CLI, and one working directory.
pub struct Rig {
    pub provider: String,
    pub data: tempfile::TempDir,
    pub work: tempfile::TempDir,
    pub store: Store,
    pub manager: Arc<ProcessManager>,
    pub service: Arc<ProviderService>,
    pub factory: Arc<dyn DriverFactory>,
    pub executable: PathBuf,
    pub hub: HubHandle,
    hub_task: Option<tokio::task::JoinHandle<()>>,
    pub bus: Arc<BusServer>,
    pub room: RoomId,
    /// The agents of the room: name and member ID.
    pub agents: Vec<(String, MemberId)>,
    pub sink: Arc<Sink>,
    settings: SettingsFiles,
    /// Each process of the test that the rig saw: the leaders and their
    /// descendants. At the end, each one must be gone.
    seen: Mutex<Vec<ProcessIdentity>>,
    turns: AtomicUsize,
    scratch_count: AtomicUsize,
    started: Instant,
}

impl Rig {
    /// Starts the parts. `extra` goes into the probe result, for example a
    /// stray API key. Fails with a clear text when the CLI is not installed,
    /// does not have a flag of the driver, or is not on the subscription
    /// login.
    pub async fn new(
        factory: Arc<dyn DriverFactory>,
        agents: &[&str],
        extra: &[(&str, &str)],
    ) -> Self {
        Self::with_options(factory, agents, provider_options(extra), true).await
    }

    /// [`Rig::new`] with the provider options of the caller (for example
    /// the path of a recording wrapper of the CLI). With `live` false (a
    /// dry run with a `FakeProvider` factory) it does not check the
    /// install, the flags and the login of a real CLI.
    pub async fn with_options(
        factory: Arc<dyn DriverFactory>,
        agents: &[&str],
        options: ProviderOptions,
        live: bool,
    ) -> Self {
        let settings = SettingsFiles::snapshot();
        let provider = factory.descriptor().id.clone();
        let data = tempfile::tempdir().unwrap();
        let work = work_dir();
        let store = Store::open(&data.path().join(DATABASE_FILE)).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let sink = Arc::new(Sink::default());
        let scratch = data.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        ai_chatrooms::process::platform::set_mode(&scratch, 0o700).unwrap();

        let service = ProviderService::start_with(
            vec![Arc::clone(&factory)],
            store.clone(),
            Arc::clone(&sink) as Arc<dyn EventSink>,
            Arc::clone(&manager) as Arc<dyn ProcessSpawner>,
            options,
        )
        .await;
        let status = service
            .statuses()
            .into_iter()
            .find(|status| status.id == provider)
            .unwrap();
        if live {
            Self::check_live_status(&provider, &status);
        }
        let ready = service.ready(&provider).await.unwrap();
        let env = service.env();
        assert_no_route_variable(&env, factory.descriptor().route_variables);

        let writer = store.take_hub_writer().unwrap();
        let (hub, hub_task) = spawn_hub(
            writer,
            store.clone(),
            Arc::new(NoLink),
            Arc::clone(&sink) as Arc<dyn EventSink>,
        );
        let spec = NewRoom {
            full_auto: false,
            name: "live".to_owned(),
            brief: "A live test of one driver.".to_owned(),
            repo_path: work.path().to_string_lossy().into_owned(),
            agents: agents
                .iter()
                .map(|name| NewAgent {
                    about: String::new(),
                    name: (*name).to_owned(),
                    role: "a test agent".to_owned(),
                    provider: provider.clone(),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    is_moderator: false,
                    worktree: false,
                    permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                    context_policy: None,
                    compact_threshold: None,
                })
                .collect(),
            base_branch: None,
            settings: Default::default(),
            // M5 (`docs/design-m5.md`, section 13.1): a create needs a
            // moderator. The rig starts no actor (`NoLink`), so this row
            // never runs: a message of an agent to another agent would wait
            // at the gate. No test of the rig sends one: each rig test sends
            // only to `human` (rule 5), which the gate does not hold. A room
            // of a core with actors gets its moderator from
            // `live_common::moderator` instead.
            moderator: Some(ai_chatrooms::model::NewModerator {
                name: "rig-moderator".to_owned(),
                settings: ai_chatrooms::model::ModeratorSettings {
                    about: String::new(),
                    provider: provider.clone(),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
        };
        let snapshot = hub.create_room(spec).await.unwrap();
        let agents = agents
            .iter()
            .map(|name| {
                let id = snapshot
                    .members
                    .iter()
                    .find(|member| member.name == *name)
                    .unwrap()
                    .id
                    .clone();
                ((*name).to_owned(), id)
            })
            .collect();
        let bus = BusServer::start(hub.clone(), store.clone()).await.unwrap();
        Self {
            provider: provider.to_string(),
            data,
            work,
            store,
            manager,
            service,
            factory,
            executable: ready.executable,
            hub,
            hub_task: Some(hub_task),
            bus,
            room: snapshot.room.id,
            agents,
            sink,
            settings,
            seen: Mutex::new(Vec::new()),
            turns: AtomicUsize::new(0),
            scratch_count: AtomicUsize::new(0),
            started: Instant::now(),
        }
    }

    /// Fails with a clear text when the CLI is not installed, does not have
    /// a flag of the driver, or is not on the subscription login.
    fn check_live_status(
        provider: &ai_chatrooms::model::ProviderId,
        status: &ai_chatrooms::model::ProviderStatus,
    ) {
        let version = match &status.install {
            ProviderInstall::Installed { version, .. } => version.clone(),
            other => panic!(
                "the CLI of {provider} is not installed or not found ({other:?}); install it and \
                 log in with the subscription"
            ),
        };
        assert!(
            status.missing_flags.is_empty(),
            "the CLI of {provider} ({version}) does not have the flags {:?}",
            status.missing_flags
        );
        assert_eq!(
            status.credential,
            CredentialState::Subscription,
            "the CLI of {provider} is not logged in with the subscription; run `{}`",
            status.login_command
        );
        assert!(status.usable, "{provider} is not usable: {status:?}");
        println!(
            "LIVE {provider}: version {version}, no missing flag, credential subscription, \
             probe_failed {}",
            status.probe_failed
        );
    }

    /// The member ID of the agent `name`.
    pub fn member(&self, name: &str) -> MemberId {
        self.agents
            .iter()
            .find(|(agent, _)| agent == name)
            .unwrap()
            .1
            .clone()
    }

    /// A new bus URL for the member. It revokes its earlier URL.
    pub fn bus_url(&self, member: &MemberId) -> BusUrl {
        self.bus
            .issue(&MemberRef {
                member: member.clone(),
                room: self.room.clone(),
            })
            .unwrap()
    }

    /// The launch settings of a member, with a new bus URL.
    pub fn config(
        &self,
        member: &MemberId,
        model: Option<String>,
        effort: Option<Effort>,
        instructions: &str,
    ) -> LaunchConfig {
        LaunchConfig {
            launch_env: LaunchEnv::Native,
            cwd: self.work.path().to_path_buf(),
            model,
            effort,
            instructions: instructions.to_owned(),
            bus_url: self.bus_url(member),
            permission_preset: PermissionPreset::FullAuto,
            repo_trust: ai_chatrooms::model::RepoTrust::Trusted,
        }
    }

    /// A new driver of the member with the real CLI, or with `executable`.
    pub async fn driver(
        &self,
        member: &MemberId,
        executable: Option<&Path>,
    ) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
        let (events, receiver) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let n = self.scratch_count.fetch_add(1, Ordering::Relaxed);
        let scratch_dir = self.data.path().join("scratch").join(format!("m{n}"));
        std::fs::create_dir(&scratch_dir).unwrap();
        ai_chatrooms::process::platform::set_mode(&scratch_dir, 0o700).unwrap();
        let driver = self
            .factory
            .create(DriverContext {
                member: member.clone(),
                executable: executable.map_or_else(|| self.executable.clone(), Path::to_path_buf),
                env: self.service.env(),
                spawner: Arc::clone(&self.manager) as Arc<dyn ProcessSpawner>,
                scratch_dir,
                events,
                route: ai_chatrooms::model::Route::Subscription,
            })
            .await
            .unwrap();
        self.note_processes();
        (driver, receiver)
    }

    /// Counts one turn of a real agent, also in the turn meter of the run
    /// ([`record::spend_turn`]).
    pub fn count_turn(&self) {
        self.turns.fetch_add(1, Ordering::Relaxed);
        record::spend_turn();
    }

    pub fn turns(&self) -> usize {
        self.turns.load(Ordering::Relaxed)
    }

    /// Notes each live child of the manager and its descendants.
    pub fn note_processes(&self) {
        let mut seen = self.seen.lock().unwrap();
        for child in self.manager.live_children() {
            for identity in
                std::iter::once(child.leader).chain(platform::descendants(&child.leader))
            {
                if !seen.contains(&identity) {
                    seen.push(identity);
                }
            }
        }
    }

    /// Each live descendant of each live child whose owner matches, that is
    /// not in the process group of its child. A tool command of each CLI is
    /// such a process: the CLI starts it in a new session.
    pub fn descendants_outside_group(&self, owner: impl Fn(&str) -> bool) -> Vec<ProcessIdentity> {
        let all = platform::all_processes();
        let mut found = Vec::new();
        for child in self.manager.live_children() {
            if !owner(&child.owner) {
                continue;
            }
            for identity in platform::descendants_in(&all, &child.leader) {
                let outside = all
                    .iter()
                    .any(|process| process.identity() == identity && process.pgid != child.pgid);
                if outside && !found.contains(&identity) {
                    found.push(identity);
                }
            }
        }
        found
    }

    /// Waits until a child whose owner matches has a descendant outside its
    /// process group that is not in `before` (the tool command of a turn),
    /// and until the row of the child records each such descendant. Fails
    /// after [`RECORD_LIMIT`].
    ///
    /// A test that kills the group of a CLI in a tool call (as a crash does)
    /// calls it before [`Rig::kill_children`]. The tool command is in a new
    /// session, so the group kill does not reach it, and after the kill
    /// only the record of the descendant recorder (each 2 s) links it to the
    /// agent. The stop of the child then kills it. A tool command that the
    /// recorder did not see stays alive: the documented limit of
    /// `docs/design.md`, section 4.5, "Limits". A fixed wait shorter than the
    /// interval of the recorder made the test fail in about half of the runs
    /// (`docs/drivers.md`, the runs of 24 December 2026).
    pub async fn wait_for_recorded_tool(
        &self,
        owner: impl Fn(&str) -> bool,
        before: &[ProcessIdentity],
    ) {
        let deadline = Instant::now() + RECORD_LIMIT;
        loop {
            let outside = self.descendants_outside_group(&owner);
            let new: Vec<ProcessIdentity> = outside
                .iter()
                .filter(|identity| !before.contains(identity))
                .copied()
                .collect();
            let leaders: Vec<u32> = self
                .manager
                .live_children()
                .into_iter()
                .filter(|child| owner(&child.owner))
                .map(|child| child.leader.pid)
                .collect();
            let recorded: Vec<ProcessIdentity> = self
                .store
                .process_log()
                .open_children()
                .await
                .unwrap()
                .into_iter()
                .filter(|row| row.pid.is_some_and(|pid| leaders.contains(&pid)))
                .flat_map(|row| row.descendants)
                .collect();
            if !new.is_empty() && outside.iter().all(|identity| recorded.contains(identity)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the descendant recorder did not record the tool command in {RECORD_LIMIT:?}: \
                 new processes outside the group {new:?}, all outside the group {outside:?}, \
                 recorded {recorded:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Kills the process group of each live child whose owner matches, with
    /// `SIGKILL`, as a crash does. Returns the count of killed groups.
    pub fn kill_children(&self, owner: impl Fn(&str) -> bool) -> usize {
        self.note_processes();
        let mut killed = 0;
        for child in self.manager.live_children() {
            if owner(&child.owner)
                && platform::signal_group(&child.leader, child.pgid, Signal::Kill)
            {
                killed += 1;
            }
        }
        killed
    }

    /// The messages of the room from the member, with their bodies.
    pub async fn bodies_from(&self, member: &MemberId) -> Vec<String> {
        self.store
            .messages(&self.room, Some(0), 1000, Some(member))
            .await
            .unwrap()
            .into_iter()
            .map(|message| message.body)
            .collect()
    }

    /// Stops the hub and the bus, waits until each process that the test saw
    /// is gone, checks that the manager has no live child and that the
    /// settings files did not change, and prints the summary.
    pub async fn finish(mut self, test: &str) {
        self.note_processes();
        let deadline = Instant::now() + GONE_LIMIT;
        while !self.manager.live_children().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let left = self.manager.live_children();
        self.manager.stop_all(Duration::from_secs(3)).await;
        assert!(left.is_empty(), "the drivers left live children: {left:?}");
        self.bus.stop().await;
        self.hub.shutdown().await;
        if let Some(task) = self.hub_task.take() {
            let _ = task.await;
        }
        let seen = self.seen.lock().unwrap().clone();
        wait_gone(&seen).await;
        assert!(self.manager.live_children().is_empty());
        self.settings.assert_same();
        println!(
            "LIVE {test}: passed; {} turns; {} processes seen, none left; {:.0?}",
            self.turns(),
            seen.len(),
            self.started.elapsed()
        );
    }
}

impl Drop for Rig {
    /// A failed test stops each child that is left, so that no process of
    /// the test outlives it.
    fn drop(&mut self) {
        self.note_processes();
        if !self.manager.live_children().is_empty() {
            self.manager.stop_all_blocking(Duration::from_secs(3));
        }
        // A driver that a failed test dropped can leave its process to a
        // stop task that never runs, because the runtime of the test ends.
        // The runtime then waits for the process for ever (seen in the run of
        // 2026-12-09). Kill each process of the test that is still alive: the
        // identity check makes sure that it is the same process.
        let seen = self
            .seen
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default();
        for identity in &seen {
            if platform::check(identity) == IdentityCheck::Same {
                platform::signal(identity, Signal::Kill);
            }
        }
    }
}

/// Waits until each process is gone. Fails after [`GONE_LIMIT`] with the
/// pids that are left. The test then stops them, so that no process of the
/// test outlives it.
pub async fn wait_gone(processes: &[ProcessIdentity]) {
    let deadline = Instant::now() + GONE_LIMIT;
    loop {
        let left: Vec<ProcessIdentity> = processes
            .iter()
            .copied()
            .filter(|identity| platform::check(identity) == IdentityCheck::Same)
            .collect();
        if left.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            for identity in &left {
                platform::signal(identity, Signal::Kill);
            }
            let pids: Vec<u32> = left.iter().map(|identity| identity.pid).collect();
            panic!("processes of the test are left after {GONE_LIMIT:?}: {pids:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Fails when the agent environment holds a route variable.
pub fn assert_no_route_variable(env: &AgentEnv, route_variables: &[&str]) {
    for name in route_variables {
        assert!(
            env.get(name).is_none(),
            "the agent environment holds the route variable {name}"
        );
    }
}
