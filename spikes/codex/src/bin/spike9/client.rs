//! A small client for `codex app-server` on stdio, for spike #9. Throwaway
//! (PRD 13, M0). It is a copy of the ideas in `spikes/codex/src/appserver.rs`,
//! with two additions: it answers requests from the server, and it keeps each
//! message that it reads.

use std::{
    collections::VecDeque,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec};

pub struct App {
    pub child: Child,
    next_id: u64,
    backlog: VecDeque<Value>,
    /// Each request from the server, with the answer that the spike sent.
    pub server_requests: Vec<(Value, Value)>,
}

/// What one turn gave.
#[derive(Debug, Default, Clone)]
pub struct Turn {
    pub thread_id: String,
    pub text: String,
    pub status: String,
    pub error: Value,
    /// The `params` of each `item/started` and `item/completed`, in order,
    /// with the method name in the member `_method`.
    pub items: Vec<Value>,
    /// Notification methods with a count, in the order of first arrival.
    pub methods: Vec<(String, usize)>,
    /// Requests from the server in this turn (method, params).
    pub requests: Vec<(String, Value)>,
    /// `tokenUsage.last` of the last `thread/tokenUsage/updated`.
    pub usage_last: Value,
}

impl App {
    /// Start `codex app-server <args>`. The harness removes the API-key
    /// variables. `env` adds variables; the harness does not log them.
    pub async fn spawn(
        program: &Path,
        args: &[String],
        env: &[(String, String)],
        cwd: &Path,
        log: &Path,
    ) -> Result<Self> {
        let mut argv = vec!["app-server".to_string()];
        argv.extend(args.iter().cloned());
        let mut spec = ChildSpec::new(program).args(argv).cwd(cwd).log(log);
        for (name, value) in env {
            spec = spec.env(name, value);
        }
        let child = Child::spawn(spec).await?;
        let mut app = Self {
            child,
            next_id: 0,
            backlog: VecDeque::new(),
            server_requests: Vec::new(),
        };
        app.call(
            "initialize",
            json!({ "clientInfo": { "name": "agent-rooms-spike", "title": "Agent Rooms spike", "version": "0.0.0" } }),
        )
        .await
        .map_err(|e| anyhow!("initialize: {e}"))?;
        app.child
            .send(&json!({ "method": "initialized", "params": {} }))
            .await?;
        Ok(app)
    }

    async fn read(&mut self, timeout: Duration) -> Result<Value> {
        loop {
            // `recv_raw` gives the line byte for byte. The harness log holds
            // the same text, and the fixtures come from that log.
            let raw = tokio::time::timeout(timeout, self.child.recv_raw())
                .await
                .ok()
                .flatten();
            let Some(raw) = raw else {
                let stderr = self.child.drain_stderr();
                let tail: Vec<_> = stderr.iter().rev().take(5).collect();
                bail!("no message in {timeout:?}, or stdout closed. Last stderr lines: {tail:?}");
            };
            match serde_json::from_str::<Value>(&raw) {
                Ok(value) => return Ok(value),
                Err(_) => println!("  NOT JSON on stdout: {raw}"),
            }
        }
    }

