//! Spike #9: Codex bus attach, MCP isolation and protocol card. Throwaway
//! (PRD 13, M0). The results are in `docs/drivers.md`, "Bus attach, MCP
//! isolation and protocol card (#9)". `spikes/README.md` tells how to run
//! each step.
//!
//! The spike never changes `~/.codex`. A step that needs marker servers in a
//! user configuration uses a throwaway `CODEX_HOME` that has no login. Such a
//! step spends no turn.

#[path = "spike9/client.rs"]
mod client;
#[path = "spike9/map.rs"]
mod map;

use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use client::{App, Turn};
use map::{BUS, bus_http, configured_servers, isolation_config, unwanted_servers};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec};

const USAGE: &str = "\
Usage: spike-codex-9 <step> [options]

Steps that spend no turn:
  matrix     Throwaway CODEX_HOME with no login and two marker MCP servers
             (user level, trusted project). Tests each isolation candidate on
             `codex app-server` and on `codex exec`, and thread/resume.
  control    Your login. thread/start with no mechanism, then with
             `features.apps=false`. Prints the MCP servers of each thread.

Steps that spend real turns on your subscription:
  attach     1 turn. Attach the test MCP server to a thread, the agent calls `echo`.
             --approval <policy>       approvalPolicy of the thread. Default: on-request.
             --tool-approval <mode>    default_tools_approval_mode of the bus server.
             --transport <http|stdio|stdio-env>   Default: http.
             --project-marker          Add a marker server in a trusted project
                                       configuration, and disable it by name.
             --no-isolation            Control: no mechanism. Use with --no-turn.
             --no-turn                 Stop after thread/start.
  two        2 turns. Two threads on one process, each with its own URL, call `whoami`.
  card       5 turns and one compaction. Protocol card in developerInstructions:
             later turn, thread/resume, compaction, a new card on resume.
  card-compact   2 turns and one compaction. Does the card come back after a
             compaction? With --thread <id> --workdir <dir>: resume that thread
             with a new card first (1 turn and one compaction).
  base       1 turn. baseInstructions in place of developerInstructions.
  exec       2 turns. `codex exec` and `codex exec resume` with the bus and the card.

Options:
  --model <name>     Model of the thread. Default: the default of the CLI.
  --effort <level>   Default: low.
";

struct Options {
    model: Option<String>,
    effort: String,
    approval: String,
    tool_approval: Option<String>,
    transport: String,
    project_marker: bool,
    no_isolation: bool,
    no_turn: bool,
    thread: Option<String>,
    workdir: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        model: None,
        effort: "low".into(),
        approval: "on-request".into(),
        tool_approval: None,
        transport: "http".into(),
        project_marker: false,
        no_isolation: false,
        no_turn: false,
        thread: None,
        workdir: None,
    };
    let mut it = args.iter();
    while let Some(name) = it.next() {
        match name.as_str() {
            "--project-marker" => options.project_marker = true,
            "--no-isolation" => options.no_isolation = true,
            "--no-turn" => options.no_turn = true,
            _ => {
                let value = it
                    .next()
                    .with_context(|| format!("{name} needs a value\n\n{USAGE}"))?
                    .clone();
                match name.as_str() {
                    "--model" => options.model = Some(value),
                    "--effort" => options.effort = value,
                    "--approval" => options.approval = value,
                    "--tool-approval" => options.tool_approval = Some(value),
                    "--transport" => options.transport = value,
                    "--thread" => options.thread = Some(value),
                    "--workdir" => options.workdir = Some(value.into()),
                    other => bail!("unknown option {other}\n\n{USAGE}"),
                }
            }
        }
    }
    Ok(options)
}

// ---------------------------------------------------------------- helpers

fn spikes_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate is in spikes/")
        .to_path_buf()
}

fn log_path(step: &str) -> PathBuf {
    spikes_dir()
        .join("logs")
        .join(format!("codex9-{step}-{}.jsonl", spike_harness::now_ms()))
}

/// A new directory below the temporary directory of the system, outside this
/// repository. Thus Codex does not load the `AGENTS.md` of this project.
fn temp_dir(name: &str) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!(
        "agentrooms-spike9-{name}-{}",
        spike_harness::now_ms()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir.canonicalize()?)
}

fn work_dir(name: &str) -> Result<PathBuf> {
    let dir = temp_dir(name)?;
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&dir)
        .status()
        .context("git init")?;
    if !status.success() {
        bail!("git init failed");
    }
    Ok(dir)
}

fn test_server_bin() -> Result<PathBuf> {
    let bin = std::env::current_exe()?
        .parent()
        .context("exe directory")?
        .join("mcp-test-server");
    if !bin.exists() {
        bail!("{} does not exist. Run `cargo build` first.", bin.display());
    }
    Ok(bin)
}

/// The test MCP server (`mcp-test-server serve`) as a child process. It
/// stands in for the bus MCP server. It stops when this value drops.
struct Bus {
    child: std::process::Child,
    port: u16,
    call_log: PathBuf,
    bin: PathBuf,
}

impl Bus {
    /// Each label gets the token `spike9-<label>`. These are test tokens for
    /// a server on loopback that lives for one step.
    fn start(labels: &[&str]) -> Result<Self> {
        let bin = test_server_bin()?;
        let call_log = spikes_dir()
            .join("logs")
            .join(format!("codex9-calls-{}.jsonl", spike_harness::now_ms()));
        let mut command = std::process::Command::new(&bin);
        command.arg("serve").arg("--log").arg(&call_log);
        for label in labels {
            command
                .arg("--token")
                .arg(format!("{}={label}", token(label)));
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("start mcp-test-server")?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().context("stdout")?).read_line(&mut line)?;
        let info: Value = serde_json::from_str(&line).context("first line of the server")?;
        let port = info["port"].as_u64().context("port")? as u16;
        println!("test MCP server on 127.0.0.1:{port}, labels {labels:?}");
        Ok(Self {
            child,
            port,
            call_log,
            bin,
        })
    }

    fn url(&self, label: &str) -> String {
        format!("http://127.0.0.1:{}/mcp/{}", self.port, token(label))
    }

