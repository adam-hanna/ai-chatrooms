//! The real CLIs with no turn, for the first group of spike S1 (issue #560;
//! design `docs/design-agent-identity.md`, section 11.2).
//!
//! Each process starts through `process/` (`ProcessManager`) with the launch
//! of the product: for Claude Code the arguments and the launch files of
//! `drivers::claude::launch` (`--strict-mcp-config`, the MCP configuration
//! in a file with mode 0600, never `--bare`), for Codex the arguments of the
//! shared process and `thread_start_params`. Each process gets a new set of
//! throwaway folders: `HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME` and the XDG
//! folders. It has no login, and it spends no turn: the spike sends only
//! control requests (Claude Code) and JSON-RPC requests with no turn
//! (Codex). No reply that holds a bus URL is printed.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_chatrooms::bus_mcp::SERVER_NAME;
use ai_chatrooms::cli_env::{AgentEnv, build_agent_env};
use ai_chatrooms::drivers::LaunchConfig;
use ai_chatrooms::drivers::claude::launch::{self, SessionArg};
use ai_chatrooms::model::SessionId;
use ai_chatrooms::process::platform::{self, ProcessIdentity};
use ai_chatrooms::process::{
    ChildControl, ChildSpec, GracefulSignal, ProcessManager, ProcessSpawner,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::mpsc;

/// The longest wait for one reply.
pub const REPLY_LIMIT: Duration = Duration::from_secs(45);

/// The longest wait for the bus to leave `pending`.
pub const CONNECT_LIMIT: Duration = Duration::from_secs(30);

/// The arguments of the shared Codex process (`drivers/codex/factory.rs`).
pub const CODEX_ARGS: &[&str] = &["app-server", "-c", "thread_unload_delay_secs=0"];

/// The throwaway folders of one case.
pub struct Throwaway {
    /// Removed at the end of the case.
    _dir: tempfile::TempDir,
    /// The folders that the CLI can write: the token search of case 4 reads
    /// each file below it.
    pub root: PathBuf,
    /// The parent of the launch folders of Claude Code (not searched: the
    /// launch file holds the token by design).
    pub launch: PathBuf,
    /// The working directory of the CLI.
    pub work: PathBuf,
}

impl Throwaway {
    pub fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("aichatrooms-s1-")
            .tempdir()
            .unwrap();
        let base = platform::canonicalize(dir.path()).unwrap();
        let root = base.join("throw");
        for sub in [
            "home",
            "claude-config",
            "codex-home",
            "cache",
            "config",
            "data",
            "state",
            "tmp",
        ] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let launch = base.join("launch");
        std::fs::create_dir(&launch).unwrap();
        platform::set_mode(&launch, 0o700).unwrap();
        Self {
            _dir: dir,
            root,
            launch,
            work,
        }
    }

    /// The environment of a CLI of this case (review of PR #576, P3-1):
    /// the variables of [`passes`] from the base environment of the product
    /// for a child (`platform::environment_for_programs`), then the
    /// throwaway folders and `extra`, then the build of the product
    /// (`build_agent_env`), which removes the route variables (the API-key
    /// variables) of each provider.
    pub fn env(&self, route_variables: &[&str], extra: &[(&str, String)]) -> AgentEnv {
        let mut vars: BTreeMap<OsString, OsString> = platform::environment_for_programs()
            .into_iter()
            .filter(|(name, _)| passes(&name.to_string_lossy()))
            .collect();
        let set = |vars: &mut BTreeMap<OsString, OsString>, name: &str, value: &Path| {
            vars.insert(name.into(), value.as_os_str().to_owned());
        };
        set(&mut vars, "HOME", &self.root.join("home"));
        set(
            &mut vars,
            "CLAUDE_CONFIG_DIR",
            &self.root.join("claude-config"),
        );
        set(&mut vars, "CODEX_HOME", &self.root.join("codex-home"));
        set(&mut vars, "XDG_CACHE_HOME", &self.root.join("cache"));
        set(&mut vars, "XDG_CONFIG_HOME", &self.root.join("config"));
        set(&mut vars, "XDG_DATA_HOME", &self.root.join("data"));
        set(&mut vars, "XDG_STATE_HOME", &self.root.join("state"));
        set(&mut vars, "TMPDIR", &self.root.join("tmp"));
        // No update and no other traffic of Claude Code that the spike does
        // not need. Neither changes the MCP connection.
        vars.insert("DISABLE_AUTOUPDATER".into(), "1".into());
        vars.insert(
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
            "1".into(),
        );
        for (name, value) in extra {
            vars.insert((*name).into(), value.into());
        }
        build_agent_env(vars, route_variables, None)
    }
}

