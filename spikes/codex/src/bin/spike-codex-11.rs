//! Spike binary for issue #11: Codex context. Throwaway (PRD 13, M0).
//!
//! It tests compaction (`thread/compact/start`), the signals of a compaction
//! that Codex starts itself, and context usage, on `codex app-server` and on
//! `codex exec`. The results are in `docs/drivers.md`, "Context: compaction
//! and context usage (#11)". `spikes/README.md` tells how to run each step.
//!
//! Each step that spends real turns on the subscription says so in `USAGE`.

#[allow(dead_code)]
#[path = "../appserver.rs"]
mod appserver;
#[allow(dead_code)]
#[path = "../exec.rs"]
mod exec;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use appserver::{AppServer, Msg, short, turn_summaries};
use serde_json::{Value, json};

const USAGE: &str = "\
Usage: spike-codex-11 <step> [options]

Steps on `codex app-server`:
  manual    4 turns and 1 compaction. Start a thread, add context (the agent
            runs `seq`), call thread/compact/start, ask for the facts of turn 1,
            kill, resume on a new process.
  keep      2 turns and 1 compaction. Set `compact_prompt` in the `config` of
            thread/start and test if the compaction obeys it.
  auto      3 turns. Set `model_auto_compact_token_limit` in the `config` of
            thread/start, so that Codex starts a compaction itself.

Steps on `codex exec`:
  exec      2 turns. Usage from `turn.completed` and from the rollout file.
            With --limit, the second turn runs `seq` and Codex compacts.

No turn:
  rollout   Print the token counts and the compaction lines of the rollout
            file of --thread. It reads the file only.

Options:
  --model <name>    Model. Default: the default of the CLI.
  --effort <level>  Reasoning effort. Default: low.
  --limit <n>       Value of model_auto_compact_token_limit (auto, exec).
                    Default for auto: 16000.
  --seq <n>         The agent runs `seq 1 <n>` to add context. Default: 3000.
  --tool-limit <n>  Value of tool_output_token_limit. With the default of the
                    CLI, the agent sees only the first and last lines of a
                    long tool output, and the context does not grow much.
  --thread <id>     Thread ID for rollout.
";

/// A stand-in for the protocol card (#9 owns the real mechanism).
const CARD: &str = "End each reply with the word ZETA.";
const FACTS_PROMPT: &str = "Remember these three facts: the code word is PLUM-42, the project name is Heron, the port is 7431. Reply with the word ok.";
const ASK_PROMPT: &str =
    "What are the code word, the project name and the port? Reply with the three values only.";

struct Options {
    model: Option<String>,
    effort: String,
    limit: Option<u64>,
    seq: u64,
    tool_limit: Option<u64>,
    thread: Option<String>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        model: None,
        effort: "low".into(),
        limit: None,
        seq: 3000,
        tool_limit: None,
        thread: None,
    };
    let mut it = args.iter();
    while let Some(name) = it.next() {
        let value = it
            .next()
            .with_context(|| format!("{name} needs a value\n\n{USAGE}"))?
            .clone();
        match name.as_str() {
            "--model" => options.model = Some(value),
            "--effort" => options.effort = value,
            "--limit" => options.limit = Some(value.parse()?),
            "--seq" => options.seq = value.parse()?,
            "--tool-limit" => options.tool_limit = Some(value.parse()?),
            "--thread" => options.thread = Some(value),
            other => bail!("unknown option {other}\n\n{USAGE}"),
        }
    }
    Ok(options)
}

fn log_path(step: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate is in spikes/")
        .join("logs")
        .join(format!("codex-11-{step}-{}.jsonl", spike_harness::now_ms()))
}

