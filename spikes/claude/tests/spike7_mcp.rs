//! Tests for `spike-claude-7-mcp`, the MCP server with the blocking tool
//! `permission_prompt`. No test starts an agent CLI.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_spike-claude-7-mcp");

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("spike7-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Wait for the request file, check it, and write the answer file.
fn answer(dir: &Path, n: u64, text: &str) -> Value {
    let request = dir.join(format!("req-{n}.json"));
    let start = Instant::now();
    while !request.exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "no request file");
        std::thread::sleep(Duration::from_millis(20));
    }
    let value: Value = serde_json::from_str(&std::fs::read_to_string(request).unwrap()).unwrap();
    std::fs::write(dir.join(format!("ans-{n}.txt")), text).unwrap();
    value
}

fn call() -> Value {
    json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
        "name":"permission_prompt",
        "arguments":{"tool_name":"Bash","input":{"command":"touch a"},"tool_use_id":"toolu_1"}}})
}

#[test]
fn stdio_tool_blocks_until_the_answer_file_exists() {
    let dir = temp_dir("stdio");
    let mut child = Command::new(BIN)
        .args(["stdio", "--dir", dir.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();

    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-06-18","capabilities":{}}})
    )
    .unwrap();
    let init: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");

    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})
    )
    .unwrap();
    let list: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(list["result"]["tools"][0]["name"], "permission_prompt");

    // The call waits. A ping gets its answer while the call waits.
    writeln!(stdin, "{}", call()).unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":8,"method":"ping"})).unwrap();
    let ping: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(ping["id"], 8);

    let request = answer(&dir, 1, r#"{"behavior":"deny","message":"no"}"#);
    assert_eq!(request["transport"], "stdio");
    assert_eq!(request["params"]["arguments"]["tool_name"], "Bash");
    let result: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(result["id"], 7);
    assert_eq!(
        result["result"]["content"][0]["text"],
        r#"{"behavior":"deny","message":"no"}"#
    );

    drop(stdin);
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

fn post(port: u64, path: &str, body: &Value) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    let body = body.to_string();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn http_server(dir: &Path, sse: bool) -> (std::process::Child, u64) {
    let mut args = vec!["http", "--dir", dir.to_str().unwrap(), "--token", "tok"];
    if sse {
        args.push("--sse");
    }
    let mut child = Command::new(BIN)
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = serde_json::from_str::<Value>(&line).unwrap()["port"]
        .as_u64()
        .unwrap();
    (child, port)
}

#[test]
fn http_json_answer_and_unknown_token() {
    let dir = temp_dir("http");
    let (mut child, port) = http_server(&dir, false);

    assert!(post(port, "/mcp/wrong", &call()).starts_with("HTTP/1.1 404"));

    let answer_dir = dir.clone();
    let writer = std::thread::spawn(move || answer(&answer_dir, 1, r#"{"behavior":"allow"}"#));
    let response = post(port, "/mcp/tok", &call());
    assert!(response.starts_with("HTTP/1.1 200"));
    let body: Value = serde_json::from_str(response.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(
        body["result"]["content"][0]["text"],
        r#"{"behavior":"allow"}"#
    );
    assert_eq!(writer.join().unwrap()["transport"], "http-json");

    child.kill().unwrap();
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn http_sse_answer() {
    let dir = temp_dir("sse");
    let (mut child, port) = http_server(&dir, true);

    let answer_dir = dir.clone();
    let writer = std::thread::spawn(move || answer(&answer_dir, 1, r#"{"behavior":"allow"}"#));
    let response = post(port, "/mcp/tok", &call());
    assert!(response.contains("Content-Type: text/event-stream"));
    let data = response
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap();
    let body: Value = serde_json::from_str(data).unwrap();
    assert_eq!(body["id"], 7);
    writer.join().unwrap();

    child.kill().unwrap();
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stdio_progress_notifications_use_the_token_of_the_request() {
    let dir = temp_dir("progress");
    let mut child = Command::new(BIN)
        .args(["stdio", "--dir", dir.to_str().unwrap(), "--progress", "1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();

    let mut request = call();
    request["params"]["_meta"] = json!({"progressToken": 42});
    writeln!(stdin, "{request}").unwrap();
    let note: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(note["method"], "notifications/progress");
    assert_eq!(note["params"]["progressToken"], 42);
    assert_eq!(note["params"]["progress"], 1);

    answer(&dir, 1, r#"{"behavior":"allow"}"#);
    loop {
        let line: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        if line.get("id").is_some() {
            assert_eq!(line["id"], 7);
            break;
        }
    }

    drop(stdin);
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
