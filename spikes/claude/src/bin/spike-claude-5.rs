//! Spike binary for issue #5: Claude Code turn control. Throwaway (PRD 13, M0).
//!
//! It tests interrupt, steer, and model and effort on the claude CLI. The
//! results are in `docs/drivers.md`, "Turn control (#5)". The README tells how
//! to run each step.
//!
//! Each step except `init` and `bad-effort` spends real turns on the
//! subscription login.

use std::{
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec};

const USAGE: &str = "\
Usage: spike-claude-5 <step> [options]

Steps that spend no turn:
  init               Send the `initialize` and `get_settings` control requests.
  bad-effort         Start the CLI with an effort level that does not exist.

Steps that spend real turns (subscription login):
  interrupt-control  Long-lived process. Interrupt --runs turns with the
                     `interrupt` control request, then run one more turn.
  interrupt-sigint   Send SIGINT to a process in a turn. Then resume.
  interrupt-queued   Interrupt a turn while a second user message waits.
  steer              Send a second user message while a turn runs.
  model-effort       Start with a model and an effort, then change them live.
  slash-model        `/model` and `/effort` as prompts on a new process.
  resume-model       One process per turn: resume with a different model.

Options:
  --runs <n>         interrupt-control, interrupt-sigint. Default: 1
  --during <what>    Where the interrupt comes: slow (the MCP tool `slow`),
                     bash (a Python sleep), text (streamed text). Default:
                     slow. interrupt-control accepts a list (`text,bash`) and
                     uses one item for each run.
  --per-turn         interrupt-sigint: one process per turn (prompt on stdin,
                     then EOF). Default: a long-lived process.
  --cases <list>     interrupt-queued: plain, cancel_queued, send_now.
                     Default: all three.
  --no-resume        interrupt-sigint: do not resume the last session.
  --cancel-queued    interrupt-control: send `cancel_queued:true`.
  --priority <p>     steer: now, next or later. Default: no `priority` field.
  --model <name>     Default: haiku
  --effort <level>   Default: low
  --model2 <name>    model-effort, resume-model: the second model. Default: sonnet
  --effort2 <level>  model-effort, resume-model: the second effort. Default: medium

Environment:
  SPIKE_CLAUDE_BIN=<path>      The CLI to run.
";

// ---------------------------------------------------------------------------
// Small helpers

/// Variables that a parent Claude Code session puts in the environment. A
/// normal app does not have them. This binary removes them before it starts a
/// thread, so each child starts without them.
fn nested_env_names() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            name == "CLAUDECODE"
                || name == "AI_AGENT"
                || name == "CLAUDE_PID"
                || name == "CLAUDE_EFFORT"
                || name.starts_with("CLAUDE_CODE_")
        })
        .collect()
}

fn random_hex(bytes: usize) -> Result<String> {
    let mut b = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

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
    let dir = std::env::temp_dir().join(format!("agentrooms-spike5-{}", random_hex(4)?));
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

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let head: String = text.chars().take(max).collect();
        format!("{head}...")
    }
}

/// Is the process alive? A zombie is not alive.
fn alive(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map(|o| {
            let stat = String::from_utf8_lossy(&o.stdout);
            let stat = stat.trim();
            !stat.is_empty() && !stat.starts_with('Z')
        })
        .unwrap_or(false)
}

/// The processes whose command line matches `pattern` (`pgrep -fl`).
fn pgrep(pattern: &str) -> Vec<String> {
    std::process::Command::new("pgrep")
        .args(["-fl", pattern])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn pkill(pattern: &str) {
    let _ = std::process::Command::new("pkill")
        .args(["-f", pattern])
        .status();
}

// ---------------------------------------------------------------------------
// The test MCP server

/// A running `mcp-test-server serve` process and the MCP configuration file
/// for the CLI. The file has mode 0600 because it holds the token.
struct Bus {
    _server: Child,
    config: PathBuf,
    cfg_dir: PathBuf,
}

impl Bus {
    async fn start() -> Result<Self> {
        let exe = std::env::current_exe()?;
        let server = exe
            .parent()
            .context("exe directory")?
            .join("mcp-test-server");
        if !server.exists() {
            bail!(
                "no {}. Run `cargo build` in spikes/ first.",
                server.display()
            );
        }
        let token = random_hex(32)?;
        let log = logs_dir().join(format!(
            "claude5-mcp-calls-{}.jsonl",
            spike_harness::now_ms()
        ));
        let mut child = Child::spawn(ChildSpec::new(&server).args([
            "serve".to_string(),
            "--token".to_string(),
            format!("{token}=agent"),
            "--log".to_string(),
            log.display().to_string(),
        ]))
        .await?;
        let line = child
            .recv_timeout(Duration::from_secs(10))
            .await
            .context("the MCP server printed nothing")?;
        let v: Value = serde_json::from_str(&line.raw())?;
        let url = v
            .pointer("/urls/agent")
            .and_then(Value::as_str)
            .context("no URL from the MCP server")?
            .to_string();

        let cfg_dir =
            std::env::temp_dir().join(format!("agentrooms-spike5-cfg-{}", random_hex(4)?));
        std::fs::create_dir_all(&cfg_dir)?;
        let config = cfg_dir.join("mcp.json");
        std::fs::write(
            &config,
            json!({"mcpServers":{"bus":{"type":"http","url":url}}}).to_string(),
        )?;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            _server: child,
            config,
            cfg_dir,
        })
    }
}