/// A variable of the environment of the test that a CLI of the first group
/// gets (a pass list). Each other variable stays out: keys, tokens, cloud
/// credentials, agent sockets, proxies, the folders of the user.
pub fn passes(name: &str) -> bool {
    ["PATH", "LANG", "TERM", "USER", "LOGNAME", "SHELL"].contains(&name) || name.starts_with("LC_")
}

/// The proxy variables of case 5. With `no_proxy`, both spellings of
/// `NO_PROXY` hold the value of R3 (design section 8.2).
pub fn proxy_env(proxy_port: u16, no_proxy: bool) -> Vec<(&'static str, String)> {
    let url = format!("http://127.0.0.1:{proxy_port}");
    let mut out = vec![
        ("HTTP_PROXY", url.clone()),
        ("http_proxy", url.clone()),
        ("HTTPS_PROXY", url.clone()),
        ("https_proxy", url),
    ];
    if no_proxy {
        out.push(("NO_PROXY", "127.0.0.1,localhost".to_owned()));
        out.push(("no_proxy", "127.0.0.1,localhost".to_owned()));
    }
    out
}

/// A process of the spike: its pipes and its control.
pub struct Proc {
    pub leader: ProcessIdentity,
    stdin: Option<ChildStdin>,
    lines: mpsc::UnboundedReceiver<String>,
    control: ChildControl,
    next: u64,
}