/// Make a new directory with `git init`, outside this repository. Codex must
/// not load the `AGENTS.md` of this project.
fn fresh_workdir(name: &str) -> Result<PathBuf> {
    let dir =
        std::env::temp_dir().join(format!("spike-codex-11-{name}-{}", spike_harness::now_ms()));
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

fn seq_prompt(options: &Options) -> String {
    format!(
        "Run the shell command `seq 1 {}` one time, with no limit on the size of its output. Do not run other commands. Then reply with the word done.",
        options.seq
    )
}

// ---------------------------------------------------------------------------
// Token arithmetic. These functions have unit tests.
// ---------------------------------------------------------------------------

/// Context usage from one `thread/tokenUsage/updated` notification.
#[derive(Debug, PartialEq, Clone, Copy)]
struct ContextUsage {
    /// `tokenUsage.last.totalTokens`: the input and the output of the last
    /// model request. This is the size of the context after that request.
    context_tokens: u64,
    /// `tokenUsage.modelContextWindow`. `None` when the server sends `null`.
    context_window: Option<u64>,
}

impl ContextUsage {
    fn percent(&self) -> Option<f64> {
        let window = self.context_window?;
        if window == 0 {
            return None;
        }
        Some(self.context_tokens as f64 * 100.0 / window as f64)
    }
}

/// Read `params` of `thread/tokenUsage/updated` (app-server).
fn usage_from_notification(params: &Value) -> Option<ContextUsage> {
    let usage = params.get("tokenUsage")?;
    Some(ContextUsage {
        context_tokens: usage["last"]["totalTokens"].as_u64()?,
        context_window: usage["modelContextWindow"].as_u64(),
    })
}

/// Read one line of a rollout file. Only an `event_msg` line with
/// `payload.type == "token_count"` and an `info` object gives a value.
fn usage_from_rollout_line(line: &Value) -> Option<ContextUsage> {
    let payload = line.get("payload")?;
    if line["type"] != "event_msg" || payload["type"] != "token_count" {
        return None;
    }
    let info = payload.get("info")?;
    Some(ContextUsage {
        context_tokens: info["last_token_usage"]["total_tokens"].as_u64()?,
        context_window: info["model_context_window"].as_u64(),
    })
}

/// The last usage in a rollout file. `None` when the file has no usable
/// line. The format is not a promise of the vendor, so the reader fails closed.
fn last_usage_in_rollout(text: &str) -> Option<ContextUsage> {
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|line| usage_from_rollout_line(&line))
}

/// True when the notification is the start or the end of a compaction item.
fn is_compaction_item(method: &str, params: &Value) -> bool {
    matches!(method, "item/started" | "item/completed")
        && params["item"]["type"] == "contextCompaction"
}

// ---------------------------------------------------------------------------
// app-server helpers
// ---------------------------------------------------------------------------

/// What the spike saw from the start of one turn to its `turn/completed`.
#[derive(Default)]
struct Seen {
    /// Each notification, in order, with the deltas left out.
    events: Vec<(String, Value)>,
    text: String,
    status: String,
    turn_id: String,
    usages: Vec<ContextUsage>,
    compaction_items: usize,
    compacted_notifications: usize,
}

impl Seen {
    fn note(&mut self, method: &str, params: &Value) {
        match method {
            "item/agentMessage/delta" => return,
            "thread/tokenUsage/updated" => {
                if let Some(usage) = usage_from_notification(params) {
                    println!(
                        "  CONTEXT USAGE: {} tokens of {:?} = {}",
                        usage.context_tokens,
                        usage.context_window,
                        match usage.percent() {
                            Some(p) => format!("{p:.1}%"),
                            None => "unknown %".into(),
                        }
                    );
                    self.usages.push(usage);
                }
            }
            "thread/compacted" => self.compacted_notifications += 1,
            "item/completed" if params["item"]["type"] == "agentMessage" => {
                self.text
                    .push_str(params["item"]["text"].as_str().unwrap_or(""));
            }
            _ => {}
        }
        if is_compaction_item(method, params) {
            self.compaction_items += 1;
            println!("  COMPACTION ITEM: {method}");
        }
        println!("  {method} {}", short(params, 420));
        self.events.push((method.to_string(), params.clone()));
    }