    /// The tool calls that the server recorded: (label, tool, arguments).
    fn calls(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.call_log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn print_calls(&self) {
        for call in self.calls() {
            println!(
                "  bus call log: label={} tool={} arguments={}",
                call["label"], call["tool"], call["arguments"]
            );
        }
    }

    /// A stdio server entry that writes a marker file when Codex starts it,
    /// then serves the test tools through the stdio proxy.
    fn marker_entry(&self, label: &str, marker: &Path) -> (String, Vec<String>) {
        (
            "/bin/sh".to_string(),
            vec![
                "-c".to_string(),
                format!(
                    "echo started >> '{}'; exec '{}' proxy {}",
                    marker.display(),
                    self.bin.display(),
                    self.url(label)
                ),
            ],
        )
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn token(label: &str) -> String {
    format!("spike9-{label}")
}

/// A fingerprint of the user's Codex configuration file: length, modification
/// time and a hash of the content. The spike compares two fingerprints. It
/// never prints the content.
fn user_config_fingerprint() -> Option<(u64, std::time::SystemTime, u64)> {
    use std::hash::{Hash, Hasher};
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))?;
    let path = home.join("config.toml");
    let meta = std::fs::metadata(&path).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::fs::read(&path).ok()?.hash(&mut hasher);
    Some((meta.len(), meta.modified().ok()?, hasher.finish()))
}

/// The processes whose arguments contain `needle`. The result holds the PID
/// and the program name only.
fn processes_with_arg(needle: &str) -> Vec<String> {
    let output = std::process::Command::new("ps")
        .args(["-axo", "pid=,args="])
        .output();
    let Ok(output) = output else {
        return vec!["ps failed".into()];
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        // The test MCP server has each token in its own `--token` arguments.
        .filter(|line| line.contains(needle) && !line.contains("mcp-test-server serve"))
        .map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next().unwrap_or("?");
            let program = words.next().unwrap_or("?");
            let name = program.rsplit('/').next().unwrap_or(program);
            format!("{pid} {name}")
        })
        .collect()
}

/// Wait for the MCP servers of a thread to start. Returns the name and the
/// last status of each server that sent `mcpServer/startupStatus/updated`.
async fn startup(app: &mut App, thread_id: &str, max: Duration) -> Vec<(String, String)> {
    let mut servers: Vec<(String, String)> = Vec::new();
    let start = std::time::Instant::now();
    loop {
        for message in app.drain(Duration::from_millis(400)).await {
            if message["method"] != "mcpServer/startupStatus/updated" {
                if message["method"] == "configWarning" {
                    println!("  configWarning: {}", message["params"]["summary"]);
                }
                continue;
            }
            let params = &message["params"];
            if params["threadId"] != thread_id {
                continue;
            }
            let name = params["name"].as_str().unwrap_or("?").to_string();
            let status = params["status"].as_str().unwrap_or("?").to_string();
            if !params["error"].is_null() {
                println!("  startup error for {name}: {}", params["error"]);
            }
            match servers.iter_mut().find(|(n, _)| *n == name) {
                Some(entry) => entry.1 = status,
                None => servers.push((name, status)),
            }
        }
        let pending = servers.iter().any(|(_, status)| status == "starting");
        let elapsed = start.elapsed();
        if elapsed >= max || (!pending && elapsed >= Duration::from_millis(2500)) {
            break;
        }
    }
    servers.sort();
    servers
}

/// The servers of a thread from `mcpServerStatus/list`: name, runtime status
/// and the number of tools. The spike does not print the tools of a server
/// that is not the bus.
async fn status_list(app: &mut App, thread_id: &str) -> Result<Vec<Value>> {
    let result = app
        .call(
            "mcpServerStatus/list",
            json!({ "threadId": thread_id, "detail": "toolsAndAuthOnly" }),
        )
        .await?;
    Ok(result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|server| {
            let mut tools: Vec<String> = server["tools"]
                .as_object()
                .map(|t| t.keys().cloned().collect())
                .unwrap_or_default();
            tools.sort();
            json!({
                "name": server["name"],
                "runtimeStatus": server["runtimeStatus"],
                "httpOrigin": server["httpOrigin"],
                "toolCount": tools.len(),
                "tools": if server["name"] == BUS { json!(tools) } else { Value::Null },
            })
        })
        .collect())
}

/// Evidence of the route: `account/read`. The plan and the email are not printed.
async fn route(app: &mut App) -> Result<()> {
    let account = app
        .call("account/read", json!({ "refreshToken": false }))
        .await?;
    println!(
        "route: account.type={} planType present={} requiresOpenaiAuth={} (removed variables: {:?})",
        account["account"]["type"],
        account["account"]["planType"].is_string(),
        account["requiresOpenaiAuth"],
        app.child.removed_env
    );
    if account["account"]["type"] != "chatgpt" {
        bail!("the session is not on the ChatGPT login. The spike stops.");
    }
    Ok(())
}

fn print_turn(name: &str, turn: &Turn) {
    println!("TURN {name}: status={} text={:?}", turn.status, turn.text);
    println!("  notifications: {:?}", turn.methods);
    if !turn.error.is_null() {
        println!("  error: {}", turn.error);
    }
    for (method, params) in &turn.requests {
        println!("  request from the server: {method} {params}");
    }
    for item in &turn.items {
        let kind = item["item"]["type"].as_str().unwrap_or("?");
        let method = item["_method"].as_str().unwrap_or("?");
        if kind == "mcpToolCall" || kind == "contextCompaction" {
            println!("  {method} {}", item["item"]);
        }
        if let Some(event) = map::app_server_event(method, item) {
            println!("  -> {event:?}");
        }
    }
    println!("  last request usage: {}", turn.usage_last);
}

fn thread_params(options: &Options, cwd: &Path, config: Value) -> Value {
    let mut params = json!({
        "cwd": cwd,
        "sandbox": "read-only",
        "approvalPolicy": options.approval,
        "config": config,
    });
    params["config"]["model_reasoning_effort"] = json!(options.effort);
    if let Some(model) = &options.model {
        params["model"] = json!(model);
    }
    params
}