impl Bus {
    /// Is the MCP server process alive? Another program on the machine can
    /// kill it, and the `slow` tool then fails immediately.
    fn server_alive(&self) -> bool {
        self._server.pid().is_some_and(alive)
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cfg_dir);
    }
}

// ---------------------------------------------------------------------------
// One CLI process

struct Sess {
    child: Child,
    pid: u32,
    t0: Instant,
    next_request: u32,
    eof: bool,
    text_deltas: usize,
}

/// The arguments for the CLI. The prompt is never an argument.
fn argv(bus: &Bus, long_lived: bool, model: &str, effort: &str, more: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--strict-mcp-config",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if long_lived {
        a.extend(["--input-format".into(), "stream-json".into()]);
    }
    a.extend(["--mcp-config".into(), bus.config.display().to_string()]);
    a.extend(["--tools".into(), "Bash".into()]);
    a.extend([
        "--allowedTools".into(),
        "mcp__bus__slow,mcp__bus__echo,Bash(python3 *)".into(),
    ]);
    if !model.is_empty() {
        a.extend(["--model".into(), model.into()]);
    }
    if !effort.is_empty() {
        a.extend(["--effort".into(), effort.into()]);
    }
    a.extend(more.iter().map(|s| s.to_string()));
    a
}

impl Sess {
    async fn start(program: &Path, name: &str, dir: &Path, args: Vec<String>) -> Result<Self> {
        let log = logs_dir().join(format!("claude5-{name}-{}.jsonl", spike_harness::now_ms()));
        let child = Child::spawn(
            ChildSpec::new(program)
                .args(args.clone())
                .cwd(dir)
                .log(&log),
        )
        .await?;
        let pid = child.pid().unwrap_or(0);
        println!("--- start {name}");
        // The MCP configuration path is in a throwaway directory. It holds no
        // personal data, but the line is long, so print the flags only.
        println!("argv: claude {}", args.join(" "));
        println!("cwd: {}", dir.display());
        println!("pid: {pid}");
        println!("log: {}", log.display());
        Ok(Self {
            child,
            pid,
            t0: Instant::now(),
            next_request: 0,
            eof: false,
            text_deltas: 0,
        })
    }

    fn ms(&self) -> u128 {
        self.t0.elapsed().as_millis()
    }

    /// Write one user message line. `extra` is an object whose members go on
    /// the top level of the line (`uuid`, `priority`).
    async fn user(&mut self, text: &str, extra: Value) -> Result<()> {
        let mut line = json!({"type":"user","message":{"role":"user","content":text}});
        if let (Some(line), Some(extra)) = (line.as_object_mut(), extra.as_object()) {
            for (k, v) in extra {
                line.insert(k.clone(), v.clone());
            }
        }
        println!("[{:>6}] >>> {line}", self.ms());
        self.child.send(&line).await
    }

    /// Write one control request line. Returns the request ID.
    async fn control(&mut self, request: Value) -> Result<String> {
        self.next_request += 1;
        let id = format!("spike5-{}", self.next_request);
        let line = json!({"type":"control_request","request_id":id,"request":request});
        println!("[{:>6}] >>> {line}", self.ms());
        self.child.send(&line).await?;
        Ok(id)
    }

    fn signal(&self, signal: &str) {
        println!("[{:>6}] >>> signal {signal} to pid {}", self.ms(), self.pid);
        let _ = std::process::Command::new("kill")
            .args([&format!("-{signal}"), &self.pid.to_string()])
            .status();
    }

