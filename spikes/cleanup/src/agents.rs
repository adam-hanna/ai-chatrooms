//! How the parent starts each kind of agent and brings it to the middle of a
//! turn that runs a shell command. The flags come from `docs/drivers.md`
//! (#3, #4, #5, #8, #9, #10).

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::ChildStdin,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

pub struct Opts {
    /// `standin`, `claude`, `claude-turn`, `codex-app` or `codex-exec`.
    pub kind: String,
    /// Start the agent and send no turn (`claude-idle`, `codex-app-idle`).
    /// This spends no turn.
    pub idle: bool,
    pub model: Option<String>,
    pub mcp_url: Option<String>,
    pub workdir: PathBuf,
    pub rundir: PathBuf,
    pub warmup: bool,
}

/// What to start, and the text that identifies the tool process in a command
/// line.
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub marker: &'static str,
}

const CLAUDE_MARKER: &str = "time.sleep(53)";
const CLAUDE_PROMPT: &str = "Run exactly this Bash command in the foreground and then reply with the word done: python3 -c \"import time; time.sleep(53)\"";
const CODEX_MARKER: &str = "sleep 59";
const CODEX_PROMPT: &str =
    "Run the shell command `sleep 59` one time. Then reply with the word done.";
const OK_PROMPT: &str = "Reply with the word ok.";

/// The stdio MCP server of the agent: the stdio proxy of `mcp-test-server`.
/// The shell starts `sleep 3611` first, as a helper process of the server
/// that does not read stdin. It shows what happens to a process of an MCP
/// server that does not exit when its stdin closes.
fn mcp_command(url: &str) -> Result<(String, Vec<String>)> {
    let bin = std::env::current_exe()?
        .parent()
        .context("directory of the binary")?
        .join("mcp-test-server");
    if !bin.exists() {
        bail!(
            "{} does not exist. Run `cargo build` in `spikes/` first.",
            bin.display()
        );
    }
    Ok((
        "/bin/sh".to_string(),
        vec![
            "-c".to_string(),
            "sleep 3611 & exec \"$0\" proxy \"$1\"".to_string(),
            bin.display().to_string(),
            url.to_string(),
        ],
    ))
}

fn program(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| default.into())
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

pub fn plan(o: &Opts) -> Result<Plan> {
    let cwd = Some(o.workdir.clone());
    match o.kind.as_str() {
        "standin" | "standin-eof" => Ok(Plan {
            program: std::env::current_exe()?,
            args: if o.kind == "standin" {
                strings(&["standin"])
            } else {
                strings(&["standin", "--exit-on-eof"])
            },
            cwd: None,
            marker: "",
        }),
        "claude" | "claude-turn" => {
            let model = o.model.as_deref().context("--model")?;
            let (command, args) = mcp_command(o.mcp_url.as_deref().context("--mcp-url")?)?;
            let config = o.rundir.join("mcp.json");
            std::fs::write(
                &config,
                json!({"mcpServers":{"bus":{"type":"stdio","command":command,"args":args}}})
                    .to_string(),
            )?;
            let mut a = strings(&["-p", "--output-format", "stream-json", "--verbose"]);
            if o.kind == "claude" {
                a.extend(strings(&["--input-format", "stream-json"]));
            }
            a.extend(strings(&["--strict-mcp-config", "--mcp-config"]));
            a.push(config.display().to_string());
            a.extend(strings(&["--model", model, "--effort", "low"]));
            a.extend(strings(&["--tools", "Bash", "--allowedTools"]));
            a.push("mcp__bus__echo,Bash(python3 *)".to_string());
            Ok(Plan {
                program: program("SPIKE_CLAUDE_BIN", "claude"),
                args: a,
                cwd,
                marker: CLAUDE_MARKER,
            })
        }
        "codex-app" => Ok(Plan {
            program: program("SPIKE_CODEX_BIN", "codex"),
            args: strings(&["app-server"]),
            cwd,
            marker: CODEX_MARKER,
        }),
        "codex-exec" => {
            let model = o.model.as_deref().context("--model")?;
            let (command, args) = mcp_command(o.mcp_url.as_deref().context("--mcp-url")?)?;
            let mut a = strings(&["exec", "--json", "-m", model]);
            a.extend(strings(&["-c", "model_reasoning_effort=\"low\""]));
            a.extend(strings(&["-s", "read-only", "--ignore-user-config"]));
            a.extend(strings(&["--disable", "apps", "-C"]));
            a.push(o.workdir.display().to_string());
            a.push("-c".into());
            a.push(format!("mcp_servers.bus.command={}", json!(command)));
            a.push("-c".into());
            a.push(format!("mcp_servers.bus.args={}", json!(args)));
            a.push("-".into());
            Ok(Plan {
                program: program("SPIKE_CODEX_BIN", "codex"),
                args: a,
                cwd,
                marker: CODEX_MARKER,
            })
        }
        other => bail!("unknown --child {other}"),
    }
}

