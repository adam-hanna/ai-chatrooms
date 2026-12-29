//! The output filter of the live tests (#271, #285): no MCP server names and
//! no setup lists of the user in an output file. The scrub of `record.rs`
//! removes tokens and personal data; this filter removes the setup of the
//! user that a CLI shows (the names of the MCP servers that the bus
//! isolation disables, and the setup lists of a control reply).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ai_chatrooms::bus_mcp::SERVER_NAME;
use ai_chatrooms::drivers::codex::protocol as codex_proto;
use serde_json::{Value, json};

use super::record::{Scrubber, leaks_in_output, out_dir};

/// The keys of a control reply that hold the setup of the user (memory
/// files, commands, tools of other servers). The output copies keep only the
/// key names of such a reply.
pub const SETUP_KEYS: &[&str] = &[
    "memoryFiles",
    "slashCommands",
    "mcpTools",
    "skills",
    "agents",
    "plugins",
    "commands",
];

/// A value that the scrub or this filter already replaced.
pub fn is_removed(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.starts_with("REMOVED"))
}

/// The texts that mark the history of a session (the turns of a Codex
/// thread, the Claude compaction summary, a replay of kept messages). A
/// line that is not JSON and holds one of them is removed as a whole. The
/// check reads the line with no `\`, so an escaped copy (a log line) also
/// matches.
const HISTORY_MARKS: &[&str] = &["\"turns\":[", "\"isSynthetic\":true", "\"<synthetic>\""];

/// The texts that mark the settings files of the user (the Claude
/// `get_settings` reply, #285 run 2). A line that still holds one is a leak
/// in each output file; a line that is not JSON with one is removed.
const SETTINGS_MARKS: &[&str] = &["userSettings", "statusLine"];

/// The line with no `\`.
fn unescaped(line: &str) -> String {
    line.replace('\\', "")
}

fn has_history_mark(line: &str) -> bool {
    let plain = unescaped(line);
    HISTORY_MARKS.iter().any(|mark| plain.contains(mark))
}

fn has_settings_mark(line: &str) -> bool {
    SETTINGS_MARKS.iter().any(|mark| line.contains(mark))
}

/// The Claude `get_settings` reply: it holds the settings files of the user
/// (`effective`, `sources` with `userSettings`). Keep the key names and
/// only `applied.model` and `applied.effort`, which the driver reads.
fn settings_reply(body: &Value) -> Option<Value> {
    let map = body.as_object()?;
    if !(map.contains_key("effective") || map.contains_key("sources")) {
        return None;
    }
    let keys: Vec<&String> = map.keys().collect();
    let mut kept = json!({ "REMOVED (user settings)": keys });
    if let Some(applied) = map.get("applied") {
        kept["applied"] = json!({
            "model": applied.get("model").cloned().unwrap_or(Value::Null),
            "effort": applied.get("effort").cloned().unwrap_or(Value::Null),
        });
    }
    Some(kept)
}

/// The Claude compaction summary (a synthetic `user` event), with its
/// content not yet removed.
fn summary_event(value: &Value) -> bool {
    value["type"] == "user"
        && value["isSynthetic"] == true
        && !value["message"]["content"].is_null()
        && !is_removed(&value["message"]["content"])
}

/// A Claude `assistant` event with the model `<synthetic>` that still holds
/// a text. Inside a `/compact` step it is a replay of a kept message
/// (`docs/drivers.md`, "The step replays kept messages"); outside it is the
/// reply of a local command (for example `set_model`), which stays.
fn replay_event(value: &Value) -> bool {
    if value["type"] != "assistant" || value["message"]["model"] != "<synthetic>" {
        return false;
    }
    match &value["message"]["content"] {
        Value::String(text) => !text.starts_with("REMOVED"),
        Value::Array(blocks) => blocks.iter().any(|block| {
            block["text"]
                .as_str()
                .is_some_and(|text| !text.starts_with("REMOVED"))
        }),
        _ => false,
    }
}

/// Replaces each text of a replay with `REMOVED (replay)`. The blocks keep
/// their shape.
fn mask_replay(value: &mut Value) {
    match &mut value["message"]["content"] {
        Value::String(text) => *text = "REMOVED (replay)".to_owned(),
        Value::Array(blocks) => {
            for block in blocks {
                if block["text"].is_string() {
                    block["text"] = json!("REMOVED (replay)");
                }
            }
        }
        _ => {}
    }
}

/// Follows the `/compact` step of a Claude stream: it starts at the
/// `system/status` event with `compacting` (or at the summary), and the
/// `result` event ends it. Returns `true` when the event is inside a step.
fn in_compact_step(value: &Value, open: &mut bool) -> bool {
    if (value["type"] == "system"
        && value["subtype"] == "status"
        && value["status"] == "compacting")
        || (value["type"] == "user" && value["isSynthetic"] == true)
    {
        *open = true;
    }
    let inside = *open;
    if value["type"] == "result" {
        *open = false;
    }
    inside
}