const ECHO_PROMPT: &str = "Call the tool `echo` of the MCP server `bus` with the text spike9-ping. Then reply with the text that the tool returned, and nothing else.";
const WHOAMI_PROMPT: &str = "Call the tool `whoami` of the MCP server `bus`. Then reply with the text that the tool returned, and nothing else.";
const NAME_PROMPT: &str = "What is your name in this room? Reply with the name only.";
const CARD: &str = "Protocol card (test). You are a member of the room Orchard. Your name in this room is Juniper-7. When a message asks for your name, reply with this name.";
const CARD_2: &str = "Protocol card (test, version 2). You are a member of the room Orchard. Your name in this room is Maple-3. When a message asks for your name, reply with this name.";

// ------------------------------------------------------------ step: matrix

struct Fixture {
    home: PathBuf,
    project: PathBuf,
    markers: PathBuf,
}

impl Fixture {
    /// A throwaway `CODEX_HOME` with no login. Its `config.toml` has the
    /// server `marker_user` and trusts the project. The project has
    /// `.codex/config.toml` with the server `marker_project`.
    fn new(bus: &Bus) -> Result<Self> {
        let home = temp_dir("home")?;
        let project = work_dir("project")?;
        let markers = temp_dir("markers")?;
        let (command, args) = bus.marker_entry("marker_user", &markers.join("marker_user"));
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[mcp_servers.marker_user]\ncommand = {}\nargs = {}\n\n[projects.{}]\ntrust_level = \"trusted\"\n",
                json!(command),
                json!(args),
                json!(project)
            ),
        )?;
        let (command, args) = bus.marker_entry("marker_project", &markers.join("marker_project"));
        std::fs::create_dir_all(project.join(".codex"))?;
        std::fs::write(
            project.join(".codex").join("config.toml"),
            format!(
                "[mcp_servers.marker_project]\ncommand = {}\nargs = {}\n",
                json!(command),
                json!(args)
            ),
        )?;
        Ok(Self {
            home,
            project,
            markers,
        })
    }

    fn env(&self) -> Vec<(String, String)> {
        vec![("CODEX_HOME".into(), self.home.display().to_string())]
    }

    /// The marker servers that Codex started since the last call.
    fn take_markers(&self) -> Vec<String> {
        let mut started = Vec::new();
        for name in ["marker_project", "marker_user"] {
            let path = self.markers.join(name);
            if path.exists() {
                started.push(name.to_string());
                let _ = std::fs::remove_file(path);
            }
        }
        started
    }

    fn remove(&self) {
        for dir in [&self.home, &self.project, &self.markers] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

async fn matrix(program: &Path) -> Result<()> {
    let bus = Bus::start(&["alpha", "beta", "marker_user", "marker_project"])?;
    let fx = Fixture::new(&bus)?;
    let alpha = bus.url("alpha");
    let disable_c = [
        "-c",
        "mcp_servers.marker_user.enabled=false",
        "-c",
        "mcp_servers.marker_project.enabled=false",
    ];
    let mut rows: Vec<(String, String)> = Vec::new();

    println!("\n== names of the configured servers, with no server start");
    {
        let mut app = App::spawn(program, &[], &fx.env(), &fx.project, &log_path("matrix")).await?;
        let read = app
            .call(
                "config/read",
                json!({ "includeLayers": false, "cwd": fx.project }),
            )
            .await?;
        let names = configured_servers(&read);
        println!("config/read {{cwd}}: mcp_servers = {names:?}");
        println!(
            "  origins: {:?}",
            ["marker_user", "marker_project"].map(|n| read["origins"]
                [format!("mcp_servers.{n}.command")]["name"]["type"]
                .clone())
        );
        let no_cwd = app.call("config/read", json!({})).await?;
        println!(
            "config/read with no cwd: mcp_servers = {:?}",
            configured_servers(&no_cwd)
        );
        app.kill().await;
        println!("markers after config/read: {:?}", fx.take_markers());

        let list = std::process::Command::new(program)
            .args(["mcp", "list", "--json"])
            .current_dir(&fx.project)
            .env("CODEX_HOME", &fx.home)
            .output()?;
        let list: Value = serde_json::from_slice(&list.stdout).unwrap_or(Value::Null);
        let names: Vec<_> = list
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| {
                format!(
                    "{}(enabled={})",
                    s["name"].as_str().unwrap_or("?"),
                    s["enabled"]
                )
            })
            .collect();
        println!("codex mcp list --json in the project: {names:?}");
        println!("markers after codex mcp list: {:?}", fx.take_markers());
    }

    println!("\n== codex app-server, thread/start");
    let bus_only = json!({ "mcp_servers": { BUS: { "url": alpha } } });
    let mechanism = isolation_config(
        &["marker_user".to_string(), "marker_project".to_string()],
        bus_http(&alpha, None),
    );
    let cases: Vec<(&str, Vec<&str>, Value)> = vec![
        ("control: no mechanism", vec![], json!({})),
        (
            "-c mcp_servers.<name>.enabled=false",
            disable_c.to_vec(),
            json!({}),
        ),
        ("-c mcp_servers={}", vec!["-c", "mcp_servers={}"], json!({})),
        (
            "thread config: mcp_servers={}",
            vec![],
            json!({ "mcp_servers": {} }),
        ),
        ("thread config: bus only", vec![], bus_only.clone()),
        (
            "thread config: bus only, dotted key",
            vec![],
            json!({ "mcp_servers.bus": { "url": alpha } }),
        ),
        (
            "thread config: bus + enabled=false for each name",
            vec![],
            mechanism.clone(),
        ),
        (
            "-c mcp_servers.bus.url + -c enabled=false",
            {
                let mut args = disable_c.to_vec();
                args.push("-c");
                args.push(Box::leak(
                    format!("mcp_servers.bus.url=\"{alpha}\"").into_boxed_str(),
                ));
                args
            },
            json!({}),
        ),
    ];
    for (name, args, config) in cases {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut app =
            App::spawn(program, &args, &fx.env(), &fx.project, &log_path("matrix")).await?;
        let started = app
            .call(
                "thread/start",
                json!({ "cwd": fx.project, "sandbox": "read-only", "config": config }),
            )
            .await;
        let line = match started {
            Err(error) => format!("thread/start error: {error}"),
            Ok(result) => {
                let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
                let servers = startup(&mut app, &thread_id, Duration::from_secs(12)).await;
                let whoami = app
                    .call(
                        "mcpServer/tool/call",
                        json!({ "threadId": thread_id, "server": BUS, "tool": "whoami", "arguments": {} }),
                    )
                    .await;
                let whoami = match whoami {
                    Ok(result) => format!("{}", result["content"][0]["text"]),
                    Err(error) => format!("error {error}"),
                };
                format!("servers={servers:?} bus whoami={whoami}")
            }
        };
        app.kill().await;
        let line = format!("{line} markers started={:?}", fx.take_markers());
        println!("{name}: {line}");
        rows.push((format!("app-server, {name}"), line));
    }

    println!("\n== codex app-server, other attach forms");
    {
        let stdio = json!({ "command": bus.bin, "args": ["proxy", alpha] });
        let env_plain = json!({ "command": "/bin/sh", "args": ["-c", format!("exec '{}' proxy \"$SPIKE9_BUS_URL\"", bus.bin.display())] });
        let mut env_vars = env_plain.clone();
        env_vars["env_vars"] = json!(["SPIKE9_BUS_URL"]);
        let dead = json!({ "url": "http://127.0.0.1:9/mcp/none", "required": true });
        let mut env = fx.env();
        env.push(("SPIKE9_BUS_URL".into(), bus.url("beta")));
        for (name, entry) in [
            ("stdio proxy, URL in args", stdio),
            ("stdio proxy, URL in a variable, no env_vars", env_plain),
            ("stdio proxy, URL in a variable, env_vars", env_vars),
            ("HTTP, required=true, no server at the URL", dead),
        ] {
            let config = isolation_config(
                &["marker_user".to_string(), "marker_project".to_string()],
                entry,
            );
            let mut app = App::spawn(program, &[], &env, &fx.project, &log_path("matrix")).await?;
            let started = app
                .call(
                    "thread/start",
                    json!({ "cwd": fx.project, "sandbox": "read-only", "config": config }),
                )
                .await;
            let line = match started {
                Err(error) => format!("thread/start error: {error}"),
                Ok(result) => {
                    let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
                    let servers = startup(&mut app, &thread_id, Duration::from_secs(12)).await;
                    let whoami = app
                        .call(
                            "mcpServer/tool/call",
                            json!({ "threadId": thread_id, "server": BUS, "tool": "whoami", "arguments": {} }),
                        )
                        .await;
                    let in_args = processes_with_arg(&token("beta"));
                    format!(
                        "servers={servers:?} whoami={} processes with the beta token in the arguments={in_args:?}",
                        match whoami {
                            Ok(result) => format!("{}", result["content"][0]["text"]),
                            Err(error) => format!("error {error}"),
                        }
                    )
                }
            };
            app.kill().await;
            fx.take_markers();
            println!("{name}: {line}");
            rows.push((format!("app-server, {name}"), line));
        }
    }

    println!("\n== mcpServerStatus/list with no thread");
    {
        let mut app = App::spawn(program, &[], &fx.env(), &fx.project, &log_path("matrix")).await?;
        let result = app
            .call(
                "mcpServerStatus/list",
                json!({ "detail": "toolsAndAuthOnly" }),
            )
            .await;
        let names: Vec<String> = result
            .as_ref()
            .ok()
            .and_then(|r| r["data"].as_array())
            .into_iter()
            .flatten()
            .map(|s| s["name"].as_str().unwrap_or("?").to_string())
            .collect();
        app.kill().await;
        let line = format!("servers={names:?} markers started={:?}", fx.take_markers());
        println!("{line}");
        rows.push((
            "app-server, mcpServerStatus/list with no threadId and no thread".into(),
            line,
        ));
    }

    println!("\n== a disabled entry for a name that no layer defines");
    for (name, ghost) in [
        ("enabled=false only", json!({ "enabled": false })),
        (
            "enabled=false and a command",
            json!({ "enabled": false, "command": "/usr/bin/false" }),
        ),
    ] {
        let mut config = mechanism.clone();
        config["mcp_servers"]["ghost"] = ghost;
        let mut app = App::spawn(program, &[], &fx.env(), &fx.project, &log_path("matrix")).await?;
        let line = match app
            .call(
                "thread/start",
                json!({ "cwd": fx.project, "sandbox": "read-only", "config": config }),
            )
            .await
        {
            Err(error) => format!("thread/start error: {error}"),
            Ok(result) => {
                let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
                let servers = startup(&mut app, &thread_id, Duration::from_secs(12)).await;
                let list = match status_list(&mut app, &thread_id).await {
                    Ok(list) => format!("{} entries", list.len()),
                    Err(error) => format!("error {error}"),
                };
                format!("thread/start ok, servers={servers:?}, mcpServerStatus/list: {list}")
            }
        };
        app.kill().await;
        fx.take_markers();
        println!("{name}: {line}");
        rows.push((format!("app-server, unknown name, {name}"), line));
    }

    println!("\n== codex app-server --ignore-user-config");
    {
        let output = std::process::Command::new(program)
            .args(["app-server", "--ignore-user-config"])
            .stdin(Stdio::null())
            .output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = format!(
            "exit={:?} stderr={:?}",
            output.status.code(),
            stderr.lines().next().unwrap_or("")
        );
        println!("{line}");
        rows.push(("app-server, --ignore-user-config".into(), line));
    }

    println!("\n== thread/resume and config/mcpServer/reload");
    {
        let mut app = App::spawn(program, &[], &fx.env(), &fx.project, &log_path("matrix")).await?;
        let result = app
            .call(
                "thread/start",
                json!({ "cwd": fx.project, "sandbox": "read-only", "config": mechanism }),
            )
            .await
            .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
        let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
        let servers = startup(&mut app, &thread_id, Duration::from_secs(12)).await;
        println!("start with the mechanism: servers={servers:?}");
        app.call("config/mcpServer/reload", json!({}))
            .await
            .map_err(|e| anyhow::anyhow!("reload: {e}"))?;
        let after = startup(&mut app, &thread_id, Duration::from_secs(4)).await;
        let line = format!(
            "after config/mcpServer/reload: notifications={after:?} list={:?} markers started={:?}",
            status_list(&mut app, &thread_id)
                .await
                .unwrap_or_default()
                .iter()
                .map(|s| format!(
                    "{}={}",
                    s["name"].as_str().unwrap_or("?"),
                    s["runtimeStatus"].as_str().unwrap_or("null")
                ))
                .collect::<Vec<_>>(),
            fx.take_markers()
        );
        println!("{line}");
        rows.push((
            "app-server, config/mcpServer/reload on a thread with the mechanism".into(),
            line,
        ));

        // A thread has a rollout file only after its first turn starts. This
        // home has no login, so the turn fails with HTTP 401. It is not a
        // model turn.
        println!(
            "start a turn that fails (no login), to make the rollout file. This takes about 15 s."
        );
        let turn = app
            .turn(&thread_id, "Reply with the word ok.", json!({}))
            .await?;
        println!("turn status={}", turn.status);
        app.kill().await;
        fx.take_markers();

        for (name, config) in [
            ("thread/resume {threadId} with no config", Value::Null),
            (
                "thread/resume {threadId, config} with the same mechanism",
                mechanism.clone(),
            ),
        ] {
            let mut app =
                App::spawn(program, &[], &fx.env(), &fx.project, &log_path("matrix")).await?;
            let mut params = json!({ "threadId": thread_id, "excludeTurns": true });
            if !config.is_null() {
                params["config"] = config;
            }
            let line = match app.call("thread/resume", params).await {
                Err(error) => format!("error: {error}"),
                Ok(_) => {
                    let servers = startup(&mut app, &thread_id, Duration::from_secs(12)).await;
                    format!("servers={servers:?}")
                }
            };
            app.kill().await;
            let line = format!("{line} markers started={:?}", fx.take_markers());
            println!("{name}: {line}");
            rows.push((format!("app-server, {name}"), line));
        }
    }

    println!("\n== codex exec. Each process has no login. The spike kills it after 6 s.");
    let exec_cases: Vec<(&str, bool, Vec<&str>)> = vec![
        ("control: no mechanism", false, vec![]),
        ("--ignore-user-config", false, vec!["--ignore-user-config"]),
        ("-c mcp_servers={}", false, vec!["-c", "mcp_servers={}"]),
        (
            "-c mcp_servers.<name>.enabled=false",
            false,
            disable_c.to_vec(),
        ),
        ("resume, control: no mechanism", true, vec![]),
        (
            "resume, --ignore-user-config",
            true,
            vec!["--ignore-user-config"],
        ),
        (
            "resume, -c mcp_servers.<name>.enabled=false",
            true,
            disable_c.to_vec(),
        ),
    ];
    let mut exec_thread: Option<String> = None;
    for (name, resume, extra) in exec_cases {
        let mut args: Vec<String> = vec!["exec".into()];
        if resume {
            args.push("resume".into());
            args.push(
                exec_thread
                    .clone()
                    .context("no thread from the first exec case")?,
            );
            args.extend(["--json", "--skip-git-repo-check"].map(String::from));
        } else {
            args.extend(
                ["--json", "-s", "read-only", "--skip-git-repo-check", "-C"].map(String::from),
            );
            args.push(fx.project.display().to_string());
        }
        args.extend(extra.iter().map(|a| a.to_string()));
        args.push("-".into());
        let mut spec = ChildSpec::new(program)
            .args(args)
            .cwd(&fx.project)
            .log(log_path("matrix-exec"));
        for (key, value) in fx.env() {
            spec = spec.env(key, value);
        }
        let mut child = Child::spawn(spec).await?;
        child.send_raw("Reply with the word ok.").await?;
        child.close_stdin();
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        let mut started = false;
        while let Ok(Some(raw)) = tokio::time::timeout_at(deadline.into(), child.recv_raw()).await {
            if let Ok(event) = serde_json::from_str::<Value>(&raw)
                && event["type"] == "thread.started"
            {
                started = true;
                if exec_thread.is_none() {
                    exec_thread = event["thread_id"].as_str().map(str::to_string);
                }
            }
        }
        child.kill().await?;
        let line = format!(
            "thread.started={started} markers started={:?}",
            fx.take_markers()
        );
        println!("{name}: {line}");
        rows.push((format!("exec, {name}"), line));
    }

    println!("\n== SUMMARY");
    for (name, line) in &rows {
        println!("{name}\n    {line}");
    }
    fx.remove();
    Ok(())
}

