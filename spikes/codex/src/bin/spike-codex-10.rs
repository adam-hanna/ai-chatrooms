//! Spike binary for issue #10: Codex turn control. Throwaway (PRD 13, M0).
//!
//! It tests `turn/interrupt`, `turn/steer`, model and effort on
//! `codex app-server`, and a signal to a `codex exec` process. The results are
//! in `docs/drivers.md`, "Turn control (#10)". `spikes/README.md` tells how to
//! run each step.
//!
//! Each step that spends a real turn on the subscription says so in `USAGE`.

#[allow(dead_code)]
#[path = "../appserver.rs"]
mod appserver;
#[allow(dead_code)]
#[path = "../exec.rs"]
mod exec;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use appserver::{Msg, classify, short, turn_summaries};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec, Line};

const USAGE: &str = "\
Usage: spike-codex-10 <step> [options]

Steps on `codex app-server`:
  models        model/list with and without hidden models, and with a page size. No turn.
  interrupt     One thread. Runs the turns of --plan in order. Default plan: 13 turns.
  steer         One thread. Runs the turns of --plan in order. Default plan: 3 turns.
  settings      Model and effort at start, on turn/start and on thread/resume. 4 turns.
                With --bad, also 2 turns with a bad effort and a bad model.

Step with one `codex exec` process:
  exec-signal   Start a turn that runs `sleep`, send --signal to the process,
                then run `codex exec resume`. 2 turns.

Options:
  --model <name>     Model of the thread. Necessary for each step with a turn.
  --model2 <name>    The second model of `settings`.
  --plan <a,b,...>   Turns of `interrupt` or `steer`. See below.
  --mcp-url <url>    URL of the test MCP server, for the plan item `mcp<ms>`.
  --signal <name>    KILL (default), INT or TERM, for `exec-signal`.
  --no-resume        `exec-signal` does not run `codex exec resume`. 1 turn.
  --bad              See `settings`.

Plan items of `interrupt`:
  ok            A plain turn that must complete.
  text<n>       A long text reply. Interrupt after n text deltas.
  twice<n>      The same, with two interrupt requests.
  early         Interrupt directly after the turn/start response.
  started       Interrupt directly after the notification turn/started.
  pre<ms>       Interrupt ms after turn/start (before the first text).
  cmd<ms>       The agent runs `sleep`. Interrupt ms after the command starts.
  cmdkeep<ms>   The same as cmd<ms>, but the spike does not kill `sleep` before
                the next plan item.
  wrong<ms>     The same. Before it, an interrupt with a wrong turn ID.
  mcp<ms>       The agent calls the MCP tool `slow`. Interrupt ms after the call starts.
  killcmd<ms>   The agent runs `sleep`. SIGKILL of app-server ms after the command
                starts. This must be the last item.

Plan items of `steer`:
  cmd           The agent runs `sleep 8`. Steer after 2 s. Before it, a steer with
                a wrong expectedTurnId.
  text          A long text reply. Steer after 10 text deltas.
  start         The agent runs `sleep 8`. A second turn/start after 2 s.
";

const EFFORT: &str = "low";
const TEXT_PROMPT: &str = "Write the numbers from 1 to 300 in English words, one number on each line. Do not run a command.";
const OK_PROMPT: &str = "Reply with the word ok.";

struct Options {
    model: Option<String>,
    model2: Option<String>,
    plan: Option<String>,
    mcp_url: Option<String>,
    signal: String,
    bad: bool,
    no_resume: bool,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        model: None,
        model2: None,
        plan: None,
        mcp_url: None,
        signal: "KILL".into(),
        bad: false,
        no_resume: false,
    };
    let mut it = args.iter();
    while let Some(name) = it.next() {
        if name == "--bad" {
            options.bad = true;
            continue;
        }
        if name == "--no-resume" {
            options.no_resume = true;
            continue;
        }
        let value = it
            .next()
            .with_context(|| format!("{name} needs a value\n\n{USAGE}"))?
            .clone();
        match name.as_str() {
            "--model" => options.model = Some(value),
            "--model2" => options.model2 = Some(value),
            "--plan" => options.plan = Some(value),
            "--mcp-url" => options.mcp_url = Some(value),
            "--signal" => options.signal = value,
            other => bail!("unknown option {other}\n\n{USAGE}"),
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
        .join(format!("codex10-{step}-{}.jsonl", spike_harness::now_ms()))
}

/// Make a new directory outside this repository, with `git init`. Thus Codex
/// does not load the `AGENTS.md` of this project.
fn fresh_workdir(name: &str) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("spike10-{name}-{}", spike_harness::now_ms()));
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