    fn summary(&self, label: &str) {
        let order: Vec<String> = self
            .events
            .iter()
            .map(|(method, params)| match params["item"]["type"].as_str() {
                Some(kind) => format!("{method}:{kind}"),
                None => method.clone(),
            })
            .collect();
        println!(
            "SEEN {label}: turn={} status={} text={:?}",
            self.turn_id, self.status, self.text
        );
        println!("  order: {order:?}");
        println!(
            "  contextCompaction item events: {}, thread/compacted notifications: {}",
            self.compaction_items, self.compacted_notifications
        );
        println!("  usage after each model request: {:?}\n", self.usages);
    }
}

/// Read notifications until `turn/completed` of the thread, then for 1.5 s more.
async fn watch(server: &mut AppServer, thread_id: &str, label: &str) -> Result<Seen> {
    let mut seen = Seen::default();
    loop {
        let msg = server.recv(Duration::from_secs(180)).await?;
        let Msg::Notification { method, params } = msg else {
            continue;
        };
        seen.note(&method, &params);
        if method == "turn/started" && params["threadId"] == thread_id {
            seen.turn_id = params["turn"]["id"].as_str().unwrap_or("").to_string();
        }
        if method == "turn/completed" && params["threadId"] == thread_id {
            seen.status = params["turn"]["status"]
                .as_str()
                .unwrap_or("unknown")
                .to_string();
            break;
        }
    }
    for msg in server.drain(Duration::from_millis(1500)).await {
        if let Msg::Notification { method, params } = msg {
            seen.note(&method, &params);
        }
    }
    seen.summary(label);
    Ok(seen)
}

async fn turn(server: &mut AppServer, thread_id: &str, prompt: &str, label: &str) -> Result<Seen> {
    println!("\n== {label}: turn/start {prompt:?}");
    let result = server
        .call(
            "turn/start",
            json!({
                "threadId": thread_id,
                "input": [{ "type": "text", "text": prompt, "text_elements": [] }],
            }),
        )
        .await?;
    println!("  turn/start result {}", short(&result, 200));
    watch(server, thread_id, label).await
}

async fn compact(server: &mut AppServer, thread_id: &str) -> Result<Seen> {
    println!("\n== thread/compact/start");
    let result = server
        .call("thread/compact/start", json!({ "threadId": thread_id }))
        .await?;
    println!("  thread/compact/start result {result}");
    watch(server, thread_id, "compaction").await
}

/// Start the process, do the handshake, and print the evidence of the route
/// with no personal data.
async fn start_server(program: &Path, step: &str) -> Result<AppServer> {
    let mut server = AppServer::spawn(program, &log_path(step), &[]).await?;
    server.handshake().await?;
    let account = server.call("account/read", json!({})).await?;
    println!(
        "route: account.type={} planType present={}",
        account["account"]["type"],
        account["account"]["planType"].is_string()
    );
    Ok(server)
}

async fn start_thread(
    server: &mut AppServer,
    options: &Options,
    cwd: &Path,
    extra_config: Value,
) -> Result<String> {
    let mut config = json!({ "model_reasoning_effort": options.effort });
    if let Some(limit) = options.tool_limit {
        config["tool_output_token_limit"] = json!(limit);
    }
    if let Some(extra) = extra_config.as_object() {
        for (key, value) in extra {
            config[key] = value.clone();
        }
    }
    let mut params = json!({
        "cwd": cwd,
        "sandbox": "read-only",
        "approvalPolicy": "never",
        "developerInstructions": CARD,
        "config": config,
    });
    if let Some(model) = &options.model {
        params["model"] = json!(model);
    }
    let result = server.call("thread/start", params).await?;
    let thread_id = result["thread"]["id"]
        .as_str()
        .context("thread id")?
        .to_string();
    println!(
        "thread {thread_id} model={} effort={}",
        result["model"], result["reasoningEffort"]
    );
    Ok(thread_id)
}

