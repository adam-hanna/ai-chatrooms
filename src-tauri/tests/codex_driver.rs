//! Tests of the Codex driver and its shared `codex app-server` process
//! (issue #67). No test starts the real CLI: each one runs the fake CLI
//! `tests/fake_cli/codex/codex`, which speaks the recorded protocol. The
//! header of that script lists its scenarios.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_chatrooms::cli_env::AgentEnv;
use ai_chatrooms::drivers::codex::factory::{CodexFactory, CodexOptions, new_factory_with};
use ai_chatrooms::drivers::codex::server::{CUT_MARK, MAX_TOOL_INPUT_BYTES, value_memory};
use ai_chatrooms::drivers::{
    AgentDriver, BusUrl, CredentialState, Decision, DriverContext, DriverError, DriverEvent,
    DriverFactory, ErrorKind, LaunchConfig, PermissionRequest, StartCheck, StopReason, TurnInput,
};
use ai_chatrooms::logging::{self, LogCapture};
use ai_chatrooms::model::{
    CompactionCause, Effort, InputId, LaunchEnv, MemberId, PermissionPreset, RepoTrust, Route,
    SessionId, TurnId,
};
use ai_chatrooms::process::platform::{IdentityCheck, ProcessIdentity};
use ai_chatrooms::process::{
    ChildSpec, ManagedChild, ProcessError, ProcessManager, ProcessSpawner, platform,
};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc;

const TOKEN: &str = "f00dfeed0123456789abcdef0123456789abcdef0123456789abcdef00c0ffee";
/// A log value is cut at 64 bytes, so a leaked URL can show only a part of
/// the token: the log checks look for this short prefix.
const TOKEN_PREFIX: &str = "f00dfeed01234567";
const EMAIL: &str = "fake.person@example.com";
const PROMPT_SECRET: &str = "PROMPT-SECRET-TEXT";
const LIMIT: Duration = Duration::from_secs(10);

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

/// The factor of [`fake_time`] for the time limit of each request, in the
/// tests with a short limit and a late answer of the fake.
const SLOW_FAKE: u32 = 4;

/// The factor of the tests with a short request limit and a late answer of
/// the fake. The limit is also the limit of each request that the fake must
/// answer, so it must be long enough for a loaded machine (issue #496).
fn slow_factor() -> u32 {
    if platform::UNIX_PROCESSES {
        2
    } else {
        SLOW_FAKE
    }
}

/// A request limit of such a test: `millis` with the factor.
fn slow_limit(millis: u64) -> Duration {
    Duration::from_millis(millis) * slow_factor()
}

/// The value of `FAKE_CODEX_SLOW` for `base` seconds, with the factor of
/// [`slow_limit`], so that the late answer comes at the same point between
/// the limits.
fn slow_seconds(base: u32) -> String {
    (base * slow_factor()).to_string()
}

/// The most tests that run a fake CLI at the same time on Windows. The shell
/// of Git for Windows is much slower when many shells run at the same time,
/// and the time limits of the tests then end too early.
const FAKE_SLOTS: usize = 6;

/// One of the [`FAKE_SLOTS`] places. Each harness of one test thread shares
/// one place, so a test with two harnesses does not wait for itself.
struct FakeSlot;

static USED_SLOTS: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static SLOT_FREE: std::sync::Condvar = std::sync::Condvar::new();

thread_local! {
    static THREAD_SLOT: std::cell::RefCell<std::sync::Weak<FakeSlot>> =
        const { std::cell::RefCell::new(std::sync::Weak::new()) };
}

impl FakeSlot {
    /// The place of this test thread, on Windows only. It waits for a free
    /// place.
    fn take() -> Option<Arc<Self>> {
        if platform::UNIX_PROCESSES {
            return None;
        }
        THREAD_SLOT.with(|slot| {
            if let Some(held) = slot.borrow().upgrade() {
                return Some(held);
            }
            let mut used = USED_SLOTS.lock().unwrap();
            while *used >= FAKE_SLOTS {
                used = SLOT_FREE.wait(used).unwrap();
            }
            *used += 1;
            let new = Arc::new(Self);
            *slot.borrow_mut() = Arc::downgrade(&new);
            Some(new)
        })
    }
}

impl Drop for FakeSlot {
    fn drop(&mut self) {
        *USED_SLOTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) -= 1;
        SLOT_FREE.notify_one();
    }
}

/// The command line of the process `pid`.
fn command_line_of(pid: u32) -> String {
    let output = if platform::UNIX_PROCESSES {
        std::process::Command::new("/bin/ps")
            .args(["-o", "args=", "-p", &pid.to_string()])
            .output()
            .unwrap()
    } else {
        // Windows has no `ps`: PowerShell reads the command line.
        let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot is set"));
        std::process::Command::new(
            system
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe"),
        )
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine"),
        ])
        .output()
        .unwrap()
    };
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn fake_cli() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fake_cli")
        .join("codex")
        .join("codex")
}

fn bus_url() -> String {
    format!("http://127.0.0.1:1/mcp/{TOKEN}")
}

/// The `tools` table of the bus entry (issue #415): the output limit of
/// Codex for each large bus answer.
fn large_result_tools() -> Value {
    let limit = ai_chatrooms::drivers::codex::protocol::LARGE_RESULT_TOKEN_LIMIT;
    json!({
        "members": { "output_token_limit": limit },
        "read_log": { "output_token_limit": limit },
        "read_turns": { "output_token_limit": limit },
    })
}

fn options() -> CodexOptions {
    CodexOptions {
        request_timeout: LIMIT,
        thread_timeout: LIMIT,
        stop_grace: Duration::from_millis(500),
        credential_timeout: LIMIT,
        ..CodexOptions::default()
    }
}

/// The identity of the live process `pid`.
fn identity_of(pid: u32) -> ProcessIdentity {
    platform::facts(pid).expect("the process runs").identity()
}

/// The facts and the command line of the live process `pid`, for the text of
/// a failure.
fn describe(pid: u32) -> String {
    format!(
        "{:?}, command line: {:?}",
        platform::facts(pid),
        command_line_of(pid).trim()
    )
}

/// One process of the fake, from the line that it wrote to `pids`.
#[derive(Debug, Clone, Copy)]
struct Recorded {
    pid: u32,
    /// `None` when the process was gone at the first read of its line.
    identity: Option<ProcessIdentity>,
    /// The time of the first read, in microseconds since the Unix epoch.
    /// The process started before it.
    seen_at_us: i64,
}

impl Recorded {
    /// The facts of the process when it still lives. Another process that
    /// has its pid now is not a survivor: Windows gives a free pid to a new
    /// process soon, for example to a fake of a parallel test.
    fn survivor(&self) -> Option<platform::ProcessFacts> {
        /// The start time that the system gives can be less exact than the
        /// clock (Linux: a clock tick and the boot time in seconds).
        const CLOCK_ERROR_US: i64 = 2_000_000;
        platform::facts(self.pid).filter(|live| match self.identity {
            Some(identity) => live.identity() == identity,
            None => live.started_at_us <= self.seen_at_us + CLOCK_ERROR_US,
        })
    }
}

/// Records the identity of each process of the fake while it lives. A thread
/// of its own reads the file `pids` each 10 ms until the drop.
struct Recorder {
    file: PathBuf,
    recorded: std::sync::Mutex<Vec<Recorded>>,
}

