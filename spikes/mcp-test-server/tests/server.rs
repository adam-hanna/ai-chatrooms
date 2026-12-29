//! The acceptance criteria of issue #2 for the test MCP server.

use std::collections::HashMap;

use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, CallToolResult},
    transport::TokioChildProcess,
};
use serde_json::json;

fn tokens() -> HashMap<String, String> {
    HashMap::from([
        ("tok-alpha".to_string(), "alpha".to_string()),
        ("tok-beta".to_string(), "beta".to_string()),
    ])
}

fn text(result: &CallToolResult) -> String {
    let value = serde_json::to_value(result).unwrap();
    value["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn echo(text: &str) -> CallToolRequestParams {
    CallToolRequestParams::new("echo")
        .with_arguments(json!({ "text": text }).as_object().unwrap().clone())
}

#[tokio::test]
async fn echo_over_http_returns_the_text_and_is_logged() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("http-echo");
    let _ = std::fs::remove_dir_all(&dir);
    let log_path = dir.join("calls.jsonl");
    let server = mcp_test_server::serve(tokens(), 0, Some(log_path.clone()))
        .await
        .unwrap();
    assert!(server.addr.ip().is_loopback());

    let client = mcp_test_server::proxy::connect(&server.url("tok-alpha"))
        .await
        .unwrap();
    let tools: Vec<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    for name in ["echo", "whoami", "slow"] {
        assert!(tools.iter().any(|t| t == name), "tool {name} is listed");
    }

    let result = client.call_tool(echo("hello room")).await.unwrap();
    assert_eq!(text(&result), "hello room");

    let entries = server.log.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["label"], "alpha");
    assert_eq!(entries[0]["tool"], "echo");
    assert_eq!(entries[0]["arguments"]["text"], "hello room");

    // The same entry is in the log file.
    let file: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(file["label"], "alpha");
    assert_eq!(file["tool"], "echo");
    client.cancel().await.ok();
}

#[tokio::test]
async fn two_tokens_get_different_whoami_results_at_the_same_time() {
    let server = mcp_test_server::serve(tokens(), 0, None).await.unwrap();
    let alpha = mcp_test_server::proxy::connect(&server.url("tok-alpha"))
        .await
        .unwrap();
    let beta = mcp_test_server::proxy::connect(&server.url("tok-beta"))
        .await
        .unwrap();

    // `slow` holds the alpha connection open while beta calls `whoami`.
    let slow = CallToolRequestParams::new("slow")
        .with_arguments(json!({ "seconds": 1 }).as_object().unwrap().clone());
    let (slow_result, a, b) = tokio::join!(
        alpha.call_tool(slow),
        alpha.call_tool(CallToolRequestParams::new("whoami")),
        beta.call_tool(CallToolRequestParams::new("whoami")),
    );
    assert_eq!(text(&slow_result.unwrap()), "waited 1 seconds");
    assert_eq!(text(&a.unwrap()), "alpha");
    assert_eq!(text(&b.unwrap()), "beta");
    alpha.cancel().await.ok();
    beta.cancel().await.ok();
}

#[tokio::test]
async fn unknown_token_gets_404() {
    let server = mcp_test_server::serve(tokens(), 0, None).await.unwrap();
    let client = reqwest::Client::new();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();

    let response = client
        .post(server.url("tok-wrong"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    assert_eq!(
        response.text().await.unwrap(),
        "",
        "a 404 gives no other information"
    );

    // A path with no token is also not found.
    let response = client
        .get(format!("http://{}/mcp", server.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);

    assert!(
        mcp_test_server::proxy::connect(&server.url("tok-wrong"))
            .await
            .is_err()
    );
    assert!(server.log.entries().is_empty());
}

#[tokio::test]
async fn echo_through_the_stdio_proxy() {
    let server = mcp_test_server::serve(tokens(), 0, None).await.unwrap();

    // Start the real binary in stdio mode, as an agent CLI does.
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_mcp-test-server"));
    command.arg("proxy").arg(server.url("tok-beta"));
    let client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();

    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 3);

    let result = client.call_tool(echo("through stdio")).await.unwrap();
    assert_eq!(text(&result), "through stdio");
    let result = client
        .call_tool(CallToolRequestParams::new("whoami"))
        .await
        .unwrap();
    assert_eq!(text(&result), "beta");

    let entries = server.log.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["label"], "beta");
    assert_eq!(entries[0]["arguments"]["text"], "through stdio");
    client.cancel().await.ok();
}

#[test]
fn redact_hides_the_token() {
    assert_eq!(
        mcp_test_server::proxy::redact("http://127.0.0.1:4000/mcp/secret-token"),
        "http://127.0.0.1:4000/mcp/<token>"
    );
}
