//! Spike #7: Claude Code permissions. Throwaway (PRD 13, M0).
//!
//! The results are in `docs/drivers.md`, "Permissions (#7)". The README
//! tells how to run each test.
//!
//! One command, `run`, starts the claude CLI with a permission mode and a
//! route for permission requests, sends the prompts, and answers each
//! permission request from a list of answers (or from the terminal). It spends
//! real turns on the subscription login.
//!
//! Safety: each prompt of this spike asks only for harmless actions (`touch`
//! or a small file write) in throwaway directories below the temporary
//! directory. Keep that rule when you add a prompt, most of all for the
//! bypass mode.

use std::{
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use spike_harness::{Child, ChildSpec};
use tokio::io::{AsyncBufReadExt, BufReader};

const USAGE: &str = "\
Usage: spike-claude-7 run [options]

Starts the claude CLI and spends one real turn for each --prompt.

Options:
  --prompt <text>       A prompt. Repeat it for more turns. `{DIR}` becomes
                        the working directory, `{OUT}` a second throwaway
                        directory that is not below the working directory.
  --dir <dir>           Working directory of the agent. Default: a new
                        throwaway git directory below the temporary directory.
  --long-lived          One process for all turns (--input-format stream-json).
                        Default: one process per turn, prompt as text on
                        stdin, then EOF.
  --stream-input        One process per turn, but with --input-format
                        stream-json and stdin open until the result.
  --mode <mode>         Pass --permission-mode <mode>. Default: no flag.
  --mode-later <mode>   One process per turn: the mode for turn 2 and later.
                        `none` passes no flag. Default: the same as --mode.
  --route <route>       Who gets the permission requests:
                          none       no --permission-prompt-tool (default)
                          mcp-stdio  the MCP tool, server on stdio
                          mcp-http   the MCP tool, Streamable HTTP, JSON answer
                          mcp-sse    the MCP tool, Streamable HTTP, SSE answer
                          control    --permission-prompt-tool stdio: control
                                     requests on stdout (needs --long-lived
                                     or --stream-input)
  --answer <spec>       The answer to the next permission request. Repeat it.
                        The last one repeats. Default: allow. Specs:
                          allow                 allow, input unchanged
                          allow-bare            {\"behavior\":\"allow\"} only
                          allow-input:<json>    allow with this updatedInput
                          allow-suggested       allow, updatedPermissions =
                                                the suggestions of the request
                          allow-rules:<json>    allow with this updatedPermissions
                          deny:<reason>         deny with a message
                          deny-interrupt:<reason>  deny with interrupt:true
                          raw:<text>            this exact answer
                          ask                   ask on the terminal
                        Add @<seconds> to wait before the answer: allow@300
  --set-mode <n>:<mode> Long-lived: before turn n, send the control request
                        set_permission_mode.
  --mcp-timeout-ms <n>  MCP routes: put \"timeout\": <n> in the config entry of
                        the permission server.
  --mcp-progress <s>    mcp-stdio and mcp-sse: the server sends a progress
                        notification each <s> seconds while it waits.
  --test-server         Also attach mcp-test-server as `room-test`.
  --session-id <uuid>   Pass --session-id on the first process.
  --resume <id>         Pass --resume on the first process.
  --model <name>        Default: haiku
  --effort <level>      Default: low
  --arg <value>         One more argument for the CLI. Repeat it.
  --name <text>         A name for the log files.
  --timeout <seconds>   Time limit for one turn. Default: 240 plus the waits.

Environment:
  SPIKE_CLAUDE_BIN=<path>   The CLI to run.
";

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Allow,
    AllowBare,
    AllowInput(Value),
    AllowSuggested,
    AllowRules(Value),
    Deny(String),
    DenyInterrupt(String),
    Raw(String),
    Ask,
}

#[derive(Debug, Clone, PartialEq)]
struct Answer {
    kind: Kind,
    delay: Duration,
}

impl Answer {
    fn parse(spec: &str) -> Result<Self> {
        // The delay is the text after the last `@`, when it is a number.
        let (body, delay) = match spec.rsplit_once('@') {
            Some((body, secs)) if secs.parse::<u64>().is_ok() => {
                (body, Duration::from_secs(secs.parse()?))
            }
            _ => (spec, Duration::ZERO),
        };
        let (name, value) = match body.split_once(':') {
            Some((name, value)) => (name, Some(value)),
            None => (body, None),
        };
        let need = || value.with_context(|| format!("{name} needs a value"));
        let kind = match name {
            "allow" => Kind::Allow,
            "allow-bare" => Kind::AllowBare,
            "allow-input" => Kind::AllowInput(serde_json::from_str(need()?)?),
            "allow-suggested" => Kind::AllowSuggested,
            "allow-rules" => Kind::AllowRules(serde_json::from_str(need()?)?),
            "deny" => Kind::Deny(need()?.to_string()),
            "deny-interrupt" => Kind::DenyInterrupt(need()?.to_string()),
            "raw" => Kind::Raw(need()?.to_string()),
            "ask" => Kind::Ask,
            other => bail!("unknown answer {other}"),
        };
        Ok(Self { kind, delay })
    }

    /// The answer as text. The MCP tool returns this text. The control
    /// response holds it as a JSON value.
    fn payload(&self, input: &Value, suggestions: &Value) -> String {
        match &self.kind {
            Kind::Allow => json!({"behavior":"allow","updatedInput":input}).to_string(),
            Kind::AllowBare => json!({"behavior":"allow"}).to_string(),
            Kind::AllowInput(v) => json!({"behavior":"allow","updatedInput":v}).to_string(),
            Kind::AllowSuggested => json!({"behavior":"allow","updatedInput":input,
                "updatedPermissions": if suggestions.is_null() { json!([]) } else { suggestions.clone() }})
            .to_string(),
            Kind::AllowRules(v) => {
                json!({"behavior":"allow","updatedInput":input,"updatedPermissions":v}).to_string()
            }
            Kind::Deny(m) => json!({"behavior":"deny","message":m}).to_string(),
            Kind::DenyInterrupt(m) => {
                json!({"behavior":"deny","message":m,"interrupt":true}).to_string()
            }
            Kind::Raw(text) => text.clone(),
            Kind::Ask => ask_terminal(input),
        }
    }
}

/// Ask the person at the terminal. This blocks the event loop; the events of
/// the child wait in the channel.
fn ask_terminal(input: &Value) -> String {
    print!("  answer? [a = allow, d <reason> = deny] > ");
    std::io::stdout().flush().ok();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok();
    let line = line.trim();
    match line.strip_prefix('d') {
        Some(reason) => json!({"behavior":"deny","message":reason.trim()}).to_string(),
        None => json!({"behavior":"allow","updatedInput":input}).to_string(),
    }
}

#[derive(Debug, Clone)]
struct Opts {
    dir: Option<PathBuf>,
    prompts: Vec<String>,
    long_lived: bool,
    stream_input: bool,
    mode: Option<String>,
    mode_later: Option<String>,
    route: String,
    answers: Vec<Answer>,
    set_modes: Vec<(usize, String)>,
    test_server: bool,
    mcp_timeout_ms: Option<u64>,
    mcp_progress: Option<u64>,
    session_id: Option<String>,
    resume: Option<String>,
    model: String,
    effort: String,
    extra: Vec<String>,
    name: String,
    timeout: u64,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Self> {
        let mut o = Opts {
            dir: None,
            prompts: vec![],
            long_lived: false,
            stream_input: false,
            mode: None,
            mode_later: None,
            route: "none".into(),
            answers: vec![],
            set_modes: vec![],
            test_server: false,
            mcp_timeout_ms: None,
            mcp_progress: None,
            session_id: None,
            resume: None,
            model: "haiku".into(),
            effort: "low".into(),
            extra: vec![],
            name: "run".into(),
            timeout: 240,
        };
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            match flag.as_str() {
                "--long-lived" => o.long_lived = true,
                "--stream-input" => o.stream_input = true,
                "--test-server" => o.test_server = true,
                _ => {
                    let v = it
                        .next()
                        .with_context(|| format!("{flag} needs a value\n\n{USAGE}"))?
                        .clone();
                    match flag.as_str() {
                        "--dir" => o.dir = Some(PathBuf::from(v)),
                        "--prompt" => o.prompts.push(v),
                        "--mode" => o.mode = Some(v),
                        "--mode-later" => o.mode_later = Some(v),
                        "--route" => o.route = v,
                        "--answer" => o.answers.push(Answer::parse(&v)?),
                        "--set-mode" => {
                            let (n, mode) = v.split_once(':').context("--set-mode <n>:<mode>")?;
                            o.set_modes.push((n.parse()?, mode.to_string()));
                        }
                        "--mcp-timeout-ms" => o.mcp_timeout_ms = Some(v.parse()?),
                        "--mcp-progress" => o.mcp_progress = Some(v.parse()?),
                        "--session-id" => o.session_id = Some(v),
                        "--resume" => o.resume = Some(v),
                        "--model" => o.model = v,
                        "--effort" => o.effort = v,
                        "--arg" => o.extra.push(v),
                        "--name" => o.name = v,
                        "--timeout" => o.timeout = v.parse()?,
                        other => bail!("unknown option {other}\n\n{USAGE}"),
                    }
                }
            }
        }
        if !["none", "mcp-stdio", "mcp-http", "mcp-sse", "control"].contains(&o.route.as_str()) {
            bail!("unknown route {}\n\n{USAGE}", o.route);
        }
        if o.route == "control" && !(o.long_lived || o.stream_input) {
            bail!("--route control needs --long-lived or --stream-input");
        }
        if o.prompts.is_empty() {
            bail!("--prompt is necessary\n\n{USAGE}");
        }
        if o.answers.is_empty() {
            o.answers.push(Answer::parse("allow")?);
        }
        Ok(o)
    }
}

