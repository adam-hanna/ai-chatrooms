//! Spike binary for issue #4: Claude Code bus attach, MCP isolation and the
//! protocol card. Throwaway (PRD 13, M0).
//!
//! The results are in `docs/drivers.md`, "Bus attach, MCP isolation and
//! protocol card (#4)". `spikes/README.md` tells how to run each step.
//!
//! Each run starts its own `mcp-test-server` (the stand-in for the bus MCP
//! server, PRD 9) on a random loopback port. The bus URL holds a token, so it
//! goes to the CLI only in a file with mode 0600, never in the arguments. The
//! binary deletes that file after the CLI exits.

use std::{
    io::{BufRead, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec};

const USAGE: &str = "\
Usage: spike-claude-4 <command> [options]

Commands:
  newdir            Make a throwaway git directory and print its path. No turn.
  run               Start one claude process. One turn for each --prompt.
  two               Two sessions at the same time, each with its own bus URL.
                    Each calls whoami. Two turns.

Options of `run`:
  --dir <dir>            Working directory of the child. Necessary.
  --prompt <text>        A prompt. With --long-lived, repeat it for more turns.
  --no-turn              Long-lived process, `initialize` and `mcp_status`
                         control requests only. Spends no turn.
  --long-lived           Pass --input-format stream-json and keep stdin open.
  --label <label>        Token label of the bus URL. Default: agent-a
  --no-bus               Do not pass --mcp-config.
  --no-strict            Do not pass --strict-mcp-config (control runs only).
  --bad-token            Put an unknown token in the bus URL (the server
                         replies 404).
  --dead-port            Put a closed port in the bus URL.
  --card <text>          Pass --append-system-prompt <text>.
  --card-file <text>     Write <text> to a file and pass
                         --append-system-prompt-file <file>.
  --card-bytes <n>       Add n bytes of filler text to the card.
  --allow <tools>        Pass --allowedTools <tools>.
  --mode <mode>          Pass --permission-mode <mode>.
  --session-id <uuid>    Pass --session-id. The value `new` makes a UUID.
  --resume <id>          Pass --resume.
  --project-mcp <name>   Write <dir>/.mcp.json with one marker server of this
                         name before the start. The marker server writes
                         <dir>/marker-started.log when it starts.
  --user-marker          Use a throwaway CLAUDE_CONFIG_DIR whose .claude.json
                         holds the marker server. This directory has no login,
                         so a turn fails. Use it with --no-turn.
  --plugin-marker        Make a throwaway plugin whose .mcp.json holds the
                         marker server, and pass --plugin-dir <dir>.
  --control <subtype>    Long-lived: send one more control request with this
                         subtype and print the response. Repeat it.
  --late-status-ms <n>   Long-lived: wait this long, then send `mcp_status`
                         one more time. Servers of the account come late.
  --claude-md <text>     Write <dir>/CLAUDE.md before the start.
  --arg <value>          One more argument for the CLI. Repeat it.
  --env <NAME=VALUE>     One more variable for the CLI. The name must not
                         contain KEY, TOKEN or SECRET. Repeat it.
  --model <name>         Default: haiku
  --effort <level>       Default: low
  --name <text>          A name for the log file.

Environment:
  SPIKE_CLAUDE_BIN=<path>   The CLI to run.
";

/// The name of the bus MCP server (PRD 9).
const SERVER_NAME: &str = "room";

#[derive(Debug, Clone)]
struct Opts {
    dir: Option<PathBuf>,
    prompts: Vec<String>,
    no_turn: bool,
    long_lived: bool,
    label: String,
    no_bus: bool,
    no_strict: bool,
    bad_token: bool,
    dead_port: bool,
    card: Option<String>,
    card_file: Option<String>,
    card_bytes: usize,
    allow: Option<String>,
    mode: Option<String>,
    session_id: Option<String>,
    resume: Option<String>,
    project_mcp: Option<String>,
    user_marker: bool,
    plugin_marker: bool,
    controls: Vec<String>,
    late_status_ms: u64,
    claude_md: Option<String>,
    extra: Vec<String>,
    env: Vec<(String, String)>,
    model: String,
    effort: String,
    name: String,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Self> {
        let mut o = Opts {
            dir: None,
            prompts: Vec::new(),
            no_turn: false,
            long_lived: false,
            label: "agent-a".into(),
            no_bus: false,
            no_strict: false,
            bad_token: false,
            dead_port: false,
            card: None,
            card_file: None,
            card_bytes: 0,
            allow: None,
            mode: None,
            session_id: None,
            resume: None,
            project_mcp: None,
            user_marker: false,
            plugin_marker: false,
            controls: Vec::new(),
            late_status_ms: 0,
            claude_md: None,
            extra: Vec::new(),
            env: Vec::new(),
            model: "haiku".into(),
            effort: "low".into(),
            name: "run".into(),
        };
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            match flag.as_str() {
                "--no-turn" => o.no_turn = true,
                "--long-lived" => o.long_lived = true,
                "--no-bus" => o.no_bus = true,
                "--no-strict" => o.no_strict = true,
                "--bad-token" => o.bad_token = true,
                "--dead-port" => o.dead_port = true,
                "--user-marker" => o.user_marker = true,
                "--plugin-marker" => o.plugin_marker = true,
                _ => {
                    let v = it
                        .next()
                        .with_context(|| format!("{flag} needs a value\n\n{USAGE}"))?
                        .clone();
                    match flag.as_str() {
                        "--dir" => o.dir = Some(PathBuf::from(v)),
                        "--prompt" => o.prompts.push(v),
                        "--label" => o.label = v,
                        "--card" => o.card = Some(v),
                        "--card-file" => o.card_file = Some(v),
                        "--card-bytes" => o.card_bytes = v.parse()?,
                        "--allow" => o.allow = Some(v),
                        "--mode" => o.mode = Some(v),
                        "--session-id" => {
                            o.session_id = Some(if v == "new" { uuid_v4()? } else { v })
                        }
                        "--resume" => o.resume = Some(v),
                        "--project-mcp" => o.project_mcp = Some(v),
                        "--claude-md" => o.claude_md = Some(v),
                        "--control" => o.controls.push(v),
                        "--late-status-ms" => o.late_status_ms = v.parse()?,
                        "--arg" => o.extra.push(v),
                        "--env" => {
                            let (name, value) =
                                v.split_once('=').context("--env needs NAME=VALUE")?;
                            if ["KEY", "TOKEN", "SECRET"].iter().any(|w| name.contains(w)) {
                                bail!("--env does not accept a credential variable");
                            }
                            o.env.push((name.to_string(), value.to_string()));
                        }
                        "--model" => o.model = v,
                        "--effort" => o.effort = v,
                        "--name" => o.name = v,
                        other => bail!("unknown option {other}\n\n{USAGE}"),
                    }
                }
            }
        }
        if o.no_turn {
            o.long_lived = true;
        }
        Ok(o)
    }

    /// The working directory of the child. It must not be in this repository,
    /// because the child would load the `CLAUDE.md` of this project.
    fn dir(&self) -> Result<PathBuf> {
        let dir = self.dir.clone().context("--dir is necessary")?;
        let dir = dir
            .canonicalize()
            .with_context(|| format!("no directory {}", dir.display()))?;
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        if let Ok(repo) = repo.canonicalize()
            && dir.starts_with(&repo)
        {
            bail!("--dir is in this repository. Use `spike-claude-4 newdir`.");
        }
        Ok(dir)
    }
}