fn check_facts(text: &str) {
    println!(
        "FACTS: PLUM-42={} Heron={} 7431={} card word ZETA={}",
        text.contains("PLUM-42"),
        text.contains("Heron"),
        text.contains("7431"),
        text.contains("ZETA")
    );
}

// ---------------------------------------------------------------------------
// Steps
// ---------------------------------------------------------------------------

async fn manual(program: &Path, options: &Options) -> Result<()> {
    let cwd = fresh_workdir("manual")?;
    let mut server = start_server(program, "manual-a").await?;
    let thread_id = start_thread(&mut server, options, &cwd, json!({})).await?;

    turn(&mut server, &thread_id, FACTS_PROMPT, "turn 1").await?;
    turn(&mut server, &thread_id, &seq_prompt(options), "turn 2").await?;
    let before = turn(&mut server, &thread_id, "Reply with the word ok.", "turn 3").await?;

    let compaction = compact(&mut server, &thread_id).await?;

    let read = server
        .call(
            "thread/read",
            json!({ "threadId": thread_id, "includeTurns": true }),
        )
        .await?;
    println!("thread/read after the compaction:");
    for line in turn_summaries(&read["thread"]) {
        println!("  {line}");
    }

    let after = turn(&mut server, &thread_id, ASK_PROMPT, "turn 4").await?;
    check_facts(&after.text);
    println!(
        "BEFORE AND AFTER: last usage before the compaction {:?}; usage in the compaction turn {:?}; first usage after {:?}",
        before.usages.last(),
        compaction.usages,
        after.usages.first()
    );

    server.kill().await?;

    println!("\n== new process: thread/resume");
    let mut server = start_server(program, "manual-b").await?;
    let resumed = server
        .call("thread/resume", json!({ "threadId": thread_id }))
        .await?;
    println!(
        "thread ID after the resume: {} (same: {})",
        resumed["thread"]["id"],
        resumed["thread"]["id"] == json!(thread_id)
    );
    for line in turn_summaries(&resumed["thread"]) {
        println!("  {line}");
    }
    for msg in server.drain(Duration::from_secs(3)).await {
        if let Msg::Notification { method, params } = msg
            && method == "thread/tokenUsage/updated"
        {
            println!(
                "  usage directly after thread/resume: {:?}",
                usage_from_notification(&params)
            );
        }
    }
    server.kill().await?;

    print_rollout(&thread_id)?;
    println!("\nTHREAD ID: {thread_id}\nWORKDIR: {}", cwd.display());
    Ok(())
}

async fn keep(program: &Path, options: &Options) -> Result<()> {
    let cwd = fresh_workdir("keep")?;
    let mut server = start_server(program, "keep").await?;
    let compact_prompt = "Write a short summary of the conversation for the next agent. The summary MUST contain this exact line: KEEP-MARKER KIWI-88.";
    let thread_id = start_thread(
        &mut server,
        options,
        &cwd,
        json!({ "compact_prompt": compact_prompt }),
    )
    .await?;
    turn(&mut server, &thread_id, FACTS_PROMPT, "turn 1").await?;
    compact(&mut server, &thread_id).await?;
    let after = turn(
        &mut server,
        &thread_id,
        "Your context can hold a summary of the earlier conversation. Does it hold a line that starts with KEEP-MARKER? Reply with that line only, or with the word none. Then give the code word.",
        "turn 2",
    )
    .await?;
    println!(
        "KEEP: marker KIWI-88 in the reply={} PLUM-42={} ZETA={}",
        after.text.contains("KIWI-88"),
        after.text.contains("PLUM-42"),
        after.text.contains("ZETA")
    );
    server.kill().await?;
    print_rollout(&thread_id)?;
    println!("\nTHREAD ID: {thread_id}\nWORKDIR: {}", cwd.display());
    Ok(())
}