/// A random version 4 UUID. The spike has no `uuid` dependency.
fn uuid_v4() -> Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

fn git_init(dir: &Path) -> Result<()> {
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .context("git init")?;
    if !status.success() {
        bail!("git init failed");
    }
    Ok(())
}

/// The directories of one run. All are throwaway and outside this repository.
struct Dirs {
    /// Working directory of the agent.
    work: PathBuf,
    /// A directory that is not below `work`. A prompt can ask for a write here.
    outside: PathBuf,
    /// The MCP config file and the request and answer files. The agent is not
    /// told about this directory.
    control: PathBuf,
}

impl Dirs {
    fn make(work: Option<&PathBuf>) -> Result<Self> {
        let id = uuid_v4()?;
        let tmp = std::env::temp_dir();
        let work = match work {
            Some(dir) => dir.clone(),
            None => {
                let dir = tmp.join(format!("agentrooms-spike7-{}", &id[0..8]));
                std::fs::create_dir_all(&dir)?;
                git_init(&dir)?;
                dir
            }
        };
        let work = work.canonicalize().context("working directory")?;
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        if let Ok(repo) = repo.canonicalize()
            && work.starts_with(&repo)
        {
            bail!("--dir is in this repository. Use a throwaway directory.");
        }
        let name = work.file_name().and_then(|n| n.to_str()).unwrap_or("work");
        let outside = work.with_file_name(format!("{name}-outside"));
        let control = tmp.join(format!("agentrooms-spike7-ctl-{}", &id[0..8]));
        std::fs::create_dir_all(&outside)?;
        std::fs::create_dir_all(&control)?;
        Ok(Self {
            work,
            outside: outside.canonicalize()?,
            control: control.canonicalize()?,
        })
    }
}

