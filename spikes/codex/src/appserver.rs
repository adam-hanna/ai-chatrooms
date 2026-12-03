//! A small client for `codex app-server` on stdio. Throwaway (PRD 13, M0).
//!
//! Framing: one JSON value per line. The client sends no `jsonrpc` member.

use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec, Line};

/// One message from the server.
#[derive(Debug, Clone)]
pub enum Msg {
    /// `{id, result}` or `{id, error}`.
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<Value>,
    },
    /// `{method, params}` with no `id`.
    Notification { method: String, params: Value },
    /// `{method, id, params}`: a request from the server to the client.
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    /// A stdout line that is not a JSON-RPC message.
    Text(String),
}

pub fn classify(value: Value) -> Msg {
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
        (None, None) => Msg::Text(value.to_string()),
    }
}

pub struct AppServer {
    pub child: Child,
    next_id: u64,
    backlog: VecDeque<Msg>,
    /// Requests from the server that the spike saw. The spike does not answer them.
    pub server_requests: Vec<(String, Value)>,
    /// Stdout lines that are not JSON-RPC messages.
    pub text_lines: Vec<String>,
}

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

impl AppServer {
    /// Start `codex app-server` with stdio pipes. The harness removes the
    /// API-key variables.
    pub async fn spawn(program: &Path, log: &Path, env: &[(String, String)]) -> Result<Self> {
        let mut spec = ChildSpec::new(program).args(["app-server"]).log(log);
        for (name, value) in env {
            spec = spec.env(name, value);
        }
        let child = Child::spawn(spec).await?;
        println!(
            "app-server pid {:?}, removed env {:?}, log {}",
            child.pid(),
            child.removed_env,
            log.display()
        );
        Ok(Self {
            child,
            next_id: 0,
            backlog: VecDeque::new(),
            server_requests: Vec::new(),
            text_lines: Vec::new(),
        })
    }

    pub async fn send_request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({ "method": method, "id": id });
        if !params.is_null() {
            message["params"] = params;
        }
        self.child.send(&message).await?;
        Ok(id)
    }

    pub async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.child
            .send(&json!({ "method": method, "params": params }))
            .await
    }

    async fn read(&mut self, timeout: Duration) -> Result<Msg> {
        match self.child.recv_timeout(timeout).await {
            Some(Line::Json(value)) => Ok(classify(value)),
            Some(Line::Text(text)) => Ok(Msg::Text(text)),
            None => {
                let stderr = self.child.drain_stderr();
                bail!("no message in {timeout:?} (or stdout closed). stderr: {stderr:?}")
            }
        }
    }

    /// The next message. Messages that `call` put aside come first.
    pub async fn recv(&mut self, timeout: Duration) -> Result<Msg> {
        if let Some(msg) = self.backlog.pop_front() {
            return Ok(msg);
        }
        let msg = self.read(timeout).await?;
        self.note(&msg);
        Ok(msg)
    }

    fn note(&mut self, msg: &Msg) {
        match msg {
            Msg::ServerRequest { id, method, params } => {
                println!("  SERVER REQUEST id={id} {method} {}", short(params, 400));
                self.server_requests.push((method.clone(), params.clone()));
            }
            Msg::Text(text) => {
                println!("  NON-JSON STDOUT LINE {text}");
                self.text_lines.push(text.clone());
            }
            _ => {}
        }
    }

    /// Send a request and wait for its response. Other messages go to the backlog.
    /// `Err` holds the JSON-RPC error object as text.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send_request(method, params).await?;
        loop {
            let msg = self.read(REQUEST_TIMEOUT).await?;
            self.note(&msg);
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

    /// `initialize` with `clientInfo`, then the notification `initialized`.
    pub async fn handshake(&mut self) -> Result<Value> {
        let result = self
            .call(
                "initialize",
                json!({ "clientInfo": { "name": "agent-rooms-spike", "title": "Agent Rooms spike", "version": "0.0.0" } }),
            )
            .await?;
        self.notify("initialized", json!({})).await?;
        Ok(result)
    }

    /// Print and remove the messages that wait in the backlog, and the
    /// messages that arrive in `wait`.
    pub async fn drain(&mut self, wait: Duration) -> Vec<Msg> {
        let mut seen = Vec::new();
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let msg = if let Some(msg) = self.backlog.pop_front() {
                msg
            } else if left.is_zero() {
                break;
            } else {
                match self.child.recv_timeout(left).await {
                    Some(Line::Json(value)) => classify(value),
                    Some(Line::Text(text)) => Msg::Text(text),
                    None => break,
                }
            };
            if let Msg::Notification { method, params } = &msg {
                println!("  (idle) {method} {}", short(params, 200));
            } else {
                self.note(&msg);
            }
            seen.push(msg);
        }
        seen
    }

    pub async fn kill(&mut self) -> Result<()> {
        let status = self.child.kill().await?;
        println!("app-server killed with SIGKILL: {status}");
        Ok(())
    }
}