    /// The next stdout event, or `None` after `timeout` or at EOF.
    async fn next(&mut self, timeout: Duration) -> Option<Value> {
        let raw = match tokio::time::timeout(timeout, self.child.recv_raw()).await {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                if !self.eof {
                    println!("[{:>6}] <<< EOF on stdout", self.ms());
                }
                self.eof = true;
                return None;
            }
            Err(_) => return None,
        };
        let v: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(_) => {
                println!("[{:>6}] <<< TEXT {}", self.ms(), cut(&raw, 300));
                return Some(Value::Null);
            }
        };
        self.trace(&v, &raw);
        Some(v)
    }

    /// Print one short line for an event. The raw line is in the log file.
    fn trace(&mut self, v: &Value, raw: &str) {
        let t = v.get("type").and_then(Value::as_str).unwrap_or("?");
        let sub = v.get("subtype").and_then(Value::as_str).unwrap_or("");
        let ms = self.ms();
        match (t, sub) {
            ("stream_event", _) => {
                if v.pointer("/event/delta/type").and_then(Value::as_str) == Some("text_delta") {
                    self.text_deltas += 1;
                    if self.text_deltas == 1 {
                        println!("[{ms:>6}] <<< stream_event: first text_delta");
                    }
                }
            }
            ("system", "init") => println!(
                "[{ms:>6}] <<< system/init model={} effort={} per_turn_effort_active={} socket={} capabilities={}",
                v["model"],
                v["effort"],
                v["per_turn_effort_active"],
                v.get("messaging_socket_path").is_some(),
                v["capabilities"],
            ),
            ("assistant", _) => {
                let blocks: Vec<String> = v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|b| match b["type"].as_str() {
                        Some("text") => {
                            format!("text({})", cut(b["text"].as_str().unwrap_or(""), 80))
                        }
                        Some("tool_use") => format!("tool_use({} {})", b["name"], b["input"]),
                        other => other.unwrap_or("?").to_string(),
                    })
                    .collect();
                println!(
                    "[{ms:>6}] <<< assistant model={} {}",
                    v["message"]["model"],
                    blocks.join(" ")
                );
            }
            ("result", _) => {
                let models: Vec<&String> = v["modelUsage"]
                    .as_object()
                    .map(|m| m.keys().collect())
                    .unwrap_or_default();
                println!(
                    "[{ms:>6}] <<< result subtype={} is_error={} stop_reason={} terminal_reason={} num_turns={} queued_turn_count={} duration_ms={} modelUsage={models:?} result={}",
                    v["subtype"],
                    v["is_error"],
                    v["stop_reason"],
                    v["terminal_reason"],
                    v["num_turns"],
                    v["queued_turn_count"],
                    v["duration_ms"],
                    cut(&v["result"].to_string(), 160),
                );
            }
            ("control_response", _) => {
                // The reply to `initialize` holds the account. Do not print it.
                let mut copy = v.clone();
                if let Some(account) = copy.pointer_mut("/response/response/account")
                    && let Some(account) = account.as_object_mut()
                {
                    for (_, value) in account.iter_mut() {
                        *value = json!("<removed>");
                    }
                }
                println!("[{ms:>6}] <<< {}", cut(&copy.to_string(), 700));
            }
            _ => println!("[{ms:>6}] <<< {}", cut(raw, 420)),
        }
    }

    /// Read events until `stop` returns true. Returns the events, and `true`
    /// when `stop` matched (`false` at the timeout or at EOF).
    async fn until(
        &mut self,
        timeout: Duration,
        mut stop: impl FnMut(&Value) -> bool,
    ) -> (Vec<Value>, bool) {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return (seen, false);
            }
            match self.next(left).await {
                Some(v) => {
                    let hit = stop(&v);
                    seen.push(v);
                    if hit {
                        return (seen, true);
                    }
                }
                None if self.eof => return (seen, false),
                None => return (seen, false),
            }
        }
    }

    /// Send a control request and wait for its reply.
    async fn control_reply(&mut self, request: Value) -> Result<Option<Value>> {
        let id = self.control(request).await?;
        let (seen, hit) = self
            .until(Duration::from_secs(15), |v| is_control_response(v, &id))
            .await;
        Ok(if hit { seen.last().cloned() } else { None })
    }

    /// Close stdin and wait for the exit. Kill the process if it stays.
    async fn finish(mut self) -> Result<()> {
        self.child.close_stdin();
        let t = Instant::now();
        self.until(Duration::from_secs(15), |_| false).await;
        if self.eof {
            let status = self.child.wait().await?;
            println!(
                "exit after stdin close: {status} ({} ms)",
                t.elapsed().as_millis()
            );
        } else {
            let status = self.child.kill().await?;
            println!("the process stayed. Killed: {status}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let stderr = self.child.drain_stderr();
        if !stderr.is_empty() {
            println!("stderr: {stderr:?}");
        }
        Ok(())
    }
}

fn is_result(v: &Value) -> bool {
    v["type"] == "result"
}

fn is_control_response(v: &Value, id: &str) -> bool {
    v["type"] == "control_response" && v["response"]["request_id"] == id
}

fn has_tool_use(v: &Value) -> bool {
    v["type"] == "assistant"
        && v.pointer("/message/content")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|b| b["type"] == "tool_use"))
}

