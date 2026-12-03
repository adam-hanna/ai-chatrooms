//! A small MCP server with one blocking tool, `permission_prompt`, for spike
//! #7 (Claude Code permissions). Throwaway (PRD 13, M0).
//!
//! It stands in for the bus tool `permission_prompt` of PRD 9. The tool does
//! not decide. It writes each call to a file and waits for an answer file:
//!
//! - `<dir>/req-<n>.json`: `{"n", "ts_ms", "transport", "params"}`. `params`
//!   is the `params` object of the MCP `tools/call` request, unchanged.
//! - `<dir>/ans-<n>.txt`: the text that the tool returns. `spike-claude-7`
//!   writes it, or a person writes it by hand.
//!
//! The server is written by hand (JSON-RPC lines, and a minimal HTTP/1.1
//! server) so that the spike controls each byte of the answer and each
//! timing. It is not a full MCP server.
//!
//! Modes:
//!
//! - `stdio --dir <dir>`: MCP on stdin and stdout.
//! - `http --dir <dir> --token <token> [--port <port>] [--sse]`: Streamable
//!   HTTP on `127.0.0.1`, path `/mcp/<token>` (PRD 9). Prints one JSON line
//!   with the port. With `--sse`, the answer to `tools/call` is an event
//!   stream with a comment line each 15 s. Without it, the answer is one JSON
//!   body, and the connection is silent while the tool waits.
//!
//! `--progress <seconds>` (stdio, and http with `--sse`): while the tool
//! waits, send the MCP notification `notifications/progress` at this interval,
//! with the `progressToken` of the request.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Mutex,
};

const USAGE: &str = "\
Usage:
  spike-claude-7-mcp stdio --dir <dir> [--progress <seconds>]
  spike-claude-7-mcp http --dir <dir> --token <token> [--port <port>] [--sse [--progress <seconds>]]
";

const TOOL: &str = "permission_prompt";

#[derive(Clone)]
struct Server {
    dir: PathBuf,
    transport: &'static str,
    next: Arc<AtomicU64>,
    /// The interval of the progress notifications. `None`: send none.
    progress: Option<Duration>,
}

/// The progress notification number `n` for a `tools/call` request. `None`
/// when the request has no `progressToken`.
fn progress_message(request: &Value, n: u64) -> Option<Value> {
    let token = request.pointer("/params/_meta/progressToken")?;
    Some(json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": { "progressToken": token, "progress": n, "message": "waiting for the user" },
    }))
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

impl Server {
    /// Write the request file, then wait for the answer file. No time limit:
    /// the client decides how long it waits.
    async fn ask(&self, params: &Value) -> Result<String> {
        // The number comes from the files, so that two server processes on
        // one directory do not collide. The counter breaks a tie in-process.
        let mut n = self.next.fetch_add(1, Ordering::SeqCst);
        while self.dir.join(format!("req-{n}.json")).exists() {
            n = self.next.fetch_add(1, Ordering::SeqCst);
        }
        let body = json!({
            "n": n,
            "ts_ms": now_ms().to_string(),
            "transport": self.transport,
            "params": params,
        });
        let tmp = self.dir.join(format!("req-{n}.tmp"));
        tokio::fs::write(&tmp, body.to_string()).await?;
        tokio::fs::rename(&tmp, self.dir.join(format!("req-{n}.json"))).await?;
        let answer = self.dir.join(format!("ans-{n}.txt"));
        loop {
            if let Ok(text) = tokio::fs::read_to_string(&answer).await {
                return Ok(text);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The response to one JSON-RPC message. `None` for a notification.
    async fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id")?.clone();
        let method = msg.get("method").and_then(Value::as_str)?;
        let result = match method {
            "initialize" => {
                let version = msg
                    .pointer("/params/protocolVersion")
                    .cloned()
                    .unwrap_or_else(|| json!("2025-06-18"));
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "spike7-perm", "version": "0.0.0" },
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": [{
                "name": TOOL,
                "description": "Ask the user for permission to use a tool. Blocks until the user answers.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "tool_name": { "type": "string" },
                        "input": { "type": "object" },
                        "tool_use_id": { "type": "string" }
                    },
                    "required": ["tool_name", "input"]
                }
            }]})),
            "tools/call" => {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                if params.get("name").and_then(Value::as_str) != Some(TOOL) {
                    Err(json!({ "code": -32602, "message": "unknown tool" }))
                } else {
                    match self.ask(&params).await {
                        Ok(text) => Ok(json!({
                            "content": [{ "type": "text", "text": text }],
                            "isError": false,
                        })),
                        Err(e) => Err(json!({ "code": -32603, "message": e.to_string() })),
                    }
                }
            }
            _ => Err(json!({ "code": -32601, "message": "method not found" })),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
        })
    }
}

async fn stdio(server: Server) -> Result<()> {
    let out = Arc::new(Mutex::new(tokio::io::stdout()));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let server = server.clone();
        let out = out.clone();
        // One task for each message: a call that waits must not stop a ping.
        tokio::spawn(async move {
            let work = server.handle(&msg);
            tokio::pin!(work);
            let mut n = 0u64;
            let response = loop {
                let tick = server.progress.unwrap_or(Duration::from_secs(3600));
                tokio::select! {
                    r = &mut work => break r,
                    _ = tokio::time::sleep(tick) => {
                        n += 1;
                        if server.progress.is_some()
                            && let Some(note) = progress_message(&msg, n)
                        {
                            let mut out = out.lock().await;
                            let _ = out.write_all(format!("{note}\n").as_bytes()).await;
                            let _ = out.flush().await;
                        }
                    }
                }
            };
            if let Some(response) = response {
                let mut out = out.lock().await;
                let _ = out.write_all(format!("{response}\n").as_bytes()).await;
                let _ = out.flush().await;
            }
        });
    }
    Ok(())
}

