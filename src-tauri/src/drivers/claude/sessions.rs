//! The session list of Claude Code: a scan of the transcript files of the
//! CLI (PRD F3; `docs/design-m3.md`, section 5.2, "List sessions" and
//! "Describe a session"; `docs/drivers.md`, "List sessions").
//!
//! The CLI has no command that lists sessions for a script, so the driver
//! reads `<config>/projects/<directory name>/<session id>.jsonl`. The
//! config folder is `$CLAUDE_CONFIG_DIR` of the agent environment, else
//! `$HOME/.claude`. The file format is not a documented interface.
//!
//! The rules:
//!
//! - Read only the start of each file: the first `cwd` and the first prompt.
//!   The time of the session is the modification time of the file (the
//!   largest `timestamp` was the same or up to 3 s earlier, #3).
//! - Read only `user` and `assistant` lines. The lines `session-owner` and
//!   `attachment` hold account IDs and the e-mail address ("Never log"): the
//!   scan reads their type and nothing else.
//! - Keep at most [`MAX_SCAN_LINE`] bytes of a line. A longer line (for
//!   example an API request blob) is skipped.
//! - No log line holds a value of a file: not a prompt, not a path.

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use crate::cli_env::AgentEnv;
use crate::drivers::{DriverError, DriverResult, SessionSummary};
use crate::model::{SessionId, UnixMillis};

/// The most sessions that `list_sessions` gives (`docs/design-m3.md`,
/// section 5.1).
pub const MAX_SESSIONS: usize = 50;

/// The longest line that the scan reads. A longer line is skipped.
pub const MAX_SCAN_LINE: usize = 256 * 1024;

/// The most lines that the scan reads at the start of one file.
pub const MAX_SCAN_LINES: usize = 400;

/// The longest first prompt that a summary keeps, in bytes.
pub const MAX_FIRST_PROMPT: usize = 2000;

/// The folder `projects` of the CLI: `$CLAUDE_CONFIG_DIR/projects`, else
/// `$HOME/.claude/projects`. `None` when the environment has neither.
pub fn projects_dir(env: &AgentEnv) -> Option<PathBuf> {
    let non_empty = |name: &str| env.get(name).filter(|value| !value.is_empty());
    if let Some(config) = non_empty("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(config).join("projects"));
    }
    env.home()
        .map(|home| PathBuf::from(home).join(".claude").join("projects"))
}

/// The directory name of a working directory: the absolute path with
/// symlinks resolved, where each character that is not an ASCII letter or
/// digit becomes `-` (#3).
pub fn directory_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The sessions whose working directory is `cwd`, newest first, at most
/// [`MAX_SESSIONS`]. A missing folder gives an empty list.
pub fn list_sessions(projects: &Path, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
    let cwd = crate::process::platform::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let dir = projects.join(directory_name(&cwd));
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(scan_error(&error)),
    };
    let mut files: Vec<(UnixMillis, SessionId, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(id) = session_id_of(&path) else {
            continue;
        };
        if let Some(time) = modified(&path) {
            files.push((time, id, path));
        }
    }
    // Newest first; the ID makes the order fixed.
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut out = Vec::new();
    for (time, id, path) in files {
        if out.len() == MAX_SESSIONS {
            break;
        }
        // Two paths can give the same directory name: check `cwd`.
        if let Some(head) = read_head(&path)
            && head.cwd.as_deref() == Some(cwd.as_path())
        {
            out.push(summary(id, head, time));
        }
    }
    Ok(out)
}

/// One session by its ID: the first file `projects/*/<id>.jsonl` with a
/// `cwd` (the CLI resumes a session across projects). `UnknownSession` when
/// no such file exists.
pub fn describe_session(projects: &Path, id: &SessionId) -> DriverResult<SessionSummary> {
    let unknown = || DriverError::UnknownSession(id.as_str().to_owned());
    if !is_uuid(id.as_str()) {
        // A pasted text: keep only a short plain name in the error.
        return Err(DriverError::UnknownSession(
            crate::drivers::claude::protocol::plain_name(id.as_str()),
        ));
    }
    let entries = match std::fs::read_dir(projects) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(unknown()),
        Err(error) => return Err(scan_error(&error)),
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    let name = format!("{}.jsonl", id.as_str());
    for dir in dirs {
        let path = dir.join(&name);
        if !path.is_file() {
            continue;
        }
        if let (Some(head), Some(time)) = (read_head(&path), modified(&path))
            && head.cwd.is_some()
        {
            return Ok(summary(id.clone(), head, time));
        }
    }
    Err(unknown())
}

fn scan_error(error: &io::Error) -> DriverError {
    tracing::debug!(%error, "claude: cannot read the session folder");
    DriverError::Protocol(format!(
        "the session folder of the CLI cannot be read: {}",
        error.kind()
    ))
}

fn summary(id: SessionId, head: Head, last_active: UnixMillis) -> SessionSummary {
    SessionSummary {
        id,
        first_prompt: head.first_prompt.unwrap_or_default(),
        cwd: head.cwd.unwrap_or_default(),
        last_active,
    }
}

/// The session ID of a transcript file: its name without `.jsonl`, a UUID.
fn session_id_of(path: &Path) -> Option<SessionId> {
    if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") || !path.is_file() {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    is_uuid(stem).then(|| SessionId::from(stem))
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36 && uuid::Uuid::try_parse(text).is_ok()
}