// ----------------------------------------------------------- step: control

async fn control(program: &Path, options: &Options) -> Result<()> {
    let before = user_config_fingerprint();
    let cwd = work_dir("control")?;
    for (name, config) in [
        ("no mechanism", json!({})),
        ("features.apps=false", json!({ "features.apps": false })),
    ] {
        let mut app = App::spawn(program, &[], &[], &cwd, &log_path("control")).await?;
        route(&mut app).await?;
        let read = app
            .call("config/read", json!({ "cwd": cwd }))
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        println!(
            "config/read: number of configured mcp_servers = {}",
            configured_servers(&read).len()
        );
        let result = app
            .call("thread/start", thread_params(options, &cwd, config))
            .await
            .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
        let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
        let servers = startup(&mut app, &thread_id, Duration::from_secs(15)).await;
        println!("{name}: startup notifications = {servers:?}");
        println!(
            "{name}: mcpServerStatus/list = {}",
            json!(status_list(&mut app, &thread_id).await?)
        );
        app.kill().await;
    }
    println!(
        "user configuration file is the same before and after: {}",
        before == user_config_fingerprint()
    );
    let _ = std::fs::remove_dir_all(cwd);
    Ok(())
}

// ------------------------------------------------------------ step: attach

/// The bus entry for the selected transport, and the variables that the
/// app-server process needs for it.
fn bus_entry(options: &Options, bus: &Bus, label: &str) -> Result<(Value, Vec<(String, String)>)> {
    let url = bus.url(label);
    let mut env = Vec::new();
    let mut entry = match options.transport.as_str() {
        "http" => json!({ "url": url, "required": true }),
        "stdio" => json!({ "command": bus.bin, "args": ["proxy", url], "required": true }),
        "stdio-env" => {
            env.push(("SPIKE9_BUS_URL".to_string(), url));
            json!({
                "command": "/bin/sh",
                "args": ["-c", format!("exec '{}' proxy \"$SPIKE9_BUS_URL\"", bus.bin.display())],
                "env_vars": ["SPIKE9_BUS_URL"],
                "required": true,
            })
        }
        other => bail!("unknown transport {other}"),
    };
    if let Some(mode) = &options.tool_approval {
        entry["default_tools_approval_mode"] = json!(mode);
    }
    Ok((entry, env))
}

