//! Pure functions of spike #9: the thread configuration that isolates the
//! MCP servers, and the mapping of MCP tool items to `DriverEvent` (PRD 6.1).
//! Throwaway (PRD 13, M0). The tests at the end use lines from the fixtures.

use serde_json::{Map, Value, json};

/// The name of the bus MCP server in the thread configuration. The agent sees
/// the tools in the namespace `mcp__<name>`.
pub const BUS: &str = "bus";

/// The two `DriverEvent` variants (PRD 6.1) that an MCP tool call gives.
#[derive(Debug, Clone, PartialEq)]
pub enum DriverEvent {
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        ok: bool,
        summary: String,
    },
}

/// The names of the MCP servers in a `config/read` result. This is the
/// effective configuration of all layers (user, trusted project, system,
/// session flags) for the `cwd` of the request.
pub fn configured_servers(config_read: &Value) -> Vec<String> {
    config_read["config"]["mcp_servers"]
        .as_object()
        .map(|servers| servers.keys().cloned().collect())
        .unwrap_or_default()
}

/// The `config` member of `thread/start` and `thread/resume` that gives a
/// thread the bus MCP server and no other MCP server.
///
/// - Each configured server gets `enabled = false`. Codex merges the
///   `mcp_servers` table of all layers, and no layer can empty it.
/// - `features.apps = false` stops `codex_apps`, the built-in MCP server for
///   the ChatGPT connectors of the account. It is not in `mcp_servers`.
/// - `required = true` makes `thread/start` fail when the bus does not start.
pub fn isolation_config(configured: &[String], bus: Value) -> Value {
    let mut servers = Map::new();
    for name in configured {
        if name != BUS {
            servers.insert(name.clone(), json!({ "enabled": false }));
        }
    }
    servers.insert(BUS.to_string(), bus);
    json!({ "features.apps": false, "mcp_servers": servers })
}

/// The bus server entry for Streamable HTTP. `approval` is the value of
/// `default_tools_approval_mode`, or `None` to leave the default.
pub fn bus_http(url: &str, approval: Option<&str>) -> Value {
    let mut entry = json!({ "url": url, "required": true });
    if let Some(mode) = approval {
        entry["default_tools_approval_mode"] = json!(mode);
    }
    entry
}

/// The servers that a thread has and must not have.
///
/// - `started` holds the names from `mcpServer/startupStatus/updated`. Codex
///   sends that notification only for a server that it starts.
/// - `list` holds the entries of `mcpServerStatus/list {threadId}`. That list
///   also holds each disabled server, with `runtimeStatus: "disabled"`.
pub fn unwanted_servers(started: &[String], list: &[Value]) -> Vec<String> {
    let mut unwanted: Vec<String> = started.iter().filter(|n| *n != BUS).cloned().collect();
    for server in list {
        let name = server["name"].as_str().unwrap_or("?");
        if name != BUS && server["runtimeStatus"] != "disabled" {
            unwanted.push(name.to_string());
        }
    }
    unwanted.sort();
    unwanted.dedup();
    unwanted
}

/// The text of an MCP tool result: the `text` members of `content`, joined.
fn content_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Map one app-server notification to a `DriverEvent`.
/// `item/started` with an `mcpToolCall` item gives `ToolCall`.
/// `item/completed` with an `mcpToolCall` item gives `ToolResult`.
pub fn app_server_event(method: &str, params: &Value) -> Option<DriverEvent> {
    let item = &params["item"];
    if item["type"] != "mcpToolCall" {
        return None;
    }
    let id = item["id"].as_str()?.to_string();
    match method {
        "item/started" => Some(DriverEvent::ToolCall {
            id,
            name: format!(
                "mcp__{}__{}",
                item["server"].as_str()?,
                item["tool"].as_str()?
            ),
            input: item["arguments"].clone(),
        }),
        "item/completed" => {
            let failed = item["status"] != "completed"
                || !item["error"].is_null()
                || item["result"]["isError"] == true;
            let summary = match item["error"]["message"].as_str() {
                Some(message) => message.to_string(),
                None => content_text(&item["result"]["content"]),
            };
            Some(DriverEvent::ToolResult {
                id,
                ok: !failed,
                summary,
            })
        }
        _ => None,
    }
}