fn send(stdin: &mut Option<ChildStdin>, line: &str) -> Result<()> {
    let s = stdin.as_mut().context("stdin is closed")?;
    s.write_all(line.as_bytes())?;
    s.write_all(b"\n")?;
    s.flush()?;
    Ok(())
}

fn cut(text: &str) -> String {
    text.chars().take(300).collect()
}

/// Read stdout lines until one contains `needle`.
fn wait_line(rx: &Receiver<String>, needle: &str, limit: Duration) -> Result<String> {
    let end = Instant::now() + limit;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) if line.contains(needle) => return Ok(line),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => bail!("no line with {needle} in {limit:?}"),
            Err(RecvTimeoutError::Disconnected) => bail!("the stdout of the agent closed"),
        }
    }
}

/// Read stdout lines until the tool process is alive (`found` returns true).
fn wait_busy(rx: &Receiver<String>, found: &dyn Fn() -> bool, ends: &[&str]) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(120);
    let mut last_check = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(line) => {
                if ends.iter().any(|m| line.contains(m)) {
                    bail!(
                        "the turn ended before the tool process started: {}",
                        cut(&line)
                    );
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("the stdout of the agent closed"),
        }
        if last_check.elapsed() >= Duration::from_millis(300) {
            last_check = Instant::now();
            if found() {
                return Ok(());
            }
        }
        if Instant::now() > end {
            bail!("no tool process in 120 s");
        }
    }
}

/// One request on `codex app-server`. Returns the `result`.
fn rpc(
    stdin: &mut Option<ChildStdin>,
    rx: &Receiver<String>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value> {
    send(
        stdin,
        &json!({"id": id, "method": method, "params": params}).to_string(),
    )?;
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let line = rx
            .recv_timeout(left)
            .map_err(|_| anyhow::anyhow!("no response to {method}"))?;
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["id"] == json!(id) && v.get("method").is_none() {
            if let Some(result) = v.get("result") {
                return Ok(result.clone());
            }
            bail!("{method} failed: {}", cut(&v["error"].to_string()));
        }
    }
}

fn claude_user(text: &str) -> String {
    json!({"type":"user","message":{"role":"user","content":text}}).to_string()
}

fn codex_input(text: &str) -> Value {
    json!([{"type":"text","text":text,"text_elements":[]}])
}

