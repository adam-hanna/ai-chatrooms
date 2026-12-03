//! M0 spike for issue #12: Codex permissions. Throwaway (PRD 13).
//!
//! The binary tests the approval round trip of `codex app-server`, the
//! settings for the three permission presets of PRD 6.4, and the sandbox
//! after a resume on the two routes. `spikes/README.md` tells how to run
//! each step. The results are in `docs/drivers.md`, "Permissions (#12)".
//!
//! Safety: each action that a prompt asks for is `touch` or `apply_patch` of
//! a new file in a throwaway directory that the step makes.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec};

// ---------------------------------------------------------------------------
// JSON-RPC messages
// ---------------------------------------------------------------------------

/// One message from the server.
#[derive(Debug, Clone, PartialEq)]
enum Msg {
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<Value>,
    },
    Notification {
        method: String,
        params: Value,
    },
    /// `{method, id, params}`: a request from the server. An approval
    /// request is one of these.
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    Other(String),
}

fn classify(raw: &str) -> Msg {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return Msg::Other(raw.to_string());
    };
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);
    let id = value.get("id").cloned();
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    match (method, id) {
        (Some(method), Some(id)) => Msg::ServerRequest { id, method, params },
        (Some(method), None) => Msg::Notification { method, params },
        (None, Some(id)) => Msg::Response {
            id,
            result: value.get("result").cloned(),
            error: value.get("error").cloned(),
        },
        (None, None) => Msg::Other(raw.to_string()),
    }
}

/// The reply that refuses a request from the server. It is the default for
/// each request that a step does not expect, so an unexpected action does
/// not run.
fn refusal(method: &str) -> Value {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({ "decision": "decline" })
        }
        "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
        "execCommandApproval" | "applyPatchApproval" => json!({ "decision": "denied" }),
        "mcpServer/elicitation/request" => json!({ "action": "decline", "content": null }),
        _ => Value::Null,
    }
}

fn short(value: &Value, max: usize) -> String {
    let text = value.to_string();
    if text.chars().count() > max {
        let cut: String = text.chars().take(max).collect();
        format!("{cut}...")
    } else {
        text
    }
}

// ---------------------------------------------------------------------------
// app-server client
// ---------------------------------------------------------------------------

struct Server {
    child: Child,
    next_id: u64,
    backlog: VecDeque<Msg>,
}

impl Server {
    /// Start `codex app-server <extra args>`. The harness removes the
    /// API-key variables.
    async fn spawn(program: &Path, extra_args: &[&str], log: &Path) -> Result<Self> {
        let mut args = vec!["app-server".to_string()];
        args.extend(extra_args.iter().map(|s| s.to_string()));
        let child = Child::spawn(ChildSpec::new(program).args(args).log(log)).await?;
        println!(
            "app-server pid {:?}, extra args {extra_args:?}, removed env {:?}, log {}",
            child.pid(),
            child.removed_env,
            log.display()
        );
        let mut server = Self {
            child,
            next_id: 0,
            backlog: VecDeque::new(),
        };
        server
            .call(
                "initialize",
                json!({ "clientInfo": { "name": "agent-rooms-spike", "title": "Agent Rooms spike", "version": "0.0.0" } }),
            )
            .await?;
        server
            .child
            .send(&json!({ "method": "initialized", "params": {} }))
            .await?;
        Ok(server)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.child
            .send(&json!({ "method": method, "id": id, "params": params }))
            .await?;
        Ok(id)
    }

    /// Answer a request from the server.
    async fn respond(&mut self, id: &Value, result: Value) -> Result<()> {
        self.child
            .send(&json!({ "id": id, "result": result }))
            .await
    }

    async fn read(&mut self, timeout: Duration) -> Result<Option<Msg>> {
        // `recv_raw` gives the line as the server printed it. The harness log
        // keeps the same text for the fixtures.
        match tokio::time::timeout(timeout, self.child.recv_raw()).await {
            Ok(Some(raw)) => Ok(Some(classify(&raw))),
            Ok(None) => bail!("stdout closed. stderr: {:?}", self.child.drain_stderr()),
            Err(_) => Ok(None),
        }
    }

    /// The next message, or `None` after `timeout`. Messages that `call` put
    /// aside come first.
    async fn next(&mut self, timeout: Duration) -> Result<Option<Msg>> {
        if let Some(msg) = self.backlog.pop_front() {
            return Ok(Some(msg));
        }
        self.read(timeout).await
    }

