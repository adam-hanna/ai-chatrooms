//! Spike #32: subscription route check and failure modes. Throwaway (PRD 13, M0).
//!
//! Each step starts one CLI in one credential state and prints the scrubbed
//! output. The results are in `docs/drivers.md`, "Subscription route (#32)".
//!
//! Safety rules of this spike:
//! - It never starts a login or a logout.
//! - It never reads a credential file or a Keychain item.
//! - "No credential" is an empty, throwaway configuration directory.
//! - An API-key variable gets only a value that contains `INVALID`.

mod opts;
mod scrub;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use opts::Opts;
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec, Line};

const PROMPT: &str = "Reply with the word ok.";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((step, rest)) = args.split_first() else {
        println!("{}", opts::USAGE);
        return Ok(());
    };
    let opts = Opts::parse(rest)?;

    // This spike can run inside a Claude Code session. That session puts its
    // own variables in the environment. Remove them here, before any thread
    // starts, so that no child gets them.
    let session_vars =
        opts::session_vars(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()));
    if opts.keep_session_vars {
        println!("session variables kept (names only): {session_vars:?}");
    } else {
        for name in &session_vars {
            // SAFETY: no other thread exists yet. The runtime starts below.
            unsafe { std::env::remove_var(name) };
        }
        println!("session variables removed (names only): {session_vars:?}");
    }

    tokio::runtime::Runtime::new()?.block_on(run(step, opts))
}

async fn run(step: &str, opts: Opts) -> Result<()> {
    let scratch = Scratch::new()?;
    let result = match step {
        "claude-status" => claude_status(&opts, &scratch).await,
        "claude-turn" => claude_turn(&opts, &scratch).await,
        "codex-status" => codex_status(&opts, &scratch).await,
        "codex-exec" => codex_exec(&opts, &scratch).await,
        "codex-app" => codex_app(&opts, &scratch).await,
        other => Err(anyhow::anyhow!("unknown step `{other}`\n{}", opts::USAGE)),
    };
    scratch.remove();
    result
}

/// Throwaway directories: a git repository as the working directory, and an
/// empty configuration directory. Both are deleted at the end of the step.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new() -> Result<Self> {
        let root = std::env::temp_dir().join(format!(
            "spike-route-{}-{}",
            std::process::id(),
            spike_harness::now_ms()
        ));
        std::fs::create_dir_all(root.join("work"))?;
        std::fs::create_dir_all(root.join("config"))?;
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root.join("work"))
            .status()
            .context("git init")?;
        if !status.success() {
            bail!("git init failed");
        }
        Ok(Self { root })
    }
    fn work(&self) -> PathBuf {
        self.root.join("work")
    }
    fn config(&self) -> PathBuf {
        self.root.join("config")
    }
    fn remove(&self) {
        std::fs::remove_dir_all(&self.root).ok();
    }
}

/// Build the child: the working directory, the log, the `--env` variables and
/// the empty configuration directory.
fn spec(
    program: &Path,
    args: Vec<String>,
    opts: &Opts,
    scratch: &Scratch,
    config_var: &str,
    label: &str,
) -> ChildSpec {
    let log = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../logs")
        .join(format!("route-{label}-{}.jsonl", spike_harness::now_ms()));
    let mut spec = ChildSpec::new(program)
        .args(args)
        .cwd(scratch.work())
        .log(log);
    for (name, value) in &opts.envs {
        spec = spec.keep_api_key_var(name).env(name, value);
    }
    if opts.empty_config {
        spec = spec.env(config_var, scratch.config().to_string_lossy());
    }
    for (name, content) in &opts.config_files {
        // The file goes only in the throwaway directory.
        std::fs::write(scratch.config().join(name), content).ok();
    }
    println!(
        "case: variables set (names only): {:?}; empty configuration directory: {}",
        opts.envs.iter().map(|(n, _)| n).collect::<Vec<_>>(),
        opts.empty_config
    );
    spec
}

fn show(prefix: &str, v: &Value) {
    println!("{prefix} {}", scrub::value(v, None, 4, 400));
}

fn show_stderr(child: &mut Child) {
    for line in child.drain_stderr() {
        println!("stderr: {}", scrub::text(&line, 600));
    }
}

