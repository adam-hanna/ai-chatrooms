//! The record file: one JSON value on each line, append only.
//!
//! Events:
//! - `spawning {token}`: written before the core starts an agent process.
//! - `started {token, pid, pgid, start_sec, start_usec, lstart, comm}`:
//!   written directly after the start, before the core sends a byte.
//! - `descendants {token, procs}`: the processes below the agent at one
//!   moment, each with its pid and start time. A later line replaces an
//!   earlier one.
//! - `ended {token}`: the process ended under the control of the core.
//! - `swept {token, ...}`: a sweep examined the entry.
//!
//! An entry with no `ended` and no `swept` line is open. Open entries at the
//! start of the core show that the last run did not end cleanly.

use std::{fs::OpenOptions, io::Write, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::procs;

/// What the core records for one agent process.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    /// The value of the environment marker of this agent start.
    pub token: String,
    /// `None` when the core wrote `spawning` and then died before `started`.
    pub pid: Option<i32>,
    pub pgid: Option<i32>,
    pub start_sec: Option<u64>,
    pub start_usec: Option<u64>,
    /// `ps -o lstart=`, for the comparison with the vibe-code check.
    pub lstart: Option<String>,
    /// Short name of the executable. For the log only. It is not a part of
    /// the identity check, because an `exec` changes it.
    pub comm: Option<String>,
    /// The last recorded snapshot of the processes below the agent:
    /// `(pid, start_sec, start_usec)`. The sweep can kill these after the
    /// agent is dead, when the process tree does not lead to them.
    #[serde(default)]
    pub descendants: Vec<(i32, u64, u64)>,
}

/// Append one line and flush it to the disk. The line starts with a line
/// end: if the last write was cut (the core died in the middle of it), the
/// new line is still a line of its own.
pub fn append(path: &Path, value: &Value) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open record file {}", path.display()))?;
    file.write_all(format!("\n{value}\n").as_bytes())?;
    file.sync_all()?;
    Ok(())
}

pub fn spawning(path: &Path, token: &str) -> Result<()> {
    append(path, &json!({ "event": "spawning", "token": token }))
}

/// Record a process that just started. Reads its start time from the system.
pub fn started(path: &Path, token: &str, pid: i32) -> Result<Entry> {
    let info = procs::info(pid).context("the new process is not alive")?;
    let entry = Entry {
        token: token.to_string(),
        pid: Some(pid),
        pgid: Some(info.pgid),
        start_sec: Some(info.start_sec),
        start_usec: Some(info.start_usec),
        lstart: procs::lstart(pid),
        comm: Some(info.comm),
        descendants: Vec::new(),
    };
    let mut line = serde_json::to_value(&entry)?;
    line["event"] = json!("started");
    append(path, &line)?;
    Ok(entry)
}

/// Record the processes that are below `root` now.
pub fn descendants(path: &Path, token: &str, root: i32) -> Result<usize> {
    let procs: Vec<(i32, u64, u64)> = procs::tree(root)
        .into_iter()
        .filter(|p| p.pid != root)
        .map(|p| (p.pid, p.start_sec, p.start_usec))
        .collect();
    append(
        path,
        &json!({ "event": "descendants", "token": token, "procs": procs }),
    )?;
    Ok(procs.len())
}

pub fn ended(path: &Path, token: &str) -> Result<()> {
    append(path, &json!({ "event": "ended", "token": token }))
}

/// The open entries of the file. A line that is not complete (the core died
/// in the middle of a write) is ignored.
pub fn open_entries(path: &Path) -> Result<Vec<Entry>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let mut entries: Vec<Entry> = Vec::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(token) = value["token"].as_str() else {
            continue;
        };
        match value["event"].as_str() {
            Some("spawning") => entries.push(Entry {
                token: token.to_string(),
                pid: None,
                pgid: None,
                start_sec: None,
                start_usec: None,
                lstart: None,
                comm: None,
                descendants: Vec::new(),
            }),
            Some("started") => {
                if let Ok(entry) = serde_json::from_value::<Entry>(value.clone()) {
                    entries.retain(|e| e.token != token);
                    entries.push(entry);
                }
            }
            Some("descendants") => {
                if let Some(entry) = entries.iter_mut().find(|e| e.token == token)
                    && let Ok(procs) = serde_json::from_value(value["procs"].clone())
                {
                    entry.descendants = procs;
                }
            }
            Some("ended") | Some("swept") => entries.retain(|e| e.token != token),
            _ => {}
        }
    }
    Ok(entries)
}
