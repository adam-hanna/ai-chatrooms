//! Spike binary for the codex CLI. Throwaway (PRD 13, M0).
//!
//! Issue #8: session lifecycle on `codex app-server`, and the comparison with
//! one `codex exec` process for each turn. The results are in
//! `docs/drivers.md`. `spikes/README.md` tells how to run each step.
//!
//! Each step that spends a real turn on the subscription says so in `USAGE`.

mod appserver;
mod exec;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use appserver::{AppServer, TurnSpec, run_turn, run_turns, settings, short, turn_summaries};
use serde_json::{Value, json};

const USAGE: &str = "\
Usage: spike-codex <step> [options]

Steps on `codex app-server` (one long-lived process):
  handshake     Framing and handshake tests, account, rate limits, models. No turn.
  loggedout     The same calls with an empty CODEX_HOME (no login). No model turn runs.
  lifecycle     Start a thread, 2 turns, kill, resume, 1 turn, kill in a turn,
                resume, 1 turn, list. 5 turns.
  multi         Two threads on one process, with turns at the same time. 2 turns.
  tool          One turn that runs a shell command, with approvalPolicy `never`. 1 turn.
  settings      Do model, effort, cwd and sandbox persist across thread/resume? 1 turn.
  list          thread/list variants. No turn.
  as-resume     Resume --thread on a new process. With --prompt, run 1 turn.

Steps with one `codex exec` process for each turn:
  exec-new      `codex exec --json ... -`. 1 turn.
  exec-resume   `codex exec resume <--thread> --json ... -`. 1 turn.
                --bare sends no -m and no effort. --kill-ms <n> sends SIGKILL
                n ms after `turn.started`. --no-dash omits the last `-`.
  rollout       Print the settings that the rollout file of --thread records. No turn.

Options:
  --model <name>      Model for the thread. Default: the default of the CLI.
  --effort <level>    Reasoning effort. Default: low.
  --sandbox <mode>    Default: read-only.
  --thread <id>       Thread ID for as-resume, exec-resume, rollout.
  --prompt <text>     Prompt for as-resume, exec-new, exec-resume.
  --workdir <dir>     Working directory of the thread. Default: a new directory
                      with `git init` in target/tmp/.
  --proc-cwd <dir>    Working directory of the exec process. Default: the workdir.
";

struct Options {
    model: Option<String>,
    effort: String,
    sandbox: String,
    thread: Option<String>,
    prompt: Option<String>,
    workdir: Option<PathBuf>,
    proc_cwd: Option<PathBuf>,
    bare: bool,
    no_dash: bool,
    kill_ms: Option<u64>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        model: None,
        effort: "low".into(),
        sandbox: "read-only".into(),
        thread: None,
        prompt: None,
        workdir: None,
        proc_cwd: None,
        bare: false,
        no_dash: false,
        kill_ms: None,
    };
    let mut it = args.iter();
    while let Some(name) = it.next() {
        match name.as_str() {
            "--bare" => options.bare = true,
            "--no-dash" => options.no_dash = true,
            _ => {
                let value = it
                    .next()
                    .with_context(|| format!("{name} needs a value\n\n{USAGE}"))?
                    .clone();
                match name.as_str() {
                    "--model" => options.model = Some(value),
                    "--effort" => options.effort = value,
                    "--sandbox" => options.sandbox = value,
                    "--thread" => options.thread = Some(value),
                    "--prompt" => options.prompt = Some(value),
                    "--workdir" => options.workdir = Some(value.into()),
                    "--proc-cwd" => options.proc_cwd = Some(value.into()),
                    "--kill-ms" => options.kill_ms = Some(value.parse()?),
                    other => bail!("unknown option {other}\n\n{USAGE}"),
                }
            }
        }
    }
    Ok(options)
}

fn spikes_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate is in spikes/")
        .to_path_buf()
}

fn log_path(step: &str) -> PathBuf {
    spikes_dir()
        .join("logs")
        .join(format!("codex-{step}-{}.jsonl", spike_harness::now_ms()))
}