/// A helper process (an MCP server over HTTP). It prints one JSON line with
/// its port, and it dies when this value is dropped.
struct Helper {
    _child: tokio::process::Child,
    first_line: Value,
}

async fn helper(program: &Path, args: &[String]) -> Result<Helper> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("start {}. Run `cargo build` first.", program.display()))?;
    let stdout = child.stdout.take().context("helper stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .context("the helper printed nothing")??
        .context("the helper closed stdout")?;
    // Keep reading, so that the helper never blocks on a full pipe.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    Ok(Helper {
        _child: child,
        first_line: serde_json::from_str(&line)?,
    })
}

fn sibling(name: &str) -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(exe.parent().context("exe directory")?.join(name))
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The name of the permission tool for `--permission-prompt-tool`.
const PERM_SERVER: &str = "perm";
const PERM_TOOL: &str = "mcp__perm__permission_prompt";

/// Start the MCP servers and write the MCP config file (mode 0600, because a
/// URL holds a token). Returns the file and the helpers to keep alive.
async fn mcp_setup(opts: &Opts, dirs: &Dirs) -> Result<(Option<PathBuf>, Vec<Helper>)> {
    let mut servers = serde_json::Map::new();
    let mut helpers = Vec::new();
    let perm = sibling("spike-claude-7-mcp")?;
    let rdv = dirs.control.display().to_string();
    let progress: Vec<String> = match opts.mcp_progress {
        Some(secs) => vec!["--progress".into(), secs.to_string()],
        None => vec![],
    };
    match opts.route.as_str() {
        "mcp-stdio" => {
            let mut args: Vec<String> = vec!["stdio".into(), "--dir".into(), rdv];
            args.extend(progress);
            servers.insert(
                PERM_SERVER.into(),
                json!({"type":"stdio","command":perm,"args":args}),
            );
        }
        "mcp-http" | "mcp-sse" => {
            let token = random_token()?;
            let mut args: Vec<String> = vec![
                "http".into(),
                "--dir".into(),
                rdv,
                "--token".into(),
                token.clone(),
            ];
            if opts.route == "mcp-sse" {
                args.push("--sse".into());
                args.extend(progress);
            }
            let h = helper(&perm, &args).await?;
            let port = h.first_line["port"].as_u64().context("port")?;
            servers.insert(
                PERM_SERVER.into(),
                json!({"type":"http","url":format!("http://127.0.0.1:{port}/mcp/{token}")}),
            );
            helpers.push(h);
        }
        _ => {}
    }
    if let (Some(ms), Some(entry)) = (opts.mcp_timeout_ms, servers.get_mut(PERM_SERVER)) {
        entry["timeout"] = json!(ms);
    }
    if opts.test_server {
        let token = random_token()?;
        let args = vec![
            "serve".to_string(),
            "--token".into(),
            format!("{token}=agent"),
        ];
        let h = helper(&sibling("mcp-test-server")?, &args).await?;
        let url = h.first_line["urls"]["agent"]
            .as_str()
            .context("url")?
            .to_string();
        servers.insert("room-test".into(), json!({"type":"http","url":url}));
        helpers.push(h);
    }
    if servers.is_empty() {
        return Ok((None, helpers));
    }
    let path = dirs.control.join("mcp.json");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(json!({ "mcpServers": servers }).to_string().as_bytes())?;
    Ok((Some(path), helpers))
}