/// Read stdout to the end, with a limit on the total time. Print each line
/// through `print`. Kill the child at the limit.
async fn finish(child: &mut Child, limit: Duration, mut print: impl FnMut(&Line)) -> Result<()> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            show_stderr(child);
            child.kill().await?;
            println!("exit: none. The child did not exit in {limit:?}. Killed.");
            return Ok(());
        }
        match tokio::time::timeout(left, child.recv()).await {
            Ok(Some(line)) => print(&line),
            Ok(None) => break,
            Err(_) => continue,
        }
    }
    let status = match tokio::time::timeout(Duration::from_secs(10), child.wait()).await {
        Ok(status) => status?.to_string(),
        Err(_) => {
            child.kill().await?;
            "none. Stdout closed but the child did not exit. Killed.".to_string()
        }
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    show_stderr(child);
    println!("exit: {status}");
    Ok(())
}

// ---------------------------------------------------------------- Claude Code

/// `claude auth status --json`: the login state with no turn spent.
async fn claude_status(opts: &Opts, scratch: &Scratch) -> Result<()> {
    let program = opts::program("SPIKE_CLAUDE_BIN", "claude");
    let args = vec!["auth".into(), "status".into(), "--json".into()];
    let mut child = Child::spawn(spec(
        &program,
        args,
        opts,
        scratch,
        "CLAUDE_CONFIG_DIR",
        "claude-status",
    ))
    .await?;
    child.close_stdin();
    let mut out = String::new();
    finish(&mut child, opts.timeout, |line| {
        out.push_str(&line.raw());
        out.push('\n');
    })
    .await?;
    match serde_json::from_str::<Value>(&out) {
        Ok(v) => show("stdout:", &v),
        Err(_) => println!("stdout: {}", scrub::text(&out, 600)),
    }
    Ok(())
}

fn print_claude_event(line: &Line) {
    let v = match line {
        Line::Text(t) => {
            println!("stdout text: {}", scrub::text(t, 600));
            return;
        }
        Line::Json(v) => v,
    };
    let kind = v["type"].as_str().unwrap_or("?");
    let subtype = v["subtype"].as_str().unwrap_or("");
    match (kind, subtype) {
        ("system", "init") => {
            let keys: Vec<&String> = v
                .as_object()
                .map(|o| o.keys().collect())
                .unwrap_or_default();
            println!(
                "system/init: apiKeySource={} served_by_anthropic={} model={}",
                v["apiKeySource"], v["served_by_anthropic"], v["model"]
            );
            if std::env::var_os("SPIKE_ROUTE_KEYS").is_some() {
                println!("system/init keys: {keys:?}");
            }
        }
        ("rate_limit_event", _) => show("rate_limit_event:", &v["rate_limit_info"]),
        ("result", _) => {
            // Only the fields that show the route or the error.
            let mut usage = serde_json::Map::new();
            for (model, u) in v["modelUsage"].as_object().into_iter().flatten() {
                usage.insert(
                    model.clone(),
                    json!({ "provider": u["provider"], "costBasis": u["costBasis"], "costUSD": u["costUSD"] }),
                );
            }
            show(
                "result:",
                &json!({
                    "subtype": v["subtype"],
                    "is_error": v["is_error"],
                    "api_error_status": v["api_error_status"],
                    "result": v["result"],
                    "errors": v["errors"],
                    "credential_expires_at": v["credential_expires_at"],
                    "total_cost_usd": v["total_cost_usd"],
                    "modelUsage": usage,
                }),
            );
        }
        ("control_response", _) => {
            // The reply to `initialize` is large. Only `account` shows the route.
            let inner = &v["response"];
            show(
                "control_response:",
                &json!({
                    "subtype": inner["subtype"],
                    "error": inner["error"],
                    "account": inner["response"]["account"],
                }),
            );
        }
        ("assistant", _) => {
            let text = v["message"]["content"][0]["text"].as_str().unwrap_or("");
            println!(
                "assistant: error={} text={:?}",
                v["error"],
                scrub::text(text, 300)
            );
        }
        _ => println!("event: {kind}/{subtype}"),
    }
}