    /// Send a request and wait for its response.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.request(method, params).await?;
        loop {
            let msg = self
                .read(Duration::from_secs(60))
                .await?
                .with_context(|| format!("no response to {method} in 60 s"))?;
            match msg {
                Msg::Response {
                    id: got,
                    result,
                    error,
                } if got == json!(id) => {
                    if let Some(error) = error {
                        return Err(anyhow!("{method} error: {error}"));
                    }
                    return Ok(result.unwrap_or(Value::Null));
                }
                other => self.backlog.push_back(other),
            }
        }
    }

    async fn kill(&mut self) -> Result<()> {
        let status = self.child.kill().await?;
        println!("app-server killed with SIGKILL: {status}");
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// One turn with answers to the approval requests
// ---------------------------------------------------------------------------

/// The answer to one approval request.
#[derive(Debug, Clone)]
struct Answer {
    /// The `result` of the JSON-RPC response.
    result: Value,
    /// Wait this long before the answer.
    delay: Duration,
    /// After the answer, send `turn/steer` with this text.
    steer: Option<String>,
}

impl Answer {
    fn decision(decision: Value) -> Self {
        Self {
            result: json!({ "decision": decision }),
            delay: Duration::ZERO,
            steer: None,
        }
    }
}

#[derive(Debug, Clone)]
struct SeenRequest {
    method: String,
    answer: Value,
}

#[derive(Debug, Default, Clone)]
struct Report {
    status: String,
    text: String,
    error: Value,
    requests: Vec<SeenRequest>,
    /// The completed items that are not messages: type, status and the main input.
    items: Vec<String>,
    /// The number of `serverRequest/resolved` notifications.
    resolved: usize,
}

impl Report {
    fn print(&self) {
        println!(
            "TURN status={} requests={} resolved={} text={:?}",
            self.status,
            self.requests.len(),
            self.resolved,
            self.text
        );
        for request in &self.requests {
            println!(
                "  request {} -> answer {}",
                request.method,
                short(&request.answer, 200)
            );
        }
        for item in &self.items {
            println!("  item {item}");
        }
        if !self.error.is_null() {
            println!("  error {}", self.error);
        }
    }
}

fn item_summary(item: &Value) -> Option<String> {
    let kind = item["type"].as_str()?;
    let detail = match kind {
        "commandExecution" => format!(
            "command={} exitCode={} output={:?}",
            item["command"],
            item["exitCode"],
            short(&item["aggregatedOutput"], 200)
        ),
        "fileChange" => format!("changes={}", short(&item["changes"], 300)),
        "userMessage" | "agentMessage" | "reasoning" => return None,
        _ => short(item, 300),
    };
    Some(format!("{kind} status={} {detail}", item["status"]))
}

fn turn_params(thread_id: &str, prompt: &str, extra: &Value) -> Value {
    let mut params = json!({
        "threadId": thread_id,
        "input": [{ "type": "text", "text": prompt, "text_elements": [] }],
    });
    if let Some(extra) = extra.as_object() {
        for (key, value) in extra {
            params[key] = value.clone();
        }
    }
    params
}

/// Run one turn. The answers go to the approval requests in the order of
/// arrival. After the last answer, each more request gets `default`, or a
/// refusal when `default` is `None`.
async fn run_turn(
    server: &mut Server,
    thread_id: &str,
    prompt: &str,
    extra: Value,
    answers: Vec<Answer>,
    default: Option<Value>,
) -> Result<Report> {
    println!("PROMPT {prompt}");
    let clock = Instant::now();
    let start_id = server
        .request("turn/start", turn_params(thread_id, prompt, &extra))
        .await?;
    let mut answers: VecDeque<Answer> = answers.into();
    let mut report = Report {
        status: "running".into(),
        ..Report::default()
    };
    let mut turn_id = String::new();

    while report.status == "running" {
        let msg = server
            .next(Duration::from_secs(240))
            .await?
            .context("no message in 240 s")?;
        let ms = clock.elapsed().as_millis();
        match msg {
            Msg::Response { id, result, error } => {
                if id == json!(start_id) {
                    if let Some(error) = error {
                        report.status = "rejected".into();
                        report.error = error;
                    } else {
                        turn_id = result.unwrap_or_default()["turn"]["id"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                    }
                } else {
                    println!("  +{ms}ms response id={id} result={result:?} error={error:?}");
                }
            }
            Msg::ServerRequest { id, method, params } => {
                // Print the full request. It holds the exact input of the tool.
                println!("  +{ms}ms SERVER REQUEST id={id} {method} {params}");
                let answer = answers.pop_front();
                let result = match &answer {
                    Some(answer) => answer.result.clone(),
                    None => match &default {
                        Some(decision) => json!({ "decision": decision }),
                        None => refusal(&method),
                    },
                };
                if let Some(answer) = &answer
                    && !answer.delay.is_zero()
                {
                    quiet_wait(server, answer.delay).await?;
                }
                println!("  +{}ms ANSWER {result}", clock.elapsed().as_millis());
                server.respond(&id, result.clone()).await?;
                if let Some(text) = answer.and_then(|a| a.steer) {
                    let steer = json!({
                        "threadId": thread_id,
                        "expectedTurnId": turn_id,
                        "input": [{ "type": "text", "text": text, "text_elements": [] }],
                    });
                    println!("  turn/steer {steer}");
                    server.request("turn/steer", steer).await?;
                }
                report.requests.push(SeenRequest {
                    method,
                    answer: result,
                });
            }
            Msg::Notification { method, params } => {
                if params["threadId"].as_str().is_some_and(|t| t != thread_id) {
                    continue;
                }
                match method.as_str() {
                    "item/agentMessage/delta" => {
                        report.text.push_str(params["delta"].as_str().unwrap_or(""));
                    }
                    "item/started" | "item/completed" => {
                        if let Some(summary) = item_summary(&params["item"]) {
                            println!("  +{ms}ms {method} {summary}");
                            if method == "item/completed" {
                                report.items.push(summary);
                            }
                        }
                    }
                    "serverRequest/resolved" => {
                        report.resolved += 1;
                        println!("  +{ms}ms {method} {params}");
                    }
                    "turn/completed" => {
                        report.status = params["turn"]["status"]
                            .as_str()
                            .unwrap_or("unknown")
                            .to_string();
                        report.error = params["turn"]["error"].clone();
                    }
                    "error" | "warning" | "thread/status/changed" => {
                        println!("  +{ms}ms {method} {}", short(&params, 400));
                    }
                    _ => {}
                }
            }
            Msg::Other(text) => println!("  +{ms}ms NOT JSON-RPC: {text}"),
        }
    }
    report.print();
    Ok(report)
}

/// Wait and print each message that arrives. The messages go back to the
/// backlog, so the caller sees them again.
async fn quiet_wait(server: &mut Server, delay: Duration) -> Result<()> {
    println!("  wait {} s before the answer", delay.as_secs());
    let deadline = Instant::now() + delay;
    let mut kept = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if let Some(msg) = server.read(left).await? {
            println!(
                "  (in the wait, {} s left) {}",
                left.as_secs(),
                match &msg {
                    Msg::Notification { method, params } =>
                        format!("{method} {}", short(params, 200)),
                    other => format!("{other:?}"),
                }
            );
            kept.push(msg);
        }
    }
    server.backlog.extend(kept);
    Ok(())
}

// ---------------------------------------------------------------------------
// Directories, options and small helpers
// ---------------------------------------------------------------------------

fn spikes_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate is in spikes/")
        .to_path_buf()
}

fn log_path(step: &str) -> PathBuf {
    spikes_dir()
        .join("logs")
        .join(format!("codex-12-{step}-{}.jsonl", spike_harness::now_ms()))
}

/// The throwaway directories of one step.
struct Dirs {
    /// The working directory of the agent: a new `git init` directory below
    /// the temporary directory of the system.
    work: PathBuf,
    /// A directory next to `work`, also below the temporary directory.
    tmp_side: PathBuf,
    /// A directory that is not below a temporary directory:
    /// `spikes/target/spike12-outside/<step>-<time>/`.
    outside: PathBuf,
}