fn is_text_delta(v: &Value) -> bool {
    v.pointer("/event/delta/type").and_then(Value::as_str) == Some("text_delta")
}

/// The fields of a `result` event that show how the turn ended.
fn result_fields(v: &Value) -> Value {
    json!({
        "subtype": v["subtype"], "is_error": v["is_error"],
        "stop_reason": v["stop_reason"], "terminal_reason": v["terminal_reason"],
        "num_turns": v["num_turns"], "result": cut(&v["result"].to_string(), 120),
    })
}

/// The models that a turn used: from `assistant` events and from `modelUsage`.
fn models_of(events: &[Value]) -> Value {
    let mut init = Vec::new();
    let mut assistant: Vec<String> = Vec::new();
    let mut usage: Vec<String> = Vec::new();
    for v in events {
        if v["type"] == "system" && v["subtype"] == "init" {
            init.push(v["model"].clone());
        }
        if v["type"] == "assistant"
            && let Some(m) = v["message"]["model"].as_str()
            && !assistant.iter().any(|x| x == m)
        {
            assistant.push(m.to_string());
        }
        if is_result(v)
            && let Some(m) = v["modelUsage"].as_object()
        {
            usage = m.keys().cloned().collect();
        }
    }
    json!({"init_model": init, "assistant_model": assistant, "modelUsage_keys": usage})
}

// ---------------------------------------------------------------------------
// Options

#[derive(Debug, Clone)]
struct Opts {
    runs: usize,
    during: String,
    per_turn: bool,
    cancel_queued: bool,
    no_resume: bool,
    cases: String,
    priority: Option<String>,
    model: String,
    effort: String,
    model2: String,
    effort2: String,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Self> {
        let mut o = Opts {
            runs: 1,
            during: "slow".into(),
            per_turn: false,
            cancel_queued: false,
            no_resume: false,
            cases: "plain,cancel_queued,send_now".into(),
            priority: None,
            model: "haiku".into(),
            effort: "low".into(),
            model2: "sonnet".into(),
            effort2: "medium".into(),
        };
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            match flag.as_str() {
                "--per-turn" => o.per_turn = true,
                "--cancel-queued" => o.cancel_queued = true,
                "--no-resume" => o.no_resume = true,
                _ => {
                    let v = it
                        .next()
                        .with_context(|| format!("{flag} needs a value\n\n{USAGE}"))?
                        .clone();
                    match flag.as_str() {
                        "--runs" => o.runs = v.parse()?,
                        "--during" => o.during = v,
                        "--cases" => o.cases = v,
                        "--priority" => o.priority = Some(v),
                        "--model" => o.model = v,
                        "--effort" => o.effort = v,
                        "--model2" => o.model2 = v,
                        "--effort2" => o.effort2 = v,
                        other => bail!("unknown option {other}\n\n{USAGE}"),
                    }
                }
            }
        }
        Ok(o)
    }
}

/// The prompt of a long turn, and the pattern that finds a tool child.
fn long_prompt(during: &str) -> Result<(&'static str, Option<&'static str>)> {
    Ok(match during {
        "slow" => (
            "Call the tool mcp__bus__slow with seconds=25. Then reply with the word done.",
            None,
        ),
        "bash" => (
            "Run exactly this Bash command in the foreground and then reply with the word done: python3 -c \"import time; time.sleep(51)\"",
            Some("time.sleep.51"),
        ),
        "text" => (
            "Write a story of 700 words about a lighthouse. Do not call a tool.",
            None,
        ),
        other => bail!("unknown --during {other}"),
    })
}

/// Read events until the long turn is in the state where the interrupt must
/// come: a tool runs, or text streams. Returns `false` if the turn ended.
async fn wait_busy(s: &mut Sess, during: &str) -> bool {
    let mut deltas = 0;
    let (_, hit) = s
        .until(Duration::from_secs(60), |v| {
            if is_result(v) {
                return true;
            }
            if during == "text" {
                if is_text_delta(v) {
                    deltas += 1;
                }
                deltas >= 4
            } else {
                has_tool_use(v)
            }
        })
        .await;
    hit
}

// ---------------------------------------------------------------------------
// Steps

