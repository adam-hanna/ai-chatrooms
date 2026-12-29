//! List the sessions of one working directory from the transcript files of
//! the CLI. This spends no turn and starts no process.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Value, json};

/// The directory that holds the Claude Code configuration.
fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".claude"))
}

/// The name of the transcript directory for one working directory. The CLI
/// replaces each character that is not an ASCII letter or digit with `-`.
/// Tested on 2.1.335 with `/`, `.`, `_` and `-` in the path.
pub fn project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub session_id: String,
    pub first_prompt: Option<String>,
    pub cwd: Option<String>,
    /// The largest `timestamp` in the file (ISO 8601, UTC).
    pub last_active: Option<String>,
    pub lines: usize,
    pub line_types: Vec<(String, usize)>,
}

/// The text of a user line, if the line is a prompt that a person or an app
/// wrote. A tool result, a meta line and a sidechain line are not prompts.
fn prompt_text(v: &Value) -> Option<String> {
    if v.get("type").and_then(Value::as_str) != Some("user")
        || v.get("isMeta").and_then(Value::as_bool) == Some(true)
        || v.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    match v.pointer("/message/content")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => blocks
            .iter()
            .find(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .and_then(|b| b.get("text"))
            .and_then(Value::as_str)
            .map(String::from),
        _ => None,
    }
}

/// Read the summary of one session from the text of its transcript file.
pub fn summarize(session_id: &str, text: &str) -> Summary {
    let mut s = Summary {
        session_id: session_id.to_string(),
        ..Summary::default()
    };
    for line in text.lines() {
        // A killed process can leave a partial last line.
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        s.lines += 1;
        let t = v.get("type").and_then(Value::as_str).unwrap_or("?");
        match s.line_types.iter_mut().find(|(k, _)| k == t) {
            Some((_, n)) => *n += 1,
            None => s.line_types.push((t.to_string(), 1)),
        }
        if s.first_prompt.is_none() {
            // A prompt from a text stdin ends with a newline.
            s.first_prompt = prompt_text(&v).map(|p| p.trim().to_string());
        }
        if s.cwd.is_none() {
            s.cwd = v.get("cwd").and_then(Value::as_str).map(String::from);
        }
        if let Some(ts) = v.get("timestamp").and_then(Value::as_str)
            && s.last_active.as_deref().is_none_or(|last| ts > last)
        {
            s.last_active = Some(ts.to_string());
        }
    }
    s
}

/// Print one JSON line for each session of `cwd`, oldest first.
pub fn list(cwd: &Path) -> Result<()> {
    let dir = config_dir()?.join("projects").join(project_dir_name(cwd));
    println!("transcript directory: {}", dir.display());
    let Ok(entries) = std::fs::read_dir(&dir) else {
        println!("no transcript directory: no session for this working directory");
        return Ok(());
    };
    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let id = path.file_stem().unwrap_or_default().to_string_lossy();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        sessions.push((summarize(&id, &text), mtime));
    }
    sessions.sort_by(|a, b| a.0.last_active.cmp(&b.0.last_active));
    for (s, mtime) in &sessions {
        let prompt: Option<String> = s
            .first_prompt
            .as_ref()
            .map(|p| p.chars().take(80).collect());
        println!(
            "{}",
            json!({
                "session_id": s.session_id,
                "first_prompt": prompt,
                "cwd": s.cwd,
                "cwd_matches": s.cwd.as_deref() == Some(&*cwd.to_string_lossy()),
                "last_active": s.last_active,
                "file_mtime_unix": mtime,
                "lines": s.lines,
                "line_types": s.line_types.iter()
                    .map(|(k, n)| format!("{k} x{n}")).collect::<Vec<_>>(),
            })
        );
    }
    println!("sessions: {}", sessions.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_dir_name_replaces_each_special_character() {
        assert_eq!(
            project_dir_name(Path::new("/private/var/T/agent_rooms-spike3.x")),
            "-private-var-T-agent-rooms-spike3-x"
        );
    }

    #[test]
    fn summarize_reads_first_prompt_cwd_and_last_active() {
        let text = concat!(
            r#"{"type":"queue-operation","timestamp":"2026-12-03T10:00:00.000Z"}"#,
            "\n",
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"meta"},"cwd":"/w","timestamp":"2026-12-03T10:00:01.000Z"}"#,
            "\n",
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"first\n"}]},"cwd":"/w","timestamp":"2026-12-03T10:00:02.000Z"}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]},"timestamp":"2026-12-03T10:00:05.000Z"}"#,
            "\n",
            r#"{"type":"user","message":{"role":"user","content":"second"},"timestamp":"2026-12-03T10:00:04.000Z"}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assi"#,
        );
        let s = summarize("abc", text);
        assert_eq!(s.first_prompt.as_deref(), Some("first"));
        assert_eq!(s.cwd.as_deref(), Some("/w"));
        assert_eq!(s.last_active.as_deref(), Some("2026-12-03T10:00:05.000Z"));
        assert_eq!(s.lines, 5);
    }
}