/// One Claude Code turn. Default: one process per turn, the prompt on stdin.
/// `--long-lived`: stream-json input, an `initialize` control request first.
async fn claude_turn(opts: &Opts, scratch: &Scratch) -> Result<()> {
    let program = opts::program("SPIKE_CLAUDE_BIN", "claude");
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--tools",
        "",
        "--model",
    ]
    .map(String::from)
    .to_vec();
    args.push(opts.model.clone().unwrap_or_else(|| "haiku".into()));
    if opts.long_lived {
        args.extend(["--input-format".into(), "stream-json".into()]);
    }
    if opts.bare {
        // PRD 6.2 forbids `--bare`. The spike runs it one time to record why.
        args.push("--bare".into());
    }
    if let Some(settings) = &opts.settings {
        let path = scratch.root.join("settings.json");
        std::fs::write(&path, settings)?;
        args.extend(["--settings".into(), path.to_string_lossy().into()]);
    }
    args.extend(opts.extra.iter().cloned());

    let mut child = Child::spawn(spec(
        &program,
        args,
        opts,
        scratch,
        "CLAUDE_CONFIG_DIR",
        "claude-turn",
    ))
    .await?;

    if opts.long_lived {
        child
            .send(&json!({
                "type": "control_request",
                "request_id": "route-1",
                "request": { "subtype": "initialize" },
            }))
            .await?;
        // The reply to `initialize` comes before any turn starts.
        while let Some(line) = child.recv_timeout(Duration::from_secs(30)).await {
            print_claude_event(&line);
            if matches!(&line, Line::Json(v) if v["type"] == "control_response") {
                break;
            }
        }
        if !opts.no_turn {
            child
                .send(&json!({
                    "type": "user",
                    "message": { "role": "user", "content": PROMPT },
                }))
                .await?;
            let deadline = tokio::time::Instant::now() + opts.timeout;
            while let Ok(Some(line)) = tokio::time::timeout_at(deadline, child.recv()).await {
                print_claude_event(&line);
                if matches!(&line, Line::Json(v) if v["type"] == "result") {
                    break;
                }
            }
        }
    } else {
        child.send_raw(PROMPT).await?;
    }
    child.close_stdin();
    finish(&mut child, opts.timeout, print_claude_event).await
}

// ---------------------------------------------------------------------- Codex

/// `codex login status`: the login state with no turn spent.
async fn codex_status(opts: &Opts, scratch: &Scratch) -> Result<()> {
    let program = opts::program("SPIKE_CODEX_BIN", "codex");
    let args = vec!["login".into(), "status".into()];
    let mut child = Child::spawn(spec(
        &program,
        args,
        opts,
        scratch,
        "CODEX_HOME",
        "codex-status",
    ))
    .await?;
    child.close_stdin();
    finish(&mut child, opts.timeout, |line| {
        println!("stdout: {}", scrub::text(&line.raw(), 600));
    })
    .await
}

fn codex_overrides(opts: &Opts) -> Vec<String> {
    opts.configs
        .iter()
        .flat_map(|c| ["-c".to_string(), c.clone()])
        .collect()
}

/// One `codex exec --json` turn. The prompt goes on stdin.
async fn codex_exec(opts: &Opts, scratch: &Scratch) -> Result<()> {
    let program = opts::program("SPIKE_CODEX_BIN", "codex");
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--ephemeral",
        "--skip-git-repo-check",
        "-s",
        "read-only",
        "-c",
        "model_reasoning_effort=\"low\"",
    ]
    .map(String::from)
    .to_vec();
    if let Some(model) = &opts.model {
        args.extend(["-m".into(), model.clone()]);
    }
    args.extend(codex_overrides(opts));
    args.extend(opts.extra.iter().cloned());
    args.push("-".into());

    let mut child = Child::spawn(spec(
        &program,
        args,
        opts,
        scratch,
        "CODEX_HOME",
        "codex-exec",
    ))
    .await?;
    child.send_raw(PROMPT).await?;
    child.close_stdin();
    finish(&mut child, opts.timeout, |line| match line {
        Line::Json(v) => show("stdout:", v),
        Line::Text(t) => println!("stdout text: {}", scrub::text(t, 600)),
    })
    .await
}