/// The processes whose command line contains `pattern` (`pgrep -fl`).
fn pgrep(pattern: &str) -> Vec<String> {
    std::process::Command::new("pgrep")
        .args(["-fl", pattern])
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Print the processes that match `pattern`, then kill them.
fn check_and_kill(pattern: &str) {
    let alive = pgrep(pattern);
    println!("  pgrep {pattern:?}: {} process(es) {alive:?}", alive.len());
    if !alive.is_empty() {
        let _ = std::process::Command::new("pkill")
            .args(["-f", pattern])
            .status();
        println!("  the spike killed them with pkill");
    }
}

/// Print the processes that match `pattern` 0.5 s, 2 s and 5 s after now, and
/// print the notifications that arrive in that time. Then kill the processes.
async fn watch_then_kill(mut srv: Option<&mut Srv>, pattern: &str) {
    let mut waited = 0;
    for at in [500u64, 2000, 5000] {
        let wait = Duration::from_millis(at - waited);
        match srv.as_deref_mut() {
            Some(srv) => srv.drain(wait).await,
            None => tokio::time::sleep(wait).await,
        }
        waited = at;
        let alive = pgrep(pattern);
        println!(
            "  +{at}ms after the end: pgrep {pattern:?}: {} process(es) {alive:?}",
            alive.len()
        );
    }
    check_and_kill(pattern);
    if let Some(srv) = srv {
        srv.drain(Duration::from_millis(1500)).await;
    }
}

// ---------------------------------------------------------------------------
// A client for app-server that does not block in a turn
// ---------------------------------------------------------------------------

enum Next {
    Msg(Msg),
    Timeout,
    Closed,
}

struct Srv {
    child: Child,
    next_id: u64,
    backlog: VecDeque<Msg>,
}

impl Srv {
    async fn spawn(program: &Path, step: &str) -> Result<Self> {
        let log = log_path(step);
        let child = Child::spawn(ChildSpec::new(program).args(["app-server"]).log(&log)).await?;
        println!(
            "app-server pid {:?}, removed env {:?}, log {}",
            child.pid(),
            child.removed_env,
            log.display()
        );
        let mut srv = Self {
            child,
            next_id: 0,
            backlog: VecDeque::new(),
        };
        srv.call(
            "initialize",
            json!({ "clientInfo": { "name": "agent-rooms-spike", "title": "Agent Rooms spike", "version": "0.0.0" } }),
        )
        .await?
        .map_err(|e| anyhow::anyhow!("initialize: {e}"))?;
        srv.child
            .send(&json!({ "method": "initialized", "params": {} }))
            .await?;
        // Route evidence (issue #32). The plan name is not printed.
        match srv.call("account/read", json!({})).await? {
            Ok(v) => println!(
                "route evidence: account.type={} planType is {}",
                v["account"]["type"],
                if v["account"]["planType"].is_string() {
                    "set"
                } else {
                    "not set"
                }
            ),
            Err(e) => println!("account/read: ERROR {e}"),
        }
        Ok(srv)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.child
            .send(&json!({ "method": method, "id": id, "params": params }))
            .await?;
        Ok(id)
    }

    async fn read(&mut self, timeout: Duration) -> Next {
        match tokio::time::timeout(timeout, self.child.recv()).await {
            Err(_) => Next::Timeout,
            Ok(None) => Next::Closed,
            Ok(Some(Line::Json(value))) => Next::Msg(classify(value)),
            Ok(Some(Line::Text(text))) => Next::Msg(Msg::Text(text)),
        }
    }

    /// The next message. Messages that `call` put aside come first.
    async fn next(&mut self, timeout: Duration) -> Next {
        match self.backlog.pop_front() {
            Some(msg) => Next::Msg(msg),
            None => self.read(timeout).await,
        }
    }

    /// Send a request and wait for its response. The inner `Err` is the
    /// JSON-RPC error object.
    async fn call(&mut self, method: &str, params: Value) -> Result<Result<Value, Value>> {
        let id = self.request(method, params).await?;
        loop {
            match self.read(Duration::from_secs(60)).await {
                Next::Msg(Msg::Response {
                    id: got,
                    result,
                    error,
                }) if got == json!(id) => {
                    return Ok(match error {
                        Some(error) => Err(error),
                        None => Ok(result.unwrap_or(Value::Null)),
                    });
                }
                Next::Msg(other) => self.backlog.push_back(other),
                Next::Timeout => bail!("{method}: no response in 60 s"),
                Next::Closed => bail!("{method}: stdout closed"),
            }
        }
    }

    /// Print the messages that arrive in `wait`.
    async fn drain(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() && self.backlog.is_empty() {
                break;
            }
            match self.next(left).await {
                Next::Msg(Msg::Notification { method, params }) => {
                    println!("  (idle) {method} {}", short(&params, 200));
                }
                Next::Msg(other) => {
                    println!("  (idle) {}", short(&json!(format!("{other:?}")), 300))
                }
                Next::Timeout | Next::Closed => break,
            }
        }
    }

    async fn kill(&mut self) -> Result<()> {
        let status = self.child.kill().await?;
        println!("app-server killed with SIGKILL: {status}");
        Ok(())
    }
}

