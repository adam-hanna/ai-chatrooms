//! Spike binary for issue #6: Claude Code context (compaction, context
//! usage). Throwaway (PRD 13, M0).
//!
//! The results are in `docs/drivers.md`, "Claude Code", "Context: compaction
//! and context usage (#6)". `spikes/README.md` tells how to run each step.
//!
//! The binary runs a list of steps on one session, in one of the two process
//! models. Each `--prompt` step spends one real turn on the subscription
//! login. A prompt that starts with `/` is a slash command, for example
//! `/compact <what to keep>`.

mod parse;

use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec};

use parse::Tracker;

const USAGE: &str = "\
Usage: spike-claude-6 <long-lived|per-turn> --dir <dir> [options] <steps>

  long-lived   One process with --input-format stream-json for all steps.
  per-turn     One process for each step. Step 1 uses --session-id, each
               later step uses --resume.

Steps, in the order of the arguments:
  --prompt <text>     One user message. Spends one real turn.
  --fill <n>          Put n lines of filler text before the next prompt.
  --context           Send the control request get_context_usage. No turn.
  --sleep <secs>      Wait.

Options:
  --dir <dir>            Working directory of the child. Necessary. It must
                         not be in this repository.
  --session-id <uuid>    The session ID for a new session. Default: a new UUID.
  --resume <uuid>        Continue this session. No step uses --session-id.
  --model <name>         Default: haiku
  --effort <level>       Default: low
  --arg <value>          One more argument for the CLI. Repeat it.
  --env <NAME=VALUE>     One variable for the child. Repeat it. A name that
                         looks like a credential is refused.
  --name <text>          A name for the log file.

Environment:
  SPIKE_CLAUDE_BIN=<path>      The CLI to run.
";

#[derive(Debug, Clone)]
enum Step {
    Prompt(String),
    Context,
    Sleep(u64),
}

#[derive(Debug, Default)]
struct Opts {
    dir: Option<PathBuf>,
    session_id: Option<String>,
    resume: Option<String>,
    model: String,
    effort: String,
    extra: Vec<String>,
    env: Vec<(String, String)>,
    name: Option<String>,
    steps: Vec<Step>,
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

/// Filler text that makes a measurable context. About 17 tokens for each line.
fn filler(lines: usize) -> String {
    let mut s = String::from("Here is a log. You do not need to analyse it.\n");
    for i in 0..lines {
        s.push_str(&format!(
            "log line {i}: node-{} reported status {} after {} ms\n",
            i % 7,
            1000 + (i * 37) % 9000,
            (i * 13) % 500
        ));
    }
    s.push('\n');
    s
}

impl Opts {
    fn parse(args: &[String]) -> Result<Self> {
        let mut o = Opts {
            model: "haiku".into(),
            effort: "low".into(),
            ..Opts::default()
        };
        let mut fill = 0usize;
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            if flag == "--context" {
                o.steps.push(Step::Context);
                continue;
            }
            let v = it
                .next()
                .with_context(|| format!("{flag} needs a value\n\n{USAGE}"))?
                .clone();
            match flag.as_str() {
                "--dir" => o.dir = Some(PathBuf::from(v)),
                "--prompt" => {
                    let text = if fill > 0 && !v.starts_with('/') {
                        format!("{}{v}", filler(fill))
                    } else {
                        v
                    };
                    fill = 0;
                    o.steps.push(Step::Prompt(text));
                }
                "--fill" => fill = v.parse()?,
                "--sleep" => o.steps.push(Step::Sleep(v.parse()?)),
                "--session-id" => o.session_id = Some(v),
                "--resume" => o.resume = Some(v),
                "--model" => o.model = v,
                "--effort" => o.effort = v,
                "--arg" => o.extra.push(v),
                "--name" => o.name = Some(v),
                "--env" => {
                    let (name, value) = v.split_once('=').context("--env needs NAME=VALUE")?;
                    let upper = name.to_uppercase();
                    if [
                        "KEY",
                        "TOKEN",
                        "SECRET",
                        "PASSWORD",
                        "CREDENTIAL",
                        "BASE_URL",
                    ]
                    .iter()
                    .any(|w| upper.contains(w))
                    {
                        bail!("--env refuses the variable {name}");
                    }
                    o.env.push((name.to_string(), value.to_string()));
                }
                other => bail!("unknown option {other}\n\n{USAGE}"),
            }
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
            bail!("--dir is in this repository. Use a directory below $TMPDIR.");
        }
        Ok(dir)
    }