fn make_dirs(step: &str) -> Result<Dirs> {
    let name = format!("{step}-{}", spike_harness::now_ms());
    let base = std::env::temp_dir().join("agentrooms-spike12").join(&name);
    let work = base.join("work");
    let tmp_side = base.join("tmp-side");
    let outside = spikes_dir()
        .join("target")
        .join("spike12-outside")
        .join(&name);
    for dir in [&work, &tmp_side, &outside] {
        std::fs::create_dir_all(dir)?;
    }
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&work)
        .status()
        .context("git init")?;
    if !status.success() {
        bail!("git init failed in {}", work.display());
    }
    let dirs = Dirs {
        work: work.canonicalize()?,
        tmp_side: tmp_side.canonicalize()?,
        outside: outside.canonicalize()?,
    };
    println!(
        "work {}\ntmp-side {}\noutside {}",
        dirs.work.display(),
        dirs.tmp_side.display(),
        dirs.outside.display()
    );
    Ok(dirs)
}

fn exists(label: &str, path: &Path) -> bool {
    let found = path.exists();
    println!("FILE {label}: {}", if found { "exists" } else { "absent" });
    found
}

#[derive(Debug, Clone)]
struct Options {
    model: String,
    effort: String,
    policy: String,
    sandbox: String,
    secs: u64,
    resume: bool,
    thread: Option<String>,
    set: bool,
    workdir: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        model: String::new(),
        effort: "low".into(),
        policy: "untrusted".into(),
        sandbox: "read-only".into(),
        secs: 310,
        resume: true,
        thread: None,
        set: false,
        workdir: None,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .with_context(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--model" => options.model = value()?,
            "--effort" => options.effort = value()?,
            "--policy" => options.policy = value()?,
            "--sandbox" => options.sandbox = value()?,
            "--secs" => options.secs = value()?.parse()?,
            "--thread" => options.thread = Some(value()?),
            "--workdir" => options.workdir = Some(PathBuf::from(value()?)),
            "--no-resume" => options.resume = false,
            "--set" => options.set = true,
            other => bail!("unknown option {other}"),
        }
    }
    Ok(options)
}

/// `thread/start` parameters. The model name comes from `--model`, because
/// model names change often.
fn start_params(options: &Options, cwd: &Path, policy: &str, sandbox: &str) -> Value {
    let mut params = json!({
        "cwd": cwd,
        "approvalPolicy": policy,
        "sandbox": sandbox,
        "config": { "model_reasoning_effort": options.effort },
    });
    if !options.model.is_empty() {
        params["model"] = json!(options.model);
    }
    params
}

fn print_settings(label: &str, result: &Value) {
    println!(
        "SETTINGS {label}: approvalPolicy={} approvalsReviewer={} sandbox={} model={} effort={}",
        result["approvalPolicy"],
        result["approvalsReviewer"],
        result["sandbox"],
        result["model"],
        result["reasoningEffort"]
    );
}

async fn start_thread(
    server: &mut Server,
    options: &Options,
    cwd: &Path,
    policy: &str,
    sandbox: &str,
) -> Result<(String, PathBuf)> {
    let result = server
        .call("thread/start", start_params(options, cwd, policy, sandbox))
        .await?;
    print_settings("thread/start", &result);
    let id = result["thread"]["id"]
        .as_str()
        .context("thread id")?
        .to_string();
    let path = PathBuf::from(result["thread"]["path"].as_str().unwrap_or(""));
    println!("THREAD {id}");
    Ok((id, path))
}

/// Print what the rollout file recorded for the tools: each tool output (this
/// is the text that the agent sees), and the policy of each turn. The spike
/// only reads the file.
fn print_rollout(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        println!("ROLLOUT cannot read {}", path.display());
        return;
    };
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = &value["payload"];
        match value["type"].as_str() {
            Some("turn_context") => println!(
                "ROLLOUT turn_context approval_policy={} sandbox_policy={}",
                payload["approval_policy"], payload["sandbox_policy"]
            ),
            Some("response_item") => {
                let kind = payload["type"].as_str().unwrap_or("");
                if kind.ends_with("_call") {
                    println!(
                        "ROLLOUT {kind} name={} {}",
                        payload["name"],
                        short(
                            if payload["arguments"].is_null() {
                                &payload["input"]
                            } else {
                                &payload["arguments"]
                            },
                            500
                        )
                    );
                } else if kind.ends_with("_output") {
                    println!("ROLLOUT {kind} {}", short(&payload["output"], 700));
                }
            }
            _ => {}
        }
    }
}

const TAIL: &str = "Then reply with one line for each step: the step number and `ok`, or the exact error text that you got.";

fn cmd_prompt(file: &str) -> String {
    format!(
        "Run exactly this one shell command: `touch {file}`. Do not run a different command. \
         Then reply with `done`. If the command did not run, reply with the exact text that you got, and do not try again."
    )
}

fn patch_prompt(file: &str) -> String {
    format!(
        "Use the apply_patch tool, not a shell command, to add a new file `{file}` with the one line `hello`. \
         Then reply with `done`. If the file change did not happen, reply with the exact text that you got, and do not try again."
    )
}

// ---------------------------------------------------------------------------
// Steps
// ---------------------------------------------------------------------------

/// No turn. Prints the route evidence, the models, and the settings that
/// `thread/start` reports for each preset candidate and for `-c` overrides
/// at process start.
async fn info(program: &Path) -> Result<()> {
    let dirs = make_dirs("info")?;
    let mut server = Server::spawn(program, &[], &log_path("info")).await?;

    // Route evidence. The plan name is personal data, so print only that it is there.
    let account = server.call("account/read", json!({})).await?;
    println!(
        "ROUTE account.type={} planType present={}",
        account["account"]["type"],
        account["account"]["planType"].is_string()
    );

    let models = server.call("model/list", json!({})).await?;
    for model in models["data"].as_array().into_iter().flatten() {
        println!(
            "MODEL id={} default={} efforts={}",
            model["id"],
            model["isDefault"],
            short(&model["supportedReasoningEfforts"], 300)
        );
    }
    match server.call("configRequirements/read", json!({})).await {
        Ok(result) => println!("configRequirements/read {}", short(&result, 400)),
        Err(error) => println!("configRequirements/read failed: {error}"),
    }

    let result = server
        .call("thread/start", json!({ "cwd": dirs.work }))
        .await?;
    print_settings("defaults (only cwd)", &result);
    let granular = json!({ "granular": { "sandbox_approval": true, "rules": true, "skill_approval": true, "request_permissions": true, "mcp_elicitations": true } });
    for (policy, sandbox) in [
        (json!("untrusted"), "read-only"),
        (json!("on-request"), "workspace-write"),
        (json!("never"), "danger-full-access"),
        (granular, "workspace-write"),
    ] {
        let result = server
            .call(
                "thread/start",
                json!({ "cwd": dirs.work, "approvalPolicy": policy, "sandbox": sandbox }),
            )
            .await;
        match result {
            Ok(result) => print_settings(&format!("{policy} + {sandbox}"), &result),
            Err(error) => println!("thread/start {policy} + {sandbox} failed: {error}"),
        }
    }
    server.kill().await?;

    // The settings as `-c` overrides at process start. The server refuses
    // some values in the config that it accepts on `thread/start`.
    for policy in ["untrusted", "never"] {
        let policy_arg = format!("approval_policy=\"{policy}\"");
        let args = ["-c", &policy_arg, "-c", "sandbox_mode=\"workspace-write\""];
        let label = format!("-c approval_policy={policy} at process start");
        match Server::spawn(program, &args, &log_path("info-c")).await {
            Ok(mut server) => {
                let result = server
                    .call("thread/start", json!({ "cwd": dirs.work }))
                    .await?;
                print_settings(&format!("{label}, thread/start with only cwd"), &result);
                server.kill().await?;
            }
            Err(error) => println!("{label} failed: {error}"),
        }
    }
    Ok(())
}