/// Replaces, in place, each part of a JSON value that names an MCP server of
/// the user or holds a setup list of the user. Returns `true` when it
/// changed the value.
pub fn filter_value(value: &mut Value) -> bool {
    let mut changed = false;
    // A control reply with a setup list (the `get_context_usage` reply):
    // keep the key names and the two token counts.
    if value["type"] == "control_response"
        && let Some(body) = value.pointer_mut("/response/response")
        && let Some(map) = body.as_object()
        && map
            .iter()
            .any(|(key, inner)| SETUP_KEYS.contains(&key.as_str()) && !is_removed(inner))
    {
        let keys: Vec<&String> = map.keys().collect();
        *body = json!({
            "REMOVED (setup lists)": keys,
            "maxTokens": map.get("maxTokens").cloned().unwrap_or(Value::Null),
            "totalTokens": map.get("totalTokens").cloned().unwrap_or(Value::Null),
        });
        changed = true;
    }
    // The settings files of the user in the Claude `get_settings` reply.
    if value["type"] == "control_response"
        && let Some(body) = value.pointer_mut("/response/response")
        && let Some(kept) = settings_reply(body)
    {
        *body = kept;
        changed = true;
    }
    // The history of a thread in a `thread/resume` or `thread/read` reply
    // (#285, review P2-4): an adopted thread holds the turns of an
    // interactive session of the user. Keep only their count.
    for pointer in ["/result/thread/turns", "/params/thread/turns"] {
        if let Some(turns) = value.pointer_mut(pointer)
            && let Some(count) = turns.as_array().map(Vec::len)
            && count > 0
        {
            *turns = json!(format!("REMOVED ({count} turns)"));
            changed = true;
        }
    }
    // The Claude compaction summary (#285, review P2-4): for an adopted
    // session it holds the earlier session of the user. The replays of the
    // step need the order of the lines (`filter_text`).
    if summary_event(value) {
        value["message"]["content"] = json!("REMOVED (compaction summary)");
        changed = true;
    }
    // The start of an MCP server other than the bus (only when the
    // isolation failed).
    if other_server_started(value) {
        value["params"]["name"] = json!("REMOVED (server name)");
        changed = true;
    }
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                if key == "mcp_servers" {
                    changed |= filter_servers(inner);
                } else if key == "data" {
                    changed |= filter_status_list(inner);
                }
                changed |= filter_value(inner);
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= filter_value(item);
            }
        }
        _ => {}
    }
    changed
}

/// A Codex start notification of an MCP server other than the bus.
pub fn other_server_started(value: &Value) -> bool {
    value["method"] == codex_proto::MCP_STARTUP_STATUS_UPDATED
        && value["params"]["name"]
            .as_str()
            .is_some_and(|name| name != SERVER_NAME && !name.starts_with("REMOVED"))
}

/// `mcp_servers` as an object (the Codex thread `config`) or a list (Claude
/// `system/init`): keep the bus, count the others.
pub fn filter_servers(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let others = map
                .keys()
                .filter(|name| *name != SERVER_NAME && !name.starts_with("REMOVED"))
                .count();
            if others == 0 {
                return false;
            }
            map.retain(|name, _| name == SERVER_NAME);
            map.insert(
                format!("REMOVED ({others} servers)"),
                Value::String("REMOVED".to_owned()),
            );
            true
        }
        Value::Array(_) => filter_status_list(value),
        _ => false,
    }
}

/// A list of servers (the `data` of `mcpServerStatus/list`, the `mcp_servers`
/// of Claude `system/init`): keep the bus, count the others.
pub fn filter_status_list(value: &mut Value) -> bool {
    let Value::Array(items) = value else {
        return false;
    };
    // A thread row of `thread/list` has a `status` object, not a text.
    let is_server = |item: &Value| {
        item["name"].is_string()
            && (item["runtimeStatus"].is_string() || item["status"].is_string())
    };
    let others = items
        .iter()
        .filter(|item| is_server(item) && item["name"] != SERVER_NAME)
        .count();
    if others == 0 {
        return false;
    }
    items.retain(|item| !is_server(item) || item["name"] == SERVER_NAME);
    items.push(json!({ "REMOVED": format!("{others} servers") }));
    true
}