    /// The arguments for the CLI. The prompt is never an argument.
    fn argv(&self, stream_input: bool, session: &[String]) -> Vec<String> {
        let mut a: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if stream_input {
            a.extend(["--input-format".into(), "stream-json".into()]);
        }
        a.push("--strict-mcp-config".into());
        a.extend(["--model".into(), self.model.clone()]);
        a.extend(["--effort".into(), self.effort.clone()]);
        a.extend(session.iter().cloned());
        a.extend(self.extra.iter().cloned());
        a
    }

    fn spec(&self, program: &Path, args: Vec<String>, dir: &Path, log: &Path) -> ChildSpec {
        let mut spec = ChildSpec::new(program).args(args).cwd(dir).log(log);
        for (name, value) in &self.env {
            spec = spec.env(name, value);
        }
        spec
    }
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
    println!("nested-session variables removed (names only): {nested:?}");
    println!(
        "variables added to the child (names only): {:?}",
        opts.env.iter().map(|(n, _)| n).collect::<Vec<_>>()
    );
    match command.as_str() {
        "long-lived" | "per-turn" => {
            let program = spike_harness::preflight("claude", "claude", "SPIKE_CLAUDE_BIN").await?;
            if command == "long-lived" {
                long_lived(&program, &opts).await
            } else {
                per_turn(&program, &opts).await
            }
        }
        other => bail!("unknown command {other}\n\n{USAGE}"),
    }
}

fn log_path(opts: &Opts, kind: &str) -> PathBuf {
    let name = opts.name.clone().unwrap_or_else(|| kind.to_string());
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../logs")
        .join(format!("claude6-{name}-{}.jsonl", spike_harness::now_ms()))
}

fn user_message(text: &str) -> Value {
    json!({"type":"user","message":{"role":"user","content":text}})
}

fn context_request(id: &str) -> Value {
    json!({"type":"control_request","request_id":id,"request":{"subtype":"get_context_usage"}})
}

#[derive(Debug, PartialEq)]
enum End {
    Result,
    Eof,
    Timeout,
}

/// Read events until a `result`, the end of stdout, or the time limit. Print
/// the events that matter for issue #6 while they arrive.
async fn read_turn(child: &mut Child, t0: Instant, limit: Duration, t: &mut Tracker) -> End {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let raw = match tokio::time::timeout_at(deadline, child.recv_raw()).await {
            Ok(Some(raw)) => raw,
            Ok(None) => return End::Eof,
            Err(_) => return End::Timeout,
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            println!("  non-JSON stdout: {raw}");
            continue;
        };
        let ms = t0.elapsed().as_millis();
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        let sub = v.get("subtype").and_then(Value::as_str).unwrap_or("");
        match (ty, sub) {
            ("system", "init") => {}
            ("system", _) => println!("  +{ms} ms EVENT {}", short(&v, 700)),
            ("user", _) => println!("  +{ms} ms EVENT {}", short(&v, 500)),
            ("control_response", _) => println!("  +{ms} ms EVENT {}", short(&v, 300)),
            _ => {}
        }
        if t.feed(&v) {
            return End::Result;
        }
    }
}

fn short(v: &Value, max: usize) -> String {
    let s = v.to_string();
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}... ({} bytes)", &s[..end], s.len())
}

/// Print tokens and percent of the window after a turn (acceptance item 5).
fn print_context(label: &str, t: &Tracker, window_seen: &mut Option<u64>) {
    if let Some(w) = t.window() {
        *window_seen = Some(w);
    }
    match (t.context_tokens(), *window_seen) {
        (Some(tokens), Some(window)) => println!(
            "CONTEXT {label}: {tokens} tokens of {window} = {:.2} % (last assistant usage / modelUsage.contextWindow)",
            parse::percent(tokens, window)
        ),
        (Some(tokens), None) => println!("CONTEXT {label}: {tokens} tokens, window not known"),
        (None, _) => println!("CONTEXT {label}: no API request in this turn"),
    }
}