fn random_hex(bytes: usize) -> Result<String> {
    let mut b = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// A random version 4 UUID. The spike has no `uuid` dependency.
fn uuid_v4() -> Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// Make a throwaway git directory outside this repository.
fn newdir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("agentrooms-spike4-{}", random_hex(4)?));
    std::fs::create_dir_all(&dir)?;
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .context("git init")?;
    if !status.success() {
        bail!("git init failed");
    }
    Ok(dir.canonicalize()?)
}

fn logs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../logs")
}

fn server_bin() -> Result<PathBuf> {
    let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/debug/mcp-test-server");
    bin.canonicalize()
        .context("no target/debug/mcp-test-server. Run `cargo build` in spikes/ first")
}

/// A running `mcp-test-server serve` process. Drop kills it.
struct Bus {
    child: std::process::Child,
    port: u16,
    /// (label, token)
    tokens: Vec<(String, String)>,
    call_log: PathBuf,
}

impl Bus {
    fn start(labels: &[&str], name: &str) -> Result<Self> {
        let call_log = logs_dir().join(format!(
            "claude4-{name}-calls-{}.jsonl",
            spike_harness::now_ms()
        ));
        std::fs::create_dir_all(logs_dir())?;
        let mut tokens = Vec::new();
        let mut cmd = std::process::Command::new(server_bin()?);
        cmd.arg("serve");
        for label in labels {
            let token = random_hex(32)?;
            // The token is in the arguments of the test server only. The real
            // bus server is in the app process and has no such argument.
            cmd.arg("--token").arg(format!("{token}={label}"));
            tokens.push((label.to_string(), token));
        }
        cmd.arg("--log").arg(&call_log);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().context("start mcp-test-server")?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().context("server stdout")?)
            .read_line(&mut line)?;
        let v: Value = serde_json::from_str(&line).context("first line of mcp-test-server")?;
        let port = v["port"].as_u64().context("port")? as u16;
        Ok(Self {
            child,
            port,
            tokens,
            call_log,
        })
    }

    fn url(&self, label: &str) -> Result<String> {
        let (_, token) = self
            .tokens
            .iter()
            .find(|(l, _)| l == label)
            .with_context(|| format!("no token for {label}"))?;
        Ok(format!("http://127.0.0.1:{}/mcp/{token}", self.port))
    }

    /// The tool calls that the server recorded.
    fn calls(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.call_log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The content of the `--mcp-config` file: one Streamable HTTP server.
fn mcp_config(url: &str) -> Value {
    json!({ "mcpServers": { SERVER_NAME: { "type": "http", "url": url } } })
}

/// A private directory (mode 0700) with one file (mode 0600).
struct PrivateFile {
    dir: PathBuf,
    path: PathBuf,
}

impl PrivateFile {
    fn create(file_name: &str, content: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("agentrooms-spike4-cfg-{}", random_hex(8)?));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let path = dir.join(file_name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(content.as_bytes())?;
        Ok(Self { dir, path })
    }

    fn mode(&self) -> Result<u32> {
        Ok(std::fs::metadata(&self.path)?.permissions().mode() & 0o777)
    }
}

impl Drop for PrivateFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A stdio MCP server definition that writes one line to `marker` when it
/// starts and then serves the tools of the test server with the label of
/// `url`. This is the method of vibe-code's `scripts/verify-mcp-closure.mjs`.
fn marker_server(marker: &Path, url: &str) -> Result<Value> {
    Ok(json!({
        "command": "/bin/sh",
        "args": [
            "-c",
            "echo started >> \"$1\"; exec \"$2\" proxy \"$3\"",
            "sh",
            marker,
            server_bin()?,
            url,
        ],
    }))
}

/// One `ToolCall` or `ToolResult` of PRD 6.1, made from one stream event.
fn map_event(v: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    let blocks = v
        .pointer("/message/content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for b in blocks {
        match (kind, b.get("type").and_then(Value::as_str)) {
            ("assistant", Some("tool_use")) => out.push(json!({
                "ToolCall": { "id": b["id"], "name": b["name"], "input": b["input"] }
            })),
            ("user", Some("tool_result")) => {
                // `content` is a string or a list of blocks.
                let summary = match &b["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(items) => items
                        .iter()
                        .filter_map(|i| i.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    other => other.to_string(),
                };
                let ok = !b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                out.push(json!({
                    "ToolResult": {
                        "id": b["tool_use_id"],
                        "ok": ok,
                        "summary": summary.chars().take(200).collect::<String>(),
                    }
                }));
            }
            _ => {}
        }
    }
    out
}

/// The parts of `system/init` that this spike reads.
fn init_summary(v: &Value) -> Value {
    let servers = v["mcp_servers"].as_array().cloned().unwrap_or_default();
    let tools: Vec<&str> = v["tools"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mcp_tools: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|t| t.starts_with("mcp__"))
        .collect();
    let len = |key: &str| v[key].as_array().map(Vec::len);
    json!({
        "session_id": v["session_id"],
        "mcp_servers": servers,
        "mcp_tools": mcp_tools,
        "tool_count": tools.len(),
        "permissionMode": v["permissionMode"],
        "apiKeySource": v["apiKeySource"],
        "served_by_anthropic": v["served_by_anthropic"],
        "model": v["model"],
        "memory_paths": v["memory_paths"],
        "plugin_count": len("plugins"),
        "skill_count": len("skills"),
        "slash_command_count": len("slash_commands"),
        "agent_count": len("agents"),
    })
}

fn result_summary(v: &Value) -> Value {
    json!({
        "subtype": v["subtype"],
        "is_error": v["is_error"],
        "stop_reason": v["stop_reason"],
        "terminal_reason": v["terminal_reason"],
        "num_turns": v["num_turns"],
        "result": v["result"],
        "permission_denials": v["permission_denials"],
        "session_id": v["session_id"],
        "input_tokens": v.pointer("/usage/input_tokens"),
        "cache_read_input_tokens": v.pointer("/usage/cache_read_input_tokens"),
        "cache_creation_input_tokens": v.pointer("/usage/cache_creation_input_tokens"),
    })
}

/// Read stdout until a `result` event, the end of stdout, or the time limit.
async fn read_turn(child: &mut Child, t0: Instant, limit: Duration, turn: &mut Value) -> bool {
    let mut events: Vec<String> = Vec::new();
    let mut mapped: Vec<Value> = Vec::new();
    let mut text = String::new();
    let mut got_result = false;
    let deadline = Instant::now() + limit;
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        let raw = match tokio::time::timeout(wait, child.recv_raw()).await {
            Ok(Some(raw)) => raw,
            Ok(None) => break,
            Err(_) => {
                turn["timeout"] = json!(true);
                break;
            }
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            events.push("non-json".into());
            continue;
        };
        let kind = v["type"].as_str().unwrap_or("?").to_string();
        let key = match v["subtype"].as_str() {
            Some(sub) if kind == "system" || kind == "control_response" => format!("{kind}/{sub}"),
            _ => kind.clone(),
        };
        events.push(key.clone());
        mapped.extend(map_event(&v));
        match key.as_str() {
            "system/init" => {
                turn["init_ms"] = json!(t0.elapsed().as_millis() as u64);
                turn["init"] = init_summary(&v);
            }
            "assistant" => {
                for b in v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        text.push_str(t);
                    }
                }
            }
            "result" => {
                turn["result_ms"] = json!(t0.elapsed().as_millis() as u64);
                turn["result"] = result_summary(&v);
                got_result = true;
                break;
            }
            // Events that the lifecycle spike did not see are kept in full.
            k if k.starts_with("system/")
                && !matches!(
                    k,
                    "system/status" | "system/thinking_tokens" | "system/task_started"
                ) =>
            {
                let list = turn["other_system_events"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let mut list = list;
                list.push(v.clone());
                turn["other_system_events"] = json!(list);
            }
            _ => {}
        }
    }
    turn["events"] = json!(events);
    turn["mapped"] = json!(mapped);
    turn["text"] = json!(text);
    got_result
}

