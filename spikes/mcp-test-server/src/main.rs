//! `mcp-test-server`: the test MCP server for the M0 spikes. See the README.

use std::{collections::HashMap, path::PathBuf};

use anyhow::{Context, Result, bail};
use rmcp::model::CallToolRequestParams;

const USAGE: &str = "\
Usage:
  mcp-test-server serve [--token <token>=<label>]... [--port <port>] [--log <file>]
      Serve Streamable HTTP on 127.0.0.1. The default port is random.
      With no --token, the server makes one random token with the label `agent`.
      Prints one JSON line with the port and one URL for each label.

  mcp-test-server proxy <url>
      stdio mode. Serve MCP on stdin and stdout and forward to <url>.

  mcp-test-server call <url> <tool> [<json-arguments>]
      Call one tool as an MCP client and print the result. Use it to check a server.
";

/// A random token: 32 bytes from the OS, as hex (PRD 9).
fn random_token() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .context("read /dev/urandom")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

async fn serve(args: &[String]) -> Result<()> {
    let mut tokens: HashMap<String, String> = HashMap::new();
    let mut port = 0u16;
    let mut log = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--token" => {
                let pair = value()?;
                let (token, label) = pair
                    .split_once('=')
                    .context("--token needs <token>=<label>")?;
                tokens.insert(token.to_string(), label.to_string());
            }
            "--port" => port = value()?.parse().context("--port needs a number")?,
            "--log" => log = Some(PathBuf::from(value()?)),
            other => bail!("unknown argument {other}\n\n{USAGE}"),
        }
    }
    if tokens.is_empty() {
        tokens.insert(random_token()?, "agent".to_string());
    }

    let urls_by_label: Vec<(String, String)> = tokens
        .iter()
        .map(|(token, label)| (label.clone(), token.clone()))
        .collect();
    let running = mcp_test_server::serve(tokens, port, log).await?;

    // One JSON line on stdout, so that a spike can read the port and the URLs.
    let urls: serde_json::Map<String, serde_json::Value> = urls_by_label
        .into_iter()
        .map(|(label, token)| (label, running.url(&token).into()))
        .collect();
    println!(
        "{}",
        serde_json::json!({ "port": running.addr.port(), "urls": urls })
    );

    running.wait().await;
    Ok(())
}

async fn call(args: &[String]) -> Result<()> {
    let [url, tool, rest @ ..] = args else {
        bail!("{USAGE}");
    };
    let mut params = CallToolRequestParams::new(tool.clone());
    if let Some(json) = rest.first() {
        let value: serde_json::Value =
            serde_json::from_str(json).context("arguments must be JSON")?;
        let object = value
            .as_object()
            .context("arguments must be a JSON object")?
            .clone();
        params = params.with_arguments(object);
    }
    let client = mcp_test_server::proxy::connect(url).await?;
    let result = client.call_tool(params).await?;
    println!("{}", serde_json::to_string(&result)?);
    client.cancel().await.ok();
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") => serve(&args[1..]).await,
        Some("proxy") => {
            let url = args.get(1).with_context(|| USAGE.to_string())?;
            mcp_test_server::proxy::run(url).await
        }
        Some("call") => call(&args[1..]).await,
        _ => {
            eprint!("{USAGE}");
            std::process::exit(2);
        }
    }
}