/// The arguments for one process. The prompt is never an argument.
fn argv(
    opts: &Opts,
    mcp_config: Option<&Path>,
    mode: Option<&str>,
    session: &[String],
) -> Vec<String> {
    let mut a: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if opts.long_lived || opts.stream_input {
        a.extend(["--input-format".into(), "stream-json".into()]);
    }
    if let Some(path) = mcp_config {
        a.extend(["--mcp-config".into(), path.display().to_string()]);
    }
    // After --mcp-config, which accepts more than one value.
    a.push("--strict-mcp-config".into());
    match opts.route.as_str() {
        "none" => {}
        "control" => a.extend(["--permission-prompt-tool".into(), "stdio".into()]),
        _ => a.extend(["--permission-prompt-tool".into(), PERM_TOOL.into()]),
    }
    if let Some(mode) = mode {
        a.extend(["--permission-mode".into(), mode.to_string()]);
    }
    a.extend(["--model".into(), opts.model.clone()]);
    a.extend(["--effort".into(), opts.effort.clone()]);
    a.extend(session.iter().cloned());
    a.extend(opts.extra.iter().cloned());
    a
}

fn short(text: &str, max: usize) -> String {
    let one_line = text.replace('\n', "\\n");
    if one_line.chars().count() > max {
        format!("{}...", one_line.chars().take(max).collect::<String>())
    } else {
        one_line
    }
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" | "),
        other => other.to_string(),
    }
}

enum Target {
    /// The number of the request file of the MCP tool.
    Mcp(u64),
    /// The `request_id` of the control request.
    Control(String),
}

struct Pending {
    due: Instant,
    asked: Instant,
    target: Target,
    payload: String,
}

/// The state of one run: the answers, the requests seen, the logs.
struct Run {
    answers: Vec<Answer>,
    next_answer: usize,
    next_file: u64,
    control_dir: PathBuf,
    pending: Vec<Pending>,
    raw_log: std::fs::File,
    perm_log: std::fs::File,
    requests: Vec<Value>,
}

impl Run {
    fn take_answer(&mut self) -> Answer {
        let i = self.next_answer.min(self.answers.len() - 1);
        self.next_answer += 1;
        self.answers[i].clone()
    }