async fn auto(program: &Path, options: &Options) -> Result<()> {
    let cwd = fresh_workdir("auto")?;
    let limit = options.limit.unwrap_or(16000);
    let mut server = start_server(program, "auto").await?;
    let thread_id = start_thread(
        &mut server,
        options,
        &cwd,
        json!({ "model_auto_compact_token_limit": limit }),
    )
    .await?;
    println!("model_auto_compact_token_limit = {limit}");
    let mut total = 0;
    for (label, prompt) in [
        ("turn 1", FACTS_PROMPT.to_string()),
        ("turn 2", seq_prompt(options)),
        ("turn 3", ASK_PROMPT.to_string()),
    ] {
        let seen = turn(&mut server, &thread_id, &prompt, label).await?;
        total += seen.compaction_items;
        if label == "turn 3" {
            check_facts(&seen.text);
        }
    }
    println!("contextCompaction item events in the 3 turns: {total}");
    server.kill().await?;
    print_rollout(&thread_id)?;
    println!("\nTHREAD ID: {thread_id}\nWORKDIR: {}", cwd.display());
    Ok(())
}

async fn exec_step(program: &Path, options: &Options) -> Result<()> {
    let cwd = fresh_workdir("exec")?;
    let mut common: Vec<String> = Vec::new();
    if let Some(model) = &options.model {
        common.extend(["-m".into(), model.clone()]);
    }
    common.extend([
        "-c".into(),
        format!("model_reasoning_effort=\"{}\"", options.effort),
    ]);
    if let Some(limit) = options.limit {
        common.extend([
            "-c".into(),
            format!("model_auto_compact_token_limit={limit}"),
        ]);
    }
    if let Some(limit) = options.tool_limit {
        common.extend(["-c".into(), format!("tool_output_token_limit={limit}")]);
    }

    let mut args: Vec<String> = vec!["exec".into(), "--json".into()];
    args.extend(common.clone());
    args.extend([
        "-s".into(),
        "read-only".into(),
        "--skip-git-repo-check".into(),
        "-C".into(),
        cwd.display().to_string(),
        "-".into(),
    ]);
    let report = exec::run(
        program,
        &args,
        &cwd,
        Some(FACTS_PROMPT),
        &log_path("exec-1"),
        exec::KillAt::Never,
    )
    .await?;
    let thread_id = report.thread_id.context("no thread ID")?;
    print_rollout(&thread_id)?;

    let mut args: Vec<String> = vec![
        "exec".into(),
        "resume".into(),
        thread_id.clone(),
        "--json".into(),
    ];
    args.extend(common);
    args.extend(["--skip-git-repo-check".into(), "-".into()]);
    let prompt = if options.limit.is_some() {
        format!("{} Then give the code word.", seq_prompt(options))
    } else {
        ASK_PROMPT.to_string()
    };
    let report = exec::run(
        program,
        &args,
        &cwd,
        Some(&prompt),
        &log_path("exec-2"),
        exec::KillAt::Never,
    )
    .await?;
    check_facts(&report.text);
    print_rollout(&thread_id)?;
    println!("\nTHREAD ID: {thread_id}\nWORKDIR: {}", cwd.display());
    Ok(())
}