/// Bring the agent to the middle of a turn that runs a shell command.
/// Returns facts for the report.
pub fn drive(
    o: &Opts,
    stdin: &mut Option<ChildStdin>,
    rx: &Receiver<String>,
    found: &dyn Fn() -> bool,
) -> Result<Value> {
    let long = Duration::from_secs(120);
    match o.kind.as_str() {
        "standin" | "standin-eof" => {
            let line = rx
                .recv_timeout(Duration::from_secs(10))
                .context("the stand-in printed nothing")?;
            Ok(serde_json::from_str(&line)?)
        }
        "claude" => {
            let mut facts = json!({});
            if o.idle {
                std::thread::sleep(Duration::from_secs(3));
                return Ok(json!({"idle": true}));
            }
            if o.warmup {
                send(stdin, &claude_user(OK_PROMPT))?;
                let line = wait_line(rx, "\"type\":\"result\"", long)?;
                let v: Value = serde_json::from_str(&line)?;
                facts["warmup"] = json!({"subtype": v["subtype"], "is_error": v["is_error"], "result": v["result"]});
            }
            send(stdin, &claude_user(CLAUDE_PROMPT))?;
            wait_busy(rx, found, &["\"type\":\"result\""])?;
            Ok(facts)
        }
        "claude-turn" => {
            send(stdin, CLAUDE_PROMPT)?;
            stdin.take();
            wait_busy(rx, found, &["\"type\":\"result\""])?;
            Ok(json!({}))
        }
        "codex-app" => {
            let model = o.model.as_deref().context("--model")?;
            let (command, args) = mcp_command(o.mcp_url.as_deref().context("--mcp-url")?)?;
            rpc(
                stdin,
                rx,
                0,
                "initialize",
                json!({"clientInfo":{"name":"agent-rooms-spike","title":"Agent Rooms spike","version":"0.0.0"}}),
            )?;
            send(
                stdin,
                &json!({"method":"initialized","params":{}}).to_string(),
            )?;
            // MCP isolation of #9: disable each server of the user, and the
            // built-in `codex_apps` server.
            let config = rpc(stdin, rx, 1, "config/read", json!({"cwd": o.workdir}))?;
            let mut servers = json!({"bus": {"command": command, "args": args, "required": true}});
            let mut disabled = 0;
            if let Some(names) = config["config"]["mcp_servers"].as_object() {
                for name in names.keys() {
                    servers[name] = json!({"enabled": false});
                    disabled += 1;
                }
            }
            let started = rpc(
                stdin,
                rx,
                2,
                "thread/start",
                json!({
                    "cwd": o.workdir,
                    "sandbox": "read-only",
                    "approvalPolicy": "never",
                    "model": model,
                    "config": {
                        "features.apps": false,
                        "model_reasoning_effort": "low",
                        "mcp_servers": servers,
                    },
                }),
            )?;
            let thread = started["thread"]["id"]
                .as_str()
                .context("thread.id")?
                .to_string();
            let mut facts = json!({"user_mcp_servers_disabled": disabled});
            if o.idle {
                std::thread::sleep(Duration::from_secs(3));
                facts["idle"] = json!(true);
                return Ok(facts);
            }
            if o.warmup {
                rpc(
                    stdin,
                    rx,
                    3,
                    "turn/start",
                    json!({"threadId": thread, "input": codex_input(OK_PROMPT), "effort": "low"}),
                )?;
                let line = wait_line(rx, "\"turn/completed\"", long)?;
                let v: Value = serde_json::from_str(&line)?;
                facts["warmup"] = json!({"status": v["params"]["turn"]["status"]});
            }
            rpc(
                stdin,
                rx,
                4,
                "turn/start",
                json!({"threadId": thread, "input": codex_input(CODEX_PROMPT), "effort": "low"}),
            )?;
            wait_busy(rx, found, &["\"turn/completed\""])?;
            Ok(facts)
        }
        "codex-exec" => {
            send(stdin, CODEX_PROMPT)?;
            stdin.take();
            wait_busy(rx, found, &["\"turn.completed\"", "\"turn.failed\""])?;
            Ok(json!({}))
        }
        other => bail!("unknown --child {other}"),
    }
}

/// Make the throwaway working directory of a real agent: a new `git init`
/// directory outside this repository.
pub fn make_workdir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(dir)
        .status()
        .context("git init")?;
    if !status.success() {
        bail!("git init failed");
    }
    Ok(())
}