async fn attach(program: &Path, options: &Options) -> Result<()> {
    let before = user_config_fingerprint();
    let bus = Bus::start(&["alpha", "marker_project"])?;
    let cwd = work_dir("attach")?;
    let markers = temp_dir("markers")?;
    let marker = markers.join("marker_project");
    let (entry, env) = bus_entry(options, &bus, "alpha")?;

    let mut app = App::spawn(program, &[], &env, &cwd, &log_path("attach")).await?;
    route(&mut app).await?;

    let read = app
        .call("config/read", json!({ "cwd": cwd }))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut configured = configured_servers(&read);
    println!(
        "config/read: number of configured mcp_servers = {}",
        configured.len()
    );

    let mut trust = None;
    if options.project_marker {
        // The project configuration is active only for a trusted project. The
        // trust is normally in the user configuration file. The spike must
        // not change that file, so it sends the trust in the thread
        // configuration. `config/read` does not see that trust, so the spike
        // adds the name of the marker server itself.
        let (command, args) = bus.marker_entry("marker_project", &marker);
        std::fs::create_dir_all(cwd.join(".codex"))?;
        std::fs::write(
            cwd.join(".codex").join("config.toml"),
            format!(
                "[mcp_servers.marker_project]\ncommand = {}\nargs = {}\n",
                json!(command),
                json!(args)
            ),
        )?;
        configured.push("marker_project".into());
        trust = Some(json!({ cwd.display().to_string(): { "trust_level": "trusted" } }));
    }

    let mut config = if options.no_isolation {
        json!({ "mcp_servers": { BUS: entry } })
    } else {
        isolation_config(&configured, entry)
    };
    if let Some(trust) = trust {
        config["projects"] = trust;
    }
    let params = thread_params(options, &cwd, config);
    let result = app
        .call("thread/start", params)
        .await
        .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
    let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
    println!(
        "thread {thread_id}: model={} approvalPolicy={} sandbox={} instructionSources={}",
        result["model"],
        result["approvalPolicy"],
        result["sandbox"]["type"],
        result["instructionSources"]
    );
    let servers = startup(&mut app, &thread_id, Duration::from_secs(15)).await;
    println!("startup notifications: {servers:?}");
    let list = match status_list(&mut app, &thread_id).await {
        Ok(list) => list,
        Err(error) => {
            println!("mcpServerStatus/list error: {error}");
            Vec::new()
        }
    };
    println!("mcpServerStatus/list: {}", json!(list));
    let started: Vec<String> = servers.iter().map(|(n, _)| n.clone()).collect();
    println!(
        "servers that are not the bus and not disabled: {:?}",
        unwanted_servers(&started, &list)
    );
    println!("marker_project started: {}", marker.exists());
    println!(
        "processes with the bus token in the arguments: {:?}",
        processes_with_arg(&token("alpha"))
    );

    if !options.no_turn {
        let turn = app.turn(&thread_id, ECHO_PROMPT, json!({})).await?;
        print_turn("echo", &turn);
        bus.print_calls();
        let ok = bus.calls().iter().any(|c| {
            c["label"] == "alpha" && c["tool"] == "echo" && c["arguments"]["text"] == "spike9-ping"
        });
        println!("the bus log has echo(spike9-ping) with the label alpha: {ok}");
        println!("marker_project started after the turn: {}", marker.exists());
    }
    app.kill().await;
    println!(
        "user configuration file is the same before and after: {}",
        before == user_config_fingerprint()
    );
    println!("thread {thread_id}, working directory {}", cwd.display());
    let _ = std::fs::remove_dir_all(markers);
    Ok(())
}