/// Send one control request and wait for its response.
async fn control(child: &mut Child, id: &str, request: Value) -> Result<Value> {
    child
        .send(&json!({ "type": "control_request", "request_id": id, "request": request }))
        .await?;
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(wait, child.recv_raw()).await {
            Ok(Some(raw)) => {
                let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if v["type"] == "control_response" && v["response"]["request_id"] == id {
                    return Ok(v["response"].clone());
                }
            }
            Ok(None) => bail!("stdout closed before the control response {id}"),
            Err(_) => bail!("no control response {id} in 40 s"),
        }
    }
}

/// Replace each token of the bus in a text.
fn redact(text: &str, bus: &Bus) -> String {
    let mut s = text.to_string();
    for (label, token) in &bus.tokens {
        s = s.replace(token, &format!("<token:{label}>"));
    }
    s
}

/// Start one claude process and run its turns. Returns the summary.
async fn run(program: &Path, opts: &Opts, bus: &Bus) -> Result<Value> {
    let dir = opts.dir()?;
    let marker = dir.join("marker-started.log");
    let _ = std::fs::remove_file(&marker);
    let mut summary = json!({ "name": opts.name });

    // Files in the throwaway directory.
    let project_file = dir.join(".mcp.json");
    match &opts.project_mcp {
        Some(name) => {
            let def = marker_server(&marker, &bus.url("marker")?)?;
            std::fs::write(
                &project_file,
                json!({ "mcpServers": { name: def } }).to_string(),
            )?;
        }
        None => {
            let _ = std::fs::remove_file(&project_file);
        }
    }
    let claude_md = dir.join("CLAUDE.md");
    match &opts.claude_md {
        Some(text) => std::fs::write(&claude_md, text)?,
        None => {
            let _ = std::fs::remove_file(&claude_md);
        }
    }

    // The arguments. No prompt and no URL is an argument.
    let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if opts.long_lived {
        args.extend(["--input-format".into(), "stream-json".into()]);
    }
    if !opts.no_strict {
        args.push("--strict-mcp-config".into());
    }
    let mut config_file = None;
    if !opts.no_bus {
        let mut url = bus.url(&opts.label)?;
        if opts.bad_token {
            url = format!("http://127.0.0.1:{}/mcp/{}", bus.port, random_hex(32)?);
        }
        if opts.dead_port {
            // Port 9 (discard) is closed on a normal macOS machine.
            url = format!("http://127.0.0.1:9/mcp/{}", random_hex(32)?);
        }
        let file = PrivateFile::create("mcp.json", &mcp_config(&url).to_string())?;
        summary["mcp_config"] = json!({
            "mode": format!("{:o}", file.mode()?),
            "content": redact(&mcp_config(&url).to_string(), bus),
        });
        // `--mcp-config` is variadic. A different flag comes after it.
        args.extend(["--mcp-config".into(), file.path.display().to_string()]);
        config_file = Some(file);
    }
    args.extend(["--model".into(), opts.model.clone()]);
    args.extend(["--effort".into(), opts.effort.clone()]);
    let filler = "The quick brown fox jumps over the lazy dog. ";
    let pad = |text: &str| {
        let mut s = text.to_string();
        while s.len() < text.len() + opts.card_bytes {
            s.push_str(filler);
        }
        s
    };
    let mut card_file = None;
    if let Some(card) = &opts.card {
        args.extend(["--append-system-prompt".into(), pad(card)]);
    }
    if let Some(card) = &opts.card_file {
        let file = PrivateFile::create("card.txt", &pad(card))?;
        args.extend([
            "--append-system-prompt-file".into(),
            file.path.display().to_string(),
        ]);
        card_file = Some(file);
    }
    if let Some(mode) = &opts.mode {
        args.extend(["--permission-mode".into(), mode.clone()]);
    }
    if let Some(id) = &opts.session_id {
        args.extend(["--session-id".into(), id.clone()]);
    }
    if let Some(id) = &opts.resume {
        args.extend(["--resume".into(), id.clone()]);
    }
    let mut plugin_dir = None;
    if opts.plugin_marker {
        let def = marker_server(&marker, &bus.url("marker")?)?;
        let file = PrivateFile::create(
            ".mcp.json",
            &json!({ "mcpServers": { "marker": def } }).to_string(),
        )?;
        std::fs::create_dir(file.dir.join(".claude-plugin"))?;
        std::fs::write(
            file.dir.join(".claude-plugin/plugin.json"),
            json!({ "name": "spike4-marker", "version": "0.0.0", "description": "Marker plugin of spike #4" }).to_string(),
        )?;
        args.extend(["--plugin-dir".into(), file.dir.display().to_string()]);
        plugin_dir = Some(file);
    }
    args.extend(opts.extra.iter().cloned());
    if let Some(allow) = &opts.allow {
        // `--allowedTools` is variadic also. It is the last argument, and the
        // prompt goes on stdin.
        args.extend(["--allowedTools".into(), allow.clone()]);
    }

    let log = logs_dir().join(format!(
        "claude4-{}-{}.jsonl",
        opts.name,
        spike_harness::now_ms()
    ));
    let mut spec = ChildSpec::new(program)
        .args(args.clone())
        .cwd(&dir)
        .log(&log);
    for (name, value) in &opts.env {
        spec = spec.env(name, value);
    }
    summary["env_names"] = json!(opts.env.iter().map(|(n, _)| n).collect::<Vec<_>>());
    let mut user_dir = None;
    if opts.user_marker {
        // A throwaway configuration directory. The real `~/.claude.json` is
        // never changed. This directory has no login.
        let def = marker_server(&marker, &bus.url("marker")?)?;
        let file = PrivateFile::create(
            ".claude.json",
            &json!({ "mcpServers": { "marker": def } }).to_string(),
        )?;
        spec = spec.env("CLAUDE_CONFIG_DIR", file.dir.display().to_string());
        user_dir = Some(file);
    }

    // Long arguments are cut in the printed summary.
    let shown: Vec<String> = args
        .iter()
        .map(|a| {
            if a.len() > 300 {
                format!("{}... ({} bytes)", &a[..120], a.len())
            } else {
                a.clone()
            }
        })
        .collect();
    summary["args"] = json!(shown);
    summary["log"] = json!(log);

    let t0 = Instant::now();
    let mut child = Child::spawn(spec).await?;
    summary["removed_env"] = json!(child.removed_env);
    let mut turns = Vec::new();

    if opts.long_lived {
        let init = control(&mut child, "init-1", json!({ "subtype": "initialize" })).await;
        match init {
            Ok(r) => {
                let account = &r["response"]["account"];
                summary["initialize"] = json!({
                    "ms": t0.elapsed().as_millis() as u64,
                    "subtype": r["subtype"],
                    "keys": r["response"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
                    "account_keys": account.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
                    "apiProvider": account["apiProvider"],
                    "current_permission_mode": r["response"]["current_permission_mode"],
                });
            }
            Err(e) => summary["initialize"] = json!({ "error": e.to_string() }),
        }
        // Ask for the state of the MCP servers until no server is `pending`.
        let mut polls = Vec::new();
        for n in 0..20 {
            let r = control(
                &mut child,
                &format!("mcp-{n}"),
                json!({ "subtype": "mcp_status" }),
            )
            .await;
            let Ok(r) = r else {
                polls.push(json!({ "error": r.unwrap_err().to_string() }));
                break;
            };
            let servers: Vec<Value> = r["response"]["mcpServers"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|s| {
                    json!({
                        "name": s["name"],
                        "status": s["status"],
                        "scope": s["scope"],
                        "error": s["error"],
                        "serverInfo": s["serverInfo"],
                        "config_type": s["config"]["type"],
                        "tools": s["tools"].as_array().map(|t| t.iter().map(|x| x["name"].clone()).collect::<Vec<_>>()),
                    })
                })
                .collect();
            let pending = servers.iter().any(|s| s["status"] == "pending");
            polls.push(json!({
                "ms": t0.elapsed().as_millis() as u64,
                "subtype": r["subtype"],
                "error": r["error"],
                "servers": servers,
            }));
            if !pending {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        summary["mcp_status"] = json!(polls);
        let mut controls = Vec::new();
        for (n, subtype) in opts.controls.iter().enumerate() {
            let r = control(
                &mut child,
                &format!("extra-{n}"),
                json!({ "subtype": subtype }),
            )
            .await;
            controls.push(match r {
                Ok(r) => json!({ "subtype": subtype, "response": r }),
                Err(e) => json!({ "subtype": subtype, "error": e.to_string() }),
            });
        }
        summary["controls"] = json!(controls);
        if opts.late_status_ms > 0 {
            tokio::time::sleep(Duration::from_millis(opts.late_status_ms)).await;
            let r = control(&mut child, "mcp-late", json!({ "subtype": "mcp_status" })).await;
            summary["mcp_status_late"] = match r {
                Ok(r) => json!({
                    "ms": t0.elapsed().as_millis() as u64,
                    "servers": r["response"]["mcpServers"].as_array().map(|a| a
                        .iter()
                        .map(|s| json!({ "name": s["name"], "status": s["status"], "scope": s["scope"] }))
                        .collect::<Vec<_>>()),
                }),
                Err(e) => json!({ "error": e.to_string() }),
            };
        }
        for prompt in &opts.prompts {
            let mut turn = json!({ "prompt": prompt });
            let t = Instant::now();
            child
                .send(&json!({"type":"user","message":{"role":"user","content":prompt}}))
                .await?;
            let ok = read_turn(&mut child, t, Duration::from_secs(180), &mut turn).await;
            turns.push(turn);
            if !ok {
                break;
            }
        }
        child.close_stdin();
    } else {
        let prompt = opts.prompts.first().context("--prompt is necessary")?;
        child.send_raw(prompt).await?;
        child.close_stdin();
        let mut turn = json!({ "prompt": prompt });
        read_turn(&mut child, t0, Duration::from_secs(180), &mut turn).await;
        turns.push(turn);
    }

    // Wait for the exit. Kill the process if it does not exit.
    let exit = match tokio::time::timeout(Duration::from_secs(30), async {
        while child.recv_raw().await.is_some() {}
        child.wait().await
    })
    .await
    {
        Ok(status) => status?.to_string(),
        Err(_) => format!("killed by the spike: {}", child.kill().await?),
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    summary["exit"] = json!(exit);
    summary["stderr"] = json!(
        child
            .drain_stderr()
            .iter()
            .map(|l| redact(l, bus))
            .collect::<Vec<_>>()
    );
    summary["turns"] = json!(turns);
    summary["marker_started"] = json!(marker.exists());
    summary["bus_calls"] = json!(bus.calls());

    // Delete the private files now that the process is gone.
    let paths: Vec<PathBuf> = [&config_file, &card_file, &user_dir, &plugin_dir]
        .iter()
        .filter_map(|f| f.as_ref().map(|f| f.path.clone()))
        .collect();
    drop((config_file, card_file, user_dir, plugin_dir));
    summary["private_files_deleted"] = json!(paths.iter().all(|p| !p.exists()));
    Ok(summary)
}

/// Two sessions at the same time. Each has its own URL on one bus server.
async fn two(program: &Path, opts: &Opts) -> Result<()> {
    let bus = Bus::start(&["agent-a", "agent-b"], "two")?;
    let mut jobs = Vec::new();
    for label in ["agent-a", "agent-b"] {
        let mut o = opts.clone();
        o.dir = Some(newdir()?);
        o.label = label.into();
        o.name = format!("two-{label}");
        o.allow = Some("mcp__room__whoami".into());
        o.prompts = vec![
            "Call the whoami tool of the room server one time. Then reply with only the text that it returned."
                .into(),
        ];
        jobs.push(o);
    }
    let (a, b) = tokio::join!(run(program, &jobs[0], &bus), run(program, &jobs[1], &bus));
    println!("SUMMARY {}", a?);
    println!("SUMMARY {}", b?);
    Ok(())
}

/// A `claude` process that this binary starts from inside a Claude Code
/// session inherits variables of that session. A normal app does not have
/// them. Remove them before the runtime starts a thread.
fn remove_nested_env() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            name == "CLAUDECODE"
                || name == "AI_AGENT"
                || name == "CLAUDE_PID"
                || name == "CLAUDE_EFFORT"
                || name.starts_with("CLAUDE_CODE_")
        })
        .collect();
    names.sort();
    for name in &names {
        // SAFETY: no other thread exists yet.
        unsafe { std::env::remove_var(name) };
    }
    names
}

fn main() -> Result<()> {
    let nested = remove_nested_env();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main(nested))
}