/// Map one `codex exec --json` event to a `DriverEvent`.
/// `item.started` with an `mcp_tool_call` item gives `ToolCall`.
/// `item.completed` with an `mcp_tool_call` item gives `ToolResult`.
pub fn exec_event(event: &Value) -> Option<DriverEvent> {
    let item = &event["item"];
    if item["type"] != "mcp_tool_call" {
        return None;
    }
    let id = item["id"].as_str()?.to_string();
    match event["type"].as_str()? {
        "item.started" => Some(DriverEvent::ToolCall {
            id,
            name: format!(
                "mcp__{}__{}",
                item["server"].as_str()?,
                item["tool"].as_str()?
            ),
            input: item["arguments"].clone(),
        }),
        "item.completed" => {
            let failed = item["status"] != "completed"
                || !item["error"].is_null()
                || item["result"]["is_error"] == true
                || item["result"]["isError"] == true;
            let summary = match item["error"]["message"].as_str() {
                Some(message) => message.to_string(),
                None => content_text(&item["result"]["content"]),
            };
            Some(DriverEvent::ToolResult {
                id,
                ok: !failed,
                summary,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPROVAL: &str =
        include_str!("../../../../fixtures/codex-0.158.0/app-server-mcp-approval/stdout.jsonl");
    const DENIED: &str =
        include_str!("../../../../fixtures/codex-0.158.0/app-server-mcp-denied/stdout.jsonl");
    const EXEC: &str =
        include_str!("../../../../fixtures/codex-0.158.0/exec-mcp-tool/stdout.jsonl");

    fn app_server_events(fixture: &str) -> Vec<DriverEvent> {
        fixture
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("each fixture line is JSON"))
            .filter_map(|message| app_server_event(message["method"].as_str()?, &message["params"]))
            .collect()
    }

    #[test]
    fn isolation_config_disables_each_configured_server() {
        let read = json!({ "config": { "mcp_servers": {
            "mail": { "command": "mail-mcp" },
            "bus": { "url": "http://127.0.0.1:1/mcp/old" },
        } } });
        let names = configured_servers(&read);
        assert_eq!(names, ["bus", "mail"]);
        let config = isolation_config(
            &names,
            bus_http("http://127.0.0.1:2/mcp/t", Some("approve")),
        );
        assert_eq!(config["features.apps"], false);
        assert_eq!(config["mcp_servers"]["mail"], json!({ "enabled": false }));
        assert_eq!(
            config["mcp_servers"]["bus"],
            json!({ "url": "http://127.0.0.1:2/mcp/t", "required": true, "default_tools_approval_mode": "approve" })
        );
    }

    #[test]
    fn configured_servers_is_empty_with_no_table() {
        assert!(configured_servers(&json!({ "config": {} })).is_empty());
    }

    #[test]
    fn unwanted_servers_ignores_the_bus_and_disabled_servers() {
        let started = vec!["bus".to_string(), "codex_apps".to_string()];
        let list = vec![
            json!({ "name": "bus", "runtimeStatus": "connected" }),
            json!({ "name": "mail", "runtimeStatus": "disabled" }),
            json!({ "name": "files", "runtimeStatus": "connected" }),
        ];
        assert_eq!(unwanted_servers(&started, &list), ["codex_apps", "files"]);
        assert!(unwanted_servers(&["bus".to_string()], &list[..2]).is_empty());
    }

    #[test]
    fn app_server_tool_call_maps_to_tool_call_and_tool_result() {
        let events = app_server_events(APPROVAL);
        assert_eq!(events.len(), 2);
        let DriverEvent::ToolCall { id, name, input } = &events[0] else {
            panic!("the first event is not a ToolCall");
        };
        assert_eq!(name, "mcp__bus__echo");
        assert_eq!(input, &json!({ "text": "spike9-ping" }));
        assert_eq!(
            events[1],
            DriverEvent::ToolResult {
                id: id.clone(),
                ok: true,
                summary: "spike9-ping".into()
            }
        );
    }

    #[test]
    fn app_server_refused_tool_call_maps_to_a_failed_tool_result() {
        let events = app_server_events(DENIED);
        assert_eq!(events.len(), 2);
        let DriverEvent::ToolResult { ok, summary, .. } = &events[1] else {
            panic!("the second event is not a ToolResult");
        };
        assert!(!ok);
        assert_eq!(
            summary,
            "MCP tool call requires approval, but approval policy is never"
        );
    }

    #[test]
    fn exec_tool_call_maps_to_tool_call_and_tool_result() {
        let events: Vec<DriverEvent> = EXEC
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("each fixture line is JSON"))
            .filter_map(|event| exec_event(&event))
            .collect();
        assert_eq!(
            events,
            [
                DriverEvent::ToolCall {
                    id: "item_0".into(),
                    name: "mcp__bus__echo".into(),
                    input: json!({ "text": "spike9-ping" })
                },
                DriverEvent::ToolResult {
                    id: "item_0".into(),
                    ok: true,
                    summary: "spike9-ping".into()
                },
            ]
        );
    }
}