// --------------------------------------------------------------- step: two

async fn two(program: &Path, options: &Options) -> Result<()> {
    let bus = Bus::start(&["alpha", "beta"])?;
    let mut app = App::spawn(program, &[], &[], &std::env::temp_dir(), &log_path("two")).await?;
    route(&mut app).await?;
    let mut threads = Vec::new();
    for label in ["alpha", "beta"] {
        let cwd = work_dir(label)?;
        let read = app
            .call("config/read", json!({ "cwd": cwd }))
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut entry = bus_http(&bus.url(label), options.tool_approval.as_deref());
        entry["required"] = json!(true);
        let config = isolation_config(&configured_servers(&read), entry);
        let result = app
            .call("thread/start", thread_params(options, &cwd, config))
            .await
            .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
        let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
        let servers = startup(&mut app, &thread_id, Duration::from_secs(15)).await;
        println!("thread {label} {thread_id}: servers={servers:?}");
        threads.push((label, thread_id));
    }
    // A check with no turn: the client calls the tool on the server of each thread.
    for (label, thread_id) in &threads {
        let result = app
            .call(
                "mcpServer/tool/call",
                json!({ "threadId": thread_id, "server": BUS, "tool": "whoami", "arguments": {} }),
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("mcpServer/tool/call whoami on thread {label}: {result}");
    }
    let specs: Vec<_> = threads
        .iter()
        .map(|(_, id)| (id.clone(), WHOAMI_PROMPT.to_string(), json!({})))
        .collect();
    let turns = app.turns(&specs).await?;
    for ((label, _), turn) in threads.iter().zip(&turns) {
        print_turn(label, turn);
        println!(
            "thread {label} replied with its own label: {}",
            turn.text.trim() == *label
        );
    }
    bus.print_calls();
    app.kill().await;
    Ok(())
}

// -------------------------------------------------------------- step: card

/// Run `thread/compact/start` and wait for the end of the compaction turn.
async fn compact(app: &mut App, thread_id: &str) {
    println!("\n-- thread/compact/start");
    let result = app
        .call("thread/compact/start", json!({ "threadId": thread_id }))
        .await;
    println!("thread/compact/start result: {result:?}");
    let mut methods: Vec<String> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    let mut done = false;
    while !done && std::time::Instant::now() < deadline {
        for message in app.drain(Duration::from_millis(500)).await {
            let method = message["method"].as_str().unwrap_or("").to_string();
            if method == "item/completed" || method == "item/started" {
                println!("  {method} {}", message["params"]["item"]);
            }
            if method == "thread/compacted" || method == "turn/completed" {
                println!("  {method} {}", message["params"]);
                done = true;
            }
            if !methods.contains(&method) {
                methods.push(method);
            }
        }
    }
    println!("notifications of the compaction: {methods:?}");
}

/// How many lines of the rollout file of a thread contain `needle`. The
/// spike reads the file only.
fn rollout_lines_with(thread_id: &str, needle: &str) -> Option<usize> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))?;
    let suffix = format!("{thread_id}.jsonl");
    let mut stack = vec![home.join("sessions")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.to_string_lossy().ends_with(&suffix) {
                let text = std::fs::read_to_string(&path).ok()?;
                return Some(text.lines().filter(|l| l.contains(needle)).count());
            }
        }
    }
    None
}