/// `mcp_servers.<name>` in a text: an error message or a `configWarning` of
/// Codex names a server of the user this way (#194).
fn server_name_pattern() -> regex::Regex {
    regex::Regex::new(r#"mcp_servers\.([^\s"'.\\,:;()\[\]{}]+)"#).unwrap()
}

/// A server name of the pattern that is not the bus and not removed.
fn other_server_name(name: &str) -> bool {
    name != SERVER_NAME && !name.starts_with("REMOVED")
}

/// A text with each `mcp_servers.<name>` of a server other than the bus
/// replaced.
pub fn filter_names(text: &str) -> String {
    server_name_pattern()
        .replace_all(text, |caps: &regex::Captures| {
            if other_server_name(&caps[1]) {
                "mcp_servers.REMOVED".to_owned()
            } else {
                caps[0].to_owned()
            }
        })
        .into_owned()
}

/// A text names a server other than the bus as `mcp_servers.<name>`.
pub fn names_in_text(text: &str) -> bool {
    server_name_pattern()
        .captures_iter(text)
        .any(|caps| other_server_name(&caps[1]))
}

/// One line of an output copy, with the filter applied. A line that is not
/// JSON, or that the filter does not change, stays as it is (the key order
/// of the CLI stays).
pub fn filter_line(line: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(line) else {
        // A cut line or a log line: no shape to keep (review P2-A).
        if has_history_mark(line) || has_settings_mark(&unescaped(line)) {
            return format!("REMOVED (not JSON, {} bytes)", line.len());
        }
        return filter_names(line);
    };
    if filter_value(&mut value) {
        filter_names(&value.to_string())
    } else {
        filter_names(line)
    }
}

/// [`filter_line`] for each line, and the replays of each `/compact` step.
pub fn filter_text(text: &str) -> String {
    let mut open = false;
    text.lines()
        .map(|line| match serde_json::from_str::<Value>(line) {
            Ok(mut value) if in_compact_step(&value, &mut open) && replay_event(&value) => {
                mask_replay(&mut value);
                filter_line(&value.to_string())
            }
            _ => filter_line(line),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// The kinds of setup data of the user that a text still holds: names of
/// MCP servers other than the bus, setup lists, and the turns of a thread.
pub fn setup_leaks(text: &str) -> Vec<&'static str> {
    fn walk(value: &Value, found: &mut BTreeSet<&'static str>) {
        match value {
            Value::Object(map) => {
                if summary_event(value) {
                    found.insert("a compaction summary");
                }
                for (key, inner) in map {
                    if SETUP_KEYS.contains(&key.as_str()) && !is_removed(inner) {
                        found.insert("a setup list of the user");
                    }
                    if key == "thread"
                        && inner["turns"]
                            .as_array()
                            .is_some_and(|turns| !turns.is_empty())
                    {
                        found.insert("the turns of a thread");
                    }
                    if key == "mcp_servers" || key == "data" {
                        let mut copy = inner.clone();
                        let names = match key.as_str() {
                            "mcp_servers" => filter_servers(&mut copy),
                            _ => filter_status_list(&mut copy),
                        };
                        if names {
                            found.insert("names of MCP servers of the user");
                        }
                    }
                    walk(inner, found);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, found)),
            _ => {}
        }
    }
    let mut found = BTreeSet::new();
    let mut open = false;
    for line in text.lines() {
        if names_in_text(line) {
            found.insert("names of MCP servers of the user");
        }
        if has_settings_mark(&unescaped(line)) {
            found.insert("the settings files of the user");
        }
        match serde_json::from_str::<Value>(line) {
            Ok(value) => {
                if other_server_started(&value) {
                    found.insert("names of MCP servers of the user");
                }
                if in_compact_step(&value, &mut open) && replay_event(&value) {
                    found.insert("a replay of a compaction");
                }
                walk(&value, &mut found);
            }
            Err(_) => {
                if has_history_mark(line) {
                    found.insert("history of a session in a line that is not JSON");
                }
                if SETUP_KEYS
                    .iter()
                    .any(|key| line.contains(&format!("\"{key}\":")))
                {
                    found.insert("a setup list of the user");
                }
            }
        }
    }
    found.into_iter().collect()
}

/// Each file of a folder that holds setup data of the user.
pub fn setup_leaks_in(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    files
        .iter()
        .filter_map(|file| {
            let leaks = setup_leaks(&std::fs::read_to_string(file).unwrap_or_default());
            (!leaks.is_empty()).then(|| {
                // The name has `/` between its parts on each system.
                let name = file.strip_prefix(root).unwrap_or(file);
                let name = name
                    .display()
                    .to_string()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                format!("{name}: {leaks:?}")
            })
        })
        .collect()
}

/// Writes a filtered and scrubbed copy of a text to the output folder, when
/// no leak is left. Returns `true` when it wrote the file.
pub fn write_scrubbed(rel: &str, raw: &str) -> bool {
    let scrubber = Scrubber::get();
    let clean = scrubber.scrub(&filter_text(raw));
    let mut leaks: Vec<&str> = scrubber.leaks(&clean);
    leaks.extend(setup_leaks(&clean));
    if !leaks.is_empty() {
        eprintln!("LIVE output: {rel} not written: it still holds {leaks:?}");
        return false;
    }
    let path = out_dir().join(rel);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, clean).is_ok()
}

/// Applies the output filter to each raw stdout and stdin record of a
/// folder (`record::recording_cli`), before `save_recordings` makes the
/// scrubbed copies. The raw files stay in the temporary folder of the run.
pub fn filter_raw_records(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.ends_with(".stdout.jsonl") || name.ends_with(".stdin.jsonl")
        }) && let Ok(text) = std::fs::read_to_string(&path)
        {
            let _ = std::fs::write(&path, filter_text(&text));
        }
    }
}

/// Each file of the output folder that holds data that the scrub or the
/// filter must remove.
pub fn all_leaks() -> Vec<String> {
    let mut leaks = leaks_in_output();
    leaks.extend(setup_leaks_in(out_dir()));
    leaks
}