pub fn short(value: &Value, max: usize) -> String {
    let text = value.to_string();
    if text.chars().count() > max {
        let cut: String = text.chars().take(max).collect();
        format!("{cut}...")
    } else {
        text
    }
}

/// What the spike saw for one turn.
#[derive(Debug, Default, Clone)]
pub struct TurnReport {
    pub thread_id: String,
    pub turn_id: String,
    pub text: String,
    /// `turn.status` from `turn/completed`, or `killed`.
    pub status: String,
    pub error: Value,
    /// Milliseconds from the send of `turn/start`.
    pub response_ms: Option<u128>,
    pub started_ms: Option<u128>,
    pub first_delta_ms: Option<u128>,
    pub completed_ms: Option<u128>,
    pub deltas: usize,
    /// Notification methods with a count, in the order of first arrival.
    pub methods: Vec<(String, usize)>,
    pub usage: Value,
    pub item_types: Vec<String>,
}

impl TurnReport {
    fn count(&mut self, method: &str) {
        match self.methods.iter_mut().find(|(m, _)| m == method) {
            Some((_, n)) => *n += 1,
            None => self.methods.push((method.to_string(), 1)),
        }
    }

    pub fn print(&self) {
        println!(
            "TURN thread={} turn={} status={} text={:?}",
            self.thread_id, self.turn_id, self.status, self.text
        );
        println!(
            "  ms from turn/start: response={:?} turn/started={:?} first delta={:?} turn/completed={:?} deltas={}",
            self.response_ms, self.started_ms, self.first_delta_ms, self.completed_ms, self.deltas
        );
        println!("  notifications: {:?}", self.methods);
        println!("  item types: {:?}", self.item_types);
        if !self.usage.is_null() {
            println!("  last token usage: {}", self.usage);
        }
        if !self.error.is_null() {
            println!("  error: {}", self.error);
        }
    }
}

/// One turn to start: the thread, the prompt, and more `turn/start` members.
pub struct TurnSpec {
    pub thread_id: String,
    pub prompt: String,
    pub extra: Value,
}

impl TurnSpec {
    pub fn new(thread_id: &str, prompt: &str) -> Self {
        Self {
            thread_id: thread_id.to_string(),
            prompt: prompt.to_string(),
            extra: json!({}),
        }
    }
}