impl Recorder {
    fn start(dir: &Path) -> Arc<Self> {
        let recorder = Arc::new(Self {
            file: dir.join("pids"),
            recorded: std::sync::Mutex::default(),
        });
        let weak = Arc::downgrade(&recorder);
        std::thread::spawn(move || {
            while let Some(recorder) = weak.upgrade() {
                recorder.read();
                drop(recorder);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        recorder
    }

    /// Records each new line. Gives all processes, in the order of the lines.
    fn read(&self) -> Vec<Recorded> {
        let mut recorded = self
            .recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = std::fs::read_to_string(&self.file).unwrap_or_default();
        let lines = text
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'));
        for line in lines.skip(recorded.len()) {
            let pid = line.trim().parse().unwrap();
            let identity = platform::facts(pid).map(|facts| facts.identity());
            let seen = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            recorded.push(Recorded {
                pid,
                identity,
                seen_at_us: i64::try_from(seen.as_micros()).unwrap(),
            });
        }
        recorded.clone()
    }
}

/// One fake CLI set-up: a directory, a process manager, and a factory.
struct Harness {
    /// The identities of the processes of the fake.
    recorder: Arc<Recorder>,
    dir: TempDir,
    _store: Store,
    manager: Arc<ProcessManager>,
    factory: Arc<CodexFactory>,
    env: Arc<AgentEnv>,
    /// The program of the shared process: the fake CLI, or the stand-in of
    /// [`Harness::with_helper_items`].
    executable: PathBuf,
    /// Windows: the pid of the process that the process manager started, for
    /// each pid that a fake recorded ([`Harness::manager_pids`]).
    leaders: std::sync::Mutex<BTreeMap<u32, u32>>,
    /// Windows: the place of this test in the limit of [`FAKE_SLOTS`].
    _slot: Option<Arc<FakeSlot>>,
}

impl Harness {
    async fn new(vars: &[(&str, &str)]) -> Self {
        Self::with_options(vars, options()).await
    }

    async fn with_options(vars: &[(&str, &str)], options: CodexOptions) -> Self {
        let slot = FakeSlot::take();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let mut env = BTreeMap::new();
        env.insert(OsString::from("PATH"), OsString::from("/usr/bin:/bin"));
        env.insert(
            OsString::from("FAKE_CODEX_DIR"),
            dir.path().as_os_str().to_owned(),
        );
        for (name, value) in vars {
            env.insert(OsString::from(name), OsString::from(value));
        }
        Self {
            recorder: Recorder::start(dir.path()),
            dir,
            _store: store,
            manager,
            factory: new_factory_with(
                ai_chatrooms::catalog::builtin_entry(
                    ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
                )
                .unwrap(),
                options,
            ),
            env: Arc::new(AgentEnv::from_vars(env)),
            executable: fake_cli(),
            leaders: std::sync::Mutex::new(BTreeMap::new()),
            _slot: slot,
        }
    }

    /// M5 (design-m5 18): the fake CLI behind a filter of its stdout. When
    /// the file `helper` of the directory exists, the filter reads its words
    /// and deletes it. Before the next text delta `working` (the turn `hang`)
    /// it sends one item for each word: `subAgentActivity` (kind `started`),
    /// or a `collabAgentToolCall` with the word as the tool, with the shape
    /// of the live item of L3.3 (`docs/drivers.md`, "M5 live checks (#382)"):
    /// an ID that starts with `exec-` (code mode) and no receiver at
    /// `item/started`. `<word>@<thread>` puts the item in another thread
    /// (the turn ID stays that of the delta). The filter writes its own pid
    /// to `pids`.
    async fn with_helper_items(vars: &[(&str, &str)]) -> Self {
        let mut harness = Self::new(vars).await;
        let script = harness.dir.path().join("codex-with-helper-items");
        let fake = fake_cli();
        let text = format!(
            r#"#!/bin/sh
dir=${{FAKE_CODEX_DIR:?}}
pid=$$
if [ -r "/proc/$$/winpid" ]; then read -r pid <"/proc/$$/winpid"; fi
printf '%s\n' "$pid" >>"$dir/pids"
'{fake}' "$@" | while IFS= read -r line; do
	case "$line" in
	*'"delta":"working"'*)
		if [ -f "$dir/helper" ]; then
			tools=$(cat "$dir/helper")
			rm -f "$dir/helper"
			thread=$(printf '%s\n' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
			turn=$(printf '%s\n' "$line" | sed -n 's/.*"turnId":"\([^"]*\)".*/\1/p')
			n=0
			for word in $tools; do
				n=$((n + 1))
				tool=${{word%%@*}}
				on=$thread
				case "$word" in *@*) on=${{word#*@}} ;; esac
				if [ "$tool" = subAgentActivity ]; then
					printf '{{"method":"item/started","params":{{"item":{{"type":"subAgentActivity","id":"subagent-%s","kind":"started","agentThreadId":"t-child","agentPath":"/root/helper","model":null,"reasoningEffort":null}},"threadId":"%s","turnId":"%s"}},"emittedAtMs":1}}\n' "$n" "$on" "$turn"
				else
					printf '{{"method":"item/started","params":{{"item":{{"type":"collabAgentToolCall","id":"exec-%s-%s","tool":"%s","status":"inProgress","senderThreadId":"%s","receiverThreadIds":[],"prompt":"SECRET prompt of the helper","model":null,"reasoningEffort":null,"agentsStates":{{}}}},"threadId":"%s","turnId":"%s"}},"emittedAtMs":1}}\n' "$turn" "$n" "$tool" "$on" "$on" "$turn"
				fi
			done
		fi
		;;
	esac
	printf '%s\n' "$line"
done
"#,
            // A path of Windows in a shell script has `/`.
            fake = if platform::UNIX_PATHS {
                fake.display().to_string()
            } else {
                fake.display().to_string().replace('\\', "/")
            }
        );
        std::fs::write(&script, text).unwrap();
        platform::set_mode(&script, 0o755).unwrap();
        harness.executable = script;
        harness
    }

    /// The next turn `hang` gets one helper item for each word.
    fn helper_items(&self, tools: &[&str]) {
        std::fs::write(self.dir.path().join("helper"), tools.join(" ")).unwrap();
    }

    fn context(&self) -> (DriverContext, mpsc::Receiver<DriverEvent>) {
        self.context_with(256)
    }

    /// A context whose event channel holds `capacity` events.
    fn context_with(&self, capacity: usize) -> (DriverContext, mpsc::Receiver<DriverEvent>) {
        let (events, receiver) = mpsc::channel(capacity);
        let spawner: Arc<dyn ProcessSpawner> = self.manager.clone();
        let ctx = DriverContext {
            member: MemberId::new_v7(),
            executable: self.executable.clone(),
            env: Arc::clone(&self.env),
            spawner,
            scratch_dir: self.scratch_dir(),
            events,
            route: ai_chatrooms::model::Route::Subscription,
        };
        (ctx, receiver)
    }

    async fn driver(&self) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
        let (ctx, receiver) = self.context();
        (self.factory.create(ctx).await.unwrap(), receiver)
    }

    /// The scratch directory of one member, in the scratch root of the
    /// harness (as `SupervisorDeps.scratch_root`).
    fn scratch_dir(&self) -> PathBuf {
        let dir = self
            .dir
            .path()
            .join("scratch")
            .join(MemberId::new_v7().as_str());
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The Codex turn IDs that the fake interrupted.
    fn interrupted(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("interrupted"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    async fn wait_interrupted(&self, count: usize) {
        // A late turn of the fake starts later on Windows (`slow_seconds`).
        let deadline = Instant::now() + fake_time(LIMIT, SLOW_FAKE);
        while self.interrupted().len() < count {
            assert!(
                Instant::now() < deadline,
                "interrupted: {:?}",
                self.interrupted()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn config(&self) -> LaunchConfig {
        LaunchConfig {
            launch_env: LaunchEnv::Native,
            cwd: self.dir.path().join("work"),
            model: None,
            effort: None,
            instructions: "the protocol card of the room".into(),
            bus_url: BusUrl::new(bus_url()),
            permission_preset: PermissionPreset::FullAuto,
            repo_trust: ai_chatrooms::model::RepoTrust::Trusted,
        }
    }

    /// Each line that the fake read, in order.
    fn stdin(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("stdin.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.stdin()
            .iter()
            .filter_map(|line| line["method"].as_str().map(str::to_owned))
            .collect()
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        self.stdin()
            .into_iter()
            .filter(|line| line["method"] == method)
            .collect()
    }

    fn pids(&self) -> Vec<u32> {
        std::fs::read_to_string(self.dir.path().join("pids"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect()
    }

    /// The pids of [`Harness::pids`] as the process manager knows them. On
    /// Windows the process manager starts the shell of the script through a
    /// wrapper program of Git for Windows, and the script records the pid of
    /// the shell. The pid of the process manager is then the pid of the
    /// parent of the shell, when that parent leads a job. The harness keeps
    /// each pair, because the parent of a process that ended is not known.
    fn manager_pids(&self) -> Vec<u32> {
        let recorded = self.pids();
        if platform::UNIX_PROCESSES {
            return recorded;
        }
        let mut leaders = self.leaders.lock().unwrap();
        recorded
            .into_iter()
            .map(|pid| {
                if let Some(leader) = leaders.get(&pid) {
                    return *leader;
                }
                let leader = platform::facts(pid)
                    .and_then(|shell| platform::facts(shell.ppid))
                    .filter(|parent| parent.pgid == parent.pid);
                match leader {
                    Some(leader) => {
                        leaders.insert(pid, leader.pid);
                        leader.pid
                    }
                    None => pid,
                }
            })
            .collect()
    }

    /// No process of the fake lives, the manager has no child, and no task
    /// of the factory runs.
    async fn assert_clean(&self) {
        let deadline = Instant::now() + LIMIT;
        loop {
            let recorded = self.recorder.read();
            let alive: Vec<Recorded> = recorded
                .iter()
                .copied()
                .filter(|process| process.survivor().is_some())
                .collect();
            let children = self.manager.live_children();
            let tasks = self.factory.live_tasks();
            if alive.is_empty() && children.is_empty() && tasks == 0 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "alive: {:?}, children: {children:?}, tasks: {tasks}, all recorded: {recorded:?}",
                alive
                    .iter()
                    .map(|process| describe(process.pid))
                    .collect::<Vec<_>>()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn input(text: &str) -> TurnInput {
    TurnInput {
        id: InputId::new_v7(),
        text: text.to_owned(),
    }
}

async fn next(events: &mut mpsc::Receiver<DriverEvent>) -> DriverEvent {
    tokio::time::timeout(LIMIT, events.recv())
        .await
        .expect("no event in time")
        .expect("the event channel closed")
}

/// The events up to and with the first one that `last` accepts.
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

fn is_completed(event: &DriverEvent) -> bool {
    matches!(event, DriverEvent::TurnCompleted { .. })
}

fn text_of(events: &[DriverEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn completed_of(events: &[DriverEvent]) -> (TurnId, StopReason, Vec<InputId>) {
    events
        .iter()
        .find_map(|event| match event {
            DriverEvent::TurnCompleted {
                turn_id,
                stop,
                inputs,
            } => Some((turn_id.clone(), *stop, inputs.clone())),
            _ => None,
        })
        .expect("no TurnCompleted")
}

/// Starts a driver and reads its `SessionReady`.
async fn started(
    harness: &Harness,
) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>, SessionId) {
    let (mut driver, mut events) = harness.driver().await;
    let session = driver.start(&harness.config()).await.unwrap();
    assert_eq!(
        events.try_recv().unwrap(),
        DriverEvent::SessionReady {
            session_id: session.clone(),
            route: Route::Subscription,
        }
    );
    (driver, events, session)
}

/// A plain prompt and its events up to `TurnCompleted`.
async fn turn(
    driver: &mut Box<dyn AgentDriver>,
    events: &mut mpsc::Receiver<DriverEvent>,
    text: &str,
) -> (InputId, TurnId, Vec<DriverEvent>) {
    let input = input(text);
    let id = input.id.clone();
    let turn = driver.prompt(input).await.unwrap();
    (id, turn, until(events, is_completed).await)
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

#[tokio::test]
async fn two_drivers_share_one_process_and_one_handshake_and_start_sends_the_requests_in_order() {
    let harness = Harness::new(&[]).await;
    let (mut a, _a_events, a_session) = started(&harness).await;
    let (mut b, _b_events, b_session) = started(&harness).await;
    assert_ne!(a_session, b_session);
    assert_eq!(harness.pids().len(), 1);
    assert_eq!(
        harness.factory.server_pid().await,
        harness.manager_pids().first().copied()
    );

    let methods = harness.methods();
    let one_start = [
        "account/read",
        "model/list",
        "model/list",
        "config/read",
        "thread/start",
        "mcpServerStatus/list",
    ];
    let mut expected = vec!["initialize", "initialized"];
    expected.extend(one_start);
    expected.extend(one_start);
    assert_eq!(methods, expected);
    // The second page of the model list, and the thread of the check.
    assert_eq!(harness.requests("model/list")[1]["params"]["cursor"], "1");
    let checks = harness.requests("mcpServerStatus/list");
    assert_eq!(checks[0]["params"]["threadId"], a_session.as_str());
    assert_eq!(checks[1]["params"]["threadId"], b_session.as_str());
    let initialize = &harness.requests("initialize")[0];
    assert_eq!(initialize["params"]["clientInfo"]["name"], "aichatrooms");

    a.shutdown().await.unwrap();
    // `b` still uses the process.
    assert!(platform::facts(harness.pids()[0]).is_some());
    b.shutdown().await.unwrap();
    // A second shutdown is safe.
    b.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn each_start_and_resume_disables_each_server_and_sends_the_full_settings() {
    let harness = Harness::new(&[("FAKE_CODEX_SERVERS", "mail github")]).await;
    let mut cfg = harness.config();
    cfg.model = Some("fake-model-b".into());
    cfg.effort = Some(Effort::Low);
    let (mut driver, mut events) = harness.driver().await;
    let session = driver.start(&cfg).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    // A new process: resume the thread.
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&cfg, &session).await.unwrap();
    assert_eq!(harness.pids().len(), 2);

    let start = &harness.requests("thread/start")[0]["params"];
    let resume = &harness.requests("thread/resume")[0]["params"];
    assert_eq!(resume["threadId"], session.as_str());
    for params in [start, resume] {
        let config = &params["config"];
        assert_eq!(config["features.apps"], false, "{params}");
        assert_plugin_keys_off(config);
        assert_eq!(
            config["mcp_servers"],
            json!({
                "room": {
                    "url": bus_url(),
                    "required": true,
                    "default_tools_approval_mode": "approve",
                    "tools": large_result_tools(),
                },
                "mail": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
                "github": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
            })
        );
        assert_eq!(params["developerInstructions"], cfg.instructions);
        assert_eq!(params["approvalPolicy"], "never");
        assert_eq!(params["sandbox"], "danger-full-access");
        assert_eq!(params["model"], "fake-model-b");
        assert_eq!(config["model_reasoning_effort"], "low");
        assert_eq!(params["cwd"], cfg.cwd.to_str().unwrap());
        // The trust of the working directory is in the thread only, so
        // Codex writes none to the user's `config.toml` (#194).
        let mut trust = serde_json::Map::new();
        trust.insert(
            cfg.cwd.to_str().unwrap().to_owned(),
            json!({ "trust_level": "trusted" }),
        );
        assert_eq!(config["projects"], serde_json::Value::Object(trust));
    }
    // The bus URL is on stdin only, never in the arguments of the process.
    let pid = harness.pids()[1];
    let args = command_line_of(pid);
    assert!(args.contains("app-server"), "{args}");
    assert!(!args.contains(TOKEN), "{args}");

    // `SessionReady` comes first. The usage of the resumed thread waited.
    assert_eq!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            session_id: session.clone(),
            route: Route::Subscription,
        }
    );
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::Usage {
            context_tokens: 1200,
            ..
        }
    ));
    let (input, turn_id, got) = turn(&mut driver, &mut events, "hello").await;
    assert!(
        matches!(&got[0], DriverEvent::TurnStarted { turn_id: started } if *started == turn_id)
    );
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Completed, vec![input])
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// The scenario variables of the fake, and the test of the error.
type FailCase = (Vec<(&'static str, &'static str)>, fn(&DriverError) -> bool);

/// #431, issue #563 (`docs/design-agent-identity.md`, sections 7.2 and
/// 7.7): each thread binds its token to the one shared process before
/// `thread/start`, and the first start check that passes seals the record
/// of the process. R3: the process gets the loopback names in `NO_PROXY` and
/// `no_proxy`.
#[tokio::test]
async fn each_thread_binds_its_token_to_the_shared_process_and_the_check_seals_it() {
    let harness = Harness::new(&[]).await;
    let (mut a, mut a_events) = harness.driver().await;
    let a_cfg = harness.config();
    a.start(&a_cfg).await.unwrap();
    assert!(matches!(
        a_events.try_recv().unwrap(),
        DriverEvent::SessionReady { .. }
    ));
    let (mut b, mut b_events) = harness.driver().await;
    let b_cfg = harness.config();
    b.start(&b_cfg).await.unwrap();
    assert!(matches!(
        b_events.try_recv().unwrap(),
        DriverEvent::SessionReady { .. }
    ));
    let server = identity_of(harness.manager_pids()[0]);
    let a_bound = a_cfg.bus_url.peer().bound().expect("a bind");
    let b_bound = b_cfg.bus_url.peer().bound().expect("a bind");
    assert!(
        Arc::ptr_eq(&a_bound, &b_bound),
        "one record for the process"
    );
    assert_eq!(a_bound.leader(), server);
    assert!(a_bound.is_sealed());
    // R3: the shared process has the loopback names.
    let environment = std::fs::read_to_string(harness.dir.path().join("no_proxy")).unwrap();
    assert_eq!(environment.trim(), expected_no_proxy(), "R3");
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// #431, design 11.1 (review of PR #597, P2-2, M15): the slot of each
/// thread is bound before the driver writes its `thread/start`.
#[cfg(unix)]
#[tokio::test]
async fn the_bind_comes_before_the_thread_start() {
    let harness = Harness::new(&[]).await;
    let cfg = harness.config();
    let relay = StdinRelay::new(
        Arc::clone(&harness.manager) as Arc<dyn ProcessSpawner>,
        &cfg.bus_url,
        "\"method\":\"thread/start\"",
    );
    let (mut ctx, mut events) = harness.context();
    ctx.spawner = Arc::clone(&relay) as Arc<dyn ProcessSpawner>;
    let mut driver = harness.factory.create(ctx).await.unwrap();
    driver.start(&cfg).await.unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        DriverEvent::SessionReady { .. }
    ));
    assert_eq!(relay.seen(), [true]);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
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

/// #431 (`docs/design-agent-identity.md`, section 7.5): a failed bus check
/// does not seal, and it names the cause and the next step only when the
/// bus refused a request of the process for this token (the mark).
#[tokio::test]
async fn a_failed_bus_check_names_the_cause_only_with_the_mark() {
    let harness = Harness::new(&[("FAKE_CODEX_MCP", "nobus")]).await;
    let (mut driver, _events) = harness.driver().await;
    let cfg = harness.config();
    let cause = ai_chatrooms::bus_mcp::PEER_REFUSED_CAUSE;
    let message_of = |error: DriverError| match error {
        DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message,
        } => message,
        other => panic!("{other:?}"),
    };
    let first = message_of(driver.start(&cfg).await.unwrap_err());
    assert!(!first.contains(cause), "{first}");
    let bound = cfg
        .bus_url
        .peer()
        .bound()
        .expect("the bind before thread/start");
    assert!(!bound.is_sealed(), "a failed check does not seal");
    // The bus refused a request of the process for this token. The next
    // start binds the same record, which keeps the mark.
    cfg.bus_url.peer().mark_refused();
    let second = message_of(driver.start(&cfg).await.unwrap_err());
    assert!(second.ends_with(cause), "{second}");
    assert_eq!(second.matches(cause).count(), 1);
    assert!(!second.contains(TOKEN));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn start_fails_closed_for_each_failed_check() {
    let cases: Vec<FailCase> = vec![
        (
            vec![("FAKE_CODEX_ACCOUNT", "none")],
            |error| matches!(error, DriverError::LoginNeeded(text) if text.contains("codex login")),
        ),
        (vec![("FAKE_CODEX_ACCOUNT", "apikey")], |error| {
            matches!(
                error,
                DriverError::StartCheck {
                    check: StartCheck::Route,
                    ..
                }
            )
        }),
        (vec![("FAKE_CODEX_ACCOUNT", "other")], |error| {
            matches!(
                error,
                DriverError::StartCheck {
                    check: StartCheck::Route,
                    ..
                }
            )
        }),
        (vec![("FAKE_CODEX_PROVIDER", "custom")], |error| {
            matches!(
                error,
                DriverError::StartCheck {
                    check: StartCheck::Route,
                    ..
                }
            )
        }),
        (
            vec![("FAKE_CODEX_MCP", "extra")],
            |error| matches!(error, DriverError::StartCheck { check: StartCheck::McpIsolation, message } if message.contains("mail")),
        ),
        (
            vec![("FAKE_CODEX_MCP", "extrastart")],
            |error| matches!(error, DriverError::StartCheck { check: StartCheck::McpIsolation, message } if message.contains("mail")),
        ),
        (vec![("FAKE_CODEX_MCP", "nobus")], |error| {
            matches!(
                error,
                DriverError::StartCheck {
                    check: StartCheck::BusConnection,
                    ..
                }
            )
        }),
        (vec![("FAKE_CODEX_MCP", "busstatus")], |error| {
            matches!(error, DriverError::StartCheck { check: StartCheck::BusConnection, message }
                if message.contains("/mcp/<token>") && !message.contains(TOKEN))
        }),
        // A user server with the name of the bus: the start fails closed, and
        // no thread starts (#95).
        (
            vec![("FAKE_CODEX_SERVERS", "mail room")],
            |error| matches!(error, DriverError::InvalidConfig(text) if text.contains("room")),
        ),
        // The same in `.codex/config.toml` of the working directory, which
        // the read shows as off (#368).
        (
            vec![("FAKE_CODEX_PROJECT_SERVER", "room")],
            |error| matches!(error, DriverError::InvalidConfig(text) if text.contains("room")),
        ),
        // A server that a project layer got after `config/read` starts: the
        // check after the start is the second barrier (#368).
        (
            vec![("FAKE_CODEX_LATE_SERVER", "late_tool")],
            |error| matches!(error, DriverError::StartCheck { check: StartCheck::McpIsolation, message } if message.contains("late_tool")),
        ),
        // A `config/read` result with no layers: the driver cannot see the
        // project layers that are off, so no thread starts (#368).
        (
            vec![("FAKE_CODEX_MCP", "nolayers")],
            |error| matches!(error, DriverError::Protocol(text) if text.contains("layers")),
        ),
        // The list of all servers fails, as in the live run of 15 December
        // 2026 (#368): the check after the start fails closed.
        (vec![("FAKE_CODEX_MCP", "reloadfails")], |error| {
            matches!(error, DriverError::Protocol(text)
                if text.contains("mcpServerStatus/list failed") && text.contains("failed to reload config"))
        }),
        // A project server that the thread turned off has the status `null`
        // in the list, and also alone: the check fails closed (#368).
        (
            vec![
                ("FAKE_CODEX_PROJECT_SERVER", "repo_tool"),
                ("FAKE_CODEX_MCP", "alonenull"),
            ],
            |error| matches!(error, DriverError::StartCheck { check: StartCheck::McpIsolation, message } if message.contains("repo_tool")),
        ),
        // The request for that server alone fails: an error (#368).
        (
            vec![
                ("FAKE_CODEX_PROJECT_SERVER", "repo_tool"),
                ("FAKE_CODEX_MCP", "aloneerror"),
            ],
            |error| matches!(error, DriverError::Protocol(text) if text.contains("of one server failed")),
        ),
        // The thread does not send its approval requests to the app (#368
        // review): no thread starts.
        (
            vec![("FAKE_CODEX_REVIEWER", "auto_review")],
            |error| matches!(error, DriverError::InvalidConfig(text) if text.contains("approval requests")),
        ),
    ];
    for (vars, expected) in cases {
        let harness = Harness::new(&vars).await;
        let (mut driver, mut events) = harness.driver().await;
        let error = driver.start(&harness.config()).await.unwrap_err();
        assert!(expected(&error), "{vars:?}: {error:?}");
        // No `SessionReady`, and no session for a prompt.
        assert!(events.try_recv().is_err(), "{vars:?}");
        assert!(matches!(
            driver.prompt(input("hello")).await,
            Err(DriverError::NoSession)
        ));
        driver.shutdown().await.unwrap();
        harness.assert_clean().await;
    }
}

/// M4 (`docs/design-m4.md`, section 6.4): the start check accepts
/// `account.type: "chatgpt"` only on `Route::Subscription` and `"apiKey"`
/// only on `Route::ApiKey`, and `SessionReady` carries that route. Each other
/// pair fails closed with no `SessionReady`. No error text holds the key of
/// the environment.
#[tokio::test]
async fn the_route_check_accepts_each_account_only_on_its_route() {
    const KEY: &str = "sk-FAKE-KEY-OF-THE-ROUTE-TEST-0000";
    for (account, route, accepted) in [
        ("chatgpt", Route::Subscription, true),
        ("chatgpt", Route::ApiKey, false),
        ("apikey", Route::Subscription, false),
        ("apikey", Route::ApiKey, true),
    ] {
        let harness =
            Harness::new(&[("FAKE_CODEX_ACCOUNT", account), ("OPENAI_API_KEY", KEY)]).await;
        let (mut ctx, mut events) = harness.context();
        ctx.route = route;
        let mut driver = harness.factory.create(ctx).await.unwrap();
        match driver.start(&harness.config()).await {
            Ok(session) => {
                assert!(accepted, "{account} on {route:?}");
                assert_eq!(
                    next(&mut events).await,
                    DriverEvent::SessionReady {
                        session_id: session,
                        route,
                    }
                );
            }
            Err(error) => {
                assert!(!accepted, "{account} on {route:?}: {error:?}");
                assert!(
                    matches!(
                        error,
                        DriverError::StartCheck {
                            check: StartCheck::Route,
                            ..
                        }
                    ),
                    "{account} on {route:?}: {error:?}"
                );
                assert!(!error.to_string().contains(KEY));
                assert!(events.try_recv().is_err());
            }
        }
        driver.shutdown().await.unwrap();
        harness.assert_clean().await;
    }
}

/// M4 (`docs/design-m4.md`, sections 7.2 and 7.3): `steer` writes
/// `turn/steer` into the running turn, with `expectedTurnId` and
/// `clientUserMessageId` = the input ID, and never a second `turn/start`.
/// The fake sends no `userMessage` item for a steer, so the stop of the turn
/// gives `InputsCancelled` for it before the `TurnCompleted`. With no running
/// turn, `NotSteerable` writes nothing. The steered text is in no log.
#[tokio::test]
async fn a_steer_goes_into_the_running_turn_and_with_no_item_the_stop_cancels_it() {
    const STEER_SECRET: &str = "STEER-SECRET-TEXT";
    let capture = capture_trace();
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, session) = started(&harness).await;
    assert!(driver.capabilities().steer);
    assert!(matches!(
        driver.steer(input("early")).await,
        Err(DriverError::NotSteerable(_))
    ));
    let prompt = input("hang");
    let prompt_id = prompt.id.clone();
    let turn_id = driver.prompt(prompt).await.unwrap();
    assert_eq!(
        next(&mut events).await,
        DriverEvent::TurnStarted {
            turn_id: turn_id.clone()
        }
    );
    let steer = input(&format!("urgent {STEER_SECRET}"));
    let steer_id = steer.id.clone();
    driver.steer(steer).await.unwrap();
    assert!(matches!(
        driver.prompt(input("second")).await,
        Err(DriverError::TurnRunning)
    ));
    let deadline = Instant::now() + LIMIT;
    while harness.requests("turn/steer").is_empty() {
        assert!(Instant::now() < deadline, "no turn/steer");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    driver.interrupt().await.unwrap();
    let got = until(&mut events, is_completed).await;
    let cancelled = got
        .iter()
        .position(|event| {
            matches!(event, DriverEvent::InputsCancelled { inputs } if *inputs == [steer_id.clone()])
        })
        .expect("no InputsCancelled");
    assert_eq!(cancelled, got.len() - 2, "{got:?}");
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Interrupted, vec![prompt_id])
    );
    harness.wait_interrupted(1).await;
    let steers = harness.requests("turn/steer");
    assert_eq!(steers.len(), 1);
    let params = &steers[0]["params"];
    assert_eq!(params["threadId"], session.as_str());
    assert_eq!(params["expectedTurnId"], harness.interrupted()[0].as_str());
    assert_eq!(params["clientUserMessageId"], steer_id.as_str());
    assert_eq!(harness.requests("turn/start").len(), 1);
    // After the end of the turn: `NotSteerable`, and nothing is written.
    assert!(matches!(
        driver.steer(input("after")).await,
        Err(DriverError::NotSteerable(_))
    ));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    assert_eq!(harness.requests("turn/steer").len(), 1);
    let logs = capture.logs.text();
    assert!(logs.contains("Codex request sent"), "{logs}");
    assert!(
        !logs.contains(STEER_SECRET),
        "the steered text is in the log"
    );
}

#[tokio::test]
async fn a_model_or_an_effort_that_is_not_in_the_list_is_refused() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events) = harness.driver().await;
    let mut cfg = harness.config();
    cfg.model = Some("fake-model-z".into());
    assert!(matches!(
        driver.start(&cfg).await,
        Err(DriverError::InvalidConfig(_))
    ));
    cfg.model = Some("fake-model-b".into());
    cfg.effort = Some(Effort::High);
    assert!(matches!(
        driver.start(&cfg).await,
        Err(DriverError::InvalidConfig(_))
    ));
    // A hidden model is not in the list.
    cfg.model = Some("fake-hidden".into());
    cfg.effort = None;
    assert!(matches!(
        driver.start(&cfg).await,
        Err(DriverError::InvalidConfig(_))
    ));
    assert!(harness.requests("thread/start").is_empty());
    assert!(events.try_recv().is_err());
    // The model list of the driver: two pages, no hidden model.
    let models = driver.list_models().await.unwrap().models;
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["fake-model-a", "fake-model-b"]);
    assert_eq!(models[1].effort_levels, [Effort::Low]);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_server_error_with_the_bus_url_gives_no_token_in_the_error_or_the_log() {
    let capture = capture_trace();
    let harness = Harness::new(&[("FAKE_CODEX_MCP", "busfail")]).await;
    let (mut driver, _events) = harness.driver().await;
    let error = driver.start(&harness.config()).await.unwrap_err();
    let DriverError::StartCheck {
        check: StartCheck::BusConnection,
        message,
    } = &error
    else {
        panic!("{error:?}");
    };
    assert!(message.contains("/mcp/<token>"), "{message}");
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains(TOKEN), "{text}");
    }
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    // The fake got the token, so the test is not empty.
    assert!(
        harness.requests("thread/start")[0]
            .to_string()
            .contains(TOKEN)
    );
    let logs = capture.logs.text();
    assert!(logs.contains("Codex request sent"), "{logs}");
    // The fake wrote the URL to stderr: the trace line holds no part of it.
    assert!(logs.contains("Codex stderr"), "{logs}");
    assert!(!logs.contains(TOKEN_PREFIX), "{logs}");
}

/// Issue #471 (review of PR #472, P1-1): the WARN line of a failed start
/// and of a failed resume names the working directory (home as `~`) and the
/// kind of the error. The text of the CLI goes only to debug
/// (`docs/drivers.md`, "Never log": each error message about the bus).
#[tokio::test]
async fn a_failed_start_or_resume_logs_the_folder_and_the_kind_and_the_cli_text_only_at_debug() {
    let capture = capture_trace();
    let harness = Harness::new(&[("FAKE_CODEX_MCP", "busfail")]).await;
    let config = harness.config();
    let (mut driver, _events) = harness.driver().await;
    let start = driver.start(&config).await.unwrap_err();
    assert!(matches!(start, DriverError::StartCheck { .. }), "{start:?}");
    driver.shutdown().await.unwrap();
    let (mut driver, _events) = harness.driver().await;
    let resume = driver
        .resume(&config, &SessionId::from("thread-gone"))
        .await
        .unwrap_err();
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    let logs = capture.logs.text();
    let folder = format!("folder={}", logging::shown_path(&config.cwd));
    let warn: Vec<&str> = logs
        .lines()
        .filter(|line| line.contains(" WARN ") && line.contains("codex: the start failed"))
        .collect();
    assert_eq!(warn.len(), 2, "{logs}");
    for (line, error) in warn.iter().zip([&start, &resume]) {
        assert!(line.contains(&folder), "{line}");
        assert!(
            line.contains(&format!("kind={}", error.variant_name())),
            "{line}"
        );
    }
    // The capture works: the debug line holds the text of the CLI.
    let cli_text = "required MCP servers failed to initialize";
    assert!(
        logs.lines().any(|line| line.contains(" DEBUG ")
            && line.contains("codex: the start failed")
            && line.contains(cli_text)),
        "{logs}"
    );
    for line in logs.lines().filter(|line| line.contains(cli_text)) {
        assert!(
            line.contains(" DEBUG ") || line.contains(" TRACE "),
            "CLI text above debug: {line}"
        );
    }
}

/// Issue #361 (F19 of the review): a refused handshake logs its kind at
/// WARN and the text of the CLI (a path, a line of the configuration) only
/// at debug.
#[tokio::test]
async fn a_failed_handshake_logs_the_text_of_the_cli_only_at_debug() {
    let capture = capture_trace();
    let harness = Harness::new(&[("FAKE_CODEX_INIT", "refuse")]).await;
    let (ctx, _receiver) = harness.context();
    let Err(error) = harness.factory.create(ctx).await else {
        panic!("the handshake did not fail");
    };
    assert!(matches!(error, DriverError::Protocol(_)), "{error:?}");
    harness.assert_clean().await;
    let logs = capture.logs.text();
    let lines: Vec<&str> = logs.lines().collect();
    assert!(
        lines.iter().any(|line| line.contains(" WARN ")
            && line.contains("handshake failed")
            && line.contains("refused")),
        "{logs}"
    );
    let secret: Vec<&&str> = lines
        .iter()
        .filter(|line| line.contains("CONFIG-SECRET"))
        .collect();
    // The capture works: the debug line holds the text.
    assert!(!secret.is_empty(), "{logs}");
    for line in secret {
        assert!(
            line.contains(" DEBUG ") || line.contains(" TRACE "),
            "CLI text above debug: {line}"
        );
    }
}

#[tokio::test]
async fn the_log_of_a_start_and_turns_holds_no_secret_at_any_level() {
    let capture = capture_trace();
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (_, _, got) = turn(&mut driver, &mut events, &format!("plain {PROMPT_SECRET}")).await;
    assert!(text_of(&got).contains("SECRET-REPLY"));
    let (_, _, got) = turn(&mut driver, &mut events, "tool").await;
    assert!(
        got.iter()
            .any(|event| matches!(event, DriverEvent::ToolCall { .. }))
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    let logs = capture.logs.text();
    // The capture works: the driver logs at info and at debug.
    assert!(logs.contains("the Codex thread is ready"), "{logs}");
    assert!(logs.contains("Codex request sent"), "{logs}");
    // The stderr lines with the bus URL are in the log, with no token.
    assert!(logs.contains("<token>"), "{logs}");
    for secret in [
        TOKEN_PREFIX,
        EMAIL,
        "PLAN",
        "CONFIG-SECRET",
        "project-of-the-user",
        PROMPT_SECRET,
        "SECRET-REPLY",
        "TOOL-BODY",
        "the protocol card",
    ] {
        assert!(!logs.contains(secret), "{secret} in the log:\n{logs}");
    }
}

#[tokio::test]
async fn two_drivers_run_turns_at_the_same_time_and_each_gets_only_its_events() {
    let harness = Harness::new(&[]).await;
    let (mut a, mut a_events, _) = started(&harness).await;
    let (mut b, mut b_events, _) = started(&harness).await;
    let a_input = input("pair one");
    let a_id = a_input.id.clone();
    let a_turn = a.prompt(a_input).await.unwrap();
    assert_eq!(
        next(&mut a_events).await,
        DriverEvent::TurnStarted {
            turn_id: a_turn.clone()
        }
    );
    // A runs. B starts its turn, and the fake mixes the events of the two.
    let (b_id, b_turn, b_got) = turn(&mut b, &mut b_events, "pair2 two").await;
    let a_got = until(&mut a_events, is_completed).await;
    assert_eq!(text_of(&a_got), "alpha-1 alpha-2");
    assert_eq!(text_of(&b_got), "beta-1 beta-2");
    assert_eq!(
        completed_of(&a_got),
        (a_turn, StopReason::Completed, vec![a_id])
    );
    assert_eq!(
        completed_of(&b_got),
        (b_turn, StopReason::Completed, vec![b_id])
    );
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_slow_supervisor_does_not_stop_the_other_member_and_loses_no_event() {
    let harness = Harness::new(&[]).await;
    let (mut a, mut a_events, _) = started(&harness).await;
    let (mut b, mut b_events, _) = started(&harness).await;
    // A gets 600 deltas, more than its channel holds, and nobody reads them.
    let a_turn = a.prompt(input("flood")).await.unwrap();
    // B on the same process runs a full turn in that time.
    let (_, _, got) = turn(&mut b, &mut b_events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    // Then A reads each event, in order.
    let a_got = until(&mut a_events, is_completed).await;
    let expected: String = (0..600).map(|i| format!("d{i} ")).collect();
    assert_eq!(text_of(&a_got), expected);
    assert_eq!(completed_of(&a_got).0, a_turn);
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn prompt_in_a_running_turn_returns_turn_running_and_shutdown_ends_it() {
    let harness = Harness::new(&[]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut driver, mut events, _) = started(&harness).await;
    driver.prompt(input("hang")).await.unwrap();
    // Before `TurnStarted` is read, and after.
    assert!(matches!(
        driver.prompt(input("second")).await,
        Err(DriverError::TurnRunning)
    ));
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        driver.prompt(input("third")).await,
        Err(DriverError::TurnRunning)
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(harness.requests("turn/start").len(), 1);

    // Shutdown with a turn running: the other driver keeps the process, so
    // the turn gets `turn/interrupt`.
    tokio::time::timeout(LIMIT, driver.shutdown())
        .await
        .unwrap()
        .unwrap();
    // No event after shutdown: the channel ends.
    loop {
        match tokio::time::timeout(LIMIT, events.recv()).await.unwrap() {
            Some(DriverEvent::TextDelta { .. }) => {}
            Some(other) => panic!("an event after shutdown: {other:?}"),
            None => break,
        }
    }
    let deadline = Instant::now() + LIMIT;
    while harness.requests("turn/interrupt").is_empty() {
        assert!(Instant::now() < deadline, "no turn/interrupt");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(matches!(
        driver.prompt(input("after")).await,
        Err(DriverError::Protocol(_))
    ));
    assert!(platform::facts(harness.pids()[0]).is_some());
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Issue #200: Codex starts a turn alone, and the supervisor prompts before
/// it has the `TurnStarted` of that turn. `prompt` returns `TurnRunning` only
/// after that `TurnStarted` is in the channel, so the supervisor sees a turn
/// of the CLI and keeps the driver (design 2.2, 4.2). The channel holds one
/// event, so the forwarder holds the `TurnStarted` while the `TurnCompleted`
/// of the first turn waits in the channel: a `prompt` that does not wait for
/// the forwarder returns before the `TurnStarted`.
#[tokio::test]
async fn a_prompt_in_a_turn_that_codex_started_alone_returns_turn_running_after_its_turn_started() {
    let harness = Harness::new(&[("FAKE_CODEX_SLOW", "2")]).await;
    let (ctx, mut events) = harness.context_with(1);
    let mut driver = harness.factory.create(ctx).await.unwrap();
    driver.start(&harness.config()).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    let first = input("alone");
    let first_id = first.id.clone();
    let first_turn = driver.prompt(first).await.unwrap();
    assert_eq!(
        next(&mut events).await,
        DriverEvent::TurnStarted {
            turn_id: first_turn.clone()
        }
    );
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TextDelta { .. }
    ));
    // The `TurnCompleted` of the first turn is in the channel. The parser
    // made it together with the `TurnStarted` of the turn of Codex, so that
    // turn runs in the parser now, and its `TurnStarted` waits in the queue.
    let deadline = Instant::now() + LIMIT;
    while events.is_empty() {
        assert!(Instant::now() < deadline, "no TurnCompleted in time");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // The supervisor reads the events while the call is pending, and at the
    // end of the call it takes each event in the channel before the result
    // (design 2.2).
    let mut seen = Vec::new();
    let result = {
        let refused = driver.prompt(input("second"));
        tokio::pin!(refused);
        loop {
            tokio::select! {
                biased;
                result = &mut refused => break result,
                Some(event) = events.recv() => seen.push(event),
            }
        }
    };
    assert!(
        matches!(result, Err(DriverError::TurnRunning)),
        "{result:?}"
    );
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    let Some(DriverEvent::TurnCompleted {
        turn_id,
        stop,
        inputs,
    }) = seen.first()
    else {
        panic!("no TurnCompleted first: {seen:?}");
    };
    assert_eq!(
        (turn_id, *stop, inputs),
        (&first_turn, StopReason::Completed, &vec![first_id])
    );
    let Some(DriverEvent::TurnStarted { turn_id: alone }) = seen.get(1) else {
        panic!("no TurnStarted before TurnRunning: {seen:?}");
    };
    let alone = alone.clone();
    assert_ne!(alone, first_turn);
    // No `turn/start` went out for the refused input.
    assert_eq!(harness.requests("turn/start").len(), 1);

    // The turn of Codex ends with no input, and the driver stays usable.
    let rest = until(&mut events, is_completed).await;
    seen.extend(rest);
    assert_eq!(text_of(&seen), "ALONE");
    assert_eq!(
        completed_of(&seen[2..]),
        (alone, StopReason::Completed, Vec::new())
    );
    let (input_id, turn_id, after) = turn(&mut driver, &mut events, "plain").await;
    assert_eq!(
        completed_of(&after),
        (turn_id, StopReason::Completed, vec![input_id])
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn the_process_exits_in_a_turn_and_each_driver_gets_its_last_events_then_resume_works() {
    let harness = Harness::new(&[]).await;
    let (mut a, mut a_events, a_session) = started(&harness).await;
    let (mut b, mut b_events, _) = started(&harness).await;
    let (mut c, mut c_events) = harness.driver().await;
    let a_input = input("hang");
    let a_id = a_input.id.clone();
    let a_turn = a.prompt(a_input).await.unwrap();
    assert!(matches!(
        next(&mut a_events).await,
        DriverEvent::TurnStarted { .. }
    ));
    // The turn of B makes the fake exit with code 3.
    let b_input = input("exit");
    let b_id = b_input.id.clone();
    let b_turn = b.prompt(b_input).await.unwrap();

    let a_got = until(&mut a_events, |event| {
        matches!(event, DriverEvent::Exited { .. })
    })
    .await;
    assert_eq!(
        &a_got[a_got.len() - 2..],
        [
            DriverEvent::TurnCompleted {
                turn_id: a_turn,
                stop: StopReason::Failed,
                inputs: vec![a_id],
            },
            DriverEvent::Exited { code: Some(3) },
        ]
    );
    let b_got = until(&mut b_events, |event| {
        matches!(event, DriverEvent::Exited { .. })
    })
    .await;
    assert_eq!(
        &b_got[b_got.len() - 2..],
        [
            DriverEvent::TurnCompleted {
                turn_id: b_turn,
                stop: StopReason::Failed,
                inputs: vec![b_id],
            },
            DriverEvent::Exited { code: Some(3) },
        ]
    );
    // A driver with no thread gets `Exited` too.
    assert_eq!(
        next(&mut c_events).await,
        DriverEvent::Exited { code: Some(3) }
    );
    // `Exited` is the last event, and each call fails.
    for events in [&mut a_events, &mut b_events, &mut c_events] {
        assert!(
            tokio::time::timeout(LIMIT, events.recv())
                .await
                .unwrap()
                .is_none()
        );
    }
    assert!(matches!(
        a.prompt(input("again")).await,
        Err(DriverError::Exited { code: Some(3) })
    ));
    assert!(matches!(
        c.start(&harness.config()).await,
        Err(DriverError::Exited { code: Some(3) })
    ));

    // A new driver starts a new process and resumes the thread.
    let (mut d, mut d_events) = harness.driver().await;
    assert_eq!(harness.pids().len(), 2);
    d.resume(&harness.config(), &a_session).await.unwrap();
    assert!(matches!(
        next(&mut d_events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert!(matches!(
        next(&mut d_events).await,
        DriverEvent::Usage { .. }
    ));
    let (_, _, got) = turn(&mut d, &mut d_events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    for driver in [&mut a, &mut b, &mut c, &mut d] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

#[tokio::test]
async fn resume_of_an_unknown_thread_returns_unknown_session() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events) = harness.driver().await;
    let error = driver
        .resume(&harness.config(), &SessionId::from("unknown-thread-1"))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, DriverError::UnknownSession(id) if id == "unknown-thread-1"),
        "{error:?}"
    );
    assert!(events.try_recv().is_err());
    // The driver can start a new thread after it.
    driver.start(&harness.config()).await.unwrap();
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// #368: `.codex/config.toml` of the working directory has a server. The read
/// shows its layer as off (Codex 0.177.4 does not trust the folder of the
/// user), and it loads in the thread, because the thread `config` trusts the
/// working directory. The driver turns it off with a complete entry before the
/// thread starts, on `thread/start` and on `thread/resume`. A layer of a
/// parent folder that is off at the read gets the same entry: the entry is
/// valid also when no loaded layer defines the name. The thread `config`
/// trusts only the working directory. The list of all servers loads the
/// configuration again with no trust of the thread: the project server has
/// the status `null` there, and the driver asks for it alone. The user
/// servers stay off as before.
#[tokio::test]
async fn each_server_of_each_project_layer_is_off_before_the_thread_starts() {
    let harness = Harness::new(&[
        ("FAKE_CODEX_PROJECT_SERVER", "repo_tool"),
        ("FAKE_CODEX_PARENT_SERVER", "parent_tool"),
    ])
    .await;
    let cfg = harness.config();
    let (mut driver, _events, session) = started(&harness).await;
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    // A new process: resume the thread.
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&cfg, &session).await.unwrap();

    let cwd = cfg.cwd.to_str().unwrap();
    for read in harness.requests("config/read") {
        assert_eq!(read["params"], json!({ "cwd": cwd, "includeLayers": true }));
    }
    let opens = [
        &harness.requests("thread/start")[0]["params"],
        &harness.requests("thread/resume")[0]["params"],
    ];
    for params in opens {
        let config = &params["config"];
        assert_eq!(
            config["mcp_servers"],
            json!({
                "room": {
                    "url": bus_url(),
                    "required": true,
                    "default_tools_approval_mode": "approve",
                    "tools": large_result_tools(),
                },
                "github": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
                "mail": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
                "parent_tool": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
                "repo_tool": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
            }),
            "{params}"
        );
        let mut trust = serde_json::Map::new();
        trust.insert(cwd.to_owned(), json!({ "trust_level": "trusted" }));
        assert_eq!(config["projects"], Value::Object(trust), "{params}");
    }
    // Only the bus started: the check passed on each open. Each open asked
    // for `repo_tool` alone, because its status in the list is `null`.
    let lists = harness.requests("mcpServerStatus/list");
    let alone: Vec<&Value> = lists
        .iter()
        .filter_map(|list| list["params"].get("serverName"))
        .collect();
    assert_eq!(lists.len(), 4, "{lists:?}");
    assert_eq!(alone, [&json!("repo_tool"), &json!("repo_tool")]);
    // Each open and each turn asks for the user as the approvals reviewer
    // (#368 review). The fake gives `auto_review` to a request with none.
    let (_, _, got) = turn(&mut driver, &mut events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    for params in opens {
        assert_eq!(params["approvalsReviewer"], "user", "{params}");
    }
    assert_eq!(
        harness.requests("turn/start")[0]["params"]["approvalsReviewer"],
        "user"
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Issue #370: a repository that the user did not trust in the app. On
/// `thread/start` and `thread/resume` the working directory and each folder
/// above it are `untrusted`, so no project layer loads and no server of a
/// project layer starts. Each name stays off with a complete entry (#368).
/// The preset is the same, and the instructions end with the note.
#[tokio::test]
async fn an_untrusted_repository_opens_each_thread_with_no_project_layer() {
    let harness = Harness::new(&[
        ("FAKE_CODEX_PROJECT_SERVER", "repo_tool"),
        ("FAKE_CODEX_PARENT_SERVER", "parent_tool"),
    ])
    .await;
    let mut cfg = harness.config();
    cfg.repo_trust = ai_chatrooms::model::RepoTrust::NotTrusted;
    cfg.permission_preset = PermissionPreset::EditWorktree;
    let (mut driver, mut events) = harness.driver().await;
    let session = driver.start(&cfg).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    let (mut driver, _events) = harness.driver().await;
    driver.resume(&cfg, &session).await.unwrap();

    let cwd = cfg.cwd.to_str().unwrap();
    let parent = cfg.cwd.parent().unwrap().to_str().unwrap();
    let opens = [
        &harness.requests("thread/start")[0]["params"],
        &harness.requests("thread/resume")[0]["params"],
    ];
    for params in opens {
        let config = &params["config"];
        assert_eq!(
            config["mcp_servers"],
            json!({
                "room": {
                    "url": bus_url(),
                    "required": true,
                    "default_tools_approval_mode": "approve",
                    "tools": large_result_tools(),
                },
                "github": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
                "mail": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
                "parent_tool": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
                "repo_tool": { "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false },
            }),
            "{params}"
        );
        let projects = config["projects"].as_object().unwrap();
        // The root: `/` on Unix.
        let root = cfg.cwd.ancestors().last().unwrap().to_str().unwrap();
        for folder in [cwd, parent, root] {
            assert_eq!(
                projects[folder],
                json!({ "trust_level": "untrusted" }),
                "{folder}: {params}"
            );
        }
        assert!(
            projects
                .values()
                .all(|entry| *entry == json!({ "trust_level": "untrusted" })),
            "{params}"
        );
        assert_eq!(
            config[ai_chatrooms::drivers::codex::protocol::SKILLS_CATALOG_KEY],
            false
        );
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(params["sandbox"], "workspace-write");
        assert_eq!(params["approvalsReviewer"], "user");
        let instructions = params["developerInstructions"].as_str().unwrap();
        assert!(
            instructions.starts_with(&cfg.instructions),
            "{instructions}"
        );
        assert!(
            instructions.ends_with(ai_chatrooms::drivers::codex::protocol::UNTRUSTED_NOTE),
            "{instructions}"
        );
    }
    // Only the bus started: the check passed on each open. No project layer
    // loaded, so no server of the list has an unknown status.
    let lists = harness.requests("mcpServerStatus/list");
    assert_eq!(lists.len(), 2, "{lists:?}");
    assert!(
        lists
            .iter()
            .all(|list| list["params"].get("serverName").is_none())
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// #9, #368: a server of `config/read` is gone at the start. Its complete
/// entry is still valid, so the start works with one read.
#[tokio::test]
async fn a_server_removed_before_the_start_does_not_stop_the_start() {
    let harness = Harness::new(&[("FAKE_CODEX_MCP", "ghost")]).await;
    let (mut driver, _events, _) = started(&harness).await;
    assert_eq!(harness.requests("config/read").len(), 1);
    let start = harness.requests("thread/start");
    assert_eq!(start.len(), 1);
    assert_eq!(
        start[0]["params"]["config"]["mcp_servers"]["ghost"],
        json!({ "command": ai_chatrooms::process::platform::NULL_DEVICE, "enabled": false })
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_turn_with_a_bus_tool_call_a_failed_turn_and_a_login_error() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;

    let (_, _, got) = turn(&mut driver, &mut events, "tool").await;
    let call = got
        .iter()
        .find_map(|event| match event {
            DriverEvent::ToolCall { id, name, input } => {
                Some((id.clone(), name.clone(), input.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(call.1, "mcp__room__send");
    assert_eq!(call.2, json!({ "to": ["reviewer"], "body": "TOOL-BODY" }));
    assert!(got.contains(&DriverEvent::ToolResult {
        id: call.0,
        ok: true,
        summary: "seq 2".into(),
    }));
    assert_eq!(completed_of(&got).1, StopReason::Completed);

    let (_, _, got) = turn(&mut driver, &mut events, "fail").await;
    assert!(got.iter().any(|event| matches!(
        event,
        DriverEvent::Error {
            kind: ErrorKind::Other,
            recoverable: false,
            ..
        }
    )));
    assert_eq!(completed_of(&got).1, StopReason::Failed);

    let (_, _, got) = turn(&mut driver, &mut events, "login").await;
    assert!(got.iter().any(|event| matches!(
        event,
        DriverEvent::Error {
            kind: ErrorKind::LoginNeeded,
            recoverable: false,
            ..
        }
    )));
    assert_eq!(completed_of(&got).1, StopReason::Failed);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// `docs/design-m4.md`, section 6.3, "The login comes back": whether a
/// running `codex app-server` reads a new login by itself is not tested
/// (L5.4), so the app does not depend on it. After a login error in a turn
/// (on the subscription), or a refused API key (on the key route, #371), the
/// factory gives the process to no new driver: the next start (a Retry) gets
/// a new process, which reads the current login. The old process still
/// serves the driver that holds it.
#[tokio::test]
async fn after_a_login_error_the_next_start_gets_a_new_process() {
    for (account, route, word, kind) in [
        (
            "chatgpt",
            Route::Subscription,
            "login",
            ErrorKind::LoginNeeded,
        ),
        (
            "apikey",
            Route::ApiKey,
            "usagelimit",
            ErrorKind::ApiKeyRefused,
        ),
    ] {
        let harness = Harness::new(&[("FAKE_CODEX_ACCOUNT", account)]).await;
        let start = || async {
            let (mut ctx, mut events) = harness.context();
            ctx.route = route;
            let mut driver = harness.factory.create(ctx).await.unwrap();
            let session = driver.start(&harness.config()).await.unwrap();
            assert_eq!(
                next(&mut events).await,
                DriverEvent::SessionReady {
                    session_id: session,
                    route,
                }
            );
            (driver, events)
        };
        let (mut failed, mut failed_events) = start().await;
        let (mut other, mut other_events) = start().await;
        let first = harness.factory.server_pid().await.unwrap();
        assert_eq!(harness.manager_pids(), [first]);

        let (_, _, got) = turn(&mut failed, &mut failed_events, word).await;
        assert!(
            got.iter().any(|event| matches!(
                event,
                DriverEvent::Error { kind: got, .. } if *got == kind
            )),
            "{kind:?}: {got:?}"
        );
        assert_eq!(harness.factory.server_pid().await, None, "{kind:?}");
        failed.shutdown().await.unwrap();

        // The Retry: a new driver on the same route starts a new process.
        let (mut retried, mut retried_events) = start().await;
        let second = harness.factory.server_pid().await.unwrap();
        assert_ne!(second, first);
        assert_eq!(harness.manager_pids(), [first, second]);
        let (_, _, got) = turn(&mut retried, &mut retried_events, "hello").await;
        assert_eq!(completed_of(&got).1, StopReason::Completed);

        // The other member keeps its process until it stops.
        let (_, _, got) = turn(&mut other, &mut other_events, "hello").await;
        assert_eq!(completed_of(&got).1, StopReason::Completed);
        other.shutdown().await.unwrap();
        retried.shutdown().await.unwrap();
        harness.assert_clean().await;
    }
}

/// #217: a usage limit with no rate-limit notification gives `RateLimited`
/// with no reset time. After an `account/rateLimits/updated` with a full
/// window, the text of #206 gives `RateLimited` with the reset time of that
/// window. Each comes before the `TurnCompleted { Failed }` of its turn. The
/// log holds no plan text at any level. The shapes are built from the schema
/// and the text of #206: no recording has a limit.
#[tokio::test]
async fn a_usage_limit_and_a_429_give_rate_limited_with_the_reset_time() {
    let capture = capture_trace();
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;

    let limited = |got: &[DriverEvent]| -> Vec<(usize, ErrorKind)> {
        got.iter()
            .enumerate()
            .filter_map(|(index, event)| match event {
                DriverEvent::Error {
                    kind: kind @ ErrorKind::RateLimited { .. },
                    recoverable: false,
                    ..
                } => Some((index, *kind)),
                _ => None,
            })
            .collect()
    };
    let end = |got: &[DriverEvent]| got.iter().position(is_completed).unwrap();

    let (_, _, got) = turn(&mut driver, &mut events, "usagelimit").await;
    assert_eq!(completed_of(&got).1, StopReason::Failed);
    let found = limited(&got);
    assert_eq!(found.len(), 1, "{got:?}");
    assert_eq!(found[0].1, ErrorKind::RateLimited { resets_at: None });
    assert!(found[0].0 < end(&got));

    let (_, _, got) = turn(&mut driver, &mut events, "ratelimit").await;
    assert_eq!(completed_of(&got).1, StopReason::Failed);
    let found = limited(&got);
    assert_eq!(found.len(), 1, "{got:?}");
    assert_eq!(
        found[0].1,
        ErrorKind::RateLimited {
            resets_at: Some(4_102_444_800_000)
        }
    );
    assert!(found[0].0 < end(&got));
    // The retry before the final error is not a limit.
    assert!(got.iter().any(|event| matches!(
        event,
        DriverEvent::Error {
            kind: ErrorKind::Other,
            recoverable: true,
            ..
        }
    )));

    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    let logs = capture.logs.text();
    assert!(logs.contains("Codex request sent"), "{logs}");
    for secret in [TOKEN_PREFIX, EMAIL, "PLAN"] {
        assert!(!logs.contains(secret), "{secret} in the log:\n{logs}");
    }
}

/// Review round 1 of PR #235, P2-1: a reset time in the past is not given.
/// The supervisor counts no attempt for `RateLimited`, so a past wake time
/// would retry at once.
#[tokio::test]
async fn a_reset_time_in_the_past_is_not_given() {
    // 2001-09-09: a full window whose reset time is in the past.
    let harness = Harness::new(&[("FAKE_CODEX_RESETS_AT", "1000000000")]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (_, _, got) = turn(&mut driver, &mut events, "ratelimit").await;
    assert_eq!(completed_of(&got).1, StopReason::Failed);
    let kinds: Vec<ErrorKind> = got
        .iter()
        .filter_map(|event| match event {
            DriverEvent::Error {
                kind: kind @ ErrorKind::RateLimited { .. },
                ..
            } => Some(*kind),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, [ErrorKind::RateLimited { resets_at: None }]);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_malformed_line_and_a_line_over_the_limit_are_skipped() {
    let options = CodexOptions {
        max_line_bytes: 4096,
        ..options()
    };
    let harness = Harness::with_options(&[], options).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (_, _, got) = turn(&mut driver, &mut events, "badline").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    let (_, _, got) = turn(&mut driver, &mut events, "longline").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    let text = text_of(&got);
    assert!(text.starts_with("SECRET-REPLY"), "{text}");
    assert!(!text.contains("xxxx"), "{text}");
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_parser_error_on_the_turn_end_fails_the_turn_and_the_next_turn_works() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (input, turn_id, got) = turn(&mut driver, &mut events, "parseerr").await;
    assert!(got.iter().any(|event| matches!(
        event,
        DriverEvent::Error {
            kind: ErrorKind::Other,
            recoverable: false,
            ..
        }
    )));
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Failed, vec![input])
    );
    let (_, _, got) = turn(&mut driver, &mut events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Issue #166: the driver ends a turn by force (a `turn/completed` that the
/// parser cannot read), and Codex still runs that turn. The driver sends
/// `turn/interrupt` for it, and the next prompt on the same thread waits for
/// its end (Codex ends an interrupted turn a little later). With no interrupt
/// or no wait, the `turn/start` would steer the old turn (#10), and the
/// prompt would fail with "the turn already ended".
#[tokio::test]
async fn a_forced_end_then_a_new_prompt_on_the_same_thread() {
    let harness = Harness::new(&[
        ("FAKE_CODEX_STEER", "1"),
        ("FAKE_CODEX_INTERRUPT_DELAY", "0.3"),
    ])
    .await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (input, turn_id, got) = turn(&mut driver, &mut events, "stuck").await;
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Failed, vec![input])
    );
    let (input, turn_id, got) = turn(&mut driver, &mut events, "hello").await;
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Completed, vec![input])
    );
    assert!(text_of(&got).starts_with("SECRET-REPLY"), "{got:?}");
    // The stuck turn got its interrupt before the second `turn/start`.
    assert_eq!(harness.interrupted().len(), 1);
    let methods = harness.methods();
    let interrupt = methods
        .iter()
        .position(|method| method == "turn/interrupt")
        .unwrap();
    let starts: Vec<usize> = methods
        .iter()
        .enumerate()
        .filter(|(_, method)| *method == "turn/start")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(starts.len(), 2);
    assert!(
        starts[0] < interrupt && interrupt < starts[1],
        "{methods:?}"
    );
    // No event of the stuck turn came after its forced end.
    assert!(events.try_recv().is_err());
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Issue #166, rule 1 of `ThreadParser`: Codex does not end the stale turn
/// (here it does not answer `turn/interrupt`). The next prompt waits
/// `late_wait`, forgets the stale turn, and sends `turn/start`. The input
/// steers the old turn, and the prompt fails with that error.
#[tokio::test]
async fn a_stale_turn_that_codex_does_not_end_fails_the_next_prompt_after_late_wait() {
    let late_wait = Duration::from_secs(1);
    let harness = Harness::with_options(
        &[
            ("FAKE_CODEX_STEER", "1"),
            ("FAKE_CODEX_SILENT", "turn/interrupt"),
        ],
        CodexOptions {
            late_wait,
            ..options()
        },
    )
    .await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (_, _, got) = turn(&mut driver, &mut events, "stuck").await;
    assert_eq!(completed_of(&got).1, StopReason::Failed);
    let begin = Instant::now();
    let error = driver.prompt(input("hello")).await.unwrap_err();
    assert!(begin.elapsed() >= late_wait);
    assert!(
        matches!(&error, DriverError::Protocol(text) if text.contains("already ended")),
        "{error:?}"
    );
    assert_eq!(harness.requests("turn/start").len(), 2);
    // The forced end, then the result that names the stale turn: the input
    // steered it, so it gets its interrupt again.
    let deadline = Instant::now() + LIMIT;
    while harness.requests("turn/interrupt").len() < 2 {
        assert!(Instant::now() < deadline, "{:?}", harness.methods());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(harness.requests("turn/interrupt").len(), 2);
    assert!(events.try_recv().is_err());
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_server_request_gets_an_error_answer() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    // The fake ends the turn when it gets the answer.
    let (_, _, got) = turn(&mut driver, &mut events, "request").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    let answer = harness
        .stdin()
        .into_iter()
        .find(|line| line["id"] == "srv-1")
        .unwrap();
    assert_eq!(answer["error"]["code"], -32601);
    assert!(answer.get("result").is_none());
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_silent_server_gives_a_timeout_for_each_request() {
    let short = CodexOptions {
        request_timeout: slow_limit(1000),
        thread_timeout: slow_limit(1000),
        ..options()
    };
    // No answer to `initialize`: `create` fails, and the process stops.
    let harness =
        Harness::with_options(&[("FAKE_CODEX_SILENT", "initialize")], short.clone()).await;
    let (ctx, _events) = harness.context();
    assert!(matches!(
        harness.factory.create(ctx).await,
        Err(DriverError::Timeout(_))
    ));
    harness.assert_clean().await;

    for silent in [
        "account/read",
        "model/list",
        "config/read",
        "thread/start",
        "mcpServerStatus/list",
    ] {
        let harness = Harness::with_options(&[("FAKE_CODEX_SILENT", silent)], short.clone()).await;
        let (mut driver, mut events) = harness.driver().await;
        let error = driver.start(&harness.config()).await.unwrap_err();
        assert!(
            matches!(error, DriverError::Timeout(_)),
            "{silent}: {error:?}"
        );
        assert!(events.try_recv().is_err(), "{silent}");
        if silent == "model/list" {
            assert!(matches!(
                driver.list_models().await,
                Err(DriverError::Timeout(_))
            ));
        }
        driver.shutdown().await.unwrap();
        harness.assert_clean().await;
    }

    let harness = Harness::with_options(&[("FAKE_CODEX_SILENT", "turn/start")], short).await;
    let (mut driver, _events, _) = started(&harness).await;
    assert!(matches!(
        driver.prompt(input("hello")).await,
        Err(DriverError::Timeout(_))
    ));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn after_a_dropped_call_only_shutdown_is_valid_and_it_stops_the_process() {
    let harness = Harness::new(&[("FAKE_CODEX_SILENT", "thread/start")]).await;
    let (mut driver, _events) = harness.driver().await;
    let cfg = harness.config();
    // The supervisor drops the future of `start` (its own time limit), here
    // while `thread/start` waits for its answer.
    {
        let start = driver.start(&cfg);
        tokio::pin!(start);
        let deadline = Instant::now() + LIMIT;
        while harness.requests("thread/start").is_empty() {
            assert!(Instant::now() < deadline, "no thread/start");
            tokio::select! {
                result = &mut start => panic!("start returned: {result:?}"),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }
    assert_eq!(harness.requests("thread/start").len(), 1);
    assert!(matches!(
        driver.prompt(input("hello")).await,
        Err(DriverError::Protocol(_))
    ));
    assert!(matches!(
        driver.list_models().await,
        Err(DriverError::Protocol(_))
    ));
    let process = identity_of(harness.pids()[0]);
    tokio::time::timeout(LIMIT, driver.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(platform::check(&process), IdentityCheck::Same);
    harness.assert_clean().await;
}

#[tokio::test]
async fn dropping_the_last_driver_stops_the_process() {
    let harness = Harness::new(&[]).await;
    let (a, mut a_events, _) = started(&harness).await;
    let (b, _b_events, _) = started(&harness).await;
    drop(a);
    // A dropped driver sends no event.
    assert!(
        tokio::time::timeout(LIMIT, a_events.recv())
            .await
            .unwrap()
            .is_none()
    );
    assert!(platform::facts(harness.pids()[0]).is_some());
    drop(b);
    harness.assert_clean().await;
}

/// Design 2.2 (PR #96): no event goes out after the drop of a driver returns,
/// also on a runtime with more than one worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_event_goes_out_after_the_drop_of_a_driver_returns() {
    for _ in 0..5 {
        let harness = Harness::new(&[]).await;
        let (mut keeper, _keeper_events, _) = started(&harness).await;
        let (mut driver, mut events, _) = started(&harness).await;
        driver.prompt(input("flood")).await.unwrap();
        // Read some events while the forwarder sends, then drop the driver.
        for _ in 0..50 {
            next(&mut events).await;
        }
        drop(driver);
        let queued = events.len();
        let mut after = 0;
        while let Some(_event) = tokio::time::timeout(LIMIT, events.recv()).await.unwrap() {
            after += 1;
        }
        assert_eq!(after, queued, "an event went out after the drop returned");
        keeper.shutdown().await.unwrap();
        harness.assert_clean().await;
    }
}

/// P1-2 of the review of PR #128: Codex sends the start statuses of a resumed
/// thread before the `thread/resume` result (recording `app-server-resume`).
/// The driver must see them: the resume does not wait for the bus status,
/// and the isolation check sees a server that started.
#[tokio::test]
async fn a_resume_sees_the_start_statuses_that_come_before_its_result() {
    let short = CodexOptions {
        request_timeout: fake_time(Duration::from_secs(5), SLOW_FAKE),
        ..options()
    };
    let harness = Harness::with_options(&[], short.clone()).await;
    let (mut driver, _events, session) = started(&harness).await;
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    // The statuses `starting` and `ready` of the bus come before the result.
    let (mut driver, mut events) = harness.driver().await;
    let begin = Instant::now();
    driver.resume(&harness.config(), &session).await.unwrap();
    // With a lost `ready`, the resume waits the full limit of 5 s.
    assert!(
        begin.elapsed() < fake_time(Duration::from_secs(4), SLOW_FAKE),
        "{:?}",
        begin.elapsed()
    );
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    // A user server that starts on a resume fails the isolation check.
    let harness = Harness::with_options(&[("FAKE_CODEX_MCP", "extrastart")], short).await;
    let (mut driver, mut events) = harness.driver().await;
    let error = driver
        .resume(&harness.config(), &session)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, DriverError::StartCheck { check: StartCheck::McpIsolation, message } if message.contains("mail")),
        "{error:?}"
    );
    assert!(events.try_recv().is_err());
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn a_resume_that_opens_another_thread_and_one_thread_in_two_members_fail() {
    let harness = Harness::new(&[("FAKE_CODEX_RESUME_OTHER", "1")]).await;
    let (mut driver, mut events) = harness.driver().await;
    let error = driver
        .resume(&harness.config(), &SessionId::from("thread-x"))
        .await
        .unwrap_err();
    assert!(matches!(error, DriverError::Protocol(_)), "{error:?}");
    assert!(events.try_recv().is_err());
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    let harness = Harness::new(&[]).await;
    let (mut a, mut a_events, session) = started(&harness).await;
    let (mut b, mut b_events) = harness.driver().await;
    let error = b.resume(&harness.config(), &session).await.unwrap_err();
    assert!(matches!(error, DriverError::Protocol(_)), "{error:?}");
    // No resume request went out for the second member.
    assert!(harness.requests("thread/resume").is_empty());
    assert!(b_events.try_recv().is_err());
    // The first member keeps its thread and its events.
    let (_, _, got) = turn(&mut a, &mut a_events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-2 of the review: the server list fails closed when pages remain after
/// the limit, and a server on a later page is checked.
#[tokio::test]
async fn the_server_list_check_reads_each_page_and_fails_closed_after_the_limit() {
    let harness = Harness::new(&[("FAKE_CODEX_MCP", "pages")]).await;
    let (mut driver, _events) = harness.driver().await;
    let error = driver.start(&harness.config()).await.unwrap_err();
    assert!(
        matches!(&error, DriverError::StartCheck { check: StartCheck::McpIsolation, message } if message.contains("mail")),
        "{error:?}"
    );
    assert_eq!(harness.requests("mcpServerStatus/list").len(), 2);
    assert_eq!(
        harness.requests("mcpServerStatus/list")[1]["params"]["cursor"],
        "2"
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    let harness = Harness::new(&[("FAKE_CODEX_MCP", "endless")]).await;
    let (mut driver, mut events) = harness.driver().await;
    let error = driver.start(&harness.config()).await.unwrap_err();
    assert!(
        matches!(&error, DriverError::Protocol(text) if text.contains("pages")),
        "{error:?}"
    );
    assert!(events.try_recv().is_err());
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-1 of the review: a dropped driver leaves no turn running in Codex. A
/// started turn gets `turn/interrupt` at once. A turn that did not start
/// gets it at its `turn/started`: an earlier interrupt fails (#10).
#[tokio::test]
async fn a_drop_interrupts_the_turn_of_the_driver_started_or_not() {
    let harness = Harness::new(&[]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;

    let (mut driver, mut events, _) = started(&harness).await;
    driver.prompt(input("hang")).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TurnStarted { .. }
    ));
    drop(driver);
    harness.wait_interrupted(1).await;

    // The turn of `late` has its `turn/start` result, and no `turn/started`.
    let (mut driver, _events, _) = started(&harness).await;
    driver.prompt(input("late")).await.unwrap();
    let before = harness.requests("turn/interrupt").len();
    drop(driver);
    // No interrupt before `turn/started`.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(harness.requests("turn/interrupt").len(), before);
    // The next line to the fake starts the turn. Then the interrupt goes.
    keeper.list_models().await.unwrap();
    harness.wait_interrupted(2).await;
    assert_eq!(harness.requests("turn/interrupt").len(), before + 1);
    assert!(platform::facts(harness.pids()[0]).is_some());
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-1 of the review: a `turn/start` result that comes after the limit of
/// `prompt`. The supervisor drops the driver. The turn still starts in Codex,
/// and it gets `turn/interrupt` at its `turn/started`.
#[tokio::test]
async fn a_turn_whose_result_comes_after_the_limit_is_interrupted_after_a_drop() {
    // The fake answers `slow` after two times the limit.
    let short = CodexOptions {
        request_timeout: slow_limit(1500),
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_SLOW", &slow_seconds(3))], short).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut driver, _events, _) = started(&harness).await;
    assert!(matches!(
        driver.prompt(input("slow")).await,
        Err(DriverError::Timeout(_))
    ));
    drop(driver);
    harness.wait_interrupted(1).await;
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P1-1 of the review: the queue of a member that does not read has a
/// budget. The other member works, the turn of the slow member gets
/// `turn/interrupt` at the first overflow, and the slow member then gets one
/// counted marker and one `TurnCompleted`.
#[tokio::test]
async fn a_member_that_does_not_read_stays_in_its_budget_and_its_turn_is_interrupted() {
    let budget_bytes = 64 * 1024;
    let budget_events = 128;
    let options = CodexOptions {
        queue_bytes: budget_bytes,
        queue_events: budget_events,
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_RUNAWAY", "2000")], options).await;
    let (mut slow, mut slow_events, _) = started(&harness).await;
    let (mut other, mut other_events, _) = started(&harness).await;
    // About 2 MB of text deltas, and nobody reads them.
    let slow_turn = slow.prompt(input("runaway")).await.unwrap();
    let (_, _, got) = turn(&mut other, &mut other_events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    harness.wait_interrupted(1).await;
    // The queue stayed in its budget: the budget, the cap of the joined text
    // (a quarter of the budget) and a few lifecycle events.
    let (bytes, events) = harness.factory.queue_high_water();
    assert!(
        bytes <= budget_bytes + budget_bytes / 4 + 4096,
        "{bytes} bytes"
    );
    assert!(events <= budget_events + 4, "{events} events");
    // Now the slow member reads: a marker with the count, then the end.
    let got = until(&mut slow_events, is_completed).await;
    let deltas = got
        .iter()
        .filter(|event| matches!(event, DriverEvent::TextDelta { .. }))
        .count();
    assert!(deltas < 2000, "{deltas}");
    let markers: Vec<&DriverEvent> = got
        .iter()
        .filter(|event| matches!(event, DriverEvent::Error { recoverable: true, message, .. } if message.contains("dropped")))
        .collect();
    assert_eq!(markers.len(), 1, "{markers:?}");
    let (turn_id, stop, _) = completed_of(&got);
    assert_eq!(turn_id, slow_turn);
    // An overflow interrupt is not a user interrupt: the turn ends `Failed`,
    // so the supervisor counts a failed attempt and does not mark the
    // deliveries done (the machine maps `Interrupted` to done).
    assert_eq!(stop, StopReason::Failed);
    // The marker comes directly before the end.
    assert!(matches!(
        &got[got.len() - 2],
        DriverEvent::Error {
            recoverable: true,
            ..
        }
    ));
    // The slow member works again, with each event: the forwarder released
    // the memory of the events that it sent, so the budget is free again.
    for _ in 0..3 {
        let (_, _, got) = turn(&mut slow, &mut slow_events, "hello").await;
        assert_eq!(completed_of(&got).1, StopReason::Completed);
        let text = text_of(&got);
        assert!(text.starts_with("SECRET-REPLY of thread-"), "{text}");
        assert!(
            got.iter()
                .any(|event| matches!(event, DriverEvent::Usage { .. }))
        );
        assert!(
            !got.iter()
                .any(|event| matches!(event, DriverEvent::Error { .. }))
        );
    }
    slow.shutdown().await.unwrap();
    other.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// A drop ends a forwarder that waits for room in a full channel, with no
/// read by the supervisor.
#[tokio::test]
async fn a_drop_ends_the_forwarder_of_a_full_channel_with_no_read() {
    let harness = Harness::new(&[]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut driver, events, _) = started(&harness).await;
    driver.prompt(input("flood")).await.unwrap();
    // 600 events: the channel of 256 is full, and nobody reads it.
    let deadline = Instant::now() + LIMIT;
    while events.len() < 256 {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let before = harness.factory.live_tasks();
    drop(driver);
    let deadline = Instant::now() + LIMIT;
    while harness.factory.live_tasks() >= before {
        assert!(Instant::now() < deadline, "the forwarder did not end");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(events.len(), 256);
    drop(events);
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P3-3 of the review: two last drivers that shut down at the same time.
/// When both calls returned, the process ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_drivers_that_shut_down_at_the_same_time_wait_for_the_process() {
    for _ in 0..10 {
        let harness = Harness::new(&[]).await;
        let (mut a, _a_events, _) = started(&harness).await;
        let (mut b, _b_events, _) = started(&harness).await;
        let process = identity_of(harness.pids()[0]);
        let (left, right) = tokio::join!(a.shutdown(), b.shutdown());
        left.unwrap();
        right.unwrap();
        assert_ne!(
            platform::check(&process),
            IdentityCheck::Same,
            "the process still runs"
        );
        harness.assert_clean().await;
    }
}

/// P3-4 of the review: the shared process runs in the scratch root, not in
/// the directory of one member.
#[tokio::test]
async fn the_shared_process_runs_in_the_scratch_root() {
    let harness = Harness::new(&[]).await;
    let (mut driver, _events, _) = started(&harness).await;
    let pid = harness.pids()[0];
    // Linux has `/proc`; macOS has `lsof`. On Windows the fake writes its
    // working directory to the file `cwd`.
    let cwd = std::fs::read_to_string(harness.dir.path().join("cwd"))
        .ok()
        .filter(|_| !platform::UNIX_PROCESSES)
        .map(|text| PathBuf::from(text.trim()))
        .or_else(|| std::fs::read_link(format!("/proc/{pid}/cwd")).ok())
        .or_else(|| {
            let output = std::process::Command::new("/usr/sbin/lsof")
                .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
                .output()
                .ok()?;
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .find_map(|line| line.strip_prefix('n').map(PathBuf::from))
        });
    let cwd = cwd.expect("no way to read the working directory of the process");
    let root = harness.dir.path().join("scratch").canonicalize().unwrap();
    assert_eq!(cwd.canonicalize().unwrap(), root);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-4 of round 2: the normal restart of one member while other Codex
/// members keep the process. A new driver of the member resumes its thread
/// on the same live process, after a `shutdown` and after a drop in a turn.
#[tokio::test]
async fn a_member_resumes_its_thread_on_the_same_process_after_shutdown_and_drop() {
    let harness = Harness::new(&[]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut driver, mut events, session) = started(&harness).await;
    let (_, _, got) = turn(&mut driver, &mut events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    driver.shutdown().await.unwrap();

    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&harness.config(), &session).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    driver.prompt(input("hang")).await.unwrap();
    drop(driver);
    harness.wait_interrupted(1).await;

    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&harness.config(), &session).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert!(matches!(next(&mut events).await, DriverEvent::Usage { .. }));
    let (_, _, got) = turn(&mut driver, &mut events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    // One process served each step.
    assert_eq!(harness.pids().len(), 1);
    driver.shutdown().await.unwrap();
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-3 of round 2: after `prompt` returned `Timeout`, the late turn is not
/// a turn of the driver. It gets `turn/interrupt` at its `turn/started`, its
/// events do not go to the supervisor, and no new `turn/start` steers it.
/// Round 1 of PR #157, P2-1: after a prompt `Timeout`, the next prompt
/// waits for the late guard of the thread (the late result, then the end of
/// the interrupted late turn) and then sends its `turn/start`. It does not
/// steer the late turn, and the supervisor sees only its own turn.
#[tokio::test]
async fn a_late_turn_after_a_prompt_timeout_is_interrupted_and_not_delivered() {
    // The fake answers `slow` in the guard, which ends one limit after the
    // `Timeout`. The times of this test and of the next ones are times
    // `slow_factor`.
    let short = CodexOptions {
        request_timeout: slow_limit(1500),
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_SLOW", &slow_seconds(2))], short).await;
    let (mut driver, mut events, _) = started(&harness).await;
    assert!(matches!(
        driver.prompt(input("slow")).await,
        Err(DriverError::Timeout(_))
    ));
    assert_eq!(harness.requests("turn/start").len(), 1);
    let next_input = input("hello");
    let input_id = next_input.id.clone();
    let turn_id = driver.prompt(next_input).await.unwrap();
    // The interrupt of the late turn went out before the second
    // `turn/start` (the fake ends a running turn at its interrupt).
    let methods = harness.methods();
    let interrupt = methods.iter().position(|method| method == "turn/interrupt");
    let second = methods
        .iter()
        .enumerate()
        .filter(|(_, method)| *method == "turn/start")
        .nth(1)
        .map(|(index, _)| index);
    assert!(interrupt.is_some() && interrupt < second, "{methods:?}");
    harness.wait_interrupted(1).await;
    let got = until(&mut events, is_completed).await;
    // The supervisor saw only the turn that `prompt` returned.
    for event in &got {
        if let DriverEvent::TurnStarted { turn_id: started } = event {
            assert_eq!(*started, turn_id);
        }
    }
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Completed, vec![input_id])
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Round 1 of PR #157, P2-1: when the late guard does not end in
/// `late_wait`, `prompt` returns `TurnRunning` and sends no `turn/start`.
#[tokio::test]
async fn a_prompt_waits_for_the_late_guard_at_most_late_wait() {
    // The late result comes long after the `Timeout`; the wait is 500 ms.
    let short = CodexOptions {
        request_timeout: slow_limit(1500),
        late_wait: Duration::from_millis(500),
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_SLOW", &slow_seconds(4))], short).await;
    let (mut driver, _events, _) = started(&harness).await;
    assert!(matches!(
        driver.prompt(input("slow")).await,
        Err(DriverError::Timeout(_))
    ));
    let begin = Instant::now();
    assert!(matches!(
        driver.prompt(input("second")).await,
        Err(DriverError::TurnRunning)
    ));
    let waited = begin.elapsed();
    assert!(
        waited >= Duration::from_millis(450) && waited < Duration::from_millis(1500),
        "{waited:?}"
    );
    assert_eq!(harness.requests("turn/start").len(), 1);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Round 3, P2-1: a late turn in each order of its `turn/started` and its
/// `turn/start` result, with a driver that stays and with a dropped driver.
/// Each one gets `turn/interrupt`, its events never reach the supervisor,
/// and `prompt` works again when it ended.
///
/// `startfirst`: `turn/started` and a delta at once, the result after 3 s
/// (times `slow_factor`).
#[tokio::test]
async fn a_late_turn_that_starts_first_is_interrupted_and_never_delivered() {
    late_turn("startfirst").await;
}

/// `startlate`: after 3 s (times `slow_factor`), `turn/started` and a delta,
/// then the result.
#[tokio::test]
async fn a_late_turn_that_starts_late_is_interrupted_and_never_delivered() {
    late_turn("startlate").await;
}

async fn late_turn(scenario: &str) {
    // The limit of `prompt` is 1.5 s, times `slow_factor`.
    let short = CodexOptions {
        request_timeout: slow_limit(1500),
        ..options()
    };
    let slow = slow_seconds(3);
    let vars = [("FAKE_CODEX_SLOW", slow.as_str())];
    // The driver stays.
    let harness = Harness::with_options(&vars, short.clone()).await;
    let (mut driver, mut events, _) = started(&harness).await;
    assert!(matches!(
        driver.prompt(input(scenario)).await,
        Err(DriverError::Timeout(_))
    ));
    harness.wait_interrupted(1).await;
    let deadline = Instant::now() + fake_time(LIMIT, SLOW_FAKE);
    let (late_input, turn_id) = loop {
        let next_input = input("hello");
        let id = next_input.id.clone();
        match driver.prompt(next_input).await {
            Ok(turn_id) => break (id, turn_id),
            Err(DriverError::TurnRunning) => {
                assert!(Instant::now() < deadline, "{scenario}: TurnRunning stays");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("{scenario}: {error:?}"),
        }
    };
    let got = until(&mut events, is_completed).await;
    for event in &got {
        match event {
            DriverEvent::TurnStarted { turn_id: started } => {
                assert_eq!(*started, turn_id, "{scenario}: a late TurnStarted");
            }
            DriverEvent::TextDelta { text } => {
                assert!(!text.contains("EARLY"), "{scenario}: a late delta");
            }
            _ => {}
        }
    }
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Completed, vec![late_input])
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    // The supervisor drops the call, then the driver.
    let harness = Harness::with_options(&vars, short.clone()).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut driver, _events, _) = started(&harness).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), driver.prompt(input(scenario)))
            .await
            .is_err()
    );
    drop(driver);
    harness.wait_interrupted(1).await;
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// From the review of PR #151: the process exits after `turn/started` and
/// before the `turn/start` result. Codex had the input, so the turn starts
/// and ends for the supervisor before `Exited`, and the exit counts an
/// attempt.
#[tokio::test]
async fn an_exit_before_the_turn_start_result_still_starts_and_ends_the_turn() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let prompt_input = input("startexit");
    let input_id = prompt_input.id.clone();
    assert!(matches!(
        driver.prompt(prompt_input).await,
        Err(DriverError::Exited { code: Some(3) })
    ));
    let got = until(&mut events, |event| {
        matches!(event, DriverEvent::Exited { .. })
    })
    .await;
    let [
        DriverEvent::TurnStarted { turn_id: started },
        DriverEvent::TurnCompleted {
            turn_id: ended,
            stop: StopReason::Failed,
            inputs,
        },
        DriverEvent::Exited { code: Some(3) },
    ] = got.as_slice()
    else {
        panic!("{got:?}");
    };
    assert_eq!(started, ended);
    assert_eq!(inputs, &[input_id]);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Round 3, P2-2: the guard of `TurnRunning` ends when the late turn ends,
/// not only at the limit of its record.
#[tokio::test]
async fn the_guard_of_a_late_turn_ends_with_the_turn() {
    // The late result comes 4 s after the request, 2 s after the limit of
    // `prompt`. Its turn is interrupted at once; a guard that waited for its
    // limit would hold 2 s more (each time is times `slow_factor`).
    let short = CodexOptions {
        request_timeout: slow_limit(2000),
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_SLOW", &slow_seconds(4))], short).await;
    let (mut driver, _events, _) = started(&harness).await;
    assert!(matches!(
        driver.prompt(input("slow")).await,
        Err(DriverError::Timeout(_))
    ));
    harness.wait_interrupted(1).await;
    let after = Instant::now();
    loop {
        match driver.prompt(input("hello")).await {
            Ok(_) => break,
            Err(DriverError::TurnRunning) => {
                assert!(
                    after.elapsed() < slow_limit(1500),
                    "the guard waited for its limit"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("{error:?}"),
        }
    }
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Round 4, P2-2: the `turn/started` of the turn of `prompt` and a delta
/// come before its result (inside the limit). The supervisor gets
/// `TurnStarted`, the early delta, the later delta and the end, in order.
#[tokio::test]
async fn a_turn_that_starts_before_its_result_reaches_the_supervisor_in_order() {
    let harness = Harness::new(&[("FAKE_CODEX_SLOW", "0")]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (input_id, turn_id, got) = turn(&mut driver, &mut events, "startdone").await;
    let [
        DriverEvent::TurnStarted { turn_id: first },
        DriverEvent::TextDelta { text: early },
        DriverEvent::TextDelta { text: done },
        DriverEvent::TurnCompleted {
            turn_id: ended,
            stop: StopReason::Completed,
            inputs,
        },
    ] = got.as_slice()
    else {
        panic!("{got:?}");
    };
    assert_eq!((first, ended), (&turn_id, &turn_id));
    assert_eq!((early.as_str(), done.as_str()), ("EARLY ", "DONE"));
    assert_eq!(inputs, &[input_id]);
    assert!(harness.interrupted().is_empty());
    // The next turn works.
    let (_, _, got) = turn(&mut driver, &mut events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Round 4, P2-1, order G: after a prompt `Timeout`, the supervisor drops
/// the driver, and a new driver resumes the same thread on the same process
/// (the Retry path). Since #205 the new driver first unloads the thread
/// (`thread/unsubscribe`). As in Codex, the thread stays loaded while the
/// late turn runs, and with no subscription the client does not see its
/// `turn/started`: the unload interrupts the orphan turn again at each check
/// until it ends and the thread unloads. Only then does the resume go out,
/// and none of the events of the late turn reach the new driver.
#[tokio::test]
async fn a_late_turn_reaches_no_new_driver_that_resumed_its_thread() {
    // The fake answers `slowresume` after 2 s. The interrupt at the late
    // result fails (the turn did not start, #10). The turn starts after the
    // first `thread/unsubscribe` of the thread, so only the interrupt at a
    // later check of the unload can end it. The limit of each request is 1.5 s (times
    // `slow_factor`), so the requests of the new
    // driver that wait behind the late result end in time.
    let short = CodexOptions {
        request_timeout: slow_limit(1500),
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_SLOW", &slow_seconds(2))], short).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut old, _old_events, thread) = started(&harness).await;
    assert!(matches!(
        old.prompt(input("slowresume")).await,
        Err(DriverError::Timeout(_))
    ));
    drop(old);
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&harness.config(), &thread).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    // The late turn got `turn/interrupt` (the second one: the first one
    // failed), and the thread unloaded, before the resume.
    let interrupted = harness.interrupted();
    assert_eq!(interrupted.len(), 1, "{interrupted:?}");
    let lines = harness.stdin();
    let late_interrupts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            line["method"] == "turn/interrupt" && line["params"]["turnId"] == interrupted[0]
        })
        .map(|(index, _)| index)
        .collect();
    assert!(late_interrupts.len() >= 2, "{late_interrupts:?}");
    let resume = lines
        .iter()
        .rposition(|line| line["method"] == "thread/resume")
        .unwrap();
    let unload = lines
        .iter()
        .rposition(|line| line["method"] == "thread/unsubscribe")
        .unwrap();
    assert!(late_interrupts[1] < unload && unload < resume);
    // The first prompt at once after the resume works (the Retry path of
    // the review of PR #157): the unload ended the late guard of the
    // thread.
    let next_input = input("hello");
    let prompt_input = next_input.id.clone();
    let turn_id = driver.prompt(next_input).await.unwrap();
    let got = until(&mut events, is_completed).await;
    let starts: Vec<&TurnId> = got
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TurnStarted { turn_id } => Some(turn_id),
            _ => None,
        })
        .collect();
    assert_eq!(starts, [&turn_id], "{got:?}");
    assert!(!text_of(&got).contains("LATE"), "{got:?}");
    assert_eq!(
        completed_of(&got),
        (turn_id, StopReason::Completed, vec![prompt_input])
    );
    assert!(events.try_recv().is_err());
    for driver in [&mut driver, &mut keeper] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// Round 4, P2-2: the writer gives back the bytes that it wrote. After more
/// than 1 MiB of writes in the life of the process, a server request still
/// gets its error answer.
#[tokio::test]
async fn a_server_request_gets_its_answer_after_a_mebibyte_of_writes() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let long = format!("plain {}", "w".repeat(600 * 1024));
    for _ in 0..2 {
        let (_, _, got) = turn(&mut driver, &mut events, &long).await;
        assert_eq!(completed_of(&got).1, StopReason::Completed);
    }
    // The fake ends the turn when it gets the answer.
    let (_, _, got) = turn(&mut driver, &mut events, "request").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// Round 3, P2-2 and P3-4: a `start` or `resume` ends at `start_timeout`,
/// also when one request has a longer limit, and the thread is closed: a new
/// driver resumes the same thread on the same process.
#[tokio::test]
async fn a_resume_ends_at_its_start_limit_and_closes_its_thread() {
    // The keeper must start in this time, also on a loaded machine (#496).
    let start_timeout = fake_time(Duration::from_secs(3), 2);
    let limits = CodexOptions {
        request_timeout: Duration::from_secs(10),
        thread_timeout: Duration::from_secs(10),
        start_timeout,
        ..options()
    };
    let harness =
        Harness::with_options(&[("FAKE_CODEX_SILENT_ONCE", "thread/resume")], limits).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let thread = SessionId::from("thread-x");
    let (mut a, mut a_events) = harness.driver().await;
    let begin = Instant::now();
    let error = a.resume(&harness.config(), &thread).await.unwrap_err();
    assert!(
        matches!(error, DriverError::Timeout(limit) if limit == start_timeout),
        "{error:?}"
    );
    // Before the limit of one request (10 s).
    assert!(
        begin.elapsed() < start_timeout + Duration::from_millis(3500),
        "{:?}",
        begin.elapsed()
    );
    assert!(a_events.try_recv().is_err());
    // The thread is free: another member resumes it.
    let (mut b, mut b_events) = harness.driver().await;
    b.resume(&harness.config(), &thread).await.unwrap();
    assert!(matches!(
        next(&mut b_events).await,
        DriverEvent::SessionReady { .. }
    ));
    // The first driver stays usable.
    a.start(&harness.config()).await.unwrap();
    for driver in [&mut a, &mut b, &mut keeper] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// P2-4 of round 2: over the budget, a process exit and a fatal error still
/// end the turn: `TurnCompleted`, then `Exited`, are never dropped.
#[tokio::test]
async fn over_the_budget_a_process_exit_and_a_fatal_error_still_end_the_turn() {
    let small = CodexOptions {
        queue_bytes: 32 * 1024,
        queue_events: 64,
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_RUNAWAY", "600")], small.clone()).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let turn_id = driver.prompt(input("floodfail")).await.unwrap();
    // Nobody reads until the turn ended in the fake: the fake reads the
    // overflow interrupt only after it sent the whole turn.
    let deadline = Instant::now() + LIMIT;
    while harness.requests("turn/interrupt").is_empty() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let got = until(&mut events, is_completed).await;
    assert!(got.iter().any(|event| matches!(
        event,
        DriverEvent::Error {
            recoverable: false,
            ..
        }
    )));
    assert_eq!(completed_of(&got).0, turn_id);
    assert_eq!(completed_of(&got).1, StopReason::Failed);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    let harness = Harness::with_options(&[("FAKE_CODEX_RUNAWAY", "600")], small).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let turn_id = driver.prompt(input("floodexit")).await.unwrap();
    let deadline = Instant::now() + LIMIT;
    while harness.factory.server_pid().await.is_some() {
        assert!(Instant::now() < deadline, "the fake did not exit");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let got = until(&mut events, |event| {
        matches!(event, DriverEvent::Exited { .. })
    })
    .await;
    assert_eq!(
        &got[got.len() - 2..],
        [
            DriverEvent::TurnCompleted {
                turn_id,
                stop: StopReason::Failed,
                inputs: completed_of(&got).2,
            },
            DriverEvent::Exited { code: Some(3) },
        ]
    );
    assert!(got.iter().any(|event| matches!(event, DriverEvent::Error { recoverable: true, message, .. } if message.contains("dropped"))));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-4 of round 2: the driver cuts a large tool input and a large text
/// delta of the CLI before they reach the supervisor.
#[tokio::test]
async fn a_large_tool_input_and_a_large_delta_from_the_cli_are_cut() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    let (_, _, got) = turn(&mut driver, &mut events, "bigtool").await;
    let input = got
        .iter()
        .find_map(|event| match event {
            DriverEvent::ToolCall { input, .. } => Some(input.clone()),
            _ => None,
        })
        .unwrap();
    let items = input["items"].as_array().unwrap();
    assert!(items.len() < 20_000, "{}", items.len());
    assert_eq!(items.last().unwrap(), CUT_MARK);
    assert!(value_memory(&input) <= MAX_TOOL_INPUT_BYTES + 1024);
    let (_, _, got) = turn(&mut driver, &mut events, "bigdelta").await;
    let text = text_of(&got);
    assert!(text.ends_with(CUT_MARK));
    assert!(text.len() <= MAX_TOOL_INPUT_BYTES + CUT_MARK.len());
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-4 of round 2: a process exit while a thread opens gives `Exited`; a
/// failed open removes the binding of its thread; the second attempt of a
/// resume does not see the bus status of the first.
#[tokio::test]
async fn an_open_that_fails_leaves_no_binding_and_no_stale_status() {
    let harness = Harness::new(&[("FAKE_CODEX_MCP", "exitonstart")]).await;
    let (mut driver, mut events) = harness.driver().await;
    assert!(matches!(
        driver.start(&harness.config()).await,
        Err(DriverError::Exited { code: Some(4) })
    ));
    assert_eq!(
        next(&mut events).await,
        DriverEvent::Exited { code: Some(4) }
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
    // A resume: a usage of the thread waits, then the process exits. The
    // driver gets only `Exited`: no event of a thread that did not open.
    let (mut driver, mut events) = harness.driver().await;
    assert!(matches!(
        driver
            .resume(&harness.config(), &SessionId::from("thread-x"))
            .await,
        Err(DriverError::Exited { code: Some(4) })
    ));
    assert_eq!(
        next(&mut events).await,
        DriverEvent::Exited { code: Some(4) }
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;

    let harness = Harness::new(&[("FAKE_CODEX_MCP", "busfail")]).await;
    let (mut a, _a_events) = harness.driver().await;
    let (mut b, _b_events) = harness.driver().await;
    let thread = SessionId::from("thread-x");
    for driver in [&mut a, &mut b] {
        let error = driver.resume(&harness.config(), &thread).await.unwrap_err();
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
    }
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
    harness.assert_clean().await;

    // The first attempt saw `mail` start; the second does not. A stale
    // status of the first attempt would fail the isolation check.
    let harness = Harness::new(&[("FAKE_CODEX_MCP", "ghostbus")]).await;
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&harness.config(), &thread).await.unwrap();
    assert_eq!(harness.requests("thread/resume").len(), 2);
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// P2-4 and P3-1 of round 2: a detached `turn/interrupt` with no answer ends
/// at its limit, and a drop with no runtime does not panic.
#[tokio::test]
async fn a_detached_interrupt_ends_at_its_limit_and_a_drop_needs_no_runtime() {
    let short = CodexOptions {
        request_timeout: slow_limit(2000),
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_SILENT", "turn/interrupt")], short).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut driver, mut events, _) = started(&harness).await;
    driver.prompt(input("hang")).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TurnStarted { .. }
    ));
    let base = harness.factory.live_tasks();
    drop(driver);
    // The forwarder ends, and the interrupt waits for its answer.
    let deadline = Instant::now() + fake_time(LIMIT, 2);
    while harness.requests("turn/interrupt").is_empty() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    while harness.factory.live_tasks() != base - 1 {
        assert!(
            Instant::now() < deadline,
            "{}",
            harness.factory.live_tasks()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // A drop on a thread with no runtime: the interrupt goes out with no
    // task, and nothing panics.
    let (mut driver, mut events, _) = started(&harness).await;
    driver.prompt(input("hang")).await.unwrap();
    // The turn runs: the drop sends the interrupt at once, in `Drop`.
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TurnStarted { .. }
    ));
    let sent = harness.requests("turn/interrupt").len();
    std::thread::spawn(move || drop(driver)).join().unwrap();
    let deadline = Instant::now() + LIMIT;
    while harness.requests("turn/interrupt").len() == sent {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

#[tokio::test]
async fn credential_state_reads_each_output_of_login_status() {
    for (login, expected) in [
        ("chatgpt", CredentialState::Subscription),
        ("apikey", CredentialState::ApiKey),
        ("none", CredentialState::LoginNeeded),
        ("other", CredentialState::Unknown),
    ] {
        let harness = Harness::new(&[("FAKE_CODEX_LOGIN", login)]).await;
        let state = harness
            .factory
            .credential_state(&fake_cli(), &harness.env, harness.manager.as_ref())
            .await;
        assert_eq!(state, expected, "{login}");
    }
    // A CLI that does not answer in time, and a CLI that is missing.
    let options = CodexOptions {
        credential_timeout: Duration::from_millis(200),
        ..options()
    };
    let harness = Harness::with_options(&[("FAKE_CODEX_LOGIN", "hang")], options).await;
    let begin = Instant::now();
    let state = harness
        .factory
        .credential_state(&fake_cli(), &harness.env, harness.manager.as_ref())
        .await;
    assert_eq!(state, CredentialState::Unknown);
    assert!(begin.elapsed() < Duration::from_secs(5));
    let state = harness
        .factory
        .credential_state(
            &harness.dir.path().join("no-such-cli"),
            &harness.env,
            harness.manager.as_ref(),
        )
        .await;
    assert_eq!(state, CredentialState::Unknown);
}

/// Issue #361 (F12 of the review): the credential check starts through the
/// spawner of `process/`: a recorded child with the owner `provider:codex`,
/// in `/`. A check that does not end in time is stopped by the stop
/// procedure, and no child is left.
#[tokio::test]
async fn the_credential_check_is_a_recorded_child_of_the_spawner() {
    // Only the CLI that never answers has a short limit. The CLI that must
    // answer has the long limit, so the test does not depend on the speed of
    // the machine (issue #496).
    let short = Duration::from_millis(300);
    for (login, limit, expected) in [
        ("none", LIMIT, CredentialState::LoginNeeded),
        ("hang", short, CredentialState::Unknown),
    ] {
        let options = CodexOptions {
            credential_timeout: limit,
            ..options()
        };
        let harness = Harness::with_options(&[("FAKE_CODEX_LOGIN", login)], options).await;
        let begin = Instant::now();
        let spawner = RecordingSpawner::new(Arc::clone(&harness.manager));
        let state = harness
            .factory
            .credential_state(&fake_cli(), &harness.env, &spawner)
            .await;
        assert_eq!(state, expected, "{login}");
        let specs = spawner.specs();
        assert_eq!(specs.len(), 1, "{login}: {specs:?}");
        assert_eq!(specs[0].owner, "provider:codex");
        assert_eq!(specs[0].args, ["login", "status"]);
        assert_eq!(specs[0].cwd, Path::new("/"));
        if login == "hang" {
            // The limit ended the check, not an early end of the CLI (which
            // sleeps for 30 s).
            let waited = begin.elapsed();
            assert!(waited >= short, "{waited:?}");
            assert!(waited < Duration::from_secs(20), "{waited:?}");
        }
        // The stop procedure stopped the CLI.
        assert!(harness.manager.live_children().is_empty(), "{login}");
    }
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

/// The driver never writes the configuration of the user (PRD 12;
/// `docs/drivers.md`, #9).
#[test]
fn no_source_line_writes_the_codex_configuration() {
    let forbidden = [
        ["config/value", "/write"].concat(),
        ["config/batch", "Write"].concat(),
    ];
    let mut stack = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut files = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                for (number, line) in text.lines().enumerate() {
                    for needle in &forbidden {
                        assert!(
                            !line.contains(needle.as_str()),
                            "{}:{}: {needle}",
                            path.display(),
                            number + 1
                        );
                    }
                }
            }
        }
    }
    assert!(files > 10);
}

/// The member token of a restarted member (#205). It differs from [`TOKEN`].
const NEW_TOKEN: &str = "beefcafe0123456789abcdef0123456789abcdef0123456789abcdef00d00d00";

/// The settings of a restarted member: a new bus URL and a new protocol card.
fn new_config(harness: &Harness) -> LaunchConfig {
    LaunchConfig {
        instructions: "the NEW protocol card of the room".into(),
        bus_url: BusUrl::new(format!("http://127.0.0.1:1/mcp/{NEW_TOKEN}")),
        ..harness.config()
    }
}

/// The `threadId` of each `thread/unsubscribe` that the fake read.
fn unsubscribed(harness: &Harness) -> Vec<String> {
    harness
        .requests("thread/unsubscribe")
        .iter()
        .filter_map(|line| line["params"]["threadId"].as_str().map(str::to_owned))
        .collect()
}

/// The threads that the fake resumed while they were loaded (with the old
/// `config`, as Codex 0.158.0).
fn loaded_resumes(harness: &Harness) -> Vec<String> {
    std::fs::read_to_string(harness.dir.path().join("loaded-resumes"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A member restarts while another member keeps the shared process (#205).
/// The old driver unsubscribes its thread at its shutdown, the new driver
/// makes sure that the thread is not loaded, and the resume loads it with
/// the new bus URL and the new protocol card. The resume does not wait for a
/// bus start status that never comes.
#[tokio::test]
async fn a_resume_on_the_same_process_loads_the_thread_with_the_new_settings() {
    // The limit of each request: 10 s on Unix, as `options` gives it.
    let limits = CodexOptions {
        request_timeout: fake_time(LIMIT, SLOW_FAKE),
        ..options()
    };
    let harness = Harness::with_options(&[], limits).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut old, mut old_events, thread) = started(&harness).await;
    let (_, _, got) = turn(&mut old, &mut old_events, "plain one").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    old.shutdown().await.unwrap();
    drop(old);
    // The shutdown unsubscribed the thread.
    let deadline = Instant::now() + LIMIT;
    while !unsubscribed(&harness).contains(&thread.to_string()) {
        assert!(Instant::now() < deadline, "{:?}", harness.methods());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (mut driver, mut events) = harness.driver().await;
    let begin = Instant::now();
    driver.resume(&new_config(&harness), &thread).await.unwrap();
    // Without the unload, the resume waits `request_timeout` (10 s) for a bus
    // start status.
    assert!(
        begin.elapsed() < fake_time(Duration::from_secs(5), SLOW_FAKE),
        "{:?}",
        begin.elapsed()
    );
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert!(loaded_resumes(&harness).is_empty());
    let resumes = harness.requests("thread/resume");
    let resume = resumes.last().unwrap().to_string();
    assert!(resume.contains(NEW_TOKEN));
    assert!(resume.contains("the NEW protocol card of the room"));
    // The process runs with no unload delay.
    let args = std::fs::read_to_string(harness.dir.path().join("args")).unwrap();
    assert_eq!(args.trim(), "app-server -c thread_unload_delay_secs=0");
    assert_eq!(harness.pids().len(), 1);
    let (_, _, got) = turn(&mut driver, &mut events, "plain two").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    for driver in [&mut driver, &mut keeper] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// A dropped driver (no `shutdown`) also unsubscribes its thread (#205).
#[tokio::test]
async fn a_dropped_driver_unsubscribes_its_thread() {
    let harness = Harness::new(&[]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (old, _old_events, thread) = started(&harness).await;
    drop(old);
    let deadline = Instant::now() + LIMIT;
    while !unsubscribed(&harness).contains(&thread.to_string()) {
        assert!(Instant::now() < deadline, "{:?}", harness.methods());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    keeper.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// A resume of a thread that unloads later than the answer of
/// `thread/unsubscribe` waits until Codex has not loaded the thread (#205).
#[tokio::test]
async fn a_resume_waits_until_the_thread_is_not_loaded() {
    let harness = Harness::new(&[("FAKE_CODEX_UNLOAD", "late")]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (old, _old_events, thread) = started(&harness).await;
    // A replay of a restart in one step: the drop and the resume follow at
    // once.
    drop(old);
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&new_config(&harness), &thread).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert!(loaded_resumes(&harness).is_empty());
    // `unsubscribed`, `notSubscribed` and `thread/closed`, then `notLoaded`.
    assert_eq!(unsubscribed(&harness).len(), 3, "{:?}", harness.methods());
    for driver in [&mut driver, &mut keeper] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// A `thread/resume` that fails with "is closing" (the thread unloads at the
/// time of the resume) is sent again after the unload (#205).
#[tokio::test]
async fn a_resume_of_a_thread_that_closes_is_sent_again() {
    let harness = Harness::new(&[("FAKE_CODEX_UNLOAD", "closing")]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut old, _old_events, thread) = started(&harness).await;
    old.shutdown().await.unwrap();
    drop(old);
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&new_config(&harness), &thread).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert_eq!(harness.requests("thread/resume").len(), 2);
    assert!(loaded_resumes(&harness).is_empty());
    for driver in [&mut driver, &mut keeper] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// With no `thread/unsubscribe` in Codex, a resume fails: it never resumes a
/// thread that can be loaded with the old settings (#205).
#[tokio::test]
async fn a_resume_fails_when_the_thread_cannot_be_unloaded() {
    let harness = Harness::new(&[("FAKE_CODEX_UNLOAD", "unknown")]).await;
    let (mut keeper, _keeper_events, _) = started(&harness).await;
    let (mut old, _old_events, thread) = started(&harness).await;
    old.shutdown().await.unwrap();
    drop(old);
    let (mut driver, _events) = harness.driver().await;
    let error = driver
        .resume(&new_config(&harness), &thread)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, DriverError::Protocol(text) if text.contains("thread/unsubscribe")),
        "{error:?}"
    );
    assert!(harness.requests("thread/resume").is_empty());
    for driver in [&mut driver, &mut keeper] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// P3-4 of the review of PR #208: a member restarts while the other member
/// of the process runs a turn. The unload and the resume act on the thread
/// of the restarted member only: the turn of the other member runs on, gets
/// no `turn/interrupt`, and its events reach its driver.
#[tokio::test]
async fn a_restart_leaves_the_running_turn_of_the_other_member_alone() {
    let harness = Harness::new(&[]).await;
    let (mut keeper, mut keeper_events, _) = started(&harness).await;
    let keeper_turn = keeper.prompt(input("hang")).await.unwrap();
    assert_eq!(
        next(&mut keeper_events).await,
        DriverEvent::TurnStarted {
            turn_id: keeper_turn.clone()
        }
    );
    let (mut old, _old_events, thread) = started(&harness).await;
    old.shutdown().await.unwrap();
    drop(old);
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&new_config(&harness), &thread).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert!(harness.interrupted().is_empty());
    assert!(loaded_resumes(&harness).is_empty());
    let (_, _, got) = turn(&mut driver, &mut events, "plain after").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    // The turn of the keeper still runs, and its text reached the keeper.
    let text = until(&mut keeper_events, |event| {
        matches!(event, DriverEvent::TextDelta { .. })
    })
    .await;
    assert_eq!(text_of(&text), "working");
    assert!(harness.interrupted().is_empty());
    for driver in [&mut driver, &mut keeper] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

// M3 (#275): presets, approvals, interrupt, compact, model, sessions.

/// The settings of each start, resume and turn (design-m3 5.3, decisions 4
/// and 11): the preset maps to its policy and sandbox, the working directory
/// is trusted on each preset, Edit in worktree has no writable root, and the
/// driver never writes the configuration of Codex.
#[tokio::test]
async fn each_preset_goes_on_each_start_resume_and_turn() {
    let harness = Harness::new(&[]).await;
    for (preset, policy, sandbox, kind) in [
        (PermissionPreset::Ask, "on-request", "read-only", "readOnly"),
        (
            PermissionPreset::EditWorktree,
            "on-request",
            "workspace-write",
            "workspaceWrite",
        ),
        (
            PermissionPreset::FullAuto,
            "never",
            "danger-full-access",
            "dangerFullAccess",
        ),
    ] {
        let mut cfg = harness.config();
        cfg.permission_preset = preset;
        let (mut driver, mut events) = harness.driver().await;
        let session = driver.start(&cfg).await.unwrap();
        turn(&mut driver, &mut events, "hello").await;
        driver.shutdown().await.unwrap();
        let (mut driver, mut events) = harness.driver().await;
        driver.resume(&cfg, &session).await.unwrap();
        turn(&mut driver, &mut events, "hello").await;
        driver.shutdown().await.unwrap();
        let opened: Vec<Value> = harness
            .stdin()
            .into_iter()
            .filter(|line| {
                (line["method"] == "thread/start" || line["method"] == "thread/resume")
                    && line["params"]["approvalPolicy"] == policy
                    && line["params"]["sandbox"] == sandbox
            })
            .collect();
        assert_eq!(opened.len(), 2, "{preset:?}");
        for line in &opened {
            let params = &line["params"];
            assert_eq!(params["sandbox"], sandbox);
            let cwd = cfg.cwd.to_str().unwrap();
            assert_eq!(params["config"]["projects"][cwd]["trust_level"], "trusted");
            assert_eq!(params["config"]["features.apps"], false);
            assert_plugin_keys_off(&params["config"]);
        }
        let turns: Vec<Value> = harness
            .requests("turn/start")
            .into_iter()
            .filter(|line| line["params"]["sandboxPolicy"]["type"] == kind)
            .collect();
        assert_eq!(turns.len(), 2, "{preset:?}");
        for line in &turns {
            assert_eq!(line["params"]["approvalPolicy"], policy);
        }
    }
    let all = harness.stdin();
    for line in &all {
        let text = line.to_string();
        assert!(!text.contains("config/value/write"), "{text}");
        assert!(!text.contains("config/batchWrite"), "{text}");
        assert!(!text.contains("acceptWithExecpolicyAmendment"), "{text}");
        if let Some(roots) = line["params"]["sandboxPolicy"]["writableRoots"].as_array() {
            assert!(roots.is_empty(), "{text}");
        }
    }
    harness.assert_clean().await;
}

/// Issue #422 (`docs/design-m5.md`, section 10.1): a folder in no repository
/// (the launch of a moderator) gets the read limit on the start, the resume
/// and each turn: the permission profile and the shell tool off in the
/// thread `config`, no `sandbox`, and no `sandboxPolicy` on `turn/start`.
#[tokio::test]
async fn a_folder_in_no_repository_gets_the_read_limit_on_start_resume_and_turn() {
    let harness = Harness::new(&[]).await;
    let mut cfg = harness.config();
    cfg.permission_preset = PermissionPreset::Ask;
    cfg.repo_trust = RepoTrust::NoRepository;
    let (mut driver, mut events) = harness.driver().await;
    let session = driver.start(&cfg).await.unwrap();
    turn(&mut driver, &mut events, "hello").await;
    driver.shutdown().await.unwrap();
    let (mut driver, mut events) = harness.driver().await;
    driver.resume(&cfg, &session).await.unwrap();
    turn(&mut driver, &mut events, "hello").await;
    driver.shutdown().await.unwrap();
    let opened: Vec<Value> = harness
        .stdin()
        .into_iter()
        .filter(|line| line["method"] == "thread/start" || line["method"] == "thread/resume")
        .collect();
    assert_eq!(opened.len(), 2);
    for line in &opened {
        let params = &line["params"];
        assert!(params.get("sandbox").is_none(), "{params}");
        assert_eq!(params["approvalPolicy"], "on-request");
        let config = &params["config"];
        let profile = ai_chatrooms::drivers::codex::protocol::READ_LIMIT_PROFILE;
        assert_eq!(config["default_permissions"], profile);
        assert_eq!(
            config["permissions"][profile]["filesystem"],
            json!({ ":minimal": "read", ":workspace_roots": { ".": "read" } })
        );
        assert_eq!(config["features.shell_tool"], false);
        assert_eq!(config["features.view_image"], false);
        assert_eq!(config["web_search"], "disabled");
        assert_eq!(config["features.apps"], false);
        assert_plugin_keys_off(config);
    }
    let turns = harness.requests("turn/start");
    assert_eq!(turns.len(), 2);
    for line in &turns {
        assert!(line["params"].get("sandboxPolicy").is_none(), "{line}");
        assert_eq!(line["params"]["approvalPolicy"], "on-request");
    }
    harness.assert_clean().await;
}

/// Issue #422 (review of PR #424): Codex can apply a weaker policy than the
/// read limit with no error (a managed allow list of profiles falls back to
/// `:workspace` with a warning; an older CLI lets a configuration profile
/// win). The `sandbox` of the result must be `readOnly` with no network, and
/// no `configWarning` of the open may name the profile: else the start and
/// the resume of a thread with the read limit fail with no session. A thread
/// with another trust does not check either.
#[tokio::test]
async fn a_thread_with_the_read_limit_fails_when_codex_does_not_apply_it() {
    let fallback = "Configured value for `permission_profile` is disallowed by requirements; \
                    falling back from `aichatrooms-no-repository` to required value `:workspace`";
    let cases: Vec<Vec<(&str, &str)>> = vec![
        vec![(
            "FAKE_CODEX_SANDBOX",
            r#"{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":false,"excludeSlashTmp":false}"#,
        )],
        vec![("FAKE_CODEX_SANDBOX", r#"{"type":"dangerFullAccess"}"#)],
        vec![(
            "FAKE_CODEX_SANDBOX",
            r#"{"type":"readOnly","networkAccess":true}"#,
        )],
        vec![("FAKE_CODEX_SANDBOX", "none")],
        vec![("FAKE_CODEX_CONFIG_WARNING", fallback)],
    ];
    for vars in cases {
        let harness = Harness::new(&vars).await;
        let mut cfg = harness.config();
        cfg.permission_preset = PermissionPreset::Ask;
        cfg.repo_trust = RepoTrust::NoRepository;
        for resume in [None, Some(SessionId::from("thread-earlier"))] {
            let (mut driver, mut events) = harness.driver().await;
            let error = match &resume {
                None => driver.start(&cfg).await.unwrap_err(),
                Some(session) => driver.resume(&cfg, session).await.unwrap_err(),
            };
            assert!(
                matches!(&error, DriverError::InvalidConfig(text) if text.contains("read limit")),
                "{vars:?} {resume:?}: {error:?}"
            );
            assert!(events.try_recv().is_err(), "{vars:?}");
            assert!(matches!(
                driver.prompt(input("hello")).await,
                Err(DriverError::NoSession)
            ));
            driver.shutdown().await.unwrap();
        }
        // A thread of a repository keeps the legacy sandbox: no check.
        for trust in [RepoTrust::NotTrusted, RepoTrust::Trusted] {
            cfg.repo_trust = trust;
            let (mut driver, _events) = harness.driver().await;
            driver.start(&cfg).await.unwrap();
            driver.shutdown().await.unwrap();
        }
        harness.assert_clean().await;
    }
}

/// The request of the turn `text`: its events up to `PermissionRequest`.
async fn request_of(
    driver: &mut Box<dyn AgentDriver>,
    events: &mut mpsc::Receiver<DriverEvent>,
    text: &str,
) -> (TurnId, PermissionRequest) {
    let turn = driver.prompt(input(text)).await.unwrap();
    let got = until(events, |event| {
        matches!(event, DriverEvent::PermissionRequest(_))
    })
    .await;
    let Some(DriverEvent::PermissionRequest(request)) = got.last() else {
        panic!("{got:?}");
    };
    (turn, (**request).clone())
}

fn decisions(harness: &Harness) -> Vec<String> {
    harness
        .stdin()
        .iter()
        .filter_map(|line| line["result"]["decision"].as_str().map(str::to_owned))
        .collect()
}

/// Allow is `accept`, Deny is `decline` and the reason goes with
/// `turn/steer`, Deny and stop is `cancel` and the turn ends interrupted
/// (design-m3 5.3; C1 and C7 of #271).
#[tokio::test]
async fn each_decision_gives_its_answer_and_its_turn_end() {
    let harness = Harness::new(&[]).await;
    let mut cfg = harness.config();
    cfg.permission_preset = PermissionPreset::Ask;
    let (mut driver, mut events) = harness.driver().await;
    driver.start(&cfg).await.unwrap();
    events.try_recv().unwrap();

    let (_, request) = request_of(&mut driver, &mut events, "approve").await;
    assert_eq!(request.tool, "commandExecution");
    assert_eq!(request.input["reason"], "May I touch a.txt?");
    assert!(!request.key.contains("May I"), "{}", request.key);
    assert!(request.note.is_some());
    driver
        .answer_permission(request.id.clone(), Decision::Allow)
        .await
        .unwrap();
    // A repeat answer writes nothing.
    driver
        .answer_permission(request.id.clone(), Decision::Allow)
        .await
        .unwrap();
    let got = until(&mut events, is_completed).await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    assert_eq!(text_of(&got), "accept");
    assert_eq!(decisions(&harness), ["accept"]);

    let (_, request) = request_of(&mut driver, &mut events, "filechange").await;
    assert_eq!(request.tool, "fileChange");
    assert_eq!(request.input["changes"][0]["path"], "/fake/work/a.txt");
    assert_eq!(request.note, None);
    driver
        .answer_permission(
            request.id.clone(),
            Decision::Deny {
                reason: Some("not this file".into()),
            },
        )
        .await
        .unwrap();
    let got = until(&mut events, is_completed).await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    assert_eq!(decisions(&harness), ["accept", "decline"]);
    let deadline = Instant::now() + LIMIT;
    while harness.requests("turn/steer").is_empty() {
        assert!(Instant::now() < deadline, "no turn/steer");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let steer = &harness.requests("turn/steer")[0]["params"];
    assert_eq!(
        steer["input"][0]["text"],
        "The human denied the last request. Reason: not this file"
    );
    assert!(steer["expectedTurnId"].is_string());

    let (_, request) = request_of(&mut driver, &mut events, "approve").await;
    driver
        .answer_permission(request.id.clone(), Decision::DenyAndStop)
        .await
        .unwrap();
    let got = until(&mut events, is_completed).await;
    assert_eq!(completed_of(&got).1, StopReason::Interrupted);
    assert_eq!(decisions(&harness), ["accept", "decline", "cancel"]);
    assert!(
        !got.iter()
            .any(|event| matches!(event, DriverEvent::PermissionClosed { .. }))
    );
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// C7 of #271: `turn/interrupt` while a request waits ends nothing; after
/// the fallback time the driver answers `cancel`, the request closes and
/// the turn ends interrupted.
#[tokio::test]
async fn an_interrupt_while_a_request_waits_cancels_it_after_the_fallback_time() {
    let mut options = options();
    options.interrupt_cancel_after = Duration::from_millis(300);
    let harness = Harness::with_options(&[], options).await;
    let mut cfg = harness.config();
    cfg.permission_preset = PermissionPreset::EditWorktree;
    let (mut driver, mut events) = harness.driver().await;
    driver.start(&cfg).await.unwrap();
    events.try_recv().unwrap();
    let (_, request) = request_of(&mut driver, &mut events, "approve").await;
    driver.interrupt().await.unwrap();
    harness.wait_interrupted(1).await;
    let got = until(&mut events, is_completed).await;
    let closed: Vec<&DriverEvent> = got
        .iter()
        .filter(|event| matches!(event, DriverEvent::PermissionClosed { .. }))
        .collect();
    assert_eq!(closed, [&DriverEvent::PermissionClosed { id: request.id }]);
    assert_eq!(completed_of(&got).1, StopReason::Interrupted);
    assert_eq!(decisions(&harness), ["cancel"]);
    // With no turn, an interrupt sends nothing.
    driver.interrupt().await.unwrap();
    assert_eq!(harness.requests("turn/interrupt").len(), 1);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// `compact` (#11): `thread/compact/start`, `Compacted { Requested }` and no
/// turn events. A keep text is `Unsupported`.
#[tokio::test]
async fn compact_gives_compacted_and_no_turn_events() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, session) = started(&harness).await;
    assert!(matches!(
        driver.compact(Some("keep this".into())).await,
        Err(DriverError::Unsupported(_))
    ));
    driver.compact(None).await.unwrap();
    let DriverEvent::Compacted { cause, .. } = events.try_recv().unwrap() else {
        panic!("no Compacted");
    };
    assert_eq!(cause, CompactionCause::Requested);
    let request = &harness.requests("thread/compact/start")[0];
    assert_eq!(request["params"], json!({ "threadId": session.as_str() }));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(events.try_recv().is_err(), "no turn events");
    // A turn after the compaction is normal.
    let (_, _, got) = turn(&mut driver, &mut events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// `set_model(None, None)` is the `isDefault` model and its default effort;
/// a model or effort that is not in the list is refused; the next turn
/// carries the model and the effort. `set_permission_preset` changes the
/// policy of the next turn.
#[tokio::test]
async fn set_model_and_set_permission_preset_change_the_next_turn() {
    let harness = Harness::new(&[]).await;
    let (mut driver, mut events, _) = started(&harness).await;
    driver.set_model(None, None).await.unwrap();
    turn(&mut driver, &mut events, "hello").await;
    let last = harness.requests("turn/start").pop().unwrap();
    assert_eq!(last["params"]["model"], "fake-model-a");
    assert_eq!(last["params"]["effort"], "medium");
    assert!(matches!(
        driver.set_model(Some("fake-model-z"), None).await,
        Err(DriverError::InvalidConfig(_))
    ));
    assert!(matches!(
        driver
            .set_model(Some("fake-model-b"), Some(Effort::High))
            .await,
        Err(DriverError::InvalidConfig(_))
    ));
    driver
        .set_model(Some("fake-model-b"), Some(Effort::Low))
        .await
        .unwrap();
    driver
        .set_permission_preset(PermissionPreset::Ask)
        .await
        .unwrap();
    turn(&mut driver, &mut events, "hello").await;
    let last = harness.requests("turn/start").pop().unwrap();
    assert_eq!(last["params"]["model"], "fake-model-b");
    assert_eq!(last["params"]["effort"], "low");
    assert_eq!(last["params"]["approvalPolicy"], "on-request");
    assert_eq!(last["params"]["sandboxPolicy"]["type"], "readOnly");
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// `list_sessions` and `describe_session` (C9 of #271).
#[tokio::test]
async fn list_and_describe_sessions_read_thread_list_and_thread_read() {
    let harness = Harness::new(&[]).await;
    let (mut driver, _events, _) = started(&harness).await;
    let cwd = harness.config().cwd;
    let sessions = driver.list_sessions(&cwd).await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id.as_str(), "listed-thread");
    assert_eq!(sessions[0].cwd, cwd);
    assert_eq!(sessions[0].first_prompt, "the first prompt");
    assert_eq!(sessions[0].last_active, 1_797_000_000_000);
    let list = &harness.requests("thread/list")[0]["params"];
    assert_eq!(list["sortKey"], "updated_at");
    assert_eq!(list["limit"], 50);
    let read = driver
        .describe_session(&SessionId::from("listed-thread"))
        .await
        .unwrap();
    assert_eq!(read.first_prompt, "the first prompt");
    assert_eq!(
        harness.requests("thread/read")[0]["params"]["includeTurns"],
        false
    );
    assert!(matches!(
        driver.describe_session(&SessionId::from("unknown-1")).await,
        Err(DriverError::UnknownSession(_))
    ));
    driver.shutdown().await.unwrap();
    harness.assert_clean().await;
}

/// PRD 12: each key of `PLUGIN_KEYS` is `false` in the thread `config`.
fn assert_plugin_keys_off(config: &Value) {
    for key in ai_chatrooms::drivers::codex::protocol::PLUGIN_KEYS {
        assert_eq!(config[key], false, "{key} {config}");
    }
}

// M5 (`docs/design-m5.md`, section 18): the helper agents of Codex.

/// The keys of design-m5 18, each `false`, in the `config` of `request`.
fn assert_helper_keys_off(request: &Value) {
    for key in [
        "agents.enabled",
        "features.multi_agent",
        "features.multi_agent_v2",
    ] {
        assert_eq!(request["params"]["config"][key], false, "{key}");
    }
}

/// `true` when the event channel closed with no more event: the forwarder
/// of the member ended.
async fn channel_ends(events: &mut mpsc::Receiver<DriverEvent>) -> bool {
    tokio::time::timeout(LIMIT, events.recv())
        .await
        .unwrap()
        .is_none()
}

/// A `spawnAgent` item: `turn/interrupt` for its turn, the stop of the
/// shared process, `Error { HelperAgentStarted }` as the last event of its
/// member (after the transcript row of the item, #374), and `StoppedByApp`
/// as the last event of each other member, with no `Exited` and no
/// `TurnCompleted`. A second `spawnAgent` item of the same stop gives no
/// second interrupt and no second error. A call that is pending at the stop
/// returns its error after `StoppedByApp`. The next start or resume runs on
/// a new process, with the keys again.
#[tokio::test]
async fn a_helper_agent_stops_the_process_and_each_driver_reports_a_stop_of_the_app() {
    let harness = Harness::with_helper_items(&[("FAKE_CODEX_SILENT", "thread/read")]).await;
    let (mut a, mut a_events, a_session) = started(&harness).await;
    // B reads its events as the supervisor does, through a channel of one
    // event: its forwarder waits for each read.
    let (b_ctx, mut b_events) = harness.context_with(1);
    let mut b = harness.factory.create(b_ctx).await.unwrap();
    let b_session = b.start(&harness.config()).await.unwrap();
    assert!(matches!(
        b_events.try_recv().unwrap(),
        DriverEvent::SessionReady { .. }
    ));
    let (mut c, mut c_events) = harness.driver().await;
    let first_pid = harness.factory.server_pid().await.unwrap();
    let first = identity_of(first_pid);
    for request in harness.requests("thread/start") {
        assert_helper_keys_off(&request);
    }

    // B has a running turn. Its text delta fills its channel, unread.
    b.prompt(input("hang")).await.unwrap();
    assert!(matches!(
        next(&mut b_events).await,
        DriverEvent::TurnStarted { .. }
    ));
    let deadline = Instant::now() + LIMIT;
    while b_events.is_empty() {
        assert!(Instant::now() < deadline, "no text delta of B");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // A starts a helper agent, twice, while B waits for a `thread/read`
    // that gets no answer. B reads one event each second while its call is
    // pending, and at the end of the call first each event in the channel,
    // as the actor of the supervisor does (`docs/design.md`, section 4.2).
    // The stop ends before the first read, so the forwarder of B still waits
    // with `StoppedByApp` when the call gets its error.
    harness.helper_items(&["spawnAgent", "spawnAgent"]);
    let a_turn = a.prompt(input("hang")).await.unwrap();
    let listed = SessionId::from("listed-thread");
    let b_side = async {
        let mut log = Vec::new();
        let call = b.describe_session(&listed);
        tokio::pin!(call);
        loop {
            tokio::select! {
                biased;
                result = &mut call => {
                    while let Ok(event) = b_events.try_recv() {
                        log.push(Ok(event));
                    }
                    log.push(Err(result));
                    return log;
                }
                () = tokio::time::sleep(Duration::from_secs(1)) => {
                    if let Ok(event) = b_events.try_recv() {
                        log.push(Ok(event));
                    }
                }
            }
        }
    };
    let (b_log, a_got) = tokio::join!(
        b_side,
        until(&mut a_events, |event| {
            matches!(event, DriverEvent::Error { .. })
        }),
    );
    // B: `StoppedByApp` is its last event, with no `TurnCompleted` and no
    // `Exited`, and it comes before the error of the pending call.
    assert_eq!(b_log.len(), 3, "{b_log:?}");
    assert!(matches!(b_log[0], Ok(DriverEvent::TextDelta { .. })));
    assert!(matches!(b_log[1], Ok(DriverEvent::StoppedByApp)));
    assert!(matches!(b_log[2], Err(Err(DriverError::Exited { .. }))));
    assert!(channel_ends(&mut b_events).await);

    // A: the turn, the row of the item, then the error, and nothing after it.
    assert_eq!(
        a_got,
        [
            DriverEvent::TurnStarted {
                turn_id: a_turn.clone()
            },
            DriverEvent::ToolCall {
                id: format!(
                    "exec-{}-1",
                    harness.requests("turn/interrupt")[0]["params"]["turnId"]
                        .as_str()
                        .unwrap()
                ),
                name: "collabAgentToolCall".into(),
                input: json!({ "tool": "spawnAgent" }),
            },
            DriverEvent::Error {
                message: "Codex started a helper agent although the app turned them off. \
                    The app stopped Codex to end the helper agent. The other Codex agents \
                    start again by themselves. Click Retry to start this agent again."
                    .into(),
                kind: ErrorKind::HelperAgentStarted,
                recoverable: false,
            },
        ]
    );
    assert!(channel_ends(&mut a_events).await);
    // A driver with no thread gets `StoppedByApp` too.
    assert_eq!(next(&mut c_events).await, DriverEvent::StoppedByApp);
    assert!(channel_ends(&mut c_events).await);

    // One interrupt, for the turn of A, before the stop. The process ended.
    let interrupts = harness.requests("turn/interrupt");
    assert_eq!(interrupts.len(), 1, "{interrupts:?}");
    assert_eq!(interrupts[0]["params"]["threadId"], a_session.as_str());
    assert_eq!(
        harness.interrupted(),
        [interrupts[0]["params"]["turnId"].as_str().unwrap()]
    );
    wait_gone(&first).await;
    // Each call of an old driver fails as after an exit.
    assert!(matches!(
        a.prompt(input("again")).await,
        Err(DriverError::Exited { .. })
    ));
    assert!(matches!(
        c.start(&harness.config()).await,
        Err(DriverError::Exited { .. })
    ));

    // The next resume of each member starts a new process, with the keys.
    let (mut d, mut d_events) = harness.driver().await;
    let second_pid = harness.factory.server_pid().await.unwrap();
    // A pid alone can be the same: Windows can give it to the new process.
    assert_ne!(identity_of(second_pid), first);
    d.resume(&harness.config(), &b_session).await.unwrap();
    assert!(matches!(
        next(&mut d_events).await,
        DriverEvent::SessionReady { .. }
    ));
    let (mut e, mut e_events) = harness.driver().await;
    e.resume(&harness.config(), &a_session).await.unwrap();
    assert!(matches!(
        next(&mut e_events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert_eq!(harness.factory.server_pid().await, Some(second_pid));
    let resumes = harness.requests("thread/resume");
    assert_eq!(resumes.len(), 2);
    for request in resumes {
        assert_helper_keys_off(&request);
    }
    while e_events.try_recv().is_ok() {}
    let (_, _, got) = turn(&mut e, &mut e_events, "hello").await;
    assert_eq!(completed_of(&got).1, StopReason::Completed);
    for driver in [&mut a, &mut b, &mut c, &mut d, &mut e] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// The text of the error of the member whose thread had the helper item
/// (design-m5 18).
const HELPER_TEXT: &str = "Codex started a helper agent although the app turned them off. \
    The app stopped Codex to end the helper agent. The other Codex agents start again by \
    themselves. Click Retry to start this agent again.";

fn helper_error() -> DriverEvent {
    DriverEvent::Error {
        message: HELPER_TEXT.into(),
        kind: ErrorKind::HelperAgentStarted,
        recoverable: false,
    }
}

/// Waits until the process ended. Another process with its pid does not count.
async fn wait_gone(process: &ProcessIdentity) {
    let deadline = Instant::now() + LIMIT;
    while platform::check(process) == IdentityCheck::Same {
        assert!(
            Instant::now() < deadline,
            "the process did not end: {}",
            describe(process.pid)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The events of a channel up to its end.
async fn rest(events: &mut mpsc::Receiver<DriverEvent>) -> Vec<DriverEvent> {
    let mut out = Vec::new();
    while let Some(event) = tokio::time::timeout(LIMIT, events.recv()).await.unwrap() {
        out.push(event);
    }
    out
}

/// Each item of a helper agent stops the process, not only `spawnAgent`
/// (design-m5 18): a tool that opens or drives a helper with no
/// `spawnAgent`, a tool with no helper, a tool of a later Codex, and the
/// activity of a helper. The member of the item gets the error after the row
/// of the item, and the other member `StoppedByApp`.
#[tokio::test]
async fn each_helper_item_stops_the_process() {
    for word in [
        "resumeAgent",
        "sendInput",
        "followupTask",
        "wait",
        "aToolOfALaterCodex",
        "subAgentActivity",
    ] {
        let harness = Harness::with_helper_items(&[]).await;
        let (mut a, mut a_events, _) = started(&harness).await;
        let (mut b, mut b_events, _) = started(&harness).await;
        let process = identity_of(harness.factory.server_pid().await.unwrap());
        harness.helper_items(&[word]);
        a.prompt(input("hang")).await.unwrap();
        let got = rest(&mut a_events).await;
        assert_eq!(got.len(), 3, "{word}: {got:?}");
        assert!(matches!(got[0], DriverEvent::TurnStarted { .. }), "{word}");
        let DriverEvent::ToolCall { name, .. } = &got[1] else {
            panic!("{word}: {got:?}");
        };
        let kind = if word == "subAgentActivity" {
            "subAgentActivity"
        } else {
            "collabAgentToolCall"
        };
        assert_eq!(name, kind, "{word}");
        assert_eq!(got[2], helper_error(), "{word}");
        assert_eq!(
            rest(&mut b_events).await,
            [DriverEvent::StoppedByApp],
            "{word}"
        );
        assert_eq!(harness.requests("turn/interrupt").len(), 1, "{word}");
        wait_gone(&process).await;
        for driver in [&mut a, &mut b] {
            driver.shutdown().await.unwrap();
        }
        harness.assert_clean().await;
    }
}

/// Helper items of two members in one write: one stop, one interrupt, the
/// error for the member of the first item only, and `StoppedByApp` for the
/// other one (no second stop of the app on one process).
#[tokio::test]
async fn helper_items_of_two_members_in_one_write_give_one_stop() {
    let harness = Harness::with_helper_items(&[]).await;
    let (mut a, mut a_events, a_session) = started(&harness).await;
    let (mut b, mut b_events, b_session) = started(&harness).await;
    b.prompt(input("hang")).await.unwrap();
    until(&mut b_events, |event| {
        matches!(event, DriverEvent::TextDelta { .. })
    })
    .await;
    let other = format!("spawnAgent@{}", b_session.as_str());
    harness.helper_items(&["spawnAgent", &other, "sendInput"]);
    a.prompt(input("hang")).await.unwrap();
    let a_got = rest(&mut a_events).await;
    assert_eq!(a_got.last(), Some(&helper_error()), "{a_got:?}");
    assert_eq!(
        a_got
            .iter()
            .filter(|event| matches!(event, DriverEvent::Error { .. }))
            .count(),
        1
    );
    assert_eq!(rest(&mut b_events).await, [DriverEvent::StoppedByApp]);
    let interrupts = harness.requests("turn/interrupt");
    assert_eq!(interrupts.len(), 1, "{interrupts:?}");
    assert_eq!(interrupts[0]["params"]["threadId"], a_session.as_str());
    for driver in [&mut a, &mut b] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// A helper item in a thread that no driver holds (a helper thread, or a
/// late turn of a driver that left) also stops the process: no member gets
/// the error, and each member gets `StoppedByApp`.
#[tokio::test]
async fn a_helper_item_in_a_thread_with_no_driver_stops_the_process() {
    let harness = Harness::with_helper_items(&[]).await;
    let (mut a, mut a_events, _) = started(&harness).await;
    let (mut b, mut b_events, _) = started(&harness).await;
    let process = identity_of(harness.factory.server_pid().await.unwrap());
    harness.helper_items(&["sendInput@a-thread-of-a-helper"]);
    let a_turn = a.prompt(input("hang")).await.unwrap();
    let a_got = rest(&mut a_events).await;
    assert_eq!(
        a_got,
        [
            DriverEvent::TurnStarted { turn_id: a_turn },
            DriverEvent::StoppedByApp
        ]
    );
    assert_eq!(rest(&mut b_events).await, [DriverEvent::StoppedByApp]);
    let interrupts = harness.requests("turn/interrupt");
    assert_eq!(interrupts.len(), 1, "{interrupts:?}");
    assert_eq!(interrupts[0]["params"]["threadId"], "a-thread-of-a-helper");
    wait_gone(&process).await;
    for driver in [&mut a, &mut b] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// The state of each other member at the stop of the app: a compaction that
/// waits, a resume that waits (the thread opens), an open permission
/// request, and a running turn that gets a steer, an interrupt and an answer
/// after the start of the stop. Each one ends with `StoppedByApp`, and no
/// side call returns `Exited`.
#[tokio::test]
async fn each_state_of_another_member_ends_with_stopped_by_app() {
    let harness = Harness::with_helper_items(&[
        ("FAKE_CODEX_SILENT", "thread/compact/start"),
        ("FAKE_CODEX_SILENT_ONCE", "thread/resume"),
    ])
    .await;
    let (mut a, mut a_events, _) = started(&harness).await;
    let (mut b, mut b_events, _) = started(&harness).await;
    let (mut c, mut c_events) = harness.driver().await;
    // D on Ask, with an open permission request.
    let mut ask = harness.config();
    ask.permission_preset = PermissionPreset::Ask;
    let (mut d, mut d_events) = harness.driver().await;
    d.start(&ask).await.unwrap();
    d_events.try_recv().unwrap();
    let (_, request) = request_of(&mut d, &mut d_events, "approve").await;
    // E with a running turn.
    let (mut e, mut e_events, _) = started(&harness).await;
    e.prompt(input("hang")).await.unwrap();
    until(&mut e_events, |event| {
        matches!(event, DriverEvent::TextDelta { .. })
    })
    .await;

    let unknown = SessionId::from("a-thread-to-resume");
    let config = harness.config();
    let a_side = async {
        // The compaction of B and the resume of C wait for their answers.
        let deadline = Instant::now() + LIMIT;
        loop {
            let methods = harness.methods();
            if methods.iter().any(|m| m == "thread/compact/start")
                && methods.iter().any(|m| m == "thread/resume")
            {
                break;
            }
            assert!(Instant::now() < deadline, "{methods:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        harness.helper_items(&["spawnAgent"]);
        a.prompt(input("hang")).await.unwrap();
        until(&mut a_events, |event| {
            matches!(event, DriverEvent::Error { .. })
        })
        .await
    };
    let (compacted, resumed, a_got) =
        tokio::join!(b.compact(None), c.resume(&config, &unknown), a_side);
    assert_eq!(a_got.last(), Some(&helper_error()));
    // The main calls fail after `StoppedByApp` is in the channel.
    assert!(
        matches!(compacted, Err(DriverError::Exited { .. })),
        "{compacted:?}"
    );
    assert!(
        matches!(resumed, Err(DriverError::Exited { .. })),
        "{resumed:?}"
    );
    assert_eq!(b_events.try_recv().ok(), Some(DriverEvent::StoppedByApp));
    assert_eq!(c_events.try_recv().ok(), Some(DriverEvent::StoppedByApp));
    // The side calls after the start of the stop: no write, no `Exited`.
    let steered = e.steer(input("urgent")).await;
    assert!(
        matches!(steered, Err(DriverError::NotSteerable(_))),
        "{steered:?}"
    );
    e.interrupt().await.unwrap();
    d.answer_permission(request.id.clone(), Decision::Allow)
        .await
        .unwrap();
    assert!(harness.requests("turn/steer").is_empty());
    assert!(decisions(&harness).is_empty());
    // The open request closes before `StoppedByApp`.
    assert_eq!(
        rest(&mut d_events).await,
        [
            DriverEvent::PermissionClosed { id: request.id },
            DriverEvent::StoppedByApp
        ]
    );
    assert_eq!(rest(&mut e_events).await, [DriverEvent::StoppedByApp]);
    assert!(rest(&mut b_events).await.is_empty());
    assert!(rest(&mut c_events).await.is_empty());
    // After the end of the process too.
    assert!(matches!(
        e.steer(input("later")).await,
        Err(DriverError::NotSteerable(_))
    ));
    e.interrupt().await.unwrap();
    for driver in [&mut a, &mut b, &mut c, &mut d, &mut e] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
}

/// P1-2 of the review of #403: an urgent message for member B in the stop
/// window. The supervisor state machine of B gets the real results and
/// events of the Codex driver of B in the order of the actor: the steer is
/// refused with `NotSteerable`, and `StoppedByApp` returns both inputs with
/// no attempt, uses no automatic restart, and starts B again.
#[tokio::test]
async fn a_steer_in_the_stop_window_counts_no_attempt_and_uses_no_restart() {
    use ai_chatrooms::drivers::Capabilities;
    use ai_chatrooms::hub::{TurnBatch, TurnItem};
    use ai_chatrooms::model::{MemberKind, MemberState, MessageKind};
    use ai_chatrooms::store::InputOutcome;
    use ai_chatrooms::supervisor::machine::{Effect, Input, Machine, MachineSetup, step};

    fn batch(seq: i64) -> TurnBatch {
        TurnBatch {
            room_name: "room".to_owned(),
            recipient_name: "b".to_owned(),
            items: vec![TurnItem {
                seq,
                from_name: "human".to_owned(),
                from_kind: MemberKind::Human,
                kind: MessageKind::Task,
                reply_to: None,
                body: "hang".to_owned(),
                routing: Default::default(),
            }],
            roster: None,
            brief: None,
            needs_routing: 0,
            you: None,
        }
    }

    let harness = Harness::with_helper_items(&[]).await;
    let (mut a, mut a_events, _) = started(&harness).await;
    let (mut b, mut b_events, b_session) = started(&harness).await;

    let mut setup = MachineSetup::with_session(Some(b_session.clone()));
    setup.capabilities = Capabilities {
        steer: true,
        interrupt: true,
        permission_requests: true,
        ..Capabilities::default()
    };
    setup.start_limit = Duration::from_secs(60);
    let mut n = 0u32;
    let mut m = Machine::with_setup(
        setup,
        Box::new(move || {
            n += 1;
            InputId::from(format!("in-{n}").as_str())
        }),
    );
    let id = |n: u32| InputId::from(format!("in-{n}").as_str());
    step(&mut m, Input::Begin);
    step(&mut m, Input::Resumed(Ok(())));
    step(
        &mut m,
        Input::Driver(DriverEvent::SessionReady {
            session_id: b_session,
            route: Route::Subscription,
        }),
    );
    assert_eq!(m.state(), MemberState::Idle);
    // The delivery turn of `in-1`, with the real driver.
    step(&mut m, Input::Claimed(id(1), Some(batch(1))));
    let turn = b
        .prompt(TurnInput {
            id: id(1),
            text: "hang".into(),
        })
        .await
        .unwrap();
    step(&mut m, Input::Prompted(id(1), Ok(turn)));
    for event in until(&mut b_events, |event| {
        matches!(event, DriverEvent::TextDelta { .. })
    })
    .await
    {
        step(&mut m, Input::Driver(event));
    }
    assert_eq!(m.state(), MemberState::Running);

    // A starts a helper agent. In the stop window, an urgent message for B.
    harness.helper_items(&["spawnAgent"]);
    a.prompt(input("hang")).await.unwrap();
    until(&mut a_events, |event| {
        matches!(event, DriverEvent::Error { .. })
    })
    .await;
    let mut effects = step(&mut m, Input::Urgent);
    effects.extend(step(&mut m, Input::UrgentClaimed(id(2), Some(batch(2)))));
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Steer(..))),
        "{effects:?}"
    );
    let steered = b
        .steer(TurnInput {
            id: id(2),
            text: "urgent".into(),
        })
        .await;
    assert!(
        matches!(steered, Err(DriverError::NotSteerable(_))),
        "{steered:?}"
    );
    effects.extend(step(&mut m, Input::Steered(id(2), steered)));
    for event in rest(&mut b_events).await {
        effects.extend(step(&mut m, Input::Driver(event)));
    }
    // Each input returns with no attempt, and none is counted.
    let mut returned = Vec::new();
    for effect in &effects {
        if let Effect::FinishInputs {
            inputs, outcome, ..
        } = effect
        {
            assert_eq!(
                outcome,
                &InputOutcome::Retry {
                    count_attempt: false
                },
                "{effects:?}"
            );
            returned.extend(inputs.iter().cloned());
        }
    }
    returned.sort_by(|x, y| x.as_str().cmp(y.as_str()));
    assert_eq!(returned, [id(1), id(2)], "{effects:?}");
    // The stop of the app: the member starts again on the normal path,
    // with no automatic restart.
    let logs: Vec<String> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Log(text) => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        logs.iter()
            .any(|log| log.contains("the app stopped the process")),
        "{logs:?}"
    );
    assert!(!logs.iter().any(|log| log.contains("restart")), "{logs:?}");
    assert_eq!(m.state(), MemberState::Starting);
    for driver in [&mut a, &mut b] {
        driver.shutdown().await.unwrap();
    }
    harness.assert_clean().await;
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