struct HttpRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

/// Read one HTTP/1.1 request. `None` when the client closed the connection.
async fn read_request(reader: &mut BufReader<TcpStream>) -> Result<Option<HttpRequest>> {
    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().context("no method")?.to_string();
    let path = parts.next().context("no path")?.to_string();
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).await? == 0 {
            return Ok(None);
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().context("content-length")?;
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(HttpRequest { method, path, body }))
}

async fn write_simple(stream: &mut BufReader<TcpStream>, status: &str, body: &str) -> Result<()> {
    let kind = if body.is_empty() {
        String::new()
    } else {
        "Content-Type: application/json\r\n".to_string()
    };
    let head = format!(
        "HTTP/1.1 {status}\r\n{kind}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.get_mut().write_all(head.as_bytes()).await?;
    stream.get_mut().flush().await?;
    Ok(())
}

async fn connection(server: Server, stream: TcpStream, token: String, sse: bool) -> Result<()> {
    let mut reader = BufReader::new(stream);
    let good_path = format!("/mcp/{token}");
    while let Some(request) = read_request(&mut reader).await? {
        // An unknown token gets a 404 and no other information (PRD 12).
        if request.path != good_path {
            write_simple(&mut reader, "404 Not Found", "").await?;
            continue;
        }
        match request.method.as_str() {
            "POST" => {}
            "DELETE" => {
                write_simple(&mut reader, "200 OK", "").await?;
                continue;
            }
            _ => {
                // No server-to-client stream: GET is not allowed.
                write_simple(&mut reader, "405 Method Not Allowed", "").await?;
                continue;
            }
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&request.body) else {
            write_simple(&mut reader, "400 Bad Request", "").await?;
            continue;
        };
        let is_call = msg.get("method").and_then(Value::as_str) == Some("tools/call");
        if msg.get("id").is_none() || msg.get("method").is_none() {
            write_simple(&mut reader, "202 Accepted", "").await?;
            continue;
        }
        if sse && is_call {
            // An event stream with a comment line each 15 s while the tool
            // waits, then one `message` event. The stream ends with the
            // connection.
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            reader.get_mut().write_all(head.as_bytes()).await?;
            reader.get_mut().flush().await?;
            let work = server.handle(&msg);
            tokio::pin!(work);
            let mut n = 0u64;
            let response = loop {
                let tick = server.progress.unwrap_or(Duration::from_secs(15));
                tokio::select! {
                    r = &mut work => break r,
                    _ = tokio::time::sleep(tick) => {
                        n += 1;
                        let chunk = match progress_message(&msg, n) {
                            Some(note) if server.progress.is_some() => {
                                format!("event: message\ndata: {note}\n\n")
                            }
                            _ => ": keepalive\n\n".to_string(),
                        };
                        reader.get_mut().write_all(chunk.as_bytes()).await?;
                        reader.get_mut().flush().await?;
                    }
                }
            };
            let response = response.unwrap_or(Value::Null);
            let event = format!("event: message\ndata: {response}\n\n");
            reader.get_mut().write_all(event.as_bytes()).await?;
            reader.get_mut().shutdown().await.ok();
            return Ok(());
        }
        let response = server.handle(&msg).await.unwrap_or(Value::Null);
        write_simple(&mut reader, "200 OK", &response.to_string()).await?;
    }
    Ok(())
}

async fn http(server: Server, token: String, port: u16, sse: bool) -> Result<()> {
    // Loopback only (PRD 12, "Local only").
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    println!("{}", json!({ "port": listener.local_addr()?.port() }));
    loop {
        let (stream, _) = listener.accept().await?;
        let server = server.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let _ = connection(server, stream, token, sse).await;
        });
    }
}

fn dir_arg(dir: Option<PathBuf>) -> Result<PathBuf> {
    let dir = dir.context("--dir is necessary")?;
    if !Path::new(&dir).is_dir() {
        bail!("no directory {}", dir.display());
    }
    Ok(dir)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(mode) = args.first().cloned() else {
        eprint!("{USAGE}");
        std::process::exit(2);
    };
    let (mut dir, mut token, mut port, mut sse) = (None, None, 0u16, false);
    let mut progress = None;
    let mut it = args[1..].iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--sse" => sse = true,
            "--dir" => dir = it.next().map(PathBuf::from),
            "--token" => token = it.next().cloned(),
            "--port" => port = it.next().context("--port needs a value")?.parse()?,
            "--progress" => {
                let secs: u64 = it.next().context("--progress needs a value")?.parse()?;
                progress = Some(Duration::from_secs(secs.max(1)));
            }
            other => bail!("unknown argument {other}\n\n{USAGE}"),
        }
    }
    let server = Server {
        dir: dir_arg(dir)?,
        transport: match mode.as_str() {
            "stdio" => "stdio",
            "http" if sse => "http-sse",
            "http" => "http-json",
            other => bail!("unknown mode {other}\n\n{USAGE}"),
        },
        next: Arc::new(AtomicU64::new(1)),
        progress,
    };
    match mode.as_str() {
        "stdio" => stdio(server).await,
        _ => http(server, token.context("--token is necessary")?, port, sse).await,
    }
}