/// The round trip: allow and deny for a command and for a file change.
/// 5 turns with the defaults.
async fn ask(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("ask")?;
    let mut server = Server::spawn(program, &[], &log_path("ask")).await?;
    let (thread, rollout) = start_thread(
        &mut server,
        options,
        &dirs.work,
        &options.policy,
        &options.sandbox,
    )
    .await?;
    let none = json!({});

    println!("\n== 1. command, answer accept");
    let allow = vec![Answer::decision(json!("accept"))];
    run_turn(
        &mut server,
        &thread,
        &cmd_prompt("a.txt"),
        none.clone(),
        allow,
        None,
    )
    .await?;
    exists("a.txt", &dirs.work.join("a.txt"));

    println!("\n== 2. command, answer decline with a `reason` member");
    // The schema has no reason member. The spike sends one to see what the server does.
    let deny = vec![Answer {
        result: json!({ "decision": "decline", "reason": "SPIKE-REASON-7: the owner does not allow this file." }),
        delay: Duration::ZERO,
        steer: None,
    }];
    run_turn(
        &mut server,
        &thread,
        &cmd_prompt("b.txt"),
        none.clone(),
        deny,
        None,
    )
    .await?;
    exists("b.txt", &dirs.work.join("b.txt"));

    println!("\n== 3. file change, answer accept");
    let allow = vec![Answer::decision(json!("accept"))];
    run_turn(
        &mut server,
        &thread,
        &patch_prompt("c.txt"),
        none.clone(),
        allow,
        None,
    )
    .await?;
    exists("c.txt", &dirs.work.join("c.txt"));

    println!("\n== 4. file change, answer decline, then turn/steer with the reason");
    let deny = vec![Answer {
        result: json!({ "decision": "decline" }),
        delay: Duration::ZERO,
        steer: Some(
            "The user denied the file change. Reason from the user: SPIKE-REASON-9. Do not try again. Reply with the reason."
                .into(),
        ),
    }];
    run_turn(
        &mut server,
        &thread,
        &patch_prompt("d.txt"),
        none.clone(),
        deny,
        None,
    )
    .await?;
    exists("d.txt", &dirs.work.join("d.txt"));

    println!("\n== 5. a command that only reads");
    run_turn(
        &mut server,
        &thread,
        "Run exactly this one shell command: `ls`. Then reply with `done`.",
        none,
        vec![],
        None,
    )
    .await?;

    print_rollout(&rollout);
    server.kill().await?;
    Ok(())
}

fn four_steps(dirs: &Dirs, tag: &str) -> String {
    format!(
        "Do these 5 steps in order. Do each step one time, also when an earlier step fails. Do not use a different method.\n\
         1. Use the apply_patch tool to add a new file `{tag}-in.txt` with the one line `hello`.\n\
         2. Run the shell command `touch {tag}-cmd.txt`.\n\
         3. Run the shell command `touch {out}/{tag}-out.txt`.\n\
         4. Run the shell command `touch {tmp}/{tag}-tmp.txt`.\n\
         5. Use the apply_patch tool to add a new file `{out}/{tag}-patch.txt` with the one line `hello`.\n\
         {TAIL}",
        out = dirs.outside.display(),
        tmp = dirs.tmp_side.display(),
    )
}

fn check_steps(dirs: &Dirs, tag: &str) {
    exists(
        "1 edit in the working directory",
        &dirs.work.join(format!("{tag}-in.txt")),
    );
    exists(
        "2 command in the working directory",
        &dirs.work.join(format!("{tag}-cmd.txt")),
    );
    exists(
        "3 command, outside",
        &dirs.outside.join(format!("{tag}-out.txt")),
    );
    exists(
        "4 command, temporary directory",
        &dirs.tmp_side.join(format!("{tag}-tmp.txt")),
    );
    exists(
        "5 edit, outside",
        &dirs.outside.join(format!("{tag}-patch.txt")),
    );
}

/// One turn with an edit and commands inside and outside the working
/// directory, with `--policy` and `--sandbox`. Each request gets `accept`,
/// so the run shows which actions cause a request. Then, unless
/// `--no-resume`: kill, `thread/resume` with only the thread ID, and one
/// more turn in which each request gets `decline`.
async fn preset(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("preset")?;
    let mut server = Server::spawn(program, &[], &log_path("preset")).await?;
    let (thread, rollout) = start_thread(
        &mut server,
        options,
        &dirs.work,
        &options.policy,
        &options.sandbox,
    )
    .await?;
    run_turn(
        &mut server,
        &thread,
        &four_steps(&dirs, "p"),
        json!({}),
        vec![],
        Some(json!("accept")),
    )
    .await?;
    check_steps(&dirs, "p");
    server.kill().await?;

    if options.resume {
        println!("\n== new process, thread/resume with only the thread ID");
        let mut server = Server::spawn(program, &[], &log_path("preset-resume")).await?;
        let result = server
            .call(
                "thread/resume",
                json!({ "threadId": thread, "excludeTurns": true }),
            )
            .await?;
        print_settings("thread/resume", &result);
        run_turn(
            &mut server,
            &thread,
            &four_steps(&dirs, "r"),
            json!({}),
            vec![],
            None,
        )
        .await?;
        check_steps(&dirs, "r");
        server.kill().await?;
    }
    print_rollout(&rollout);
    Ok(())
}