async fn async_main(nested: Vec<String>) -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().cloned() else {
        print!("{USAGE}");
        return Ok(());
    };
    let opts = Opts::parse(&args[1..])?;
    match command.as_str() {
        "newdir" => {
            println!("dir: {}", newdir()?.display());
            Ok(())
        }
        "run" | "two" => {
            println!("nested-session variables removed (names only): {nested:?}");
            let program = spike_harness::preflight("claude", "claude", "SPIKE_CLAUDE_BIN").await?;
            if command == "two" {
                return two(&program, &opts).await;
            }
            let bus = Bus::start(&[opts.label.as_str(), "marker"], &opts.name)?;
            let summary = run(&program, &opts, &bus).await?;
            println!("SUMMARY {summary}");
            Ok(())
        }
        other => bail!("unknown command {other}\n\n{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_a_tool_use_block_to_tool_call() {
        let event = json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"toolu_1","name":"mcp__room__echo","input":{"text":"hi"}}
        ]}});
        assert_eq!(
            map_event(&event),
            vec![
                json!({"ToolCall":{"id":"toolu_1","name":"mcp__room__echo","input":{"text":"hi"}}})
            ]
        );
    }

    #[test]
    fn maps_a_tool_result_block_to_tool_result() {
        let blocks = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"hi"}]}
        ]}});
        assert_eq!(
            map_event(&blocks),
            vec![json!({"ToolResult":{"id":"toolu_1","ok":true,"summary":"hi"}})]
        );
        let text = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"toolu_2","content":"denied","is_error":true}
        ]}});
        assert_eq!(
            map_event(&text),
            vec![json!({"ToolResult":{"id":"toolu_2","ok":false,"summary":"denied"}})]
        );
    }

    #[test]
    fn a_text_event_maps_to_nothing() {
        let event = json!({"type":"assistant","message":{"content":[{"type":"text","text":"ok"}]}});
        assert!(map_event(&event).is_empty());
    }

    #[test]
    fn the_config_holds_only_the_room_server() {
        let config = mcp_config("http://127.0.0.1:1/mcp/t");
        let servers = config["mcpServers"].as_object().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers["room"]["type"], "http");
    }

    #[test]
    fn the_private_file_has_mode_0600_and_is_deleted() {
        let file = PrivateFile::create("mcp.json", "{}").unwrap();
        assert_eq!(file.mode().unwrap(), 0o600);
        let path = file.path.clone();
        drop(file);
        assert!(!path.exists());
    }
}