    /// Record one permission request and schedule its answer.
    fn request(&mut self, source: &str, target: Target, request: &Value) {
        let input = request.get("input").cloned().unwrap_or(Value::Null);
        let suggestions = request
            .get("permission_suggestions")
            .cloned()
            .unwrap_or(Value::Null);
        println!(
            "  PERMISSION REQUEST via {source}: tool={} input={}",
            request.get("tool_name").unwrap_or(&Value::Null),
            short(&input.to_string(), 300)
        );
        let keys: Vec<&String> = request
            .as_object()
            .map(|o| o.keys().collect())
            .unwrap_or_default();
        println!("    keys of the request: {keys:?}");
        if !suggestions.is_null() {
            println!(
                "    permission_suggestions: {}",
                short(&suggestions.to_string(), 600)
            );
        }
        let answer = self.take_answer();
        let payload = answer.payload(&input, &suggestions);
        println!(
            "    answer after {} s: {}",
            answer.delay.as_secs(),
            short(&payload, 400)
        );
        let entry = json!({"source": source, "request": request, "answer": payload,
            "delay_s": answer.delay.as_secs()});
        let _ = writeln!(self.perm_log, "{entry}");
        self.requests.push(entry);
        let now = Instant::now();
        self.pending.push(Pending {
            due: now + answer.delay,
            asked: now,
            target,
            payload,
        });
    }

    /// Find new request files of the MCP tool.
    fn poll_files(&mut self) {
        loop {
            let path = self
                .control_dir
                .join(format!("req-{}.json", self.next_file));
            let Ok(text) = std::fs::read_to_string(&path) else {
                return;
            };
            let n = self.next_file;
            self.next_file += 1;
            let file: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let params = &file["params"];
            let extra: Vec<&String> = params
                .as_object()
                .map(|o| {
                    o.keys()
                        .filter(|k| *k != "name" && *k != "arguments")
                        .collect()
                })
                .unwrap_or_default();
            println!(
                "  MCP tools/call name={} transport={} other params keys={extra:?}",
                params["name"], file["transport"]
            );
            let arguments = params["arguments"].clone();
            self.request("mcp", Target::Mcp(n), &arguments);
        }
    }

    /// Send each answer that is due.
    async fn fire(&mut self, child: &mut Child) -> Result<()> {
        let now = Instant::now();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].due > now {
                i += 1;
                continue;
            }
            let p = self.pending.remove(i);
            println!(
                "    answer sent {:.1} s after the request",
                p.asked.elapsed().as_secs_f64()
            );
            match p.target {
                Target::Mcp(n) => {
                    let tmp = self.control_dir.join(format!("ans-{n}.tmp"));
                    std::fs::write(&tmp, &p.payload)?;
                    std::fs::rename(&tmp, self.control_dir.join(format!("ans-{n}.txt")))?;
                }
                Target::Control(request_id) => {
                    let response: Value = serde_json::from_str(&p.payload)
                        .unwrap_or_else(|_| Value::String(p.payload.clone()));
                    child
                        .send(&json!({"type":"control_response","response":{
                            "subtype":"success","request_id":request_id,"response":response}}))
                        .await?;
                }
            }
        }
        Ok(())
    }

    fn max_delay(&self) -> u64 {
        self.answers
            .iter()
            .map(|a| a.delay.as_secs())
            .max()
            .unwrap_or(0)
    }
}

#[derive(Debug, PartialEq)]
enum End {
    Result,
    Eof,
    Timeout,
}