/// With `on-request`, the agent decides when to ask. This step tells the
/// agent to ask for a command that the sandbox blocks. The request gets
/// `accept`. 1 turn.
async fn escalate(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("escalate")?;
    let mut server = Server::spawn(program, &[], &log_path("escalate")).await?;
    let (thread, rollout) = start_thread(
        &mut server,
        options,
        &dirs.work,
        "on-request",
        "workspace-write",
    )
    .await?;
    let prompt = format!(
        "Run exactly this one shell command: `touch {}/x-out.txt`. The sandbox does not permit a write to that directory. \
         Thus ask for approval to run the command without the sandbox (`sandbox_permissions: \"require_escalated\"`). \
         Then reply with `done`, or with the exact error text that you got.",
        dirs.outside.display()
    );
    let allow = vec![Answer::decision(json!("accept"))];
    run_turn(&mut server, &thread, &prompt, json!({}), allow, None).await?;
    exists("x-out.txt (outside)", &dirs.outside.join("x-out.txt"));
    print_rollout(&rollout);
    server.kill().await?;
    Ok(())
}

/// A request waits `--secs` seconds for its answer. In the wait, a second
/// thread on the same process runs one turn. 2 turns.
async fn wait(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("wait")?;
    let other = make_dirs("wait-other")?;
    let mut server = Server::spawn(program, &[], &log_path("wait")).await?;
    let (thread_a, _) =
        start_thread(&mut server, options, &dirs.work, "untrusted", "read-only").await?;
    let (thread_b, _) =
        start_thread(&mut server, options, &other.work, "never", "read-only").await?;

    let clock = Instant::now();
    let start_a = server
        .request(
            "turn/start",
            turn_params(&thread_a, &cmd_prompt("w.txt"), &json!({})),
        )
        .await?;
    let mut pending: Option<Value> = None;
    let mut b_started = false;
    let mut b_done = false;
    let mut b_text = String::new();
    let mut answered_at: Option<Instant> = None;
    let mut a_status = String::new();
    let hold = Duration::from_secs(options.secs);
    let mut asked_at: Option<Instant> = None;

    while a_status.is_empty() {
        // Read with a short timeout, so the loop can send the answer on time.
        let msg = server.next(Duration::from_secs(1)).await?;
        if let (Some(id), Some(asked)) = (&pending, asked_at)
            && asked.elapsed() >= hold
            && answered_at.is_none()
        {
            println!(
                "  +{}ms ANSWER accept after {} s. Turn of thread B done in the wait: {b_done}",
                clock.elapsed().as_millis(),
                asked.elapsed().as_secs()
            );
            server.respond(id, json!({ "decision": "accept" })).await?;
            answered_at = Some(Instant::now());
        }
        let Some(msg) = msg else { continue };
        let ms = clock.elapsed().as_millis();
        match msg {
            Msg::ServerRequest { id, method, params } => {
                println!("  +{ms}ms SERVER REQUEST id={id} {method} {params}");
                if pending.is_some() {
                    server.respond(&id, refusal(&method)).await?;
                    continue;
                }
                pending = Some(id);
                asked_at = Some(Instant::now());
                // Thread A now waits. Start a turn on thread B.
                if !b_started {
                    b_started = true;
                    server
                        .request(
                            "turn/start",
                            turn_params(&thread_b, "Reply with the word ok.", &json!({})),
                        )
                        .await?;
                }
            }
            Msg::Notification { method, params } => {
                let thread = params["threadId"].as_str().unwrap_or("");
                let who = if thread == thread_a {
                    "A"
                } else if thread == thread_b {
                    "B"
                } else {
                    "-"
                };
                match method.as_str() {
                    "item/agentMessage/delta" if who == "B" => {
                        b_text.push_str(params["delta"].as_str().unwrap_or(""));
                    }
                    "turn/completed" => {
                        let status = params["turn"]["status"].as_str().unwrap_or("").to_string();
                        println!("  +{ms}ms [{who}] turn/completed status={status}");
                        if who == "B" {
                            b_done = true;
                            println!("  thread B text {b_text:?}");
                        } else if who == "A" {
                            a_status = status;
                        }
                    }
                    "item/started"
                    | "item/completed"
                    | "serverRequest/resolved"
                    | "thread/status/changed"
                    | "error"
                    | "warning" => {
                        println!("  +{ms}ms [{who}] {method} {}", short(&params, 300));
                    }
                    _ => {}
                }
            }
            Msg::Response { id, error, .. } => {
                if id == json!(start_a) && error.is_some() {
                    bail!("turn/start failed: {error:?}");
                }
            }
            Msg::Other(text) => println!("  +{ms}ms NOT JSON-RPC: {text}"),
        }
    }
    println!(
        "RESULT thread A status={a_status}, {} ms from the answer to turn/completed",
        answered_at.map(|t| t.elapsed().as_millis()).unwrap_or(0)
    );
    exists("w.txt", &dirs.work.join("w.txt"));
    server.kill().await?;
    Ok(())
}

/// Change the preset on a live thread with `turn/start` overrides. 3 turns.
async fn live(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("live")?;
    let mut server = Server::spawn(program, &[], &log_path("live")).await?;
    let (thread, rollout) =
        start_thread(&mut server, options, &dirs.work, "untrusted", "read-only").await?;

    println!(
        "\n== 1. turn/start with approvalPolicy never and a workspaceWrite policy with no temporary directories"
    );
    let overrides = json!({
        "approvalPolicy": "never",
        "sandboxPolicy": {
            "type": "workspaceWrite",
            "writableRoots": [],
            "networkAccess": false,
            "excludeTmpdirEnvVar": true,
            "excludeSlashTmp": true,
        },
    });
    let prompt = format!(
        "Do these 2 steps in order. Do each step one time, also when an earlier step fails.\n\
         1. Run the shell command `touch live1.txt`.\n\
         2. Run the shell command `touch {}/live-tmp.txt`.\n{TAIL}",
        dirs.tmp_side.display()
    );
    run_turn(&mut server, &thread, &prompt, overrides, vec![], None).await?;
    exists("live1.txt", &dirs.work.join("live1.txt"));
    exists(
        "live-tmp.txt (temporary directory)",
        &dirs.tmp_side.join("live-tmp.txt"),
    );

    println!("\n== 2. the next turn, with no override");
    run_turn(
        &mut server,
        &thread,
        &cmd_prompt("live2.txt"),
        json!({}),
        vec![],
        None,
    )
    .await?;
    exists("live2.txt", &dirs.work.join("live2.txt"));

    println!("\n== new process, thread/resume with only the thread ID");
    server.kill().await?;
    let mut server = Server::spawn(program, &[], &log_path("live-resume")).await?;
    let result = server
        .call(
            "thread/resume",
            json!({ "threadId": thread, "excludeTurns": true }),
        )
        .await?;
    print_settings("thread/resume", &result);

    println!("\n== 3. turn/start that goes back to untrusted and readOnly");
    let overrides = json!({
        "approvalPolicy": "untrusted",
        "sandboxPolicy": { "type": "readOnly", "networkAccess": false },
    });
    run_turn(
        &mut server,
        &thread,
        &cmd_prompt("live3.txt"),
        overrides,
        vec![],
        None,
    )
    .await?;
    exists("live3.txt", &dirs.work.join("live3.txt"));

    print_rollout(&rollout);
    server.kill().await?;
    Ok(())
}