/// The modification time of a file in unix milliseconds.
fn modified(path: &Path) -> Option<UnixMillis> {
    let time = std::fs::metadata(path).ok()?.modified().ok()?;
    let millis = time.duration_since(UNIX_EPOCH).ok()?.as_millis();
    UnixMillis::try_from(millis).ok()
}

/// What the scan reads at the start of one file.
#[derive(Debug, Default)]
struct Head {
    cwd: Option<PathBuf>,
    first_prompt: Option<String>,
}

/// Reads the start of a transcript file until it has the first `cwd` and the
/// first prompt, or at most [`MAX_SCAN_LINES`] lines.
fn read_head(path: &Path) -> Option<Head> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut head = Head::default();
    let mut line = Vec::new();
    for _ in 0..MAX_SCAN_LINES {
        line.clear();
        match read_bounded_line(&mut reader, &mut line) {
            Ok(None) => break,
            Ok(Some(false)) => continue,
            Ok(Some(true)) => {}
            Err(_) => break,
        }
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let kind = map.get("type").and_then(Value::as_str);
        if !matches!(kind, Some("user" | "assistant")) {
            continue;
        }
        if head.cwd.is_none()
            && let Some(cwd) = map.get("cwd").and_then(Value::as_str)
            && !cwd.is_empty()
        {
            head.cwd = Some(PathBuf::from(cwd));
        }
        if head.first_prompt.is_none() && kind == Some("user") {
            head.first_prompt = first_prompt(&map);
        }
        if head.cwd.is_some() && head.first_prompt.is_some() {
            break;
        }
    }
    Some(head)
}

/// The prompt of a `user` line: `message.content` as a string, or its first
/// `text` block. Not a line with `isMeta` or `isSidechain`.
fn first_prompt(map: &serde_json::Map<String, Value>) -> Option<String> {
    let flag = |name: &str| map.get(name).and_then(Value::as_bool).unwrap_or(false);
    if flag("isMeta") || flag("isSidechain") {
        return None;
    }
    let content = map.get("message")?.get("content")?;
    let text = match content {
        Value::String(text) => text.as_str(),
        Value::Array(blocks) => blocks.iter().find_map(|block| {
            (block.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| block.get("text").and_then(Value::as_str))
                .flatten()
        })?,
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| cut(text, MAX_FIRST_PROMPT))
}

/// `text`, cut at a character boundary to at most `max` bytes.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Reads one line into `line`, without its line end. `Ok(Some(true))`: a
/// whole line. `Ok(Some(false))`: a line longer than [`MAX_SCAN_LINE`],
/// read to its end and dropped. `Ok(None)`: the end of the file.
fn read_bounded_line<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<Option<bool>> {
    let mut whole = true;
    let mut any = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(any.then_some(whole));
        }
        any = true;
        let (part, used, end) = match chunk.iter().position(|byte| *byte == b'\n') {
            Some(at) => (&chunk[..at], at + 1, true),
            None => (chunk, chunk.len(), false),
        };
        if whole && line.len() + part.len() <= MAX_SCAN_LINE {
            line.extend_from_slice(part);
        } else {
            whole = false;
            line.clear();
        }
        reader.consume(used);
        if end {
            return Ok(Some(whole));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_name_replaces_each_other_character() {
        assert_eq!(
            directory_name(Path::new("/private/var/folders/ab/c_d/T/x-1")),
            "-private-var-folders-ab-c-d-T-x-1"
        );
    }

    #[test]
    fn a_long_line_is_skipped_and_the_next_line_is_read() {
        let long = "x".repeat(MAX_SCAN_LINE + 10);
        let text = format!("{long}\n{{\"a\":1}}\nlast");
        let mut reader = BufReader::new(text.as_bytes());
        let mut line = Vec::new();
        assert_eq!(
            read_bounded_line(&mut reader, &mut line).unwrap(),
            Some(false)
        );
        line.clear();
        assert_eq!(
            read_bounded_line(&mut reader, &mut line).unwrap(),
            Some(true)
        );
        assert_eq!(line, b"{\"a\":1}");
        line.clear();
        assert_eq!(
            read_bounded_line(&mut reader, &mut line).unwrap(),
            Some(true)
        );
        assert_eq!(line, b"last");
        line.clear();
        assert_eq!(read_bounded_line(&mut reader, &mut line).unwrap(), None);
    }

    #[test]
    fn the_first_prompt_skips_meta_lines_and_tool_results() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let lines = [
            r#"{"type":"session-owner","accountUuid":"ACCOUNT-SECRET"}"#,
            r#"{"type":"user","isMeta":true,"cwd":"/w","message":{"content":"meta"}}"#,
            r#"{"type":"user","cwd":"/w","message":{"content":[{"type":"tool_result","content":"r"}]}}"#,
            r#"{"type":"user","cwd":"/other","message":{"content":[{"type":"image"},{"type":"text","text":" Fix the bug "}]}}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let head = read_head(&path).unwrap();
        assert_eq!(head.cwd.as_deref(), Some(Path::new("/w")));
        assert_eq!(head.first_prompt.as_deref(), Some("Fix the bug"));
    }
}