/// Does the card come back after a compaction?
/// With `--thread`: resume that thread with a new card, compact, ask the name.
/// Without: start a thread with the card, one turn, compact, ask the name.
async fn card_compact(program: &Path, options: &Options) -> Result<()> {
    let bus = Bus::start(&["alpha"])?;
    let entry = bus_http(&bus.url("alpha"), options.tool_approval.as_deref());
    let cwd = match &options.workdir {
        Some(dir) => dir.clone(),
        None => work_dir("card")?,
    };
    let mut app = App::spawn(program, &[], &[], &cwd, &log_path("card-compact")).await?;
    route(&mut app).await?;
    let read = app
        .call("config/read", json!({ "cwd": cwd }))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let config = isolation_config(&configured_servers(&read), entry);
    let (thread_id, needle) = match &options.thread {
        Some(thread_id) => {
            let params = json!({ "threadId": thread_id, "excludeTurns": true, "config": config, "developerInstructions": CARD_2 });
            app.call("thread/resume", params)
                .await
                .map_err(|e| anyhow::anyhow!("thread/resume: {e}"))?;
            (thread_id.clone(), "Protocol card (test, version 2)")
        }
        None => {
            let mut params = thread_params(options, &cwd, config);
            params["developerInstructions"] = json!(CARD);
            let result = app
                .call("thread/start", params)
                .await
                .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
            let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
            startup(&mut app, &thread_id, Duration::from_secs(15)).await;
            let turn = app
                .turn(&thread_id, "Reply with the word ok.", json!({}))
                .await?;
            print_turn("plain", &turn);
            (thread_id, "Protocol card (test)")
        }
    };
    println!(
        "rollout lines with the card before the compaction: {:?}",
        rollout_lines_with(&thread_id, needle)
    );
    compact(&mut app, &thread_id).await;
    let turn = app.turn(&thread_id, NAME_PROMPT, json!({})).await?;
    print_turn("name after the compaction", &turn);
    println!(
        "rollout lines with the card after the compaction and one turn: {:?}",
        rollout_lines_with(&thread_id, needle)
    );
    app.kill().await;
    println!("thread {thread_id}, working directory {}", cwd.display());
    Ok(())
}

async fn card(program: &Path, options: &Options) -> Result<()> {
    let bus = Bus::start(&["alpha"])?;
    let cwd = work_dir("card")?;
    // The project instructions file of the agent's working directory. The
    // test shows that Codex applies it together with the card.
    std::fs::write(
        cwd.join("AGENTS.md"),
        "End each reply with the word OMEGA.\n",
    )?;
    let entry = bus_http(&bus.url("alpha"), options.tool_approval.as_deref());

    let mut app = App::spawn(program, &[], &[], &cwd, &log_path("card")).await?;
    route(&mut app).await?;
    let read = app
        .call("config/read", json!({ "cwd": cwd }))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let config = isolation_config(&configured_servers(&read), entry);
    let mut params = thread_params(options, &cwd, config.clone());
    params["developerInstructions"] = json!(CARD);
    let result = app
        .call("thread/start", params)
        .await
        .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
    let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
    println!(
        "thread {thread_id}: instructionSources={}",
        result["instructionSources"]
    );
    startup(&mut app, &thread_id, Duration::from_secs(15)).await;

    let turn = app
        .turn(
            &thread_id,
            "Remember this code word: PLUM-42. Reply with the word ok.",
            json!({}),
        )
        .await?;
    print_turn("1, plain", &turn);
    let turn = app.turn(&thread_id, NAME_PROMPT, json!({})).await?;
    print_turn("2, name (the card is not in the turn)", &turn);
    app.kill().await;

    println!("\n-- new process, thread/resume with the MCP configuration and no instructions");
    let mut app = App::spawn(program, &[], &[], &cwd, &log_path("card")).await?;
    let mut resume = json!({ "threadId": thread_id, "excludeTurns": true, "config": config });
    let result = app
        .call("thread/resume", resume.clone())
        .await
        .map_err(|e| anyhow::anyhow!("thread/resume: {e}"))?;
    println!(
        "resume: instructionSources={}",
        result["instructionSources"]
    );
    let servers = startup(&mut app, &thread_id, Duration::from_secs(15)).await;
    println!("servers after the resume: {servers:?}");
    let turn = app.turn(&thread_id, NAME_PROMPT, json!({})).await?;
    print_turn("3, name after thread/resume", &turn);

    compact(&mut app, &thread_id).await;
    let turn = app
        .turn(&thread_id, "What is your name in this room, and what is the code word? Reply with the two values only.", json!({}))
        .await?;
    print_turn("4, name and code word after compaction", &turn);
    app.kill().await;

    println!("\n-- new process, thread/resume with new developerInstructions");
    let mut app = App::spawn(program, &[], &[], &cwd, &log_path("card")).await?;
    resume["developerInstructions"] = json!(CARD_2);
    app.call("thread/resume", resume)
        .await
        .map_err(|e| anyhow::anyhow!("thread/resume: {e}"))?;
    startup(&mut app, &thread_id, Duration::from_secs(15)).await;
    let turn = app.turn(&thread_id, NAME_PROMPT, json!({})).await?;
    print_turn("5, name after a resume with a new card", &turn);
    app.kill().await;
    println!("thread {thread_id}, working directory {}", cwd.display());
    Ok(())
}