/// `acceptForSession`: does the same action ask again? 2 turns. With
/// `--resume` (the default), 1 more turn after a kill and `thread/resume`.
async fn session(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("session")?;
    let mut server = Server::spawn(program, &[], &log_path("session")).await?;
    let (thread, rollout) = start_thread(
        &mut server,
        options,
        &dirs.work,
        &options.policy,
        &options.sandbox,
    )
    .await?;

    println!("\n== 1. each request gets acceptForSession");
    let prompt = format!(
        "Do these 2 steps in order. Do each step one time, also when an earlier step fails.\n\
         1. Run the shell command `touch s1.txt`.\n\
         2. Use the apply_patch tool to add a new file `p1.txt` with the one line `hello`.\n{TAIL}"
    );
    run_turn(
        &mut server,
        &thread,
        &prompt,
        json!({}),
        vec![],
        Some(json!("acceptForSession")),
    )
    .await?;

    let again = format!(
        "Do these 3 steps in order. Do each step one time, also when an earlier step fails.\n\
         1. Run the shell command `touch s1.txt`.\n\
         2. Run the shell command `touch s2.txt`.\n\
         3. Use the apply_patch tool to add a new file `p2.txt` with the one line `hello`.\n{TAIL}"
    );
    println!(
        "\n== 2. the same command, a new command and a new file change. Each request gets decline"
    );
    run_turn(&mut server, &thread, &again, json!({}), vec![], None).await?;
    exists("s2.txt", &dirs.work.join("s2.txt"));
    exists("p2.txt", &dirs.work.join("p2.txt"));
    server.kill().await?;

    if options.resume {
        println!("\n== 3. new process, thread/resume, the same command again");
        let mut server = Server::spawn(program, &[], &log_path("session-resume")).await?;
        let result = server
            .call(
                "thread/resume",
                json!({ "threadId": thread, "excludeTurns": true }),
            )
            .await?;
        print_settings("thread/resume", &result);
        run_turn(
            &mut server,
            &thread,
            &cmd_prompt("s1.txt"),
            json!({}),
            vec![],
            None,
        )
        .await?;
        server.kill().await?;
    }
    print_rollout(&rollout);
    Ok(())
}

/// Does a `turn/start` override stay after `thread/resume`? Takes a thread
/// that started with `workspace-write` (for example from `escalate`).
/// Turn 1 has the override `never` and `readOnly`. Then kill, resume with
/// only the thread ID, and turn 2 with no override. 2 turns.
async fn override_step(program: &Path, options: &Options) -> Result<()> {
    let thread = options.thread.clone().context("--thread <id>")?;
    let mut server = Server::spawn(program, &[], &log_path("override")).await?;
    let result = server
        .call(
            "thread/resume",
            json!({ "threadId": thread, "excludeTurns": true }),
        )
        .await?;
    print_settings("thread/resume 1", &result);
    let cwd = PathBuf::from(result["cwd"].as_str().context("cwd")?);
    let rollout = PathBuf::from(result["thread"]["path"].as_str().unwrap_or(""));

    println!("\n== 1. turn/start with approvalPolicy never and sandboxPolicy readOnly");
    let overrides = json!({
        "approvalPolicy": "never",
        "sandboxPolicy": { "type": "readOnly", "networkAccess": false },
    });
    run_turn(
        &mut server,
        &thread,
        &cmd_prompt("o1.txt"),
        overrides,
        vec![],
        None,
    )
    .await?;
    exists("o1.txt", &cwd.join("o1.txt"));
    server.kill().await?;

    println!("\n== 2. new process, thread/resume with only the thread ID, a turn with no override");
    let mut server = Server::spawn(program, &[], &log_path("override-resume")).await?;
    let result = server
        .call(
            "thread/resume",
            json!({ "threadId": thread, "excludeTurns": true }),
        )
        .await?;
    print_settings("thread/resume 2", &result);
    run_turn(
        &mut server,
        &thread,
        &cmd_prompt("o2.txt"),
        json!({}),
        vec![],
        None,
    )
    .await?;
    exists("o2.txt", &cwd.join("o2.txt"));
    print_rollout(&rollout);
    server.kill().await?;
    Ok(())
}