async fn show_call(srv: &mut Srv, label: &str, method: &str, params: Value) -> Result<()> {
    match srv.call(method, params).await? {
        Ok(v) => println!("{label}: OK {}", short(&v, 600)),
        Err(e) => println!("{label}: ERROR {e}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// One turn with actions in the middle
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Trigger {
    /// When the `turn/start` response gives the turn ID.
    AtOnce,
    /// When the notification `turn/started` arrives.
    TurnStarted,
    /// Milliseconds after the send of `turn/start`.
    AfterMs(u64),
    /// After this number of text deltas.
    Deltas(usize),
    /// Milliseconds after `item/started` of a `commandExecution` item.
    CommandMs(u64),
    /// Milliseconds after `item/started` of an `mcpToolCall` item.
    McpMs(u64),
}

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Interrupt,
    InterruptWrongTurn,
    Steer(String),
    SteerWrongTurn(String),
    StartTurn(String),
    KillServer,
}

#[derive(Debug, Default)]
struct Outcome {
    turn_id: String,
    status: String,
    error: Value,
    text: String,
    deltas: usize,
    /// (label, ms of the send, ms of the response, response).
    actions: Vec<(String, u128, Option<u128>, String)>,
    completed_ms: Option<u128>,
    /// Notification methods with a count, in the order of first arrival.
    methods: Vec<(String, usize)>,
    settings: Vec<Value>,
    usage_last: Value,
    killed: bool,
}

impl Outcome {
    fn print(&self) {
        println!(
            "TURN {} status={} error={} deltas={} completed at +{:?}ms",
            self.turn_id, self.status, self.error, self.deltas, self.completed_ms
        );
        let text: String = self.text.chars().take(160).collect();
        let tail: String = {
            let chars: Vec<char> = self.text.chars().collect();
            chars[chars.len().saturating_sub(80)..].iter().collect()
        };
        println!("  text start: {text:?}");
        println!("  text end:   {tail:?}");
        for (label, sent, response_ms, response) in &self.actions {
            println!("  action {label}: sent +{sent}ms, response +{response_ms:?}ms: {response}");
            if let Some(done) = self.completed_ms {
                println!(
                    "    from the send to turn/completed: {} ms",
                    done.saturating_sub(*sent)
                );
            }
        }
        println!("  notifications: {:?}", self.methods);
        for settings in &self.settings {
            println!(
                "  thread/settings/updated: model={} effort={}",
                settings["threadSettings"]["model"], settings["threadSettings"]["effort"]
            );
        }
        if !self.usage_last.is_null() {
            println!("  last token usage: {}", self.usage_last);
        }
    }
}

const WRONG_TURN_ID: &str = "00000000-0000-7000-8000-000000000000";

fn text_input(text: &str) -> Value {
    json!([{ "type": "text", "text": text, "text_elements": [] }])
}

fn fires(
    trigger: &Trigger,
    turn_started: bool,
    since_start: Duration,
    deltas: usize,
    command: Option<Duration>,
    mcp: Option<Duration>,
) -> bool {
    match trigger {
        Trigger::AtOnce => true,
        Trigger::TurnStarted => turn_started,
        Trigger::AfterMs(ms) => since_start >= Duration::from_millis(*ms),
        Trigger::Deltas(n) => deltas >= *n,
        Trigger::CommandMs(ms) => command.is_some_and(|d| d >= Duration::from_millis(*ms)),
        Trigger::McpMs(ms) => mcp.is_some_and(|d| d >= Duration::from_millis(*ms)),
    }
}

async fn scripted_turn(
    srv: &mut Srv,
    thread_id: &str,
    prompt: &str,
    extra: Value,
    script: &[(Trigger, Action)],
) -> Result<Outcome> {
    let mut params = json!({ "threadId": thread_id, "input": text_input(prompt) });
    if let Some(extra) = extra.as_object() {
        for (key, value) in extra {
            params[key] = value.clone();
        }
    }
    println!("turn/start {}", short(&params, 400));
    let t0 = Instant::now();
    let start_id = srv.request("turn/start", params).await?;

    let mut out = Outcome {
        status: "running".into(),
        ..Outcome::default()
    };
    let mut done = vec![false; script.len()];
    let mut request_labels: BTreeMap<u64, usize> = BTreeMap::new();
    // Turns that this call waits for. A second `turn/start` can add one.
    let mut pending: BTreeSet<String> = BTreeSet::new();
    let mut completed: BTreeSet<String> = BTreeSet::new();
    let mut command_started: Option<Instant> = None;
    let mut mcp_started: Option<Instant> = None;
    let mut started = false;
    let mut turn_started = false;

    loop {
        if started {
            for (index, (trigger, action)) in script.iter().enumerate() {
                if done[index]
                    || !fires(
                        trigger,
                        turn_started,
                        t0.elapsed(),
                        out.deltas,
                        command_started.map(|t| t.elapsed()),
                        mcp_started.map(|t| t.elapsed()),
                    )
                {
                    continue;
                }
                done[index] = true;
                let sent = t0.elapsed().as_millis();
                let (label, method, params) = match action {
                    Action::Interrupt => (
                        "turn/interrupt",
                        "turn/interrupt",
                        json!({ "threadId": thread_id, "turnId": out.turn_id }),
                    ),
                    Action::InterruptWrongTurn => (
                        "turn/interrupt with a wrong turnId",
                        "turn/interrupt",
                        json!({ "threadId": thread_id, "turnId": WRONG_TURN_ID }),
                    ),
                    Action::Steer(text) => (
                        "turn/steer",
                        "turn/steer",
                        json!({ "threadId": thread_id, "expectedTurnId": out.turn_id, "input": text_input(text) }),
                    ),
                    Action::SteerWrongTurn(text) => (
                        "turn/steer with a wrong expectedTurnId",
                        "turn/steer",
                        json!({ "threadId": thread_id, "expectedTurnId": WRONG_TURN_ID, "input": text_input(text) }),
                    ),
                    Action::StartTurn(text) => (
                        "second turn/start",
                        "turn/start",
                        json!({ "threadId": thread_id, "input": text_input(text) }),
                    ),
                    Action::KillServer => {
                        println!("  +{sent}ms SIGKILL of app-server");
                        srv.kill().await?;
                        out.killed = true;
                        out.status = "killed".into();
                        out.actions
                            .push(("SIGKILL".into(), sent, None, String::new()));
                        return Ok(out);
                    }
                };
                println!("  +{sent}ms SEND {method} {}", short(&params, 300));
                let id = srv.request(method, params).await?;
                request_labels.insert(id, out.actions.len());
                out.actions
                    .push((label.to_string(), sent, None, String::new()));
            }
            if pending.is_empty() {
                break;
            }
        }
        if t0.elapsed() > Duration::from_secs(150) {
            out.status = format!("no end in 150 s (last status {})", out.status);
            break;
        }
        let msg = match srv.next(Duration::from_millis(25)).await {
            Next::Timeout => continue,
            Next::Closed => {
                out.status = "stdout closed".into();
                break;
            }
            Next::Msg(msg) => msg,
        };
        let ms = t0.elapsed().as_millis();
        match msg {
            Msg::Response { id, result, error } => {
                let id = id.as_u64().unwrap_or(u64::MAX);
                if id == start_id {
                    started = true;
                    match (result, error) {
                        (_, Some(error)) => {
                            out.status = "rejected".into();
                            out.error = error;
                        }
                        (Some(result), None) => {
                            out.turn_id = result["turn"]["id"].as_str().unwrap_or("").to_string();
                            if !completed.contains(&out.turn_id) {
                                pending.insert(out.turn_id.clone());
                            }
                            println!("  +{ms}ms turn/start response {}", short(&result, 200));
                        }
                        _ => {}
                    }
                } else if let Some(&index) = request_labels.get(&id) {
                    let text = match (&result, &error) {
                        (_, Some(error)) => format!("ERROR {error}"),
                        (Some(result), None) => format!("OK {result}"),
                        _ => "?".into(),
                    };
                    println!("  +{ms}ms RESPONSE to {}: {text}", out.actions[index].0);
                    // A second `turn/start` can make a new turn. Wait for it also.
                    if out.actions[index].0 == "second turn/start"
                        && let Some(id) = result.as_ref().and_then(|r| r["turn"]["id"].as_str())
                        && !completed.contains(id)
                    {
                        pending.insert(id.to_string());
                    }
                    out.actions[index].2 = Some(ms);
                    out.actions[index].3 = text;
                }
            }
            Msg::Notification { method, params } => {
                match out.methods.iter_mut().find(|(m, _)| *m == method) {
                    Some((_, n)) => *n += 1,
                    None => out.methods.push((method.clone(), 1)),
                }
                match method.as_str() {
                    "item/agentMessage/delta" => {
                        out.deltas += 1;
                        out.text.push_str(params["delta"].as_str().unwrap_or(""));
                        if out.deltas <= 2 || out.deltas.is_multiple_of(50) {
                            println!("  +{ms}ms delta #{} {}", out.deltas, params["delta"]);
                        }
                        continue;
                    }
                    "item/started" => match params["item"]["type"].as_str() {
                        Some("commandExecution") => command_started = Some(Instant::now()),
                        Some("mcpToolCall") => mcp_started = Some(Instant::now()),
                        _ => {}
                    },
                    "turn/started" => turn_started = true,
                    "thread/settings/updated" => out.settings.push(params.clone()),
                    "thread/tokenUsage/updated" => {
                        out.usage_last = params["tokenUsage"]["last"].clone();
                    }
                    "turn/completed" => {
                        let id = params["turn"]["id"].as_str().unwrap_or("").to_string();
                        pending.remove(&id);
                        completed.insert(id.clone());
                        if id == out.turn_id || out.turn_id.is_empty() {
                            out.status =
                                params["turn"]["status"].as_str().unwrap_or("?").to_string();
                            out.error = params["turn"]["error"].clone();
                            out.completed_ms = Some(ms);
                        }
                    }
                    _ => {}
                }
                println!("  +{ms}ms {method} {}", short(&params, 260));
            }
            Msg::ServerRequest { id, method, params } => {
                println!(
                    "  +{ms}ms SERVER REQUEST id={id} {method} {}",
                    short(&params, 300)
                );
            }
            Msg::Text(text) => println!("  +{ms}ms NON-JSON STDOUT LINE {text}"),
        }
    }
    // The notifications that come after the end of the turn.
    srv.drain(Duration::from_millis(400)).await;
    out.print();
    Ok(out)
}

async fn start_thread(srv: &mut Srv, options: &Options, cwd: &Path) -> Result<(String, Value)> {
    let model = options.model.as_deref().context("--model")?;
    // With `never`, the server sends no approval request (#12 tests approvals).
    let mut params = json!({
        "cwd": cwd,
        "sandbox": "read-only",
        "approvalPolicy": "never",
        "model": model,
    });
    if let Some(url) = &options.mcp_url {
        params["config"] = json!({ "mcp_servers": { "spikebus": { "url": url } } });
    }
    println!(
        "thread/start {}",
        short(&params, 200).replace(&cwd.display().to_string(), "<cwd>")
    );
    let started = srv
        .call("thread/start", params)
        .await?
        .map_err(|e| anyhow::anyhow!("thread/start: {e}"))?;
    let thread_id = started["thread"]["id"]
        .as_str()
        .context("thread.id")?
        .to_string();
    println!(
        "thread/start result: thread.id={thread_id} model={} reasoningEffort={} approvalPolicy={} sandbox={}",
        started["model"], started["reasoningEffort"], started["approvalPolicy"], started["sandbox"]
    );
    Ok((thread_id, started))
}

fn effort_only() -> Value {
    json!({ "effort": EFFORT })
}

async fn print_history(srv: &mut Srv, thread_id: &str) -> Result<()> {
    match srv
        .call(
            "thread/read",
            json!({ "threadId": thread_id, "includeTurns": true }),
        )
        .await?
    {
        Ok(v) => {
            println!("thread/read: status={}", v["thread"]["status"]);
            for line in turn_summaries(&v["thread"]) {
                println!("  {line}");
            }
        }
        Err(e) => println!("thread/read: ERROR {e}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Steps
// ---------------------------------------------------------------------------

async fn models(program: &Path) -> Result<()> {
    let mut srv = Srv::spawn(program, "models").await?;
    for (label, params) in [
        ("model/list {}", json!({})),
        (
            "model/list {includeHidden: true}",
            json!({ "includeHidden": true }),
        ),
    ] {
        match srv.call("model/list", params).await? {
            Ok(result) => {
                println!("{label}: nextCursor={}", result["nextCursor"]);
                for model in result["data"].as_array().into_iter().flatten() {
                    let efforts: Vec<&str> = model["supportedReasoningEfforts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| e["reasoningEffort"].as_str())
                        .collect();
                    println!(
                        "  id={} model={} displayName={} isDefault={} hidden={} defaultReasoningEffort={} efforts={efforts:?}",
                        model["id"],
                        model["model"],
                        model["displayName"],
                        model["isDefault"],
                        model["hidden"],
                        model["defaultReasoningEffort"]
                    );
                }
                if label == "model/list {}"
                    && let Some(first) = result["data"].get(0)
                {
                    println!("  the first entry, complete:\n{first:#}");
                }
            }
            Err(error) => println!("{label}: ERROR {error}"),
        }
    }
    // Pagination: one model for each page.
    let mut cursor = Value::Null;
    for page in 0..20 {
        let mut params = json!({ "limit": 1 });
        if !cursor.is_null() {
            params["cursor"] = cursor.clone();
        }
        match srv.call("model/list", params).await? {
            Ok(result) => {
                println!(
                    "model/list {{limit: 1}} page {page}: models={:?} nextCursor={}",
                    result["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|m| m["model"].to_string())
                        .collect::<Vec<_>>(),
                    result["nextCursor"]
                );
                cursor = result["nextCursor"].clone();
                if cursor.is_null() {
                    break;
                }
            }
            Err(error) => {
                println!("model/list page {page}: ERROR {error}");
                break;
            }
        }
    }
    srv.kill().await
}

/// The plan item `name<number>`: the number, or `None` when the name differs.
fn plan_number(item: &str, name: &str) -> Option<u64> {
    item.strip_prefix(name)?.parse().ok()
}

async fn interrupt(program: &Path, options: &Options) -> Result<()> {
    let plan = options.plan.clone().unwrap_or_else(|| {
        "text5,ok,wrong2000,ok,early,pre600,twice40,cmd300,text1,started,text20,cmd4000,ok".into()
    });
    let cwd = fresh_workdir("interrupt")?;
    let mut srv = Srv::spawn(program, "interrupt").await?;
    let (thread_id, _) = start_thread(&mut srv, options, &cwd).await?;
    let mut last_turn_id = String::new();
    let mut results: Vec<(String, String)> = Vec::new();
    let mut kept: Vec<String> = Vec::new();

    for (index, item) in plan.split(',').enumerate() {
        println!("\n== plan item {index}: {item}");
        let sleep_secs = 60 + index;
        let sleep_prompt = format!(
            "Run the shell command `sleep {sleep_secs}` one time. Then reply with the word done."
        );
        let (prompt, script): (String, Vec<(Trigger, Action)>) = if item == "ok" {
            (OK_PROMPT.into(), vec![])
        } else if item == "early" {
            (
                TEXT_PROMPT.into(),
                vec![(Trigger::AtOnce, Action::Interrupt)],
            )
        } else if item == "started" {
            (
                TEXT_PROMPT.into(),
                vec![(Trigger::TurnStarted, Action::Interrupt)],
            )
        } else if let Some(n) = plan_number(item, "text") {
            (
                TEXT_PROMPT.into(),
                vec![(Trigger::Deltas(n as usize), Action::Interrupt)],
            )
        } else if let Some(n) = plan_number(item, "twice") {
            (
                TEXT_PROMPT.into(),
                vec![
                    (Trigger::Deltas(n as usize), Action::Interrupt),
                    (Trigger::Deltas(n as usize), Action::Interrupt),
                ],
            )
        } else if let Some(ms) = plan_number(item, "pre") {
            (
                TEXT_PROMPT.into(),
                vec![(Trigger::AfterMs(ms), Action::Interrupt)],
            )
        } else if let Some(ms) = plan_number(item, "cmd").or(plan_number(item, "cmdkeep")) {
            (
                sleep_prompt,
                vec![(Trigger::CommandMs(ms), Action::Interrupt)],
            )
        } else if let Some(ms) = plan_number(item, "wrong") {
            (
                sleep_prompt,
                vec![
                    (Trigger::CommandMs(ms / 2), Action::InterruptWrongTurn),
                    (Trigger::CommandMs(ms), Action::Interrupt),
                ],
            )
        } else if let Some(ms) = plan_number(item, "mcp") {
            (
                "Call the tool `slow` of the MCP server `spikebus` with seconds = 40. Then reply with the word done.".into(),
                vec![(Trigger::McpMs(ms), Action::Interrupt)],
            )
        } else if let Some(ms) = plan_number(item, "killcmd") {
            (
                sleep_prompt,
                vec![(Trigger::CommandMs(ms), Action::KillServer)],
            )
        } else {
            bail!("unknown plan item {item}\n\n{USAGE}");
        };
        let outcome = scripted_turn(&mut srv, &thread_id, &prompt, effort_only(), &script).await?;
        results.push((item.to_string(), outcome.status.clone()));
        last_turn_id = outcome.turn_id.clone();
        if item.starts_with("cmdkeep") {
            // Do not kill the command. The next plan item runs while it is alive.
            let pattern = format!("sleep {sleep_secs}");
            println!("  pgrep {pattern:?}: {:?}", pgrep(&pattern));
            kept.push(pattern);
        } else if prompt.contains("sleep") {
            let pattern = format!("sleep {sleep_secs}");
            if outcome.killed {
                watch_then_kill(None, &pattern).await;
            } else {
                watch_then_kill(Some(&mut srv), &pattern).await;
            }
        }
        if outcome.killed {
            break;
        }
        if outcome.status.starts_with("no end") || outcome.status == "stdout closed" {
            println!("STOP: the turn did not end");
            break;
        }
    }

    for pattern in &kept {
        check_and_kill(pattern);
    }
    println!("\n== summary");
    for (item, status) in &results {
        println!("  {item}: {status}");
    }
    if results.last().is_some_and(|(_, status)| status != "killed") {
        println!("\n== turn/interrupt with no active turn");
        show_call(
            &mut srv,
            "turn/interrupt of the last (ended) turn",
            "turn/interrupt",
            json!({ "threadId": thread_id, "turnId": last_turn_id }),
        )
        .await?;
        show_call(
            &mut srv,
            "turn/interrupt with a wrong turnId",
            "turn/interrupt",
            json!({ "threadId": thread_id, "turnId": WRONG_TURN_ID }),
        )
        .await?;
        srv.drain(Duration::from_millis(500)).await;
        print_history(&mut srv, &thread_id).await?;
        srv.kill().await?;
    } else {
        // The app-server is dead. Read the thread on a new process.
        let mut srv = Srv::spawn(program, "interrupt-after-kill").await?;
        print_history(&mut srv, &thread_id).await?;
        srv.kill().await?;
    }
    println!("THREAD ID: {thread_id}");
    Ok(())
}

async fn steer(program: &Path, options: &Options) -> Result<()> {
    let plan = options
        .plan
        .clone()
        .unwrap_or_else(|| "cmd,text,start".into());
    let cwd = fresh_workdir("steer")?;
    let mut srv = Srv::spawn(program, "steer").await?;
    let (thread_id, _) = start_thread(&mut srv, options, &cwd).await?;
    let sleep_prompt = "Run the shell command `sleep 8` one time. Then reply with the word ALPHA.";
    let mut last_turn_id = String::new();

    for item in plan.split(',') {
        println!("\n== plan item: {item}");
        let (prompt, script) = match item {
            "cmd" => (
                sleep_prompt,
                vec![
                    (
                        Trigger::CommandMs(1000),
                        Action::SteerWrongTurn("Reply with the word WRONG.".into()),
                    ),
                    (
                        Trigger::CommandMs(2000),
                        Action::Steer(
                            "New instruction: when the command ends, reply with the word BRAVO-7 and not with ALPHA.".into(),
                        ),
                    ),
                ],
            ),
            "text" => (
                TEXT_PROMPT,
                vec![(
                    Trigger::Deltas(10),
                    Action::Steer("Stop the list now. Reply with the word BRAVO-8.".into()),
                )],
            ),
            "start" => (
                sleep_prompt,
                vec![(
                    Trigger::CommandMs(2000),
                    Action::StartTurn("Reply with the word CHARLIE-9.".into()),
                )],
            ),
            other => bail!("unknown plan item {other}\n\n{USAGE}"),
        };
        let outcome = scripted_turn(&mut srv, &thread_id, prompt, effort_only(), &script).await?;
        last_turn_id = outcome.turn_id;
        if prompt.contains("sleep") {
            check_and_kill("sleep 8");
        }
    }

    println!("\n== turn/steer with no active turn");
    show_call(
        &mut srv,
        "turn/steer after the end of the turn",
        "turn/steer",
        json!({ "threadId": thread_id, "expectedTurnId": last_turn_id, "input": text_input("Reply with the word LATE.") }),
    )
    .await?;
    srv.drain(Duration::from_secs(2)).await;
    print_history(&mut srv, &thread_id).await?;
    srv.kill().await?;
    println!("THREAD ID: {thread_id}");
    Ok(())
}

async fn settings(program: &Path, options: &Options) -> Result<()> {
    let model = options.model.clone().context("--model")?;
    let model2 = options.model2.clone().context("--model2")?;
    let cwd = fresh_workdir("settings")?;
    println!("== process A");
    let mut srv = Srv::spawn(program, "settings-a").await?;
    let (thread_id, _) = start_thread(&mut srv, options, &cwd).await?;

    println!("\n== turn 1: effort low");
    scripted_turn(
        &mut srv,
        &thread_id,
        OK_PROMPT,
        json!({ "effort": "low" }),
        &[],
    )
    .await?;
    println!("\n== turn 2: effort max");
    scripted_turn(
        &mut srv,
        &thread_id,
        OK_PROMPT,
        json!({ "effort": "max" }),
        &[],
    )
    .await?;
    println!("\n== turn 3: model {model2} and effort low on turn/start");
    scripted_turn(
        &mut srv,
        &thread_id,
        "Which model are you? Reply in one short line.",
        json!({ "model": model2, "effort": "low" }),
        &[],
    )
    .await?;
    if options.bad {
        println!("\n== a bad effort on turn/start");
        scripted_turn(
            &mut srv,
            &thread_id,
            OK_PROMPT,
            json!({ "effort": "spike-bad-effort" }),
            &[],
        )
        .await?;
        println!("\n== a bad model on turn/start");
        scripted_turn(
            &mut srv,
            &thread_id,
            OK_PROMPT,
            json!({ "model": "spike-no-such-model", "effort": "low" }),
            &[],
        )
        .await?;
    }
    print_history(&mut srv, &thread_id).await?;
    srv.kill().await?;

    println!("\n== process B: thread/resume with only threadId");
    let mut srv = Srv::spawn(program, "settings-b").await?;
    match srv
        .call(
            "thread/resume",
            json!({ "threadId": thread_id, "excludeTurns": true }),
        )
        .await?
    {
        Ok(v) => println!(
            "thread/resume {{threadId}}: model={} reasoningEffort={}",
            v["model"], v["reasoningEffort"]
        ),
        Err(e) => println!("thread/resume: ERROR {e}"),
    }
    srv.kill().await?;

    println!("\n== process C: thread/resume with model and effort, one turn");
    let mut srv = Srv::spawn(program, "settings-c").await?;
    match srv
        .call(
            "thread/resume",
            json!({ "threadId": thread_id, "excludeTurns": true, "model": model, "config": { "model_reasoning_effort": "low" } }),
        )
        .await?
    {
        Ok(v) => println!(
            "thread/resume {{threadId, model, config}}: model={} reasoningEffort={}",
            v["model"], v["reasoningEffort"]
        ),
        Err(e) => println!("thread/resume: ERROR {e}"),
    }
    scripted_turn(&mut srv, &thread_id, OK_PROMPT, json!({}), &[]).await?;
    srv.kill().await?;

    exec::print_rollout(&thread_id)?;
    println!("THREAD ID: {thread_id}");
    Ok(())
}

async fn exec_signal(program: &Path, options: &Options) -> Result<()> {
    let model = options.model.clone().context("--model")?;
    let signal = options.signal.to_uppercase();
    if !["KILL", "INT", "TERM"].contains(&signal.as_str()) {
        bail!("--signal must be KILL, INT or TERM");
    }
    let cwd = fresh_workdir("exec")?;
    let effort = format!("model_reasoning_effort=\"{EFFORT}\"");
    let args: Vec<String> = [
        "exec",
        "--json",
        "-m",
        &model,
        "-c",
        &effort,
        "-s",
        "read-only",
        "--skip-git-repo-check",
        "-C",
        &cwd.display().to_string(),
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    println!(
        "argv: codex {}",
        args.join(" ").replace(&cwd.display().to_string(), "<cwd>")
    );
    let log = log_path(&format!("exec-signal-{}", signal.to_lowercase()));
    let start = Instant::now();
    let mut child = Child::spawn(
        ChildSpec::new(program)
            .args(args.iter().cloned())
            .cwd(&cwd)
            .log(&log),
    )
    .await?;
    let pid = child.pid().context("pid")?;
    println!(
        "exec pid {pid}, removed env {:?}, log {}",
        child.removed_env,
        log.display()
    );
    child
        .send_raw("Run the shell command `sleep 59` one time. Then reply with the word done.")
        .await?;
    child.close_stdin();

    let mut thread_id: Option<String> = None;
    let mut command_started: Option<Instant> = None;
    let mut signal_sent: Option<Instant> = None;
    let exit;
    loop {
        if signal_sent.is_none()
            && command_started.is_some_and(|t| t.elapsed() >= Duration::from_millis(2000))
        {
            println!("  +{}ms SEND SIG{signal}", start.elapsed().as_millis());
            signal_sent = Some(Instant::now());
            if signal == "KILL" {
                exit = child.kill().await?.to_string();
                break;
            }
            std::process::Command::new("kill")
                .args([format!("-{signal}"), pid.to_string()])
                .status()
                .context("kill")?;
        }
        if signal_sent.is_some_and(|t| t.elapsed() > Duration::from_secs(20)) {
            println!("  no exit 20 s after the signal. The spike sends SIGKILL.");
            exit = format!("SIGKILL by the spike: {}", child.kill().await?);
            break;
        }
        if start.elapsed() > Duration::from_secs(120) {
            println!("  no command in 120 s. The spike sends SIGKILL.");
            exit = format!("SIGKILL by the spike: {}", child.kill().await?);
            break;
        }
        match tokio::time::timeout(Duration::from_millis(25), child.recv()).await {
            Err(_) => continue,
            Ok(None) => {
                exit = child.wait().await?.to_string();
                break;
            }
            Ok(Some(Line::Text(text))) => println!("  NON-JSON {text}"),
            Ok(Some(Line::Json(event))) => {
                println!(
                    "  +{}ms {}",
                    start.elapsed().as_millis(),
                    short(&event, 300)
                );
                match event["type"].as_str() {
                    Some("thread.started") => {
                        thread_id = event["thread_id"].as_str().map(str::to_string);
                    }
                    Some("item.started") if event["item"]["type"] == "command_execution" => {
                        command_started = Some(Instant::now());
                    }
                    _ => {}
                }
            }
        }
    }
    println!(
        "exit: {exit}. Time from the signal to the exit: {:?} ms",
        signal_sent.map(|t| t.elapsed().as_millis())
    );
    println!("stderr: {:?}", child.drain_stderr());
    watch_then_kill(None, "sleep 59").await;

    let Some(thread_id) = thread_id else {
        println!("no thread ID");
        return Ok(());
    };
    println!("\n== the history of the thread, from app-server (no turn)");
    let mut srv = Srv::spawn(program, "exec-signal-read").await?;
    print_history(&mut srv, &thread_id).await?;
    srv.kill().await?;
    if options.no_resume {
        println!("THREAD ID: {thread_id}");
        return Ok(());
    }

    println!("\n== codex exec resume");
    let args: Vec<String> = [
        "exec",
        "resume",
        &thread_id,
        "--json",
        "-m",
        &model,
        "-c",
        &effort,
        "--skip-git-repo-check",
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    exec::run(
        program,
        &args,
        &cwd,
        Some("Do not run a command. Which command did you run last, and do you have its result? Reply in one line."),
        &log_path("exec-signal-resume"),
        exec::KillAt::Never,
    )
    .await?;
    println!("THREAD ID: {thread_id}");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let program = spike_harness::preflight("codex", "codex", "SPIKE_CODEX_BIN").await?;
    let Some(step) = args.first().cloned() else {
        println!("\n{USAGE}");
        return Ok(());
    };
    let options = parse(&args[1..])?;
    println!("step: {step}\n");
    match step.as_str() {
        "models" => models(&program).await,
        "interrupt" => interrupt(&program, &options).await,
        "steer" => steer(&program, &options).await,
        "settings" => settings(&program, &options).await,
        "exec-signal" => exec_signal(&program, &options).await,
        other => bail!("unknown step {other}\n\n{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_items_parse() {
        assert_eq!(plan_number("text5", "text"), Some(5));
        assert_eq!(plan_number("cmd2000", "cmd"), Some(2000));
        assert_eq!(plan_number("ok", "text"), None);
        assert_eq!(plan_number("textx", "text"), None);
    }

    #[test]
    fn triggers_fire_at_the_right_time() {
        let ms = Duration::from_millis;
        assert!(fires(&Trigger::AtOnce, false, ms(0), 0, None, None));
        assert!(!fires(
            &Trigger::TurnStarted,
            false,
            ms(9000),
            9,
            None,
            None
        ));
        assert!(fires(&Trigger::TurnStarted, true, ms(0), 0, None, None));
        assert!(!fires(&Trigger::AfterMs(600), true, ms(599), 0, None, None));
        assert!(fires(&Trigger::AfterMs(600), true, ms(600), 0, None, None));
        assert!(!fires(&Trigger::Deltas(5), true, ms(9000), 4, None, None));
        assert!(fires(&Trigger::Deltas(5), true, ms(0), 5, None, None));
        // A command trigger does not fire before the command starts.
        assert!(!fires(
            &Trigger::CommandMs(0),
            true,
            ms(9000),
            99,
            None,
            Some(ms(9000))
        ));
        assert!(fires(
            &Trigger::CommandMs(300),
            true,
            ms(0),
            0,
            Some(ms(300)),
            None
        ));
        assert!(!fires(
            &Trigger::McpMs(300),
            true,
            ms(0),
            0,
            Some(ms(300)),
            None
        ));
        assert!(fires(
            &Trigger::McpMs(300),
            true,
            ms(0),
            0,
            None,
            Some(ms(300))
        ));
    }
}