/// Print the reply to `get_context_usage` without the lists that hold paths.
fn print_context_response(v: &Value) {
    let Some(r) = v.pointer("/response/response") else {
        println!("CONTEXT-REQUEST reply: {}", short(v, 600));
        return;
    };
    let pick = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
    let categories: Vec<Value> = r
        .get("categories")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| json!({"name": c.get("name"), "tokens": c.get("tokens")}))
        .collect();
    println!(
        "CONTEXT-REQUEST reply: {}",
        json!({
            "totalTokens": pick("totalTokens"),
            "maxTokens": pick("maxTokens"),
            "rawMaxTokens": pick("rawMaxTokens"),
            "percentage": pick("percentage"),
            "autoCompactThreshold": pick("autoCompactThreshold"),
            "isAutoCompactEnabled": pick("isAutoCompactEnabled"),
            "model": pick("model"),
            "apiUsage": pick("apiUsage"),
            "categories": categories,
            "keys": r.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
        })
    );
}

/// Send `get_context_usage` and wait for its reply.
async fn context_step(child: &mut Child, n: usize) -> Result<()> {
    let id = format!("ctx-{n}");
    child.send(&context_request(&id)).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match tokio::time::timeout_at(deadline, child.recv_raw()).await {
            Ok(Some(raw)) => {
                let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if v.get("type").and_then(Value::as_str) == Some("control_response") {
                    print_context_response(&v);
                    return Ok(());
                }
                println!("  EVENT before the reply: {}", short(&v, 300));
            }
            Ok(None) => bail!("stdout closed before the reply to get_context_usage"),
            Err(_) => {
                println!("CONTEXT-REQUEST: no reply in 60 s");
                return Ok(());
            }
        }
    }
}

const TURN_LIMIT: Duration = Duration::from_secs(300);

