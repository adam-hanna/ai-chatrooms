//! Record the raw output of one real CLI run.
//!
//! Later parser tests replay these files through the real parser with no CLI
//! (issue #25). This is the vibe-code technique
//! (`docs/reference/vibe-code/app.md`, section 9). A person records a fixture
//! by hand for each tested CLI version. CI never records.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::child::{Child, ChildSpec};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    /// A short name: `claude`, `codex`, `gemini`.
    pub cli: String,
    /// The version text that the CLI printed.
    pub version: String,
    /// Seconds since the Unix epoch.
    pub recorded_at_unix: u64,
    pub program: String,
    pub args: Vec<String>,
    /// The API-key variables that the harness removed. Names only.
    pub removed_env: Vec<String>,
    pub exit_code: Option<i32>,
    pub stdout_lines: usize,
}

/// What to record.
pub struct Recording {
    pub cli: String,
    pub version: String,
    pub spec: ChildSpec,
    /// Text to write to stdin before stdin is closed. Prompts go on stdin,
    /// not in the argument list.
    pub stdin: Option<String>,
    /// Stop and kill the child after this time.
    pub timeout: std::time::Duration,
}

/// Make a directory name from a version text, for example
/// `2.1.335 (Claude Code)` gives `2.1.335`.
pub fn version_slug(version: &str) -> String {
    let token = version
        .split_whitespace()
        .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or(version);
    token
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Run the child and write `stdout.jsonl`, `stderr.txt` and `meta.json` to
/// `<root>/<cli>-<version>/`. Returns the directory.
pub async fn record(root: &Path, recording: Recording) -> Result<PathBuf> {
    let dir = root.join(format!(
        "{}-{}",
        recording.cli,
        version_slug(&recording.version)
    ));
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("create {}", dir.display()))?;

    let program = recording.spec.program.display().to_string();
    let args = recording.spec.args.clone();

    let mut child = Child::spawn(recording.spec).await?;
    if let Some(text) = &recording.stdin {
        child.send_raw(text).await?;
    }
    child.close_stdin();

    let mut stdout = String::new();
    let mut stdout_lines = 0;
    let deadline = tokio::time::Instant::now() + recording.timeout;
    let mut timed_out = false;
    loop {
        // `recv_raw` keeps each line as the CLI printed it. A parsed line
        // loses the key order.
        match tokio::time::timeout_at(deadline, child.recv_raw()).await {
            Ok(Some(line)) => {
                stdout.push_str(&line);
                stdout.push('\n');
                stdout_lines += 1;
            }
            Ok(None) => break,
            Err(_) => {
                timed_out = true;
                break;
            }
        }
    }
    let status = if timed_out {
        child.kill().await?
    } else {
        child.wait().await?
    };
    // The reader task can still hold the last stderr lines for a moment.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let stderr = child.drain_stderr().join("\n");

    let meta = Meta {
        cli: recording.cli,
        version: recording.version,
        recorded_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        program,
        args,
        removed_env: child.removed_env.iter().map(|s| s.to_string()).collect(),
        exit_code: status.code(),
        stdout_lines,
    };

    tokio::fs::write(dir.join("stdout.jsonl"), stdout).await?;
    tokio::fs::write(dir.join("stderr.txt"), stderr).await?;
    tokio::fs::write(
        dir.join("meta.json"),
        serde_json::to_string_pretty(&meta)? + "\n",
    )
    .await?;
    Ok(dir)
}