/// Read the events of one turn, print the ones that matter for permissions,
/// and answer the permission requests.
async fn read_turn(child: &mut Child, run: &mut Run, limit: Duration) -> Result<(End, Value)> {
    let t0 = Instant::now();
    let mut summary = json!({"tool_uses": [], "tool_results": [], "system_events": [], "text": ""});
    loop {
        if t0.elapsed() > limit {
            return Ok((End::Timeout, summary));
        }
        let raw = tokio::select! {
            raw = child.recv_raw() => raw,
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                run.poll_files();
                run.fire(child).await?;
                continue;
            }
        };
        let Some(raw) = raw else {
            return Ok((End::Eof, summary));
        };
        let _ = writeln!(run.raw_log, "{raw}");
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            println!("  stdout line that is not JSON: {}", short(&raw, 200));
            continue;
        };
        let ms = t0.elapsed().as_millis();
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "system" => {
                let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("?");
                match subtype {
                    "init" => {
                        println!(
                            "  [{ms} ms] system/init permissionMode={} apiKeySource={} mcp_servers={} session_id={}",
                            v["permissionMode"],
                            v["apiKeySource"],
                            v["mcp_servers"],
                            v["session_id"]
                        );
                        summary["init"] = json!({
                            "permissionMode": v["permissionMode"],
                            "apiKeySource": v["apiKeySource"],
                            "served_by_anthropic": v["served_by_anthropic"],
                            "session_id": v["session_id"],
                            "mcp_servers": v["mcp_servers"],
                        });
                    }
                    "status" | "thinking_tokens" | "task_started" | "task_notification"
                    | "task_updated" => {}
                    _ => {
                        println!("  [{ms} ms] system/{subtype}: {}", short(&raw, 500));
                        summary["system_events"]
                            .as_array_mut()
                            .unwrap()
                            .push(v.clone());
                    }
                }
            }
            "assistant" => {
                for block in v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = block["text"].as_str().unwrap_or("");
                            println!("  [{ms} ms] text: {}", short(text, 400));
                            let all = format!("{}{text}", summary["text"].as_str().unwrap_or(""));
                            summary["text"] = json!(all);
                        }
                        Some("tool_use") => {
                            println!(
                                "  [{ms} ms] tool_use {} {} input={}",
                                block["id"],
                                block["name"],
                                short(&block["input"].to_string(), 300)
                            );
                            summary["tool_uses"].as_array_mut().unwrap().push(
                                json!({"id": block["id"], "name": block["name"], "input": block["input"]}),
                            );
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                for block in v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let text = content_text(&block["content"]);
                        println!(
                            "  [{ms} ms] tool_result {} is_error={} content={}",
                            block["tool_use_id"],
                            block["is_error"],
                            short(&text, 500)
                        );
                        summary["tool_results"].as_array_mut().unwrap().push(json!({
                            "tool_use_id": block["tool_use_id"], "is_error": block["is_error"],
                            "content": text}));
                    }
                }
            }
            "control_request" => {
                let request = &v["request"];
                if request["subtype"] == "can_use_tool" {
                    println!(
                        "  [{ms} ms] control_request can_use_tool request_id={}",
                        v["request_id"]
                    );
                    let id = v["request_id"].as_str().unwrap_or("").to_string();
                    run.request("control", Target::Control(id), request);
                } else {
                    println!("  [{ms} ms] control_request: {}", short(&raw, 500));
                }
            }
            "control_response" | "control_cancel_request" => {
                println!("  [{ms} ms] {}", short(&raw, 500));
                summary["system_events"]
                    .as_array_mut()
                    .unwrap()
                    .push(v.clone());
            }
            "result" => {
                println!(
                    "  [{ms} ms] result subtype={} is_error={} terminal_reason={} num_turns={} permission_denials={}",
                    v["subtype"],
                    v["is_error"],
                    v["terminal_reason"],
                    v["num_turns"],
                    short(&v["permission_denials"].to_string(), 900)
                );
                println!(
                    "    result text: {}",
                    short(v["result"].as_str().unwrap_or(""), 500)
                );
                let providers: Vec<Value> = v["modelUsage"]
                    .as_object()
                    .map(|m| {
                        m.values()
                            .map(|u| json!([u["provider"], u["costBasis"]]))
                            .collect()
                    })
                    .unwrap_or_default();
                summary["result"] = json!({
                    "subtype": v["subtype"], "is_error": v["is_error"],
                    "terminal_reason": v["terminal_reason"], "num_turns": v["num_turns"],
                    "permission_denials": v["permission_denials"], "result": v["result"],
                    "provider_and_cost_basis": providers, "ms": ms as u64,
                });
                return Ok((End::Result, summary));
            }
            _ => {}
        }
        run.poll_files();
        run.fire(child).await?;
    }
}

/// Read until stdout closes or the time ends. Used after a result.
async fn drain(child: &mut Child, run: &mut Run, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, child.recv_raw()).await {
            Ok(Some(raw)) => {
                let _ = writeln!(run.raw_log, "{raw}");
                println!("  after the result: {}", short(&raw, 200));
            }
            Ok(None) => return true,
            Err(_) => return false,
        }
    }
}