/// Send one JSON-RPC request to `codex app-server` and wait for its reply.
/// Print each notification that comes before the reply.
async fn rpc(
    child: &mut Child,
    id: u64,
    method: &str,
    params: Value,
    wait: Duration,
) -> Option<Value> {
    child
        .send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
        .await
        .ok()?;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        match tokio::time::timeout_at(deadline, child.recv()).await {
            Ok(Some(Line::Json(v))) if v["id"] == id && v.get("method").is_none() => {
                show(
                    &format!("{method} ->"),
                    &json!({ "result": v.get("result"), "error": v.get("error") }),
                );
                return Some(v);
            }
            Ok(Some(line)) => print_codex_message(&line),
            Ok(None) => {
                println!("{method} -> no reply. Stdout closed.");
                return None;
            }
            Err(_) => {
                println!("{method} -> no reply in {wait:?}.");
                return None;
            }
        }
    }
}

fn print_codex_message(line: &Line) {
    match line {
        Line::Text(t) => println!("stdout text: {}", scrub::text(t, 600)),
        Line::Json(v) => {
            let method = v["method"].as_str().unwrap_or("?");
            if method.to_lowercase().contains("delta") {
                return;
            }
            let interesting = [
                "account/",
                "error",
                "turn/",
                "thread/tokenUsage",
                "authRecovery",
            ];
            if interesting.iter().any(|p| method.contains(p)) {
                show(&format!("notification {method}:"), &v["params"]);
            } else if method == "item/completed" {
                let item = &v["params"]["item"];
                println!(
                    "notification item/completed: type={} text={:?}",
                    item["type"],
                    scrub::text(item["text"].as_str().unwrap_or(""), 200)
                );
            } else {
                println!("notification {method}");
            }
        }
    }
}

/// `codex app-server`: `initialize`, then the account and rate-limit reads.
/// These spend no turn. `--turn` adds one thread and one turn.
async fn codex_app(opts: &Opts, scratch: &Scratch) -> Result<()> {
    let program = opts::program("SPIKE_CODEX_BIN", "codex");
    let mut args = vec!["app-server".to_string()];
    args.extend(codex_overrides(opts));
    args.extend(opts.extra.iter().cloned());
    let mut child = Child::spawn(spec(
        &program,
        args,
        opts,
        scratch,
        "CODEX_HOME",
        "codex-app",
    ))
    .await?;
    let wait = Duration::from_secs(30);

    rpc(
        &mut child,
        1,
        "initialize",
        json!({ "clientInfo": { "name": "spike-route", "title": "spike-route", "version": "0.0.0" } }),
        wait,
    )
    .await;
    child
        .send(&json!({ "jsonrpc": "2.0", "method": "initialized" }))
        .await?;
    // `refreshToken: false`: read the state only. Do not start a token refresh.
    rpc(
        &mut child,
        2,
        "account/read",
        json!({ "refreshToken": false }),
        wait,
    )
    .await;
    rpc(&mut child, 3, "account/rateLimits/read", Value::Null, wait).await;

    if opts.turn {
        let mut params = json!({
            "cwd": scratch.work(),
            "ephemeral": true,
            "sandbox": "read-only",
            "approvalPolicy": "never",
        });
        if let Some(model) = &opts.model {
            params["model"] = json!(model);
        }
        let thread = rpc(&mut child, 4, "thread/start", params, wait).await;
        let thread_id = thread.and_then(|v| v["result"]["thread"]["id"].as_str().map(String::from));
        if let Some(thread_id) = thread_id {
            rpc(
                &mut child,
                5,
                "turn/start",
                json!({
                    "threadId": thread_id,
                    "effort": "low",
                    "input": [{ "type": "text", "text": PROMPT }],
                }),
                wait,
            )
            .await;
            let deadline = tokio::time::Instant::now() + opts.timeout;
            loop {
                match tokio::time::timeout_at(deadline, child.recv()).await {
                    Ok(Some(line)) => {
                        print_codex_message(&line);
                        if matches!(&line, Line::Json(v) if v["method"] == "turn/completed") {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        println!("turn: no `turn/completed` in {:?}.", opts.timeout);
                        break;
                    }
                }
            }
            // The rate limits after the turn.
            rpc(&mut child, 6, "account/rateLimits/read", Value::Null, wait).await;
        }
    }

    show_stderr(&mut child);
    // app-server does not exit by itself while stdin is open. Close stdin and
    // give it a short time, then kill it.
    child.close_stdin();
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(status) => println!("exit after stdin closed: {}", status?),
        Err(_) => {
            child.kill().await?;
            println!("exit: none in 5 s after stdin closed. Killed.");
        }
    }
    show_stderr(&mut child);
    Ok(())
}