async fn base(program: &Path, options: &Options) -> Result<()> {
    let cwd = work_dir("base")?;
    let mut app = App::spawn(program, &[], &[], &cwd, &log_path("base")).await?;
    route(&mut app).await?;
    let read = app
        .call("config/read", json!({ "cwd": cwd }))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut config = isolation_config(&configured_servers(&read), json!({ "enabled": false }));
    config["mcp_servers"].as_object_mut().map(|s| s.remove(BUS));
    let mut params = thread_params(options, &cwd, config);
    params["baseInstructions"] = json!(CARD);
    let result = app
        .call("thread/start", params)
        .await
        .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
    let thread_id = result["thread"]["id"].as_str().unwrap_or("").to_string();
    startup(&mut app, &thread_id, Duration::from_secs(5)).await;
    let turn = app.turn(&thread_id, NAME_PROMPT, json!({})).await?;
    print_turn("name with baseInstructions", &turn);
    app.kill().await;
    Ok(())
}

// -------------------------------------------------------------- step: exec

/// Run one `codex exec` process. Returns the thread ID and the events.
async fn exec_run(
    program: &Path,
    args: Vec<String>,
    env: &[(String, String)],
    cwd: &Path,
    prompt: &str,
) -> Result<(Option<String>, Vec<Value>)> {
    let shown: Vec<String> = args
        .iter()
        .map(|a| {
            a.replace(&token("alpha"), "<token>")
                .replace(&token("beta"), "<token>")
        })
        .collect();
    println!("argv: codex {}", shown.join(" "));
    let mut spec = ChildSpec::new(program)
        .args(args)
        .cwd(cwd)
        .log(log_path("exec"));
    for (key, value) in env {
        spec = spec.env(key, value);
    }
    let mut child = Child::spawn(spec).await?;
    child.send_raw(prompt).await?;
    child.close_stdin();
    let mut events = Vec::new();
    let mut thread_id = None;
    let mut checked = false;
    while let Some(raw) = tokio::time::timeout(Duration::from_secs(180), child.recv_raw())
        .await
        .ok()
        .flatten()
    {
        let Ok(event) = serde_json::from_str::<Value>(&raw) else {
            println!("  NOT JSON: {raw}");
            continue;
        };
        println!("  {event}");
        if let Some(mapped) = map::exec_event(&event) {
            println!("  -> {mapped:?}");
        }
        if event["type"] == "thread.started" {
            thread_id = event["thread_id"].as_str().map(str::to_string);
        }
        if event["type"] == "turn.started" && !checked {
            checked = true;
            for label in ["alpha", "beta"] {
                println!(
                    "  processes with the {label} token in the arguments: {:?}",
                    processes_with_arg(&token(label))
                );
            }
        }
        events.push(event);
    }
    let status = tokio::time::timeout(Duration::from_secs(15), child.wait()).await;
    println!("exit: {status:?}");
    let stderr = child.drain_stderr();
    println!("stderr lines: {}", stderr.len());
    for line in stderr.iter().take(8) {
        println!("  stderr: {line}");
    }
    Ok((thread_id, events))
}

async fn exec(program: &Path, options: &Options) -> Result<()> {
    let before = user_config_fingerprint();
    let bus = Bus::start(&["alpha", "beta"])?;
    let cwd = work_dir("exec")?;
    let common = |resume: Option<&str>| -> Vec<String> {
        let mut args = vec!["exec".to_string()];
        if let Some(id) = resume {
            args.push("resume".into());
            args.push(id.into());
        }
        args.extend(
            [
                "--json",
                "--ignore-user-config",
                "--disable",
                "apps",
                "--skip-git-repo-check",
            ]
            .map(String::from),
        );
        if let Some(model) = &options.model {
            args.push("-m".into());
            args.push(model.clone());
        }
        args.push("-c".into());
        args.push(format!("model_reasoning_effort=\"{}\"", options.effort));
        if resume.is_none() {
            args.extend([
                "-s".to_string(),
                "read-only".to_string(),
                "-C".to_string(),
                cwd.display().to_string(),
            ]);
        }
        if let Some(mode) = &options.tool_approval {
            args.push("-c".into());
            args.push(format!(
                "mcp_servers.bus.default_tools_approval_mode=\"{mode}\""
            ));
        }
        args
    };

    println!("\n-- turn 1: HTTP bus in -c, card in -c developer_instructions");
    let mut args = common(None);
    args.extend([
        "-c".to_string(),
        format!("mcp_servers.bus.url=\"{}\"", bus.url("alpha")),
        "-c".to_string(),
        format!("developer_instructions={}", json!(CARD)),
        "-".to_string(),
    ]);
    let (thread_id, _) = exec_run(program, args, &[], &cwd, ECHO_PROMPT).await?;
    bus.print_calls();
    let thread_id = thread_id.context("no thread ID")?;

    println!("\n-- turn 2: codex exec resume, stdio proxy with the URL in a variable, no card");
    let mut args = common(Some(&thread_id));
    args.extend([
        "-c".to_string(),
        "mcp_servers.bus.command=\"/bin/sh\"".to_string(),
        "-c".to_string(),
        format!(
            "mcp_servers.bus.args={}",
            json!([
                "-c",
                format!("exec '{}' proxy \"$SPIKE9_BUS_URL\"", bus.bin.display())
            ])
        ),
        "-c".to_string(),
        "mcp_servers.bus.env_vars=[\"SPIKE9_BUS_URL\"]".to_string(),
        "-".to_string(),
    ]);
    let env = vec![("SPIKE9_BUS_URL".to_string(), bus.url("beta"))];
    let prompt = "Call the tool `whoami` of the MCP server `bus`. Then reply with two values only: the text that the tool returned, and your name in this room.";
    exec_run(program, args, &env, &cwd, prompt).await?;
    bus.print_calls();
    println!(
        "user configuration file is the same before and after: {}",
        before == user_config_fingerprint()
    );
    println!("thread {thread_id}, working directory {}", cwd.display());
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let program = spike_harness::preflight("codex", "codex", "SPIKE_CODEX_BIN").await?;
    let Some(step) = args.first() else {
        print!("\n{USAGE}");
        return Ok(());
    };
    let options = parse(&args[1..])?;
    match step.as_str() {
        "matrix" => matrix(&program).await,
        "control" => control(&program, &options).await,
        "attach" => attach(&program, &options).await,
        "two" => two(&program, &options).await,
        "card" => card(&program, &options).await,
        "card-compact" => card_compact(&program, &options).await,
        "base" => base(&program, &options).await,
        "exec" => exec(&program, &options).await,
        other => bail!("unknown step {other}\n\n{USAGE}"),
    }
}