/// `initialize` and `get_settings`. No turn.
async fn step_init(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let mut s = Sess::start(
        program,
        "init",
        &dir,
        argv(bus, true, &o.model, &o.effort, &[]),
    )
    .await?;
    if let Some(reply) = s.control_reply(json!({"subtype":"initialize"})).await? {
        let r = &reply["response"]["response"];
        println!(
            "initialize reply keys: {:?}",
            r.as_object().map(|m| m.keys().collect::<Vec<_>>())
        );
        println!(
            "account keys: {:?}",
            r["account"]
                .as_object()
                .map(|m| m.keys().collect::<Vec<_>>())
        );
        for m in r["models"].as_array().into_iter().flatten() {
            println!(
                "model value={} resolvedModel={} displayName={} supportsEffort={} supportedEffortLevels={}",
                m["value"],
                m["resolvedModel"],
                m["displayName"],
                m["supportsEffort"],
                m["supportedEffortLevels"]
            );
        }
    }
    if let Some(reply) = s.control_reply(json!({"subtype":"get_settings"})).await? {
        println!(
            "get_settings applied: {}",
            reply["response"]["response"]["applied"]
        );
    }
    s.finish().await
}

/// An effort level that does not exist. No turn is expected.
async fn step_bad_effort(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let mut s = Sess::start(
        program,
        "bad-effort",
        &dir,
        argv(bus, true, &o.model, "bogus", &[]),
    )
    .await?;
    let reply = s.control_reply(json!({"subtype":"get_settings"})).await?;
    if let Some(reply) = reply {
        println!(
            "get_settings applied: {}",
            reply["response"]["response"]["applied"]
        );
    }
    s.finish().await
}

