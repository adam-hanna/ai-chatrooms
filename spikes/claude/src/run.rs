//! Start the claude CLI and run turns in the two process models.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec, Line};

use crate::Opts;

/// The prompts of the two-turn test. Turn 2 proves the context of turn 1.
/// Turn 3 gives one more time measurement.
const PROMPTS: [&str; 3] = [
    "Remember the code word zebra-41. Reply with the word ok.",
    "What is the code word? Reply with only the code word.",
    "Reply with the word ok.",
];

/// A random version 4 UUID. The spike has no `uuid` dependency.
pub fn uuid_v4() -> Result<String> {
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
pub fn newdir() -> Result<PathBuf> {
    let id = uuid_v4()?;
    let dir = std::env::temp_dir().join(format!("agentrooms-spike3-{}", &id[0..8]));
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

fn log_path(opts: &Opts, kind: &str) -> PathBuf {
    let name = opts.name.clone().unwrap_or_else(|| kind.to_string());
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../logs")
        .join(format!("claude-{name}-{}.jsonl", spike_harness::now_ms()))
}

/// The arguments for the CLI. The prompt is never an argument.
fn argv(opts: &Opts, long_lived: bool, session: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if long_lived {
        a.extend(["--input-format".into(), "stream-json".into()]);
    }
    if opts.partial {
        a.push("--include-partial-messages".into());
    }
    a.push("--strict-mcp-config".into());
    a.extend(["--model".into(), opts.model.clone()]);
    a.extend(["--effort".into(), opts.effort.clone()]);
    a.extend(session.iter().map(|s| s.to_string()));
    a.extend(opts.extra.iter().cloned());
    a
}

fn session_args(opts: &Opts) -> Vec<String> {
    let mut a = Vec::new();
    if let Some(id) = &opts.resume {
        a.extend(["--resume".to_string(), id.clone()]);
    }
    if let Some(id) = &opts.session_id {
        a.extend(["--session-id".to_string(), id.clone()]);
    }
    a
}

#[derive(Debug, PartialEq)]
pub enum End {
    /// A `type:"result"` event arrived.
    Result,
    /// stdout closed with no result event.
    Eof,
    /// The spike sent SIGKILL.
    Killed,
    /// No event for a long time.
    Timeout,
}

/// What one turn showed. Times are milliseconds from `t0`.
#[derive(Debug, Default)]
pub struct Stats {
    pub events: Vec<(String, usize)>,
    pub init_ms: Option<u128>,
    pub init_session_id: Option<String>,
    pub api_key_source: Option<Value>,
    pub init_model: Option<Value>,
    pub first_event_ms: Option<u128>,
    pub first_delta_ms: Option<u128>,
    pub first_assistant_text_ms: Option<u128>,
    pub first_tool_use_ms: Option<u128>,
    pub result_ms: Option<u128>,
    pub deltas: usize,
    pub text: String,
    pub result: Option<Value>,
    pub rate_limit: Option<Value>,
    pub other_text: Vec<String>,
}

impl Stats {
    fn key(&mut self, key: String) {
        match self.events.last_mut() {
            Some((last, n)) if *last == key => *n += 1,
            _ => self.events.push((key, 1)),
        }
    }

    pub fn summary(&self) -> Value {
        let events: Vec<String> = self
            .events
            .iter()
            .map(|(k, n)| {
                if *n > 1 {
                    format!("{k} x{n}")
                } else {
                    k.clone()
                }
            })
            .collect();
        let r = self.result.as_ref();
        let pick = |name: &str| r.and_then(|r| r.get(name)).cloned().unwrap_or(Value::Null);
        json!({
            "events": events,
            "init_ms": self.init_ms.map(|v| v as u64),
            "first_event_ms": self.first_event_ms.map(|v| v as u64),
            "first_delta_ms": self.first_delta_ms.map(|v| v as u64),
            "first_assistant_text_ms": self.first_assistant_text_ms.map(|v| v as u64),
            "first_tool_use_ms": self.first_tool_use_ms.map(|v| v as u64),
            "result_ms": self.result_ms.map(|v| v as u64),
            "text_deltas": self.deltas,
            "text": self.text,
            "init_session_id": self.init_session_id,
            "init_apiKeySource": self.api_key_source,
            "init_model": self.init_model,
            "result_session_id": pick("session_id"),
            "result_subtype": pick("subtype"),
            "result_is_error": pick("is_error"),
            "result_stop_reason": pick("stop_reason"),
            "result_terminal_reason": pick("terminal_reason"),
            "result_num_turns": pick("num_turns"),
            "result_duration_ms": pick("duration_ms"),
            "result_duration_api_ms": pick("duration_api_ms"),
            "result_result": pick("result"),
            "rate_limit_info": self.rate_limit,
            "non_json_stdout": self.other_text,
        })
    }
}

fn event_key(v: &Value) -> String {
    let t = v.get("type").and_then(Value::as_str).unwrap_or("?");
    match t {
        "system" => format!(
            "system/{}",
            v.get("subtype").and_then(Value::as_str).unwrap_or("?")
        ),
        "stream_event" => format!(
            "stream_event/{}",
            v.pointer("/event/type")
                .and_then(Value::as_str)
                .unwrap_or("?")
        ),
        "assistant" | "user" => {
            let blocks: Vec<&str> = v
                .pointer("/message/content")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|b| b.get("type").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            format!("{t}[{}]", blocks.join(","))
        }
        other => other.to_string(),
    }
}

#[derive(Default)]
struct KillRule {
    after_deltas: Option<usize>,
    after_tool_ms: Option<u64>,
    at: Option<Instant>,
}

/// Read events until the end of one turn. Print text while it arrives.
async fn read_turn(child: &mut Child, t0: Instant, kill: &mut KillRule, s: &mut Stats) -> End {
    loop {
        let wait = match kill.at {
            Some(at) => at.saturating_duration_since(Instant::now()),
            None => Duration::from_secs(180),
        };
        let line = match tokio::time::timeout(wait, child.recv()).await {
            Ok(Some(line)) => line,
            Ok(None) => return End::Eof,
            Err(_) if kill.at.is_some() => return End::Killed,
            Err(_) => return End::Timeout,
        };
        let now = t0.elapsed().as_millis();
        s.first_event_ms.get_or_insert(now);
        let v = match line {
            Line::Json(v) => v,
            Line::Text(t) => {
                s.other_text.push(t);
                continue;
            }
        };
        s.key(event_key(&v));
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => {
                s.init_ms.get_or_insert(now);
                s.init_session_id = v
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(String::from);
                s.api_key_source = v.get("apiKeySource").cloned();
                s.init_model = v.get("model").cloned();
            }
            "stream_event" => {
                if v.pointer("/event/delta/type").and_then(Value::as_str) == Some("text_delta") {
                    let text = v
                        .pointer("/event/delta/text")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    s.first_delta_ms.get_or_insert(now);
                    s.deltas += 1;
                    print!("{text}");
                    std::io::stdout().flush().ok();
                    if kill.after_deltas.is_some_and(|n| s.deltas >= n) {
                        return End::Killed;
                    }
                }
            }
            "assistant" => {
                for block in v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                            s.first_assistant_text_ms.get_or_insert(now);
                            if s.deltas == 0 {
                                print!("{text}");
                                std::io::stdout().flush().ok();
                            }
                            s.text.push_str(text);
                        }
                        Some("tool_use") => {
                            s.first_tool_use_ms.get_or_insert(now);
                            if let (Some(ms), None) = (kill.after_tool_ms, kill.at) {
                                kill.at = Some(Instant::now() + Duration::from_millis(ms));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "rate_limit_event" => s.rate_limit = v.get("rate_limit_info").cloned(),
            "result" => {
                s.result_ms = Some(now);
                s.result = Some(v);
                println!();
                return End::Result;
            }
            _ => {}
        }
    }
}

/// Is the process alive? A zombie is not alive.
fn alive(pid: Option<u32>) -> bool {
    let Some(pid) = pid else { return false };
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

fn print_start(kind: &str, program: &Path, args: &[String], dir: &Path, log: &Path, pid: u32) {
    println!("--- {kind}");
    println!("argv: {} {}", program.display(), args.join(" "));
    println!("cwd: {}", dir.display());
    println!("pid: {pid}");
    println!("log: {}", log.display());
}

/// One process for one turn: prompt on stdin, then EOF.
pub async fn turn(program: &Path, opts: &Opts) -> Result<Stats> {
    let dir = opts.dir()?;
    let prompt = opts.prompts.first().context("--prompt is necessary")?;
    let session = session_args(opts);
    let session: Vec<&str> = session.iter().map(String::as_str).collect();
    let args = argv(opts, false, &session);
    let log = log_path(opts, "turn");

    let t0 = Instant::now();
    let mut child = Child::spawn(
        ChildSpec::new(program)
            .args(args.clone())
            .cwd(&dir)
            .log(&log),
    )
    .await?;
    print_start("turn", program, &args, &dir, &log, child.pid().unwrap_or(0));
    child.send_raw(prompt).await?;
    child.close_stdin();

    let mut kill = KillRule {
        after_deltas: opts.kill_after_deltas,
        after_tool_ms: opts.kill_after_tool_ms,
        at: opts
            .kill_after_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms)),
    };
    let mut stats = Stats::default();
    let end = read_turn(&mut child, t0, &mut kill, &mut stats).await;
    let mut summary = json!({ "end": format!("{end:?}") });
    match end {
        End::Killed | End::Timeout => {
            let status = child.kill().await?;
            summary["killed_at_ms"] = json!(t0.elapsed().as_millis() as u64);
            summary["exit"] = json!(status.to_string());
        }
        End::Result | End::Eof => {
            // Read the events that come after the result, then the exit.
            let mut after = Stats::default();
            let mut no_kill = KillRule::default();
            read_turn(&mut child, t0, &mut no_kill, &mut after).await;
            let status = child.wait().await?;
            summary["events_after_result"] = after.summary()["events"].clone();
            summary["exit_ms"] = json!(t0.elapsed().as_millis() as u64);
            summary["exit"] = json!(status.to_string());
        }
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    summary["stderr"] = json!(child.drain_stderr());
    summary["turn"] = stats.summary();
    println!("SUMMARY {summary}");
    Ok(stats)
}

/// The two-turn test (plus one turn), one process per turn. The caller makes
/// the session ID for turn 1 and resumes it for the later turns.
pub async fn per_turn(program: &Path, opts: &Opts) -> Result<()> {
    let minted = match &opts.session_id {
        Some(id) => id.clone(),
        None => uuid_v4()?,
    };
    println!("session ID made by the caller: {minted}");
    let mut id = minted.clone();
    for (n, prompt) in PROMPTS.iter().enumerate() {
        let mut o = opts.clone();
        o.prompts = vec![prompt.to_string()];
        o.name = Some(format!("per-turn-t{}", n + 1));
        if n == 0 {
            o.session_id = Some(id.clone());
            o.resume = None;
        } else {
            o.session_id = None;
            o.resume = Some(id.clone());
        }
        let stats = turn(program, &o).await?;
        // The ID on the result is the one to resume (vibe-code rule).
        if let Some(result_id) = stats
            .result
            .as_ref()
            .and_then(|r| r.get("session_id"))
            .and_then(Value::as_str)
        {
            if result_id != id {
                println!("NOTE: the result has a different session ID: {result_id}");
            }
            id = result_id.to_string();
        }
    }
    println!(
        "session ID at the end: {id} (same as minted: {})",
        id == minted
    );
    Ok(())
}

/// The three shapes of a user message line that the spike tests.
fn user_message(shape: &str, text: &str, session_id: Option<&str>) -> Value {
    match shape {
        "string" => json!({"type":"user","message":{"role":"user","content":text}}),
        "blocks" => json!({"type":"user","message":{"role":"user",
            "content":[{"type":"text","text":text}]}}),
        _ => json!({"type":"user","message":{"role":"user",
            "content":[{"type":"text","text":text}]},
            "parent_tool_use_id":null,"session_id":session_id.unwrap_or("")}),
    }
}

/// Several turns on one process with `--input-format stream-json`.
pub async fn long_lived(program: &Path, opts: &Opts) -> Result<()> {
    let dir = opts.dir()?;
    let prompts: Vec<String> = if opts.prompts.is_empty() {
        PROMPTS.iter().map(|s| s.to_string()).collect()
    } else {
        opts.prompts.clone()
    };
    let session = session_args(opts);
    let session: Vec<&str> = session.iter().map(String::as_str).collect();
    let args = argv(opts, true, &session);
    let log = log_path(opts, "long-lived");

    let t_spawn = Instant::now();
    let mut child = Child::spawn(
        ChildSpec::new(program)
            .args(args.clone())
            .cwd(&dir)
            .log(&log),
    )
    .await?;
    let pid = child.pid();
    print_start("long-lived", program, &args, &dir, &log, pid.unwrap_or(0));

    // Does the process print an event before the first user message?
    let mut pre = Stats::default();
    if opts.wait_init_secs > 0 {
        let mut k = KillRule {
            at: Some(Instant::now() + Duration::from_secs(opts.wait_init_secs)),
            ..KillRule::default()
        };
        let end = read_turn(&mut child, t_spawn, &mut k, &mut pre).await;
        println!(
            "before the first message ({} s): end={end:?} events={} alive={}",
            opts.wait_init_secs,
            pre.summary()["events"],
            alive(pid)
        );
    }

    let mut session_id: Option<String> = pre.init_session_id.clone();
    let shapes = ["string", "blocks", "full"];
    for (n, prompt) in prompts.iter().enumerate() {
        let shape = opts.shape.as_deref().unwrap_or(shapes[n % shapes.len()]);
        let message = user_message(shape, prompt, session_id.as_deref());
        println!("--- turn {} (shape {shape}): {message}", n + 1);
        let t0 = Instant::now();
        child.send(&message).await?;
        let mut kill = KillRule {
            after_deltas: opts.kill_after_deltas,
            after_tool_ms: opts.kill_after_tool_ms,
            at: opts
                .kill_after_ms
                .map(|ms| Instant::now() + Duration::from_millis(ms)),
        };
        let mut stats = Stats::default();
        let end = read_turn(&mut child, t0, &mut kill, &mut stats).await;
        let mut summary = json!({
            "end": format!("{end:?}"),
            "turn_n": n + 1,
            "spawn_to_send_ms": (t0 - t_spawn).as_millis() as u64,
            "turn": stats.summary(),
        });
        if let Some(id) = &stats.init_session_id {
            session_id = Some(id.clone());
        }
        if end != End::Result {
            if end == End::Eof {
                summary["exit"] = json!(child.wait().await?.to_string());
            } else {
                summary["exit"] = json!(child.kill().await?.to_string());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            summary["stderr"] = json!(child.drain_stderr());
            println!("SUMMARY {summary}");
            return Ok(());
        }
        // Idle: does the process stay alive and silent while stdin is open?
        let mut idle = Stats::default();
        let mut k = KillRule {
            at: Some(Instant::now() + Duration::from_secs(opts.idle_secs)),
            ..KillRule::default()
        };
        let idle_end = read_turn(&mut child, t0, &mut k, &mut idle).await;
        summary["idle"] = json!({
            "secs": opts.idle_secs,
            "end": format!("{idle_end:?}"),
            "events": idle.summary()["events"],
            "alive": alive(pid),
        });
        println!("SUMMARY {summary}");
        if idle_end == End::Eof {
            println!("the process closed stdout while idle");
            break;
        }
    }

    let mut last = json!({});
    if opts.kill_idle {
        let status = child.kill().await?;
        last["killed_idle"] = json!(status.to_string());
    } else {
        // Close stdin and measure the time to the exit.
        let t = Instant::now();
        child.close_stdin();
        let mut after = Stats::default();
        let mut k = KillRule {
            at: Some(Instant::now() + Duration::from_secs(30)),
            ..KillRule::default()
        };
        let end = read_turn(&mut child, t, &mut k, &mut after).await;
        last["after_stdin_close"] = json!({
            "end": format!("{end:?}"),
            "events": after.summary()["events"],
        });
        if end == End::Eof {
            last["exit"] = json!(child.wait().await?.to_string());
            last["stdin_close_to_exit_ms"] = json!(t.elapsed().as_millis() as u64);
        } else {
            last["exit_after_kill"] = json!(child.kill().await?.to_string());
        }
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    last["stderr"] = json!(child.drain_stderr());
    last["session_id"] = json!(session_id);
    println!("END {last}");
    Ok(())
}

/// Record one turn with the harness recorder. The files need a scrub of
/// personal data before a commit. See the README.
pub async fn fixture(program: &Path, opts: &Opts) -> Result<()> {
    let dir = opts.dir()?;
    let version = spike_harness::child::cli_version(program).await?;
    let prompt = opts
        .prompts
        .first()
        .cloned()
        .unwrap_or_else(|| "Reply with the word ok.".to_string());
    let args = argv(opts, false, &[]);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
    let out = spike_harness::fixture::record(
        &root,
        spike_harness::fixture::Recording {
            cli: "claude".into(),
            version,
            spec: ChildSpec::new(program).args(args).cwd(&dir),
            stdin: Some(prompt),
            timeout: Duration::from_secs(180),
        },
    )
    .await?;
    println!("fixture: {}", out.display());
    println!("Read the files and remove personal data before you commit.");
    Ok(())
}