    /// Answer a request from the server. The answers accept each request, so
    /// that a turn can continue. Issue #12 owns the approval round trip.
    async fn answer(&mut self, message: &Value) -> Result<()> {
        let method = message["method"].as_str().unwrap_or("");
        let params = &message["params"];
        let result = match method {
            "mcpServer/elicitation/request" => {
                json!({ "action": "accept", "content": null, "_meta": null })
            }
            "item/tool/requestUserInput" => {
                let mut answers = serde_json::Map::new();
                for question in params["questions"].as_array().into_iter().flatten() {
                    let first = question["options"][0]["label"].as_str().unwrap_or("Accept");
                    answers.insert(
                        question["id"].as_str().unwrap_or("").to_string(),
                        json!({ "answers": [first] }),
                    );
                }
                json!({ "answers": answers })
            }
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({ "decision": "accept" })
            }
            _ => json!({}),
        };
        println!("  SERVER REQUEST {method} {params}");
        println!("  ANSWER {result}");
        self.child
            .send(&json!({ "id": message["id"], "result": result }))
            .await?;
        self.server_requests.push((message.clone(), result));
        Ok(())
    }

    /// Send a request and wait for its response. `Err` holds the JSON-RPC
    /// error object as text. Other messages go to the backlog.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.child
            .send(&json!({ "method": method, "id": id, "params": params }))
            .await?;
        loop {
            let message = self.read(Duration::from_secs(90)).await?;
            if message.get("method").is_some() {
                if message.get("id").is_some() {
                    self.answer(&message).await?;
                }
                self.backlog.push_back(message);
            } else if message["id"] == json!(id) {
                if let Some(error) = message.get("error") {
                    return Err(anyhow!("{error}"));
                }
                return Ok(message["result"].clone());
            }
        }
    }

    /// The notifications in the backlog, and those that arrive in `wait`.
    pub async fn drain(&mut self, wait: Duration) -> Vec<Value> {
        let mut seen: Vec<Value> = self.backlog.drain(..).collect();
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let Ok(message) = self.read(left).await else {
                break;
            };
            if message.get("method").is_some() && message.get("id").is_some() {
                let _ = self.answer(&message).await;
            }
            seen.push(message);
        }
        seen
    }

    /// Start one turn on each thread, then read until all the turns complete.
    pub async fn turns(&mut self, specs: &[(String, String, Value)]) -> Result<Vec<Turn>> {
        self.backlog.clear();
        let mut turns: Vec<Turn> = Vec::new();
        for (thread_id, prompt, extra) in specs {
            let mut params = json!({
                "threadId": thread_id,
                "input": [{ "type": "text", "text": prompt, "text_elements": [] }],
            });
            for (key, value) in extra.as_object().into_iter().flatten() {
                params[key] = value.clone();
            }
            let id = self.next_id;
            self.next_id += 1;
            self.child
                .send(&json!({ "method": "turn/start", "id": id, "params": params }))
                .await?;
            turns.push(Turn {
                thread_id: thread_id.clone(),
                status: "running".into(),
                ..Turn::default()
            });
        }
        while turns.iter().any(|t| t.status == "running") {
            let message = self.read(Duration::from_secs(180)).await?;
            let Some(method) = message["method"].as_str().map(str::to_string) else {
                if let Some(error) = message.get("error") {
                    bail!("turn/start error: {error}");
                }
                continue;
            };
            let params = message["params"].clone();
            let thread_id = params["threadId"].as_str().unwrap_or("");
            let index = turns
                .iter()
                .position(|t| t.thread_id == thread_id && t.status == "running");
            if message.get("id").is_some() {
                self.answer(&message).await?;
                if let Some(index) = index {
                    turns[index].requests.push((method.clone(), params.clone()));
                }
                continue;
            }
            let Some(index) = index else { continue };
            let turn = &mut turns[index];
            match turn.methods.iter_mut().find(|(m, _)| *m == method) {
                Some((_, n)) => *n += 1,
                None => turn.methods.push((method.clone(), 1)),
            }
            match method.as_str() {
                "item/agentMessage/delta" => {
                    turn.text.push_str(params["delta"].as_str().unwrap_or(""));
                }
                "item/started" | "item/completed" => {
                    let mut item = params.clone();
                    item["_method"] = json!(method);
                    turn.items.push(item);
                }
                "thread/tokenUsage/updated" => {
                    turn.usage_last = params["tokenUsage"]["last"].clone();
                }
                "turn/completed" => {
                    turn.status = params["turn"]["status"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_string();
                    turn.error = params["turn"]["error"].clone();
                }
                _ => {}
            }
        }
        Ok(turns)
    }

    pub async fn turn(&mut self, thread_id: &str, prompt: &str, extra: Value) -> Result<Turn> {
        let mut turns = self
            .turns(&[(thread_id.to_string(), prompt.to_string(), extra)])
            .await?;
        Ok(turns.remove(0))
    }

    pub async fn kill(&mut self) {
        let _ = self.child.kill().await;
    }
}