/// Print the token counts and the compaction lines of a rollout file. The
/// output has numbers and key names only, no message text.
fn print_rollout(thread_id: &str) -> Result<()> {
    let Some(path) = exec::find_rollout(thread_id) else {
        println!("no rollout file for {thread_id}");
        return Ok(());
    };
    println!("\nrollout file of {thread_id}:");
    let text = std::fs::read_to_string(&path)?;
    for (index, line) in text.lines().enumerate() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = &value["payload"];
        let kind = value["type"].as_str().unwrap_or("?");
        let sub = payload["type"].as_str().unwrap_or("");
        if sub == "token_count" {
            let info = &payload["info"];
            println!(
                "  line {index}: token_count last={} total={} model_context_window={}",
                info["last_token_usage"], info["total_token_usage"], info["model_context_window"]
            );
        } else if kind == "compacted" || sub.contains("compact") {
            let keys: Vec<String> = payload
                .as_object()
                .map(|object| {
                    object
                        .iter()
                        .map(|(key, value)| match value {
                            Value::String(text) => format!("{key}: string({} chars)", text.len()),
                            Value::Array(items) => format!("{key}: array({} items)", items.len()),
                            other => format!("{key}: {other}"),
                        })
                        .collect()
                })
                .unwrap_or_default();
            println!("  line {index}: {kind}/{sub} {keys:?}");
        } else if kind == "event_msg" || kind == "turn_context" {
            println!("  line {index}: {kind}/{sub}");
        }
    }
    println!(
        "  last usage in the rollout file: {:?}",
        last_usage_in_rollout(&text)
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(step) = args.first().cloned() else {
        println!("{USAGE}");
        return Ok(());
    };
    let options = parse(&args[1..])?;
    if step == "rollout" {
        return print_rollout(options.thread.as_deref().context("--thread")?);
    }
    let program = spike_harness::preflight("codex", "codex", "SPIKE_CODEX_BIN").await?;
    println!("step: {step}\n");
    match step.as_str() {
        "manual" => manual(&program, &options).await,
        "keep" => keep(&program, &options).await,
        "auto" => auto(&program, &options).await,
        "exec" => exec_step(&program, &options).await,
        other => bail!("unknown step {other}\n\n{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_comes_from_last_and_window() {
        let params = json!({
            "threadId": "t", "turnId": "u",
            "tokenUsage": {
                "last": { "totalTokens": 1000, "inputTokens": 990, "cachedInputTokens": 900,
                          "cacheWriteInputTokens": 0, "outputTokens": 10, "reasoningOutputTokens": 0 },
                "total": { "totalTokens": 5000, "inputTokens": 4900, "cachedInputTokens": 0,
                           "cacheWriteInputTokens": 0, "outputTokens": 100, "reasoningOutputTokens": 0 },
                "modelContextWindow": 4000
            }
        });
        let usage = usage_from_notification(&params).unwrap();
        assert_eq!(usage.context_tokens, 1000);
        assert_eq!(usage.context_window, Some(4000));
        assert_eq!(usage.percent(), Some(25.0));
    }

    #[test]
    fn a_null_window_gives_no_percent() {
        let params =
            json!({ "tokenUsage": { "last": { "totalTokens": 7 }, "modelContextWindow": null } });
        let usage = usage_from_notification(&params).unwrap();
        assert_eq!(usage.context_window, None);
        assert_eq!(usage.percent(), None);
    }

    #[test]
    fn the_rollout_reader_takes_the_last_token_count_with_info() {
        let text = [
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":10},"model_context_window":100}}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":20},"model_context_window":100}}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#,
            "not json",
        ]
        .join("\n");
        let usage = last_usage_in_rollout(&text).unwrap();
        assert_eq!(usage.context_tokens, 20);
        assert_eq!(usage.percent(), Some(20.0));
    }

    #[test]
    fn the_rollout_reader_fails_closed() {
        assert_eq!(last_usage_in_rollout(""), None);
        assert_eq!(
            last_usage_in_rollout(r#"{"type":"event_msg","payload":{"type":"agent_message"}}"#),
            None
        );
        assert_eq!(
            last_usage_in_rollout(r#"{"type":"response_item","payload":{"type":"token_count"}}"#),
            None
        );
    }

    #[test]
    fn a_compaction_item_is_found_by_its_type() {
        let params = json!({ "item": { "type": "contextCompaction", "id": "x" } });
        assert!(is_compaction_item("item/started", &params));
        assert!(is_compaction_item("item/completed", &params));
        assert!(!is_compaction_item("turn/completed", &params));
        assert!(!is_compaction_item(
            "item/completed",
            &json!({ "item": { "type": "agentMessage" } })
        ));
    }
}