/// All steps on one process with `--input-format stream-json`.
async fn long_lived(program: &Path, opts: &Opts) -> Result<()> {
    let dir = opts.dir()?;
    let session: Vec<String> = match (&opts.resume, &opts.session_id) {
        (Some(id), _) => vec!["--resume".into(), id.clone()],
        (None, Some(id)) => vec!["--session-id".into(), id.clone()],
        (None, None) => vec!["--session-id".into(), uuid_v4()?],
    };
    let args = opts.argv(true, &session);
    let log = log_path(opts, "long-lived");
    let mut child = Child::spawn(opts.spec(program, args.clone(), &dir, &log)).await?;
    println!("--- long-lived");
    println!("argv: {} {}", program.display(), args.join(" "));
    println!("pid: {}", child.pid().unwrap_or(0));
    println!("log: {}", log.display());

    let mut window = None;
    let mut ids: Vec<String> = Vec::new();
    for (n, step) in opts.steps.iter().enumerate() {
        match step {
            Step::Sleep(secs) => tokio::time::sleep(Duration::from_secs(*secs)).await,
            Step::Context => context_step(&mut child, n + 1).await?,
            Step::Prompt(text) => {
                println!("--- step {}: prompt {:?}", n + 1, short(&json!(text), 160));
                let t0 = Instant::now();
                child.send(&user_message(text)).await?;
                let mut t = Tracker::default();
                let end = read_turn(&mut child, t0, TURN_LIMIT, &mut t).await;
                // Events can come after the result. Read for 2 s more.
                let mut after = Tracker::default();
                let after_end = if end == End::Result {
                    read_turn(&mut child, t0, Duration::from_secs(2), &mut after).await
                } else {
                    End::Eof
                };
                println!(
                    "SUMMARY {}",
                    json!({"step": n + 1, "end": format!("{end:?}"),
                        "ms": t0.elapsed().as_millis() as u64, "turn": t.summary(),
                        "events_after_result": after.summary()["events"],
                        "after_end": format!("{after_end:?}")})
                );
                print_context(&format!("after step {}", n + 1), &t, &mut window);
                if let Some(id) = t.result.as_ref().and_then(|r| r["session_id"].as_str()) {
                    ids.push(id.to_string());
                }
                if end != End::Result {
                    println!("the turn did not end with a result: {end:?}");
                    break;
                }
            }
        }
    }
    child.close_stdin();
    let mut tail = Tracker::default();
    let end = read_turn(
        &mut child,
        Instant::now(),
        Duration::from_secs(30),
        &mut tail,
    )
    .await;
    let exit = if end == End::Eof {
        child.wait().await?.to_string()
    } else {
        format!("killed: {}", child.kill().await?)
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    println!(
        "END {}",
        json!({"exit": exit, "stderr": child.drain_stderr(), "session_ids_of_results": ids,
            "events_after_stdin_close": tail.summary()["events"]})
    );
    Ok(())
}

/// One process for each step. A prompt goes on stdin as plain text, then EOF.
async fn per_turn(program: &Path, opts: &Opts) -> Result<()> {
    let dir = opts.dir()?;
    let mut id = match (&opts.resume, &opts.session_id) {
        (Some(id), _) => id.clone(),
        (None, Some(id)) => id.clone(),
        (None, None) => uuid_v4()?,
    };
    let mut started = opts.resume.is_some();
    let mut window = None;
    let mut ids: Vec<String> = Vec::new();
    println!("--- per-turn, session ID of the caller: {id}");
    for (n, step) in opts.steps.iter().enumerate() {
        let session: Vec<String> = if started {
            vec!["--resume".into(), id.clone()]
        } else {
            vec!["--session-id".into(), id.clone()]
        };
        match step {
            Step::Sleep(secs) => tokio::time::sleep(Duration::from_secs(*secs)).await,
            Step::Context => {
                // The control request needs stream-json input. This process
                // gets no user message, so it spends no turn.
                let args = opts.argv(true, &session);
                let log = log_path(opts, &format!("per-turn-s{}", n + 1));
                let mut child = Child::spawn(opts.spec(program, args.clone(), &dir, &log)).await?;
                println!("--- step {}: context request", n + 1);
                println!("argv: {} {}", program.display(), args.join(" "));
                context_step(&mut child, n + 1).await?;
                child.close_stdin();
                let mut tail = Tracker::default();
                let end = read_turn(
                    &mut child,
                    Instant::now(),
                    Duration::from_secs(30),
                    &mut tail,
                )
                .await;
                let exit = if end == End::Eof {
                    child.wait().await?.to_string()
                } else {
                    format!("killed: {}", child.kill().await?)
                };
                println!(
                    "exit: {exit}, events after the reply: {}, stderr: {:?}",
                    tail.summary()["events"],
                    child.drain_stderr()
                );
            }
            Step::Prompt(text) => {
                let args = opts.argv(false, &session);
                let log = log_path(opts, &format!("per-turn-s{}", n + 1));
                let t0 = Instant::now();
                let mut child = Child::spawn(opts.spec(program, args.clone(), &dir, &log)).await?;
                println!("--- step {}: prompt {:?}", n + 1, short(&json!(text), 160));
                println!("argv: {} {}", program.display(), args.join(" "));
                println!("log: {}", log.display());
                child.send_raw(text).await?;
                child.close_stdin();
                let mut t = Tracker::default();
                let end = read_turn(&mut child, t0, TURN_LIMIT, &mut t).await;
                let mut after = Tracker::default();
                let exit = match end {
                    End::Timeout => format!("killed: {}", child.kill().await?),
                    _ => {
                        read_turn(&mut child, t0, Duration::from_secs(60), &mut after).await;
                        child.wait().await?.to_string()
                    }
                };
                tokio::time::sleep(Duration::from_millis(50)).await;
                println!(
                    "SUMMARY {}",
                    json!({"step": n + 1, "end": format!("{end:?}"), "exit": exit,
                        "ms": t0.elapsed().as_millis() as u64, "turn": t.summary(),
                        "events_after_result": after.summary()["events"],
                        "stderr": child.drain_stderr()})
                );
                print_context(&format!("after step {}", n + 1), &t, &mut window);
                started = true;
                if let Some(result_id) = t.result.as_ref().and_then(|r| r["session_id"].as_str()) {
                    ids.push(result_id.to_string());
                    if result_id != id {
                        println!("NOTE: the result has a different session ID: {result_id}");
                        id = result_id.to_string();
                    }
                }
                if end != End::Result {
                    println!("the turn did not end with a result: {end:?}");
                    break;
                }
            }
        }
    }
    println!("END {}", json!({"session_ids_of_results": ids}));
    Ok(())
}