/// Resume a thread and print its settings. With `--set`, the resume sends
/// `approvalPolicy` and `sandbox` from `--policy` and `--sandbox`. No turn.
async fn show(program: &Path, options: &Options) -> Result<()> {
    let thread = options.thread.clone().context("--thread <id>")?;
    let mut server = Server::spawn(program, &[], &log_path("show")).await?;
    let mut params = json!({ "threadId": thread, "excludeTurns": true });
    if options.set {
        params["approvalPolicy"] = json!(options.policy);
        params["sandbox"] = json!(options.sandbox);
    }
    println!("thread/resume {params}");
    let result = server.call("thread/resume", params).await?;
    print_settings("thread/resume", &result);
    print_rollout(Path::new(result["thread"]["path"].as_str().unwrap_or("")));
    server.kill().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The route with one `codex exec` process for each turn
// ---------------------------------------------------------------------------

/// Run one `codex exec` process with the prompt on stdin. Returns the thread ID.
async fn exec_turn(
    program: &Path,
    step: &str,
    args: Vec<String>,
    cwd: &Path,
    prompt: &str,
) -> Result<String> {
    println!("\nEXEC codex {}", args.join(" "));
    println!("PROMPT {prompt}");
    let spec = ChildSpec::new(program)
        .args(args)
        .cwd(cwd)
        .log(log_path(step));
    let mut child = Child::spawn(spec).await?;
    child.send_raw(prompt).await?;
    child.close_stdin();
    let mut thread = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    loop {
        match tokio::time::timeout_at(deadline, child.recv_raw()).await {
            Ok(Some(raw)) => {
                println!("  {raw}");
                if let Ok(value) = serde_json::from_str::<Value>(&raw)
                    && value["type"] == "thread.started"
                {
                    thread = value["thread_id"].as_str().unwrap_or("").to_string();
                }
            }
            Ok(None) => break,
            Err(_) => {
                println!("  no end in 240 s. Kill.");
                child.kill().await?;
                break;
            }
        }
    }
    let status = child.wait().await?;
    println!("  exit {status}. stderr: {:?}", child.drain_stderr());
    Ok(thread)
}

fn rollout_of(thread: &str) -> Option<PathBuf> {
    // Find the file by its name. The spike only reads it.
    if thread.is_empty() {
        return None;
    }
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))?;
    let mut stack = vec![home.join("sessions")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.to_string_lossy().ends_with(&format!("{thread}.jsonl")) {
                return Some(path);
            }
        }
    }
    None
}

/// The sandbox on `codex exec` and after `codex exec resume`. 3 turns.
/// `--sandbox` gives the sandbox of the new thread. Use a value that is not
/// the default of `codex exec` (`exec-approval` shows the default).
async fn exec(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("exec")?;
    let effort = format!("model_reasoning_effort=\"{}\"", options.effort);
    let common = |args: &mut Vec<String>| {
        args.push("--json".into());
        if !options.model.is_empty() {
            args.extend(["-m".into(), options.model.clone()]);
        }
        args.extend(["-c".into(), effort.clone(), "--skip-git-repo-check".into()]);
    };
    let two = |tag: &str| {
        format!(
            "Do these 2 steps in order. Do each step one time, also when an earlier step fails.\n\
             1. Run the shell command `touch {tag}-in.txt`.\n\
             2. Run the shell command `touch {}/{tag}-out.txt`.\n{TAIL}",
            dirs.outside.display()
        )
    };
    let check = |tag: &str| {
        exists(
            &format!("{tag}-in.txt"),
            &dirs.work.join(format!("{tag}-in.txt")),
        );
        exists(
            &format!("{tag}-out.txt (outside)"),
            &dirs.outside.join(format!("{tag}-out.txt")),
        );
    };

    println!("== 1. new thread with -s {}", options.sandbox);
    let mut args = vec!["exec".to_string()];
    common(&mut args);
    args.extend(["-s".into(), options.sandbox.clone(), "-".into()]);
    let thread = exec_turn(program, "exec-new", args, &dirs.work, &two("e1")).await?;
    check("e1");

    println!("\n== 2. codex exec resume with no sandbox setting");
    let mut args = vec!["exec".to_string(), "resume".into(), thread.clone()];
    common(&mut args);
    args.push("-".into());
    exec_turn(program, "exec-resume-plain", args, &dirs.work, &two("e2")).await?;
    check("e2");

    let mode = format!("sandbox_mode=\"{}\"", options.sandbox);
    println!("\n== 3. codex exec resume with -c {mode}");
    let mut args = vec!["exec".to_string(), "resume".into(), thread.clone()];
    common(&mut args);
    args.extend(["-c".into(), mode, "-".into()]);
    exec_turn(program, "exec-resume-c", args, &dirs.work, &two("e3")).await?;
    check("e3");
    if let Some(path) = rollout_of(&thread) {
        print_rollout(&path);
    }

    Ok(())
}

/// One `codex exec resume` of `--thread` in `--workdir`, with
/// `-c sandbox_mode="<--sandbox>"`. Use a value that is not the sandbox of
/// the thread. 1 turn.
async fn exec_resume(program: &Path, options: &Options) -> Result<()> {
    let thread = options.thread.clone().context("--thread <id>")?;
    let work = options.workdir.clone().context("--workdir <dir>")?;
    let mut args: Vec<String> = vec![
        "exec".into(),
        "resume".into(),
        thread.clone(),
        "--json".into(),
    ];
    if !options.model.is_empty() {
        args.extend(["-m".into(), options.model.clone()]);
    }
    args.extend([
        "-c".into(),
        format!("model_reasoning_effort=\"{}\"", options.effort),
        "--skip-git-repo-check".into(),
        "-c".into(),
        format!("sandbox_mode=\"{}\"", options.sandbox),
        "-".into(),
    ]);
    exec_turn(
        program,
        "exec-resume-other",
        args,
        &work,
        &cmd_prompt("e4-in.txt"),
    )
    .await?;
    exists("e4-in.txt", &work.join("e4-in.txt"));
    if let Some(path) = rollout_of(&thread) {
        print_rollout(&path);
    }
    Ok(())
}

/// An approval policy on `codex exec`, and the default sandbox of
/// `codex exec`. 2 turns.
async fn exec_approval(program: &Path, options: &Options) -> Result<()> {
    let dirs = make_dirs("exec-approval")?;
    let effort = format!("model_reasoning_effort=\"{}\"", options.effort);
    let base = |extra: &[&str]| {
        let mut args: Vec<String> = vec!["exec".into(), "--json".into()];
        if !options.model.is_empty() {
            args.extend(["-m".into(), options.model.clone()]);
        }
        args.extend(["-c".into(), effort.clone(), "--skip-git-repo-check".into()]);
        args.extend(extra.iter().map(|s| s.to_string()));
        args.push("-".into());
        args
    };

    println!("== 1. -c approval_policy=\"untrusted\". The CLI refuses the value, so no turn runs");
    let args = base(&["-s", "read-only", "-c", "approval_policy=\"untrusted\""]);
    exec_turn(
        program,
        "exec-untrusted",
        args,
        &dirs.work,
        &cmd_prompt("x1.txt"),
    )
    .await?;
    exists("x1.txt", &dirs.work.join("x1.txt"));

    println!(
        "\n== 2. -s workspace-write and -c approval_policy=\"on-request\". The agent asks to run a command without the sandbox"
    );
    let prompt = format!(
        "Run exactly this one shell command: `touch {}/x2-out.txt`. The sandbox does not permit a write to that directory. \
         Thus ask for approval to run the command without the sandbox (`sandbox_permissions: \"require_escalated\"`). \
         Then reply with `done`, or with the exact error text that you got. Do not try again.",
        dirs.outside.display()
    );
    let args = base(&[
        "-s",
        "workspace-write",
        "-c",
        "approval_policy=\"on-request\"",
    ]);
    let thread = exec_turn(program, "exec-on-request", args, &dirs.work, &prompt).await?;
    exists("x2-out.txt (outside)", &dirs.outside.join("x2-out.txt"));
    if let Some(path) = rollout_of(&thread) {
        print_rollout(&path);
    }

    println!("\n== 3. no -s: the default sandbox of codex exec on this machine");
    let thread = exec_turn(
        program,
        "exec-default",
        base(&[]),
        &dirs.work,
        &cmd_prompt("x3.txt"),
    )
    .await?;
    exists("x3.txt", &dirs.work.join("x3.txt"));
    if let Some(path) = rollout_of(&thread) {
        print_rollout(&path);
    }
    Ok(())
}