/// Start all the turns, then read until each turn completes. With
/// `kill_after_deltas`, send SIGKILL to the app-server after that number of
/// text deltas.
pub async fn run_turns(
    server: &mut AppServer,
    turns: &[TurnSpec],
    kill_after_deltas: Option<usize>,
) -> Result<Vec<TurnReport>> {
    let mut reports: Vec<TurnReport> = Vec::new();
    let mut clocks: Vec<Instant> = Vec::new();
    let mut request_ids: BTreeMap<u64, usize> = BTreeMap::new();
    let mut global: Vec<(String, usize)> = Vec::new();

    for (index, turn) in turns.iter().enumerate() {
        let mut params = json!({
            "threadId": turn.thread_id,
            "input": [{ "type": "text", "text": turn.prompt, "text_elements": [] }],
        });
        if let Some(extra) = turn.extra.as_object() {
            for (key, value) in extra {
                params[key] = value.clone();
            }
        }
        clocks.push(Instant::now());
        let id = server.send_request("turn/start", params).await?;
        request_ids.insert(id, index);
        reports.push(TurnReport {
            thread_id: turn.thread_id.clone(),
            status: "running".into(),
            ..TurnReport::default()
        });
    }

    let mut total_deltas = 0;
    while reports.iter().any(|r| r.status == "running") {
        let msg = server.recv(Duration::from_secs(180)).await?;
        match msg {
            Msg::Response { id, result, error } => {
                let Some(&index) = id.as_u64().and_then(|id| request_ids.get(&id)) else {
                    continue;
                };
                let report = &mut reports[index];
                report.response_ms = Some(clocks[index].elapsed().as_millis());
                if let Some(error) = error {
                    report.status = "rejected".into();
                    report.error = error;
                } else if let Some(result) = result {
                    report.turn_id = result["turn"]["id"].as_str().unwrap_or("").to_string();
                    println!(
                        "  [{}] turn/start response {}",
                        tag(&report.thread_id),
                        short(&result, 300)
                    );
                }
            }
            Msg::Notification { method, params } => {
                let thread_id = params
                    .get("threadId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let Some(index) = reports
                    .iter()
                    .position(|r| r.thread_id == thread_id && r.status == "running")
                else {
                    println!("  [no thread] {method} {}", short(&params, 300));
                    match global.iter_mut().find(|(m, _)| *m == method) {
                        Some((_, n)) => *n += 1,
                        None => global.push((method.clone(), 1)),
                    }
                    continue;
                };
                let elapsed = clocks[index].elapsed().as_millis();
                let report = &mut reports[index];
                report.count(&method);
                match method.as_str() {
                    "item/agentMessage/delta" => {
                        let delta = params["delta"].as_str().unwrap_or("");
                        report.first_delta_ms.get_or_insert(elapsed);
                        report.deltas += 1;
                        report.text.push_str(delta);
                        total_deltas += 1;
                        println!("  [{}] +{elapsed}ms delta {delta:?}", tag(&thread_id));
                    }
                    "turn/started" => {
                        report.started_ms = Some(elapsed);
                        println!(
                            "  [{}] +{elapsed}ms {method} {}",
                            tag(&thread_id),
                            short(&params, 300)
                        );
                    }
                    "turn/completed" => {
                        report.completed_ms = Some(elapsed);
                        report.status = params["turn"]["status"]
                            .as_str()
                            .unwrap_or("unknown")
                            .to_string();
                        report.error = params["turn"]["error"].clone();
                        println!(
                            "  [{}] +{elapsed}ms {method} {}",
                            tag(&thread_id),
                            short(&params, 400)
                        );
                    }
                    "thread/tokenUsage/updated" => {
                        report.usage = params["tokenUsage"].clone();
                        println!(
                            "  [{}] +{elapsed}ms {method} {}",
                            tag(&thread_id),
                            short(&params, 400)
                        );
                    }
                    _ => {
                        if let Some(kind) = params["item"]["type"].as_str() {
                            let label = format!("{method}:{kind}");
                            if !report.item_types.contains(&label) {
                                report.item_types.push(label);
                            }
                        }
                        println!(
                            "  [{}] +{elapsed}ms {method} {}",
                            tag(&thread_id),
                            short(&params, 300)
                        );
                    }
                }
                if kill_after_deltas.is_some_and(|n| total_deltas >= n) {
                    server.kill().await?;
                    for report in &mut reports {
                        if report.status == "running" {
                            report.status = "killed".into();
                        }
                    }
                }
            }
            Msg::ServerRequest { .. } | Msg::Text(_) => {}
        }
    }
    if !global.is_empty() {
        println!("  notifications with no threadId during the turns: {global:?}");
    }
    Ok(reports)
}

fn tag(thread_id: &str) -> String {
    // The last 6 characters differ between threads. The first characters are a timestamp.
    let n = thread_id.len();
    thread_id[n.saturating_sub(6)..].to_string()
}

/// Run one turn and print the report.
pub async fn run_turn(
    server: &mut AppServer,
    thread_id: &str,
    prompt: &str,
    extra: Value,
) -> Result<TurnReport> {
    let spec = TurnSpec {
        thread_id: thread_id.to_string(),
        prompt: prompt.to_string(),
        extra,
    };
    let report = run_turns(server, &[spec], None)
        .await?
        .pop()
        .context("no report")?;
    report.print();
    Ok(report)
}

/// The members of a `thread/start` or `thread/resume` result that tell the
/// settings of the thread.
pub fn settings(result: &Value) -> Value {
    json!({
        "thread.id": result["thread"]["id"],
        "thread.status": result["thread"]["status"],
        "thread.cwd": result["thread"]["cwd"],
        "thread.source": result["thread"]["source"],
        "thread.path": result["thread"]["path"],
        "thread.preview": result["thread"]["preview"],
        "thread.model": result["thread"]["model"],
        "thread.reasoningEffort": result["thread"]["reasoningEffort"],
        "thread.turns.len": result["thread"]["turns"].as_array().map(Vec::len),
        "model": result["model"],
        "modelProvider": result["modelProvider"],
        "reasoningEffort": result["reasoningEffort"],
        "cwd": result["cwd"],
        "approvalPolicy": result["approvalPolicy"],
        "sandbox": result["sandbox"],
        "instructionSources": result["instructionSources"],
    })
}

/// A short text for each turn in `thread.turns`.
pub fn turn_summaries(thread: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    for turn in thread["turns"].as_array().into_iter().flatten() {
        let items: Vec<String> = turn["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| {
                let kind = item["type"].as_str().unwrap_or("?");
                let text = match kind {
                    "userMessage" => item["content"][0]["text"].as_str().unwrap_or(""),
                    "agentMessage" => item["text"].as_str().unwrap_or(""),
                    _ => "",
                };
                let text: String = text.chars().take(60).collect();
                format!("{kind}({text:?})")
            })
            .collect();
        lines.push(format!(
            "turn {} status={} error={} items=[{}]",
            turn["id"].as_str().unwrap_or("?"),
            turn["status"],
            turn["error"],
            items.join(", ")
        ));
    }
    lines
}
