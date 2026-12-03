//! The route with one process for each turn: `codex exec --json`, then
//! `codex exec resume <id>`. Throwaway (PRD 13, M0).

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::Result;
use serde_json::Value;
use spike_harness::{Child, ChildSpec, Line};

/// What the spike saw for one `codex exec` process.
#[derive(Debug, Default)]
pub struct ExecReport {
    pub thread_id: Option<String>,
    pub text: String,
    /// Event types with a count, in the order of first arrival.
    pub events: Vec<(String, usize)>,
    pub item_types: Vec<String>,
    /// Milliseconds from the start of the process.
    pub thread_started_ms: Option<u128>,
    pub turn_started_ms: Option<u128>,
    pub first_text_ms: Option<u128>,
    pub turn_completed_ms: Option<u128>,
    pub exit_ms: Option<u128>,
    pub exit: String,
    pub usage: Value,
    pub failed: Value,
    pub text_lines: Vec<String>,
    pub stderr: Vec<String>,
    pub killed: bool,
}

impl ExecReport {
    pub fn print(&self) {
        println!(
            "EXEC thread={:?} exit={} killed={} text={:?}",
            self.thread_id, self.exit, self.killed, self.text
        );
        println!(
            "  ms from process start: thread.started={:?} turn.started={:?} first agent_message={:?} turn.completed={:?} exit={:?}",
            self.thread_started_ms,
            self.turn_started_ms,
            self.first_text_ms,
            self.turn_completed_ms,
            self.exit_ms
        );
        println!("  events: {:?}", self.events);
        println!("  item types: {:?}", self.item_types);
        if !self.usage.is_null() {
            println!("  usage: {}", self.usage);
        }
        if !self.failed.is_null() {
            println!("  failure: {}", self.failed);
        }
        if !self.text_lines.is_empty() {
            println!("  stdout lines that are not JSON: {:?}", self.text_lines);
        }
        println!("  stderr ({} lines): {:?}", self.stderr.len(), self.stderr);
    }
}

/// When to send SIGKILL to the process.
pub enum KillAt {
    Never,
    /// This time after the event `turn.started`.
    AfterTurnStarted(Duration),
}

/// Run one `codex exec` process. The prompt goes on stdin.
pub async fn run(
    program: &Path,
    args: &[String],
    process_cwd: &Path,
    prompt: Option<&str>,
    log: &PathBuf,
    kill_at: KillAt,
) -> Result<ExecReport> {
    println!("argv: codex {}", args.join(" "));
    println!("process cwd: {}", process_cwd.display());
    let start = Instant::now();
    let mut child = Child::spawn(
        ChildSpec::new(program)
            .args(args.iter().cloned())
            .cwd(process_cwd)
            .log(log),
    )
    .await?;
    println!("exec pid {:?}, log {}", child.pid(), log.display());
    if let Some(prompt) = prompt {
        child.send_raw(prompt).await?;
    }
    child.close_stdin();

    let mut report = ExecReport::default();
    let mut kill_deadline: Option<Instant> = None;
    loop {
        let wait = match kill_deadline {
            Some(deadline) => deadline.saturating_duration_since(Instant::now()),
            None => Duration::from_secs(240),
        };
        let line = child.recv_timeout(wait).await;
        let elapsed = start.elapsed().as_millis();
        let Some(line) = line else {
            if kill_deadline.is_some_and(|d| Instant::now() >= d) {
                let status = child.kill().await?;
                report.killed = true;
                report.exit = status.to_string();
                report.exit_ms = Some(start.elapsed().as_millis());
                break;
            }
            // Stdout is closed, or the process is silent for too long.
            let status = match tokio::time::timeout(Duration::from_secs(10), child.wait()).await {
                Ok(status) => status?,
                Err(_) => {
                    report.killed = true;
                    child.kill().await?
                }
            };
            report.exit = status.to_string();
            report.exit_ms = Some(start.elapsed().as_millis());
            break;
        };
        let event = match line {
            Line::Json(event) => event,
            Line::Text(text) => {
                println!("  +{elapsed}ms NON-JSON {text}");
                report.text_lines.push(text);
                continue;
            }
        };
        let kind = event["type"].as_str().unwrap_or("?").to_string();
        match report.events.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n += 1,
            None => report.events.push((kind.clone(), 1)),
        }
        println!("  +{elapsed}ms {}", crate::appserver::short(&event, 300));
        match kind.as_str() {
            "thread.started" => {
                report.thread_id = event["thread_id"].as_str().map(str::to_string);
                report.thread_started_ms = Some(elapsed);
            }
            "turn.started" => {
                report.turn_started_ms = Some(elapsed);
                if let KillAt::AfterTurnStarted(delay) = kill_at {
                    kill_deadline = Some(Instant::now() + delay);
                }
            }
            "item.started" | "item.updated" | "item.completed" => {
                let item_type = event["item"]["type"].as_str().unwrap_or("?");
                let label = format!("{kind}:{item_type}");
                if !report.item_types.contains(&label) {
                    report.item_types.push(label);
                }
                if kind == "item.completed" && item_type == "agent_message" {
                    report.first_text_ms.get_or_insert(elapsed);
                    report
                        .text
                        .push_str(event["item"]["text"].as_str().unwrap_or(""));
                }
            }
            "turn.completed" => {
                report.turn_completed_ms = Some(elapsed);
                report.usage = event["usage"].clone();
            }
            "turn.failed" | "error" => report.failed = event.clone(),
            _ => {}
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    report.stderr = child.drain_stderr();
    report.print();
    Ok(report)
}

/// Find the rollout file of a thread under `$CODEX_HOME/sessions`. Read-only.
pub fn find_rollout(thread_id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))?;
    let suffix = format!("{thread_id}.jsonl");
    let mut stack = vec![home.join("sessions")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(&suffix))
            {
                return Some(path);
            }
        }
    }
    None
}

/// Print the settings that the rollout file records for each turn
/// (`turn_context` lines), and the count of each line type.
pub fn print_rollout(thread_id: &str) -> Result<()> {
    let Some(path) = find_rollout(thread_id) else {
        println!("no rollout file for {thread_id}");
        return Ok(());
    };
    println!("rollout file: {}", path.display());
    let text = std::fs::read_to_string(&path)?;
    let mut kinds: Vec<(String, usize)> = Vec::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let mut kind = value["type"].as_str().unwrap_or("?").to_string();
        if let Some(sub) = value["payload"]["type"].as_str() {
            kind = format!("{kind}/{sub}");
        }
        match kinds.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n += 1,
            None => kinds.push((kind, 1)),
        }
        let payload = &value["payload"];
        match value["type"].as_str() {
            Some("session_meta") => println!(
                "  session_meta: cwd={} source={} originator={} cli_version={}",
                payload["cwd"], payload["source"], payload["originator"], payload["cli_version"]
            ),
            Some("turn_context") => println!(
                "  turn_context: model={} effort={} cwd={} sandbox_policy={} approval_policy={}",
                payload["model"],
                payload["effort"],
                payload["cwd"],
                payload["sandbox_policy"],
                payload["approval_policy"]
            ),
            _ => {}
        }
    }
    println!("  line types: {kinds:?}");
    Ok(())
}