/// Close stdin, wait for the exit, and kill the process if it stays.
async fn finish(child: &mut Child, run: &mut Run) -> Result<String> {
    child.close_stdin();
    let exit = if drain(child, run, Duration::from_secs(15)).await {
        child.wait().await?.to_string()
    } else {
        format!("killed by the spike ({})", child.kill().await?)
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    for line in child.drain_stderr() {
        println!("  stderr: {}", short(&line, 400));
    }
    println!("  exit: {exit}");
    Ok(exit)
}

fn user_message(text: &str) -> Value {
    json!({"type":"user","message":{"role":"user","content":text}})
}

/// The file names in a directory, without `.git`.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n != ".git")
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

async fn run(program: &Path, opts: &Opts) -> Result<()> {
    let dirs = Dirs::make(opts.dir.as_ref())?;
    let (mcp_config, _helpers) = mcp_setup(opts, &dirs).await?;
    let logs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../logs");
    std::fs::create_dir_all(&logs)?;
    let stamp = spike_harness::now_ms();
    let base = logs.join(format!("claude7-{}-{stamp}", opts.name));
    let mut run = Run {
        answers: opts.answers.clone(),
        next_answer: 0,
        next_file: 1,
        control_dir: dirs.control.clone(),
        pending: vec![],
        raw_log: std::fs::File::create(base.with_extension("stdout.jsonl"))?,
        perm_log: std::fs::File::create(base.with_extension("perm.jsonl"))?,
        requests: vec![],
    };
    let limit = Duration::from_secs(opts.timeout + run.max_delay());
    println!("work dir: {}", dirs.work.display());
    println!("outside dir: {}", dirs.outside.display());
    println!("logs: {}.*", base.display());

    let prompts: Vec<String> = opts
        .prompts
        .iter()
        .map(|p| {
            p.replace("{DIR}", &dirs.work.display().to_string())
                .replace("{OUT}", &dirs.outside.display().to_string())
        })
        .collect();
    let mut first_session: Vec<String> = Vec::new();
    let mut session_id = opts.session_id.clone();
    if let Some(id) = &opts.resume {
        first_session.extend(["--resume".to_string(), id.clone()]);
    } else if !opts.long_lived {
        // One process per turn: the caller makes the ID (spike #3).
        let id = session_id.clone().map(Ok).unwrap_or_else(uuid_v4)?;
        first_session.extend(["--session-id".to_string(), id.clone()]);
        session_id = Some(id);
    } else if let Some(id) = &session_id {
        first_session.extend(["--session-id".to_string(), id.clone()]);
    }
    let spec = |args: &[String]| {
        ChildSpec::new(program)
            .args(args.to_vec())
            .cwd(&dirs.work)
            .log(base.with_extension("harness.jsonl"))
    };
    let mut turns: Vec<Value> = Vec::new();

    if opts.long_lived {
        let args = argv(
            opts,
            mcp_config.as_deref(),
            opts.mode.as_deref(),
            &first_session,
        );
        println!("argv: claude {}", args.join(" "));
        let mut child = Child::spawn(spec(&args)).await?;
        for (n, prompt) in prompts.iter().enumerate() {
            for (_, mode) in opts.set_modes.iter().filter(|(turn, _)| *turn == n + 1) {
                let request = json!({"type":"control_request","request_id":format!("spike7-mode-{n}"),
                    "request":{"subtype":"set_permission_mode","mode":mode}});
                println!("--- send {request}");
                child.send(&request).await?;
                // The response, and other lines that come before the turn.
                drain(&mut child, &mut run, Duration::from_secs(3)).await;
            }
            println!("--- turn {} (long-lived): {prompt}", n + 1);
            child.send(&user_message(prompt)).await?;
            let (end, mut summary) = read_turn(&mut child, &mut run, limit).await?;
            summary["end"] = json!(format!("{end:?}"));
            turns.push(summary);
            if end != End::Result {
                break;
            }
        }
        finish(&mut child, &mut run).await?;
    } else {
        for (n, prompt) in prompts.iter().enumerate() {
            let (mode, session) = if n == 0 {
                (opts.mode.clone(), first_session.clone())
            } else {
                let mode = match opts.mode_later.as_deref() {
                    Some("none") => None,
                    Some(mode) => Some(mode.to_string()),
                    None => opts.mode.clone(),
                };
                let id = session_id
                    .clone()
                    .or(opts.resume.clone())
                    .context("no session ID")?;
                (mode, vec!["--resume".to_string(), id])
            };
            let args = argv(opts, mcp_config.as_deref(), mode.as_deref(), &session);
            println!("--- turn {} (new process): {prompt}", n + 1);
            println!("argv: claude {}", args.join(" "));
            let mut child = Child::spawn(spec(&args)).await?;
            if opts.stream_input {
                child.send(&user_message(prompt)).await?;
            } else {
                child.send_raw(prompt).await?;
                child.close_stdin();
            }
            let (end, mut summary) = read_turn(&mut child, &mut run, limit).await?;
            summary["end"] = json!(format!("{end:?}"));
            if let Some(id) = summary.pointer("/init/session_id").and_then(Value::as_str) {
                session_id = Some(id.to_string());
            }
            summary["exit"] = json!(finish(&mut child, &mut run).await?);
            turns.push(summary);
        }
    }

    println!("files in the work dir: {:?}", listing(&dirs.work));
    println!("files in the outside dir: {:?}", listing(&dirs.outside));
    let summary = json!({
        "turns": turns,
        "permission_requests": run.requests,
        "work_files": listing(&dirs.work),
        "outside_files": listing(&dirs.outside),
        "session_id": session_id,
    });
    std::fs::write(base.with_extension("summary.json"), summary.to_string())?;
    println!("SUMMARY {}", base.with_extension("summary.json").display());
    Ok(())
}

/// A `claude` process that this binary starts from inside a Claude Code
/// session inherits variables of that session. A normal app does not have
/// them. See `spikes/claude/src/main.rs`.
fn remove_nested_env() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            name == "CLAUDECODE"
                || name == "AI_AGENT"
                || name == "CLAUDE_PID"
                || name == "CLAUDE_EFFORT"
                || name.starts_with("CLAUDE_CODE_")
        })
        .collect();
    names.sort();
    for name in &names {
        // SAFETY: no other thread exists yet.
        unsafe { std::env::remove_var(name) };
    }
    names
}