impl Proc {
    async fn spawn(manager: &Arc<ProcessManager>, spec: ChildSpec) -> Self {
        let owner = spec.owner.clone();
        let child = manager
            .spawn(spec)
            .await
            .unwrap_or_else(|error| panic!("the CLI did not start: {error}"));
        let leader = manager
            .live_children()
            .into_iter()
            .find(|live| live.owner == owner)
            .map(|live| live.leader)
            .expect("the manager knows the new child");
        let (sender, lines) = mpsc::unbounded_channel();
        let stdout = child.stdout;
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        // stderr is read and dropped: it can hold a path of the user.
        let stderr = child.stderr;
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            while let Ok(Some(_)) = reader.next_line().await {}
        });
        Self {
            leader,
            stdin: Some(child.stdin),
            lines,
            control: child.control,
            next: 0,
        }
    }

    async fn write(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
        stdin.flush().await.unwrap();
    }

    async fn line(&mut self, deadline: Instant) -> Option<Value> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = tokio::time::timeout(left, self.lines.recv()).await.ok()??;
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                return Some(value);
            }
        }
    }

    /// Closes stdin and runs the stop procedure on the process (by its pid
    /// and start time, through `process/`).
    pub async fn stop(mut self) {
        drop(self.stdin.take());
        let _ = self.control.stop(Duration::from_secs(3)).await;
    }

    // ---- Claude Code: control requests of stream-json ----

    /// Starts Claude Code with the launch of the product. The MCP
    /// configuration goes to a new launch folder below `launch_parent`.
    pub async fn start_claude(
        manager: &Arc<ProcessManager>,
        owner: &str,
        program: &Path,
        cfg: &LaunchConfig,
        env: AgentEnv,
        launch_parent: &Path,
    ) -> (Self, PathBuf) {
        let dir = launch_parent.join(format!("claude-{owner}"));
        let files = launch::write_launch_files(&dir, cfg).unwrap();
        let session = SessionId::from(new_v4());
        let launch = launch::launch(cfg, SessionArg::New(&session), &files).unwrap();
        assert!(
            !launch.args.iter().any(|arg| arg == "--bare"),
            "the launch never has --bare"
        );
        assert!(launch.args.iter().any(|arg| arg == "--strict-mcp-config"));
        let spec = ChildSpec {
            owner: owner.to_owned(),
            program: program.to_path_buf(),
            args: launch.args,
            env: Arc::new(env),
            extra_env: launch.extra_env,
            cwd: cfg.cwd.clone(),
            graceful: GracefulSignal::Term,
        };
        (Self::spawn(manager, spec).await, files.mcp_config)
    }

    /// One control request. `Ok` holds the inner `response`, `Err` the error
    /// text of the CLI (it can hold a bus URL: the caller scrubs it).
    pub async fn control(&mut self, request: Value) -> Result<Value, String> {
        self.next += 1;
        let id = format!("s1-{}", self.next);
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request }))
            .await;
        let deadline = Instant::now() + REPLY_LIMIT;
        loop {
            let Some(line) = self.line(deadline).await else {
                return Err("no reply in time".to_owned());
            };
            if line["type"] != "control_response" || line["response"]["request_id"] != id {
                continue;
            }
            let response = &line["response"];
            return if response["subtype"] == "success" {
                Ok(response.get("response").cloned().unwrap_or(Value::Null))
            } else {
                Err(response["error"]
                    .as_str()
                    .unwrap_or("an error with no text")
                    .to_owned())
            };
        }
    }

    /// Tells if Claude Code found a login: the `account` object of the
    /// `initialize` reply has an e-mail address, an organization or a plan
    /// (`docs/drivers.md`, #32). Only the answer leaves this function.
    pub fn claude_login(initialize: &Value) -> bool {
        ["email", "organization", "subscriptionType"]
            .iter()
            .any(|key| {
                initialize["account"][key]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())
            })
    }

    /// Tells if Codex found a login: `account/read` gives an account
    /// (`docs/drivers.md`, #32). `Err` when the request failed. Only the
    /// answer leaves this function.
    pub async fn codex_login(&mut self) -> Result<bool, String> {
        let result = self.request("account/read", json!({})).await?;
        Ok(!result["account"].is_null())
    }

    /// The state of the bus in `mcp_status`, and the count of other servers.
    pub async fn claude_bus(&mut self) -> Result<(String, usize), String> {
        let reply = self.control(json!({ "subtype": "mcp_status" })).await?;
        Ok(room_state(&reply))
    }

    /// Asks `mcp_status` until the bus leaves `pending`, at most
    /// [`CONNECT_LIMIT`].
    pub async fn claude_wait_bus(&mut self) -> Result<String, String> {
        let deadline = Instant::now() + CONNECT_LIMIT;
        loop {
            let (state, _) = self.claude_bus().await?;
            if state != "pending" || Instant::now() >= deadline {
                return Ok(state);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    // ---- Codex: JSON-RPC of app-server ----

    /// Starts `codex app-server` with the arguments of the product.
    pub async fn start_codex(
        manager: &Arc<ProcessManager>,
        owner: &str,
        program: &Path,
        env: AgentEnv,
        cwd: &Path,
    ) -> Self {
        let spec = ChildSpec {
            owner: owner.to_owned(),
            program: program.to_path_buf(),
            args: CODEX_ARGS.iter().map(OsString::from).collect(),
            env: Arc::new(env),
            extra_env: Vec::new(),
            cwd: cwd.to_path_buf(),
            graceful: GracefulSignal::Term,
        };
        let mut proc = Self::spawn(manager, spec).await;
        proc.request(
            "initialize",
            ai_chatrooms::drivers::codex::protocol::initialize_params("aichatrooms-s1", "0.0.1"),
        )
        .await
        .unwrap();
        proc.write(&json!({ "method": "initialized", "params": {} }))
            .await;
        proc
    }

    /// One JSON-RPC request. `Err` holds the error message of Codex (the
    /// caller scrubs it).
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.write(&json!({ "id": id, "method": method, "params": params }))
            .await;
        let deadline = Instant::now() + REPLY_LIMIT;
        loop {
            let Some(line) = self.line(deadline).await else {
                return Err(format!("no reply to {method} in time"));
            };
            if line.get("method").is_some() || line["id"] != json!(id) {
                continue;
            }
            if let Some(result) = line.get("result") {
                return Ok(result.clone());
            }
            return Err(line["error"]["message"]
                .as_str()
                .unwrap_or("an error with no text")
                .to_owned());
        }
    }

    /// Starts a Codex thread with the launch settings of the product.
    /// Returns the thread ID.
    pub async fn codex_thread(&mut self, cfg: &LaunchConfig) -> Result<String, String> {
        let params = ai_chatrooms::drivers::codex::protocol::thread_start_params(
            cfg,
            &ai_chatrooms::drivers::codex::protocol::McpIsolation::default(),
        )
        .map_err(|error| error.to_string())?;
        let result = self.request("thread/start", params).await?;
        result["thread"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "thread/start gave no thread ID".to_owned())
    }

    /// One `mcpServer/tool/call` of `members` on the bus of a thread, with
    /// no turn. `Ok(true)` when the result is not an error.
    pub async fn codex_members(&mut self, thread: &str) -> Result<bool, String> {
        let result = self
            .request(
                "mcpServer/tool/call",
                json!({ "threadId": thread, "server": SERVER_NAME, "tool": "members",
                    "arguments": {} }),
            )
            .await?;
        Ok(result["isError"] != json!(true))
    }
}

/// The state of the bus server and the count of other servers in an
/// `mcp_status` reply.
pub fn room_state(reply: &Value) -> (String, usize) {
    let servers = reply["mcpServers"].as_array().cloned().unwrap_or_default();
    let state = servers
        .iter()
        .find(|server| server["name"] == SERVER_NAME)
        .and_then(|server| server["status"].as_str())
        .unwrap_or("missing")
        .to_owned();
    let others = servers
        .iter()
        .filter(|server| server["name"] != SERVER_NAME)
        .count();
    (state, others)
}

/// A UUIDv4, as the Claude driver makes one.
pub fn new_v4() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).unwrap();
    uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .to_string()
}