/// Make a new directory with `git init`. Codex must not run in this
/// repository, because it then loads the `AGENTS.md` of this project.
fn fresh_workdir(name: &str) -> Result<PathBuf> {
    let dir = spikes_dir()
        .join("target")
        .join("tmp")
        .join(format!("{name}-{}", spike_harness::now_ms()));
    std::fs::create_dir_all(&dir)?;
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&dir)
        .status()
        .context("git init")?;
    if !status.success() {
        bail!("git init failed in {}", dir.display());
    }
    Ok(dir.canonicalize()?)
}

fn workdir(options: &Options, name: &str) -> Result<PathBuf> {
    match &options.workdir {
        Some(dir) => Ok(dir.canonicalize()?),
        None => fresh_workdir(name),
    }
}

fn show(label: &str, result: &Result<Value>) {
    match result {
        Ok(value) => println!("{label}: OK {}", short(value, 1500)),
        Err(error) => println!("{label}: ERROR {error}"),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(step) = args.first().cloned() else {
        spike_harness::preflight("codex", "codex", "SPIKE_CODEX_BIN").await?;
        println!("\n{USAGE}");
        return Ok(());
    };
    let options = parse(&args[1..])?;
    let program = spike_harness::preflight("codex", "codex", "SPIKE_CODEX_BIN").await?;
    println!("step: {step}\n");
    match step.as_str() {
        "handshake" => handshake(&program).await,
        "loggedout" => loggedout(&program).await,
        "lifecycle" => lifecycle(&program, &options).await,
        "multi" => multi(&program, &options).await,
        "tool" => tool(&program, &options).await,
        "settings" => settings_step(&program, &options).await,
        "list" => list(&program, &options).await,
        "as-resume" => as_resume(&program, &options).await,
        "exec-new" => exec_new(&program, &options).await,
        "exec-resume" => exec_resume(&program, &options).await,
        "rollout" => exec::print_rollout(options.thread.as_deref().context("--thread")?),
        other => bail!("unknown step {other}\n\n{USAGE}"),
    }
}

// ---------------------------------------------------------------------------
// app-server steps
// ---------------------------------------------------------------------------

async fn handshake(program: &Path) -> Result<()> {
    let mut server = AppServer::spawn(program, &log_path("handshake"), &[]).await?;

    println!("-- a request before `initialize`");
    show(
        "thread/loaded/list",
        &server.call("thread/loaded/list", json!({})).await,
    );

    println!("-- `initialize` with no `clientInfo`");
    show("initialize {}", &server.call("initialize", json!({})).await);

    println!("-- a request after the failed `initialize`");
    show(
        "thread/loaded/list",
        &server.call("thread/loaded/list", json!({})).await,
    );

    println!("-- `initialize` with `clientInfo`, then a request before `initialized`");
    let init = server
        .call(
            "initialize",
            json!({ "clientInfo": { "name": "agent-rooms-spike", "title": "Agent Rooms spike", "version": "0.0.0" } }),
        )
        .await;
    show("initialize", &init);
    show(
        "thread/loaded/list (before `initialized`)",
        &server.call("thread/loaded/list", json!({})).await,
    );
    server.notify("initialized", json!({})).await?;

    println!("-- a second `initialize`");
    show(
        "initialize again",
        &server
            .call(
                "initialize",
                json!({ "clientInfo": { "name": "x", "title": null, "version": "0" } }),
            )
            .await,
    );

    println!("-- a request that has the member \"jsonrpc\":\"2.0\"");
    server
        .child
        .send(
            &json!({ "jsonrpc": "2.0", "id": 9000, "method": "thread/loaded/list", "params": {} }),
        )
        .await?;
    println!(
        "   next message: {:?}",
        server.recv(Duration::from_secs(10)).await
    );

    println!("-- an unknown method, and a line that is not JSON");
    show(
        "no/such/method",
        &server.call("no/such/method", json!({})).await,
    );
    server.child.send_raw("this is not json").await?;
    println!(
        "   next message in 3 s: {:?}",
        server.recv(Duration::from_secs(3)).await
    );

    println!("-- account");
    show(
        "account/read",
        &server.call("account/read", json!({})).await,
    );
    show(
        "getAuthStatus",
        &server
            .call(
                "getAuthStatus",
                json!({ "includeToken": false, "refreshToken": false }),
            )
            .await,
    );
    show(
        "account/rateLimits/read",
        &server.call("account/rateLimits/read", Value::Null).await,
    );

    println!("-- model/list");
    match server.call("model/list", json!({})).await {
        Ok(result) => {
            for model in result["data"].as_array().into_iter().flatten() {
                let efforts: Vec<&str> = model["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["reasoningEffort"].as_str())
                    .collect();
                println!(
                    "  model={} isDefault={} hidden={} defaultReasoningEffort={} efforts={efforts:?}",
                    model["model"],
                    model["isDefault"],
                    model["hidden"],
                    model["defaultReasoningEffort"]
                );
            }
            println!("  nextCursor={}", result["nextCursor"]);
        }
        Err(error) => println!("model/list: ERROR {error}"),
    }

    server.drain(Duration::from_secs(1)).await;
    println!("stderr: {:?}", server.child.drain_stderr());
    server.kill().await
}

async fn loggedout(program: &Path) -> Result<()> {
    // An empty CODEX_HOME has no `auth.json`. The login of the user is not touched.
    let home = spikes_dir()
        .join("target")
        .join("tmp")
        .join(format!("empty-codex-home-{}", spike_harness::now_ms()));
    std::fs::create_dir_all(&home)?;
    let cwd = fresh_workdir("loggedout")?;
    let env = [("CODEX_HOME".to_string(), home.display().to_string())];
    let mut server = AppServer::spawn(program, &log_path("loggedout"), &env).await?;
    show("initialize", &server.handshake().await);
    show(
        "account/read",
        &server.call("account/read", json!({})).await,
    );
    show(
        "getAuthStatus",
        &server
            .call(
                "getAuthStatus",
                json!({ "includeToken": false, "refreshToken": false }),
            )
            .await,
    );
    show(
        "account/rateLimits/read",
        &server.call("account/rateLimits/read", Value::Null).await,
    );
    show(
        "model/list",
        &server
            .call("model/list", json!({}))
            .await
            .map(|v| json!({"count": v["data"].as_array().map(Vec::len)})),
    );
    let started = server
        .call(
            "thread/start",
            json!({ "cwd": cwd, "sandbox": "read-only" }),
        )
        .await;
    show(
        "thread/start",
        &started
            .as_ref()
            .map(settings)
            .map_err(|e| anyhow::anyhow!("{e}")),
    );
    if let Ok(started) = started {
        let thread_id = started["thread"]["id"].as_str().unwrap_or("").to_string();
        match run_turns(
            &mut server,
            &[TurnSpec::new(&thread_id, "Reply with the word ok.")],
            None,
        )
        .await
        {
            Ok(reports) => reports.iter().for_each(|r| r.print()),
            Err(error) => println!("turn: ERROR {error}"),
        }
    }
    server.drain(Duration::from_secs(1)).await;
    println!("stderr: {:?}", server.child.drain_stderr());
    server.kill().await
}

fn start_params(options: &Options, cwd: &Path) -> Value {
    let mut params = json!({ "cwd": cwd, "sandbox": options.sandbox });
    if let Some(model) = &options.model {
        params["model"] = json!(model);
    }
    params
}

async fn lifecycle(program: &Path, options: &Options) -> Result<()> {
    let cwd = workdir(options, "lifecycle")?;
    println!("thread working directory: {}", cwd.display());

    println!("\n== process A: start, two turns, kill when idle");
    let mut server = AppServer::spawn(program, &log_path("lifecycle-a"), &[]).await?;
    show("initialize", &server.handshake().await);
    let limits = server.call("account/rateLimits/read", Value::Null).await;
    show(
        "route evidence: account/rateLimits/read planType",
        &limits.map(|v| v["rateLimits"]["planType"].clone()),
    );
    show(
        "route evidence: account/read account.type",
        &server
            .call("account/read", json!({}))
            .await
            .map(|v| json!({ "type": v["account"]["type"], "planType": v["account"]["planType"] })),
    );

    let mut params = start_params(options, &cwd);
    params["developerInstructions"] = json!("End each reply with the word ZETA.");
    println!("thread/start params: {params}");
    let started = server.call("thread/start", params).await?;
    println!("thread/start result settings: {:#}", settings(&started));
    let thread_id = started["thread"]["id"]
        .as_str()
        .context("thread.id")?
        .to_string();
    println!("THREAD ID: {thread_id}");

    // `effort` goes on the first turn only. The later turns show if it stays.
    run_turn(
        &mut server,
        &thread_id,
        "Remember this code word: PLUM-42. Reply with the word ok.",
        json!({ "effort": options.effort }),
    )
    .await?;
    run_turn(
        &mut server,
        &thread_id,
        "What is the code word? Reply with the code word only.",
        json!({}),
    )
    .await?;
    server.drain(Duration::from_millis(500)).await;
    server.kill().await?;

    println!("\n== process B: resume, one turn, then kill in the middle of a turn");
    let mut server = AppServer::spawn(program, &log_path("lifecycle-b"), &[]).await?;
    server.handshake().await?;
    let read = server
        .call(
            "thread/read",
            json!({ "threadId": thread_id, "includeTurns": true }),
        )
        .await;
    show(
        "thread/read before resume",
        &read.map(
            |v| json!({ "status": v["thread"]["status"], "turns": turn_summaries(&v["thread"]) }),
        ),
    );
    show(
        "turn/start with no thread/resume",
        &server
            .call(
                "turn/start",
                json!({ "threadId": thread_id, "input": [{ "type": "text", "text": "Reply with the word ok.", "text_elements": [] }] }),
            )
            .await,
    );
    let resumed = server
        .call("thread/resume", json!({ "threadId": thread_id }))
        .await?;
    println!(
        "thread/resume {{threadId}} result settings: {:#}",
        settings(&resumed)
    );
    for line in turn_summaries(&resumed["thread"]) {
        println!("  {line}");
    }
    run_turn(
        &mut server,
        &thread_id,
        "Reply with the code word again, and nothing else.",
        json!({}),
    )
    .await?;
    let killed = run_turns(
        &mut server,
        &[TurnSpec::new(
            &thread_id,
            "Write the numbers from 1 to 300 in English words, one number on each line.",
        )],
        Some(8),
    )
    .await?;
    killed.iter().for_each(|r| r.print());

    println!("\n== process C: resume after the kill in a turn, one turn, list");
    let mut server = AppServer::spawn(program, &log_path("lifecycle-c"), &[]).await?;
    server.handshake().await?;
    let resumed = server
        .call("thread/resume", json!({ "threadId": thread_id }))
        .await?;
    println!("thread/resume result settings: {:#}", settings(&resumed));
    for line in turn_summaries(&resumed["thread"]) {
        println!("  {line}");
    }
    run_turn(
        &mut server,
        &thread_id,
        "What is the code word? Reply with the code word only.",
        json!({}),
    )
    .await?;

    let listed = server
        .call(
            "thread/list",
            json!({ "cwd": cwd, "sourceKinds": ALL_SOURCE_KINDS }),
        )
        .await?;
    print_list("thread/list {cwd, sourceKinds: all}", &listed, None);
    server.drain(Duration::from_millis(500)).await;
    server.kill().await?;
    exec::print_rollout(&thread_id)?;
    println!("\nTHREAD ID: {thread_id}\nWORKDIR: {}", cwd.display());
    Ok(())
}

const ALL_SOURCE_KINDS: [&str; 10] = [
    "cli",
    "vscode",
    "exec",
    "appServer",
    "subAgent",
    "subAgentReview",
    "subAgentCompact",
    "subAgentThreadSpawn",
    "subAgentOther",
    "unknown",
];

/// Print the threads of a `thread/list` result. The spike prints the preview
/// only for a thread in `own_cwd` (or all threads when `own_cwd` is `None`),
/// because the other threads belong to the user.
fn print_list(label: &str, result: &Value, own_cwd: Option<&Path>) {
    let threads = result["data"].as_array().cloned().unwrap_or_default();
    println!(
        "{label}: {} threads, nextCursor={}",
        threads.len(),
        if result["nextCursor"].is_null() {
            "null"
        } else {
            "set"
        }
    );
    let mut by_source: BTreeMap<String, usize> = BTreeMap::new();
    for thread in &threads {
        *by_source.entry(thread["source"].to_string()).or_default() += 1;
        let own = own_cwd.is_none_or(|cwd| thread["cwd"].as_str() == cwd.to_str());
        if own {
            println!(
                "  id={} source={} status={} cwd={} createdAt={} updatedAt={} recencyAt={} model={} effort={} preview={} turns.len={:?}",
                thread["id"],
                thread["source"],
                thread["status"],
                thread["cwd"],
                thread["createdAt"],
                thread["updatedAt"],
                thread["recencyAt"],
                thread["model"],
                thread["reasoningEffort"],
                thread["preview"],
                thread["turns"].as_array().map(Vec::len),
            );
        }
    }
    println!("  count by source: {by_source:?}");
}

async fn multi(program: &Path, options: &Options) -> Result<()> {
    let cwd_a = fresh_workdir("multi-a")?;
    let cwd_b = fresh_workdir("multi-b")?;
    let mut server = AppServer::spawn(program, &log_path("multi"), &[]).await?;
    server.handshake().await?;
    let a = server
        .call("thread/start", start_params(options, &cwd_a))
        .await?;
    let b = server
        .call("thread/start", start_params(options, &cwd_b))
        .await?;
    let id_a = a["thread"]["id"].as_str().context("id")?.to_string();
    let id_b = b["thread"]["id"].as_str().context("id")?.to_string();
    println!("thread A {id_a} cwd {}", a["cwd"]);
    println!("thread B {id_b} cwd {}", b["cwd"]);
    let effort = json!({ "effort": options.effort });
    let reports = run_turns(
        &mut server,
        &[
            TurnSpec {
                thread_id: id_a.clone(),
                prompt: "Write the words alpha one, alpha two, and so on to alpha twenty, one on each line.".into(),
                extra: effort.clone(),
            },
            TurnSpec {
                thread_id: id_b.clone(),
                prompt: "Write the words beta one, beta two, and so on to beta twenty, one on each line.".into(),
                extra: effort,
            },
        ],
        None,
    )
    .await?;
    reports.iter().for_each(|r| r.print());
    show(
        "thread/loaded/list",
        &server.call("thread/loaded/list", json!({})).await,
    );
    server.drain(Duration::from_millis(500)).await;
    server.kill().await
}

const TOOL_PROMPT: &str =
    "Run the shell command `echo spike-tool-check` one time. Then reply with the word done.";

async fn tool(program: &Path, options: &Options) -> Result<()> {
    let cwd = workdir(options, "tool")?;
    let mut server = AppServer::spawn(program, &log_path("tool"), &[]).await?;
    server.handshake().await?;
    let mut params = start_params(options, &cwd);
    // With `never`, the server sends no approval request. Issue #12 examines approvals.
    params["approvalPolicy"] = json!("never");
    let started = server.call("thread/start", params).await?;
    let thread_id = started["thread"]["id"].as_str().context("id")?.to_string();
    run_turn(
        &mut server,
        &thread_id,
        options.prompt.as_deref().unwrap_or(TOOL_PROMPT),
        json!({ "effort": options.effort }),
    )
    .await?;
    println!("server requests seen: {:?}", server.server_requests);
    server.drain(Duration::from_millis(500)).await;
    server.kill().await
}

async fn settings_step(program: &Path, options: &Options) -> Result<()> {
    let cwd = workdir(options, "settings")?;
    let other = fresh_workdir("settings-other")?;
    println!("== process A: thread/start with explicit settings, one turn, kill");
    let mut server = AppServer::spawn(program, &log_path("settings-a"), &[]).await?;
    server.handshake().await?;
    let mut params = start_params(options, &cwd);
    params["approvalPolicy"] = json!("never");
    params["config"] = json!({ "model_reasoning_effort": options.effort });
    params["developerInstructions"] = json!("End each reply with the word ZETA.");
    println!("thread/start params: {params}");
    let started = server.call("thread/start", params).await?;
    println!("thread/start result settings: {:#}", settings(&started));
    let thread_id = started["thread"]["id"].as_str().context("id")?.to_string();

    // A second thread that gets no turn.
    let empty = server.call("thread/start", json!({ "cwd": cwd })).await?;
    let empty_id = empty["thread"]["id"].as_str().context("id")?.to_string();
    println!(
        "thread with no turn, started with only `cwd` (shows the defaults): {:#}",
        settings(&empty)
    );

    run_turn(
        &mut server,
        &thread_id,
        "Reply with the word ok.",
        json!({}),
    )
    .await?;
    server.drain(Duration::from_millis(500)).await;
    server.kill().await?;

    println!("\n== process B: thread/resume with only threadId");
    let mut server = AppServer::spawn(program, &log_path("settings-b"), &[]).await?;
    server.handshake().await?;
    let resumed = server
        .call("thread/resume", json!({ "threadId": thread_id }))
        .await?;
    println!(
        "thread/resume {{threadId}} result settings: {:#}",
        settings(&resumed)
    );
    show(
        "thread/resume of the thread with no turn",
        &server
            .call("thread/resume", json!({ "threadId": empty_id }))
            .await
            .map(|v| settings(&v)),
    );
    show(
        "thread/resume of an unknown ID",
        &server
            .call(
                "thread/resume",
                json!({ "threadId": "00000000-0000-7000-8000-000000000000" }),
            )
            .await,
    );
    server.kill().await?;

    println!("\n== process C: thread/resume with a different cwd");
    let mut server = AppServer::spawn(program, &log_path("settings-c"), &[]).await?;
    server.handshake().await?;
    let resumed = server
        .call(
            "thread/resume",
            json!({ "threadId": thread_id, "cwd": other }),
        )
        .await;
    show(
        "thread/resume {threadId, cwd}",
        &resumed.map(|v| settings(&v)),
    );
    server.kill().await?;
    exec::print_rollout(&thread_id)?;
    println!("\nTHREAD ID: {thread_id}\nWORKDIR: {}", cwd.display());
    Ok(())
}

async fn list(program: &Path, options: &Options) -> Result<()> {
    let cwd = options
        .workdir
        .as_ref()
        .context("--workdir <dir of the spike threads>")?
        .canonicalize()?;
    let mut server = AppServer::spawn(program, &log_path("list"), &[]).await?;
    server.handshake().await?;
    for (label, params) in [
        ("thread/list {}", json!({})),
        ("thread/list {cwd}", json!({ "cwd": cwd })),
        (
            "thread/list {cwd, sourceKinds: all}",
            json!({ "cwd": cwd, "sourceKinds": ALL_SOURCE_KINDS }),
        ),
        (
            "thread/list {sourceKinds: [cli], limit: 5}",
            json!({ "sourceKinds": ["cli"], "limit": 5 }),
        ),
        (
            "thread/list {sourceKinds: all, limit: 100}",
            json!({ "sourceKinds": ALL_SOURCE_KINDS, "limit": 100 }),
        ),
        (
            "thread/list {cwd, sourceKinds: all, sortKey: updated_at, limit: 1}",
            json!({ "cwd": cwd, "sourceKinds": ALL_SOURCE_KINDS, "sortKey": "updated_at", "limit": 1 }),
        ),
    ] {
        match server.call("thread/list", params).await {
            Ok(result) => print_list(label, &result, Some(&cwd)),
            Err(error) => println!("{label}: ERROR {error}"),
        }
    }
    server.kill().await
}

async fn as_resume(program: &Path, options: &Options) -> Result<()> {
    let thread_id = options.thread.as_deref().context("--thread")?;
    let mut server = AppServer::spawn(program, &log_path("as-resume"), &[]).await?;
    server.handshake().await?;
    let resumed = server
        .call("thread/resume", json!({ "threadId": thread_id }))
        .await?;
    println!("thread/resume result settings: {:#}", settings(&resumed));
    for line in turn_summaries(&resumed["thread"]) {
        println!("  {line}");
    }
    if let Some(prompt) = &options.prompt {
        run_turn(&mut server, thread_id, prompt, json!({})).await?;
    }
    server.drain(Duration::from_millis(500)).await;
    server.kill().await
}

// ---------------------------------------------------------------------------
// exec steps
// ---------------------------------------------------------------------------

fn effort_arg(options: &Options) -> String {
    format!("model_reasoning_effort=\"{}\"", options.effort)
}

async fn exec_new(program: &Path, options: &Options) -> Result<()> {
    let cwd = workdir(options, "exec")?;
    let out_file = cwd.join("last-message.txt");
    let mut args: Vec<String> = vec!["exec".into(), "--json".into()];
    if let Some(model) = &options.model {
        args.extend(["-m".into(), model.clone()]);
    }
    args.extend([
        "-c".into(),
        effort_arg(options),
        "-s".into(),
        options.sandbox.clone(),
        "--skip-git-repo-check".into(),
        "-C".into(),
        cwd.display().to_string(),
        "-o".into(),
        out_file.display().to_string(),
        "-".into(),
    ]);
    let prompt = options
        .prompt
        .as_deref()
        .unwrap_or("Remember this code word: PLUM-42. Reply with the word ok.");
    let proc_cwd = options.proc_cwd.clone().unwrap_or_else(|| cwd.clone());
    let report = exec::run(
        program,
        &args,
        &proc_cwd,
        Some(prompt),
        &log_path("exec-new"),
        exec::KillAt::Never,
    )
    .await?;
    println!("-o file: {:?}", std::fs::read_to_string(&out_file));
    if let Some(thread_id) = &report.thread_id {
        exec::print_rollout(thread_id)?;
        println!("\nTHREAD ID: {thread_id}");
    }
    println!("WORKDIR: {}", cwd.display());
    Ok(())
}

async fn exec_resume(program: &Path, options: &Options) -> Result<()> {
    let thread_id = options.thread.as_deref().context("--thread")?;
    let cwd = workdir(options, "exec")?;
    let mut args: Vec<String> = vec![
        "exec".into(),
        "resume".into(),
        thread_id.into(),
        "--json".into(),
    ];
    if !options.bare {
        if let Some(model) = &options.model {
            args.extend(["-m".into(), model.clone()]);
        }
        args.extend(["-c".into(), effort_arg(options)]);
    }
    args.push("--skip-git-repo-check".into());
    if !options.no_dash {
        args.push("-".into());
    }
    let prompt = options
        .prompt
        .as_deref()
        .unwrap_or("What is the code word? Reply with the code word only.");
    let proc_cwd = options.proc_cwd.clone().unwrap_or_else(|| cwd.clone());
    let kill_at = match options.kill_ms {
        Some(ms) => exec::KillAt::AfterTurnStarted(Duration::from_millis(ms)),
        None => exec::KillAt::Never,
    };
    exec::run(
        program,
        &args,
        &proc_cwd,
        Some(prompt),
        &log_path("exec-resume"),
        kill_at,
    )
    .await?;
    exec::print_rollout(thread_id)?;
    Ok(())
}