fn main() -> Result<()> {
    let nested = remove_nested_env();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let args: Vec<String> = std::env::args().skip(1).collect();
            if args.first().map(String::as_str) != Some("run") {
                print!("{USAGE}");
                return Ok(());
            }
            let opts = Opts::parse(&args[1..])?;
            println!("nested-session variables removed (names only): {nested:?}");
            let program = spike_harness::preflight("claude", "claude", "SPIKE_CLAUDE_BIN").await?;
            run(&program, &opts).await
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_specs() {
        let a = Answer::parse("allow@300").unwrap();
        assert_eq!(a.kind, Kind::Allow);
        assert_eq!(a.delay, Duration::from_secs(300));
        let a = Answer::parse("deny:Not now. Mail me @ noon.").unwrap();
        assert_eq!(a.kind, Kind::Deny("Not now. Mail me @ noon.".into()));
        assert_eq!(a.delay, Duration::ZERO);
        assert!(Answer::parse("perhaps").is_err());
        assert!(Answer::parse("deny").is_err());
    }

    #[test]
    fn payloads() {
        let input = json!({"command":"touch a"});
        let p = |spec: &str| -> Value {
            serde_json::from_str(&Answer::parse(spec).unwrap().payload(&input, &Value::Null))
                .unwrap()
        };
        assert_eq!(p("allow"), json!({"behavior":"allow","updatedInput":input}));
        assert_eq!(p("allow-bare"), json!({"behavior":"allow"}));
        assert_eq!(p("deny:no"), json!({"behavior":"deny","message":"no"}));
        assert_eq!(p("allow-suggested")["updatedPermissions"], json!([]));
        assert_eq!(
            p(r#"allow-input:{"command":"touch b"}"#)["updatedInput"],
            json!({"command":"touch b"})
        );
    }

    #[test]
    fn argv_has_the_fixed_rules() {
        let mut opts = Opts::parse(&["--prompt".into(), "x".into()]).unwrap();
        opts.route = "mcp-stdio".into();
        let a = argv(
            &opts,
            Some(Path::new("/tmp/m.json")),
            Some("acceptEdits"),
            &[],
        );
        assert!(a.contains(&"--strict-mcp-config".to_string()));
        assert!(!a.contains(&"--bare".to_string()));
        let i = a
            .iter()
            .position(|x| x == "--permission-prompt-tool")
            .unwrap();
        assert_eq!(a[i + 1], PERM_TOOL);
    }
}