/// Interrupt `runs` turns on one long-lived process with the control request.
async fn step_interrupt_control(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let kinds: Vec<&str> = o.during.split(',').collect();
    let mut s = Sess::start(
        program,
        &format!("interrupt-control-{}", o.during.replace(',', "-")),
        &dir,
        argv(bus, true, &o.model, &o.effort, &[]),
    )
    .await?;
    let mut rows = Vec::new();
    for run in 1..=o.runs {
        let during = kinds[(run - 1) % kinds.len()];
        let (prompt, child_pattern) = long_prompt(during)?;
        println!("=== run {run} ({during})");
        s.user(prompt, json!({})).await?;
        if !wait_busy(&mut s, during).await {
            println!("the turn did not get busy");
            break;
        }
        // Text streams fast, so the interrupt comes immediately. A tool gets
        // time to start.
        if during != "text" {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        let children_before = child_pattern.map(pgrep).unwrap_or_default();
        let mut request = json!({"subtype":"interrupt"});
        if o.cancel_queued {
            request["cancel_queued"] = json!(true);
        }
        let t = Instant::now();
        let id = s.control(request).await?;
        let (mut reply_ms, mut result_ms) = (None, None);
        let mut result = Value::Null;
        let mut reply = Value::Null;
        s.until(Duration::from_secs(30), |v| {
            if is_control_response(v, &id) {
                reply_ms = Some(t.elapsed().as_millis() as u64);
                reply = v["response"].clone();
            }
            if is_result(v) {
                result_ms = Some(t.elapsed().as_millis() as u64);
                result = result_fields(v);
            }
            reply_ms.is_some() && result_ms.is_some()
        })
        .await;
        // Events that come after the result.
        let (after, _) = s.until(Duration::from_millis(1500), |_| false).await;
        let children_after = child_pattern.map(pgrep).unwrap_or_default();
        let row = json!({
            "run": run, "during": during, "reply_ms": reply_ms, "result_ms": result_ms, "reply": reply,
            "result": result, "events_after_result": after.len(), "alive": alive(s.pid),
            "tool_children_before": children_before,
            "tool_children_after": children_after,
        });
        println!("ROW {row}");
        rows.push(row);
        if let Some(p) = child_pattern {
            pkill(p);
        }
        if s.eof {
            break;
        }
    }
    if !s.eof {
        println!("=== the turn after the interrupts");
        s.user("Do not call a tool. Reply with the word ok.", json!({}))
            .await?;
        let (events, hit) = s.until(Duration::from_secs(90), is_result).await;
        println!(
            "FINAL hit={hit} result={}",
            events.last().map(result_fields).unwrap_or_default()
        );
    }
    let stopped = rows
        .iter()
        .filter(|r| r["result_ms"].is_u64() && r["alive"] == true)
        .count();
    println!(
        "SUMMARY interrupt-control during={} runs={} stopped_and_alive={stopped}",
        o.during,
        rows.len()
    );
    s.finish().await
}

/// SIGINT to a process in a turn. One process for each run.
async fn step_interrupt_sigint(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let (prompt, child_pattern) = long_prompt(&o.during)?;
    let mut rows = Vec::new();
    let mut last: Option<(PathBuf, String)> = None;
    for run in 1..=o.runs {
        println!("=== run {run}");
        let dir = newdir()?;
        let id = uuid_v4()?;
        let mut s = Sess::start(
            program,
            &format!(
                "interrupt-sigint-{}-{}",
                if o.per_turn { "per-turn" } else { "long-lived" },
                o.during
            ),
            &dir,
            argv(
                bus,
                !o.per_turn,
                &o.model,
                &o.effort,
                &["--session-id", &id],
            ),
        )
        .await?;
        if o.per_turn {
            s.child.send_raw(prompt).await?;
            s.child.close_stdin();
        } else {
            s.user(prompt, json!({})).await?;
        }
        if !wait_busy(&mut s, &o.during).await {
            println!("the turn did not get busy");
            s.finish().await?;
            continue;
        }
        if o.during != "text" {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        let t = Instant::now();
        s.signal("INT");
        let mut result = Value::Null;
        let mut result_ms = None;
        s.until(Duration::from_secs(12), |v| {
            if is_result(v) {
                result_ms = Some(t.elapsed().as_millis() as u64);
                result = result_fields(v);
            }
            false
        })
        .await;
        let eof_ms = s.eof.then(|| t.elapsed().as_millis() as u64);
        let is_alive = alive(s.pid);
        let mut next_turn = Value::Null;
        let exit = if s.eof {
            Some(s.child.wait().await?.to_string())
        } else {
            None
        };
        if is_alive && !o.per_turn && !s.eof {
            // Is the process usable for a new turn?
            s.user("Do not call a tool. Reply with the word ok.", json!({}))
                .await?;
            let (events, hit) = s.until(Duration::from_secs(60), is_result).await;
            next_turn = json!({"hit": hit, "result": events.last().map(result_fields)});
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let children_after = child_pattern.map(pgrep).unwrap_or_default();
        let row = json!({
            "run": run, "result_ms": result_ms, "result": result, "eof_ms": eof_ms,
            "alive_after": is_alive, "exit": exit, "next_turn_same_process": next_turn,
            "stderr": s.child.drain_stderr(),
            "tool_children_after": children_after,
        });
        println!("ROW {row}");
        rows.push(row);
        if let Some(p) = child_pattern {
            pkill(p);
        }
        if !s.eof {
            s.finish().await?;
        }
        last = Some((dir, id));
    }
    // Resume the last session in a new process.
    if let Some((dir, id)) = last
        && !o.no_resume
    {
        println!("=== resume after SIGINT");
        let mut s = Sess::start(
            program,
            "interrupt-sigint-resume",
            &dir,
            argv(bus, false, &o.model, &o.effort, &["--resume", &id]),
        )
        .await?;
        s.child
            .send_raw("Do not call a tool. What was the last tool call that you made, and do you have its result? Reply in one sentence.")
            .await?;
        s.child.close_stdin();
        let (events, hit) = s.until(Duration::from_secs(90), is_result).await;
        println!(
            "RESUME hit={hit} result={}",
            events.last().map(result_fields).unwrap_or_default()
        );
        s.finish().await?;
    }
    println!("SUMMARY interrupt-sigint rows={}", json!(rows));
    Ok(())
}

/// Interrupt a turn while a second user message waits in the queue. Three
/// cases on one process: a plain interrupt, `cancel_queued:true`, and
/// `send_now:true`.
async fn step_interrupt_queued(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let (prompt, _) = long_prompt("slow")?;
    let mut s = Sess::start(
        program,
        "interrupt-queued",
        &dir,
        argv(bus, true, &o.model, &o.effort, &["--replay-user-messages"]),
    )
    .await?;
    for case in o.cases.split(',') {
        println!("=== case {case}");
        let first = uuid_v4()?;
        let second = uuid_v4()?;
        s.user(prompt, json!({"uuid": first})).await?;
        if !wait_busy(&mut s, "slow").await {
            println!("the turn did not get busy");
            break;
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
        s.user(
            "Do not call a tool. Reply with the word pineapple.",
            json!({"uuid": second}),
        )
        .await?;
        s.until(Duration::from_secs(5), |v| {
            v["type"] == "command_lifecycle" && v["command_uuid"] == second.as_str()
        })
        .await;
        let request = match case {
            "plain" => json!({"subtype":"interrupt"}),
            "cancel_queued" => json!({"subtype":"interrupt","cancel_queued":true}),
            _ => json!({"subtype":"interrupt","send_now":true,"message_uuid":second}),
        };
        let id = s.control(request).await?;
        // Read until the stream is silent for 8 s.
        let mut reply = Value::Null;
        let mut results = Vec::new();
        while let Some(v) = s.next(Duration::from_secs(8)).await {
            if is_control_response(&v, &id) {
                reply = v["response"].clone();
            }
            if is_result(&v) {
                results.push(result_fields(&v));
            }
        }
        println!(
            "CASE {case}: first={first} second={second} reply={reply} results={} mcp_server_alive={}",
            json!(results),
            bus.server_alive()
        );
        if s.eof {
            break;
        }
    }
    s.finish().await
}

/// A second user message while a turn runs.
async fn step_steer(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let (prompt, _) = long_prompt(&o.during)?;
    let prompt = if o.during == "slow" {
        "Call the tool mcp__bus__slow with seconds=12. Then call it one more time with seconds=3. Then reply with the word done."
    } else {
        prompt
    };
    let mut s = Sess::start(
        program,
        &format!(
            "steer-{}-{}",
            o.priority.as_deref().unwrap_or("plain"),
            o.during
        ),
        &dir,
        argv(bus, true, &o.model, &o.effort, &["--replay-user-messages"]),
    )
    .await?;
    let first = uuid_v4()?;
    let second = uuid_v4()?;
    s.user(prompt, json!({"uuid": first})).await?;
    if !wait_busy(&mut s, &o.during).await {
        println!("the turn did not get busy");
        return s.finish().await;
    }
    if o.during != "text" {
        tokio::time::sleep(Duration::from_millis(2000)).await;
    }
    let mut extra = json!({"uuid": second});
    if let Some(p) = &o.priority {
        extra["priority"] = json!(p);
    }
    let t = Instant::now();
    s.user(
        "New instruction: put the word pineapple in your final reply.",
        extra,
    )
    .await?;
    // Read until the stream is silent for 10 s after a result.
    let mut results = Vec::new();
    loop {
        let (events, hit) = s.until(Duration::from_secs(90), is_result).await;
        if !hit {
            break;
        }
        let r = events.last().cloned().unwrap_or_default();
        results.push(json!({
            "ms_after_second_message": t.elapsed().as_millis() as u64,
            "fields": result_fields(&r),
            "has_pineapple": r["result"].as_str().is_some_and(|x| x.to_lowercase().contains("pineapple")),
        }));
        // A queued message starts its own turn: `system/init` comes again.
        let (_, more) = s
            .until(Duration::from_secs(8), |v| v["type"] == "system")
            .await;
        if !more {
            break;
        }
    }
    println!(
        "SUMMARY steer priority={:?} during={} results={}",
        o.priority,
        o.during,
        json!(results)
    );
    s.finish().await
}

/// Print the model and the effort that `get_settings` reports.
async fn settings(s: &mut Sess, label: &str) -> Result<()> {
    let reply = s.control_reply(json!({"subtype":"get_settings"})).await?;
    let applied = reply
        .map(|r| r["response"]["response"]["applied"].clone())
        .unwrap_or_default();
    println!(
        "APPLIED {label}: model={} effort={}",
        applied["model"], applied["effort"]
    );
    Ok(())
}

/// Send one user message and read to the `result`. Print the models.
async fn turn(s: &mut Sess, label: &str, text: &str) -> Result<()> {
    s.user(text, json!({})).await?;
    let (events, hit) = s.until(Duration::from_secs(120), is_result).await;
    println!(
        "TURN {label}: hit={hit} models={} result={}",
        models_of(&events),
        events.last().map(result_fields).unwrap_or_default()
    );
    // Events after the result.
    s.until(Duration::from_millis(1500), |_| false).await;
    Ok(())
}

/// `/model` as a prompt on a new process, before and after `set_model`.
/// One real turn.
async fn step_slash_model(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let mut s = Sess::start(
        program,
        "slash-model",
        &dir,
        argv(bus, true, &o.model, &o.effort, &[]),
    )
    .await?;
    settings(&mut s, "at the start").await?;
    turn(&mut s, "/model", &format!("/model {}", o.model2)).await?;
    settings(&mut s, "after /model").await?;
    turn(&mut s, "/effort", &format!("/effort {}", o.effort2)).await?;
    settings(&mut s, "after /effort").await?;
    turn(
        &mut s,
        "after /model and /effort",
        "Do not call a tool. Reply with the word ok.",
    )
    .await?;
    s.control_reply(json!({"subtype":"set_model","model":o.model}))
        .await?;
    settings(&mut s, "after set_model").await?;
    turn(
        &mut s,
        "/model after set_model",
        &format!("/model {}", o.model2),
    )
    .await?;
    settings(&mut s, "after /model that follows set_model").await?;
    s.control_reply(json!({"subtype":"set_model","model":"default"}))
        .await?;
    settings(&mut s, "after set_model default").await?;
    turn(&mut s, "/effort max", "/effort max").await?;
    settings(&mut s, "after /effort max").await?;
    turn(&mut s, "/effort bogus", "/effort bogus").await?;
    settings(&mut s, "after /effort bogus").await?;
    s.finish().await
}

/// Model and effort at launch, then a change on the live session.
async fn step_model_effort(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let mut s = Sess::start(
        program,
        "model-effort",
        &dir,
        argv(bus, true, &o.model, &o.effort, &[]),
    )
    .await?;
    let prompt = "Do not call a tool. Reply with the word ok.";

    settings(&mut s, "before the first turn").await?;
    turn(&mut s, "1 launch flags", prompt).await?;

    println!("=== control requests: set_model, apply_flag_settings");
    s.control_reply(json!({"subtype":"set_model","model":o.model2}))
        .await?;
    s.control_reply(json!({"subtype":"apply_flag_settings","settings":{"effortLevel":o.effort2}}))
        .await?;
    settings(&mut s, "after set_model and apply_flag_settings").await?;
    turn(&mut s, "2 after the control requests", prompt).await?;

    println!("=== slash commands as prompts");
    turn(&mut s, "3 /model", &format!("/model {}", o.model)).await?;
    settings(&mut s, "after /model").await?;
    turn(&mut s, "4 /effort", "/effort high").await?;
    settings(&mut s, "after /effort").await?;
    turn(&mut s, "5 after the slash commands", prompt).await?;

    println!("=== set_model with a model name that does not exist");
    s.control_reply(json!({"subtype":"set_model","model":"no-such-model-spike5"}))
        .await?;
    s.control_reply(json!({"subtype":"apply_flag_settings","settings":{"effortLevel":"bogus"}}))
        .await?;
    settings(&mut s, "after the bad values").await?;
    s.finish().await
}

/// One process per turn: turn 1 with one model, turn 2 resumes with another.
async fn step_resume_model(program: &Path, bus: &Bus, o: &Opts) -> Result<()> {
    let dir = newdir()?;
    let id = uuid_v4()?;
    for (n, (model, effort, session)) in [
        (&o.model, &o.effort, ["--session-id", id.as_str()]),
        (&o.model2, &o.effort2, ["--resume", id.as_str()]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut s = Sess::start(
            program,
            &format!("resume-model-t{}", n + 1),
            &dir,
            argv(bus, false, model, effort, &session),
        )
        .await?;
        s.child
            .send_raw("Do not call a tool. Reply with the word ok.")
            .await?;
        s.child.close_stdin();
        let (events, hit) = s.until(Duration::from_secs(120), is_result).await;
        println!(
            "TURN {} --model {model} --effort {effort}: hit={hit} models={} result={}",
            n + 1,
            models_of(&events),
            events.last().map(result_fields).unwrap_or_default()
        );
        s.finish().await?;
    }
    Ok(())
}

fn main() -> Result<()> {
    // Remove the nested-session variables before the runtime starts a thread.
    let nested = nested_env_names();
    for name in &nested {
        // SAFETY: no other thread exists yet.
        unsafe { std::env::remove_var(name) };
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main(nested.len()))
}

async fn async_main(nested: usize) -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(step) = args.first().cloned() else {
        print!("{USAGE}");
        return Ok(());
    };
    let o = Opts::parse(&args[1..])?;
    println!("nested-session variables removed from each child: {nested}");
    let program = spike_harness::preflight("claude", "claude", "SPIKE_CLAUDE_BIN").await?;
    let bus = Bus::start().await?;
    match step.as_str() {
        "init" => step_init(&program, &bus, &o).await,
        "bad-effort" => step_bad_effort(&program, &bus, &o).await,
        "interrupt-control" => step_interrupt_control(&program, &bus, &o).await,
        "interrupt-sigint" => step_interrupt_sigint(&program, &bus, &o).await,
        "interrupt-queued" => step_interrupt_queued(&program, &bus, &o).await,
        "steer" => step_steer(&program, &bus, &o).await,
        "model-effort" => step_model_effort(&program, &bus, &o).await,
        "slash-model" => step_slash_model(&program, &bus, &o).await,
        "resume-model" => step_resume_model(&program, &bus, &o).await,
        other => bail!("unknown step {other}\n\n{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_tool_use_block() {
        let v = json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"x","input":{}}]}});
        assert!(has_tool_use(&v));
        let v = json!({"type":"assistant","message":{"content":[{"type":"text","text":"x"}]}});
        assert!(!has_tool_use(&v));
    }

    #[test]
    fn matches_a_control_response_by_request_id() {
        let v = json!({"type":"control_response","response":{"subtype":"success","request_id":"spike5-2"}});
        assert!(is_control_response(&v, "spike5-2"));
        assert!(!is_control_response(&v, "spike5-1"));
    }

    #[test]
    fn reads_the_models_of_a_turn() {
        let events = vec![
            json!({"type":"system","subtype":"init","model":"a"}),
            json!({"type":"assistant","message":{"model":"b","content":[]}}),
            json!({"type":"result","modelUsage":{"b":{}}}),
        ];
        let m = models_of(&events);
        assert_eq!(m["init_model"], json!(["a"]));
        assert_eq!(m["assistant_model"], json!(["b"]));
        assert_eq!(m["modelUsage_keys"], json!(["b"]));
    }
}