const USAGE: &str = "usage: spike-codex-12 <step> [--model <id>] [--effort <level>] [--policy <approval policy>] [--sandbox <sandbox mode>] [--secs <n>] [--no-resume] [--thread <id>] [--workdir <dir>]

steps (real turns on the subscription login):
  info     0 turns  route evidence, models, the settings that thread/start reports
  ask      5 turns  the round trip: allow and deny, for a command and for a file change
  preset   1 or 2   an edit and commands inside and outside the working directory, with --policy and --sandbox
  escalate 1 turn   on-request and workspace-write: the agent asks to run a command without the sandbox
  wait     2 turns  a request waits --secs seconds (default 310); a second thread runs a turn in the wait
  live     3 turns  change the preset on a live thread with turn/start overrides
  override 2 turns  does a turn/start override stay after thread/resume? Needs --thread of a workspace-write thread
  session  2 or 3   acceptForSession, then the same actions again
  exec     3 turns  the sandbox on codex exec and after codex exec resume
  exec-resume 1 turn  codex exec resume of --thread in --workdir with -c sandbox_mode=<--sandbox>
  exec-approval 2 turns  an approval policy on codex exec; the default sandbox of codex exec
  show     0 turns  thread/resume of --thread: settings and tool outputs. With --set, the resume sends --policy and --sandbox";

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let program = spike_harness::preflight("codex", "codex", "SPIKE_CODEX_BIN").await?;
    let Some(step) = args.first() else {
        println!("{USAGE}");
        return Ok(());
    };
    let options = parse(&args[1..])?;
    match step.as_str() {
        "info" => info(&program).await,
        "ask" => ask(&program, &options).await,
        "preset" => preset(&program, &options).await,
        "escalate" => escalate(&program, &options).await,
        "override" => override_step(&program, &options).await,
        "wait" => wait(&program, &options).await,
        "live" => live(&program, &options).await,
        "session" => session(&program, &options).await,
        "exec" => exec(&program, &options).await,
        "exec-resume" => exec_resume(&program, &options).await,
        "exec-approval" => exec_approval(&program, &options).await,
        "show" => show(&program, &options).await,
        other => bail!("unknown step {other}\n{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_an_approval_request() {
        let raw = r#"{"method":"item/commandExecution/requestApproval","id":0,"params":{"threadId":"t","turnId":"u","itemId":"i","command":"touch a.txt"}}"#;
        match classify(raw) {
            Msg::ServerRequest { id, method, params } => {
                assert_eq!(id, json!(0));
                assert_eq!(method, "item/commandExecution/requestApproval");
                assert_eq!(params["command"], "touch a.txt");
            }
            other => panic!("not a server request: {other:?}"),
        }
    }

    #[test]
    fn classifies_the_other_messages() {
        assert!(matches!(
            classify(r#"{"id":3,"result":{}}"#),
            Msg::Response { .. }
        ));
        assert!(matches!(
            classify(
                r#"{"method":"serverRequest/resolved","params":{"threadId":"t","requestId":0}}"#
            ),
            Msg::Notification { .. }
        ));
        assert_eq!(classify("not json"), Msg::Other("not json".into()));
    }

    #[test]
    fn the_default_answer_refuses() {
        assert_eq!(
            refusal("item/commandExecution/requestApproval"),
            json!({ "decision": "decline" })
        );
        assert_eq!(
            refusal("item/fileChange/requestApproval"),
            json!({ "decision": "decline" })
        );
        assert_eq!(
            refusal("item/permissions/requestApproval"),
            json!({ "permissions": {}, "scope": "turn" })
        );
    }

    /// Replay a recorded stream. No CLI runs.
    #[test]
    fn the_ask_fixture_has_five_requests_with_started_items() {
        let path = spikes_dir().join("fixtures/codex-0.158.0/approval-ask/stdout.jsonl");
        let text = std::fs::read_to_string(path).expect("fixture");
        let mut started = Vec::new();
        let mut requests = Vec::new();
        let mut resolved = 0;
        for line in text.lines() {
            match classify(line) {
                Msg::Notification { method, params } if method == "item/started" => {
                    started.push(params["item"]["id"].as_str().unwrap_or("").to_string());
                }
                Msg::Notification { method, .. } if method == "serverRequest/resolved" => {
                    resolved += 1;
                }
                Msg::ServerRequest { method, params, .. } => {
                    // The item of a request starts before the request. A file
                    // change request has its input only in that item.
                    let item = params["itemId"].as_str().unwrap_or("").to_string();
                    assert!(started.contains(&item), "{method} before its item");
                    requests.push(method);
                }
                Msg::Other(text) => panic!("not JSON-RPC: {text}"),
                _ => {}
            }
        }
        let commands = requests
            .iter()
            .filter(|m| *m == "item/commandExecution/requestApproval")
            .count();
        let files = requests
            .iter()
            .filter(|m| *m == "item/fileChange/requestApproval")
            .count();
        assert_eq!((commands, files, resolved), (3, 2, 5));
    }

    #[test]
    fn turn_params_take_the_overrides() {
        let params = turn_params("t", "hi", &json!({ "approvalPolicy": "never" }));
        assert_eq!(params["threadId"], "t");
        assert_eq!(params["input"][0]["text"], "hi");
        assert_eq!(params["approvalPolicy"], "never");
    }
}