/// Each process of the run: the leaders and their descendants. At the end,
/// each one must be gone.
#[derive(Default)]
pub struct Seen(std::sync::Mutex<Vec<ProcessIdentity>>);

impl Seen {
    pub fn note(&self, manager: &ProcessManager) {
        let mut seen = self.0.lock().unwrap();
        for child in manager.live_children() {
            for identity in
                std::iter::once(child.leader).chain(platform::descendants(&child.leader))
            {
                if !seen.contains(&identity) {
                    seen.push(identity);
                }
            }
        }
    }

    pub fn all(&self) -> Vec<ProcessIdentity> {
        self.0.lock().unwrap().clone()
    }
}

/// Stops each child of the manager when it drops, also on a panic (review
/// of PR #576, P3-3), as the drop of `live_common::Rig` does.
pub struct StopGuard(pub Arc<ProcessManager>);

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.0.stop_all_blocking(Duration::from_secs(3));
    }
}

/// One stamp: the size and the modification time.
pub type Stamp = Option<(u64, std::time::SystemTime)>;

/// The metadata of the folders and the state file of each CLI in the home
/// folder of the user (review of PR #576, P2-3). Only `stat`: the spike
/// never opens, lists or reads them. A change is information only, because
/// another CLI session of the user can run on the machine at the same time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderStamps(pub Vec<(&'static str, Stamp)>);

/// The paths of [`FolderStamps`] below the home folder, with their kind for
/// the results.
const STAMPED: &[(&str, &str)] = &[
    (".claude.json", "the state file of Claude Code"),
    (".claude", "the folder of Claude Code"),
    (".claude/projects", "the session folder of Claude Code"),
    (".codex", "the folder of Codex"),
    (".codex/sessions", "the session folder of Codex"),
];

impl FolderStamps {
    pub fn snapshot() -> Self {
        let home = crate::live_common::user_home();
        Self(
            STAMPED
                .iter()
                .map(|(path, kind)| {
                    let stamp = home
                        .as_ref()
                        .and_then(|home| std::fs::symlink_metadata(home.join(path)).ok())
                        .and_then(|meta| Some((meta.len(), meta.modified().ok()?)));
                    (*kind, stamp)
                })
                .collect(),
        )
    }

    /// The kinds whose size or time changed since `self`.
    pub fn changed(&self, now: &Self) -> Vec<&'static str> {
        self.0
            .iter()
            .zip(&now.0)
            .filter(|(before, after)| before.1 != after.1)
            .map(|(before, _)| before.0)
            .collect()
    }
}
