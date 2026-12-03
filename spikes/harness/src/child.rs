//! Start a CLI as a child process and exchange lines with it.

use std::{
    path::PathBuf,
    process::{ExitStatus, Stdio},
    sync::Arc,
};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
    sync::{Mutex, mpsc},
};

/// How to start a child process.
#[derive(Debug, Clone, Default)]
pub struct ChildSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// API-key variables to keep. Empty by default, which removes all of them.
    /// Only spike #32 sets this.
    pub keep_api_key_vars: Vec<String>,
    /// Variables to add or replace. The values are never logged.
    pub extra_env: Vec<(String, String)>,
    /// Write each line, with its direction and a timestamp, to this file.
    pub log_path: Option<PathBuf>,
}

impl ChildSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn log(mut self, path: impl Into<PathBuf>) -> Self {
        self.log_path = Some(path.into());
        self
    }

    pub fn keep_api_key_var(mut self, name: impl Into<String>) -> Self {
        self.keep_api_key_vars.push(name.into());
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.push((name.into(), value.into()));
        self
    }
}

/// One line from the stdout of the child.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// The line is one JSON value.
    Json(Value),
    /// The line is not JSON. A CLI can print a warning or a banner on stdout.
    /// The caller decides what to do with it; the harness does not drop it.
    Text(String),
}

impl Line {
    /// The line as text. For `Line::Json` this is a new serialization: the
    /// key order and the spacing can differ from what the child printed. Use
    /// `Child::recv_raw` when the exact text is necessary.
    pub fn raw(&self) -> String {
        match self {
            Line::Json(v) => v.to_string(),
            Line::Text(s) => s.clone(),
        }
    }
}

type Log = Arc<Mutex<Option<tokio::fs::File>>>;

async fn log_line(log: &Log, dir: &str, line: &str) {
    let mut guard = log.lock().await;
    if let Some(file) = guard.as_mut() {
        let entry = json!({ "ts_ms": crate::now_ms().to_string(), "dir": dir, "line": line });
        let _ = file.write_all(format!("{entry}\n").as_bytes()).await;
        let _ = file.flush().await;
    }
}

/// A running child process.
pub struct Child {
    inner: tokio::process::Child,
    stdin: Option<ChildStdin>,
    stdout: mpsc::UnboundedReceiver<String>,
    stderr: mpsc::UnboundedReceiver<String>,
    log: Log,
    /// The names of the API-key variables that were removed. Names only.
    pub removed_env: Vec<&'static str>,
}

impl Child {
    /// Start the process with piped stdin, stdout and stderr.
    pub async fn spawn(spec: ChildSpec) -> Result<Self> {
        let removed_env = crate::env::vars_to_remove(&spec.keep_api_key_vars);

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for name in &removed_env {
            cmd.env_remove(name);
        }
        for (name, value) in &spec.extra_env {
            cmd.env(name, value);
        }

        let file = match &spec.log_path {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent).await.ok();
                }
                Some(
                    tokio::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .await
                        .with_context(|| format!("open log file {}", path.display()))?,
                )
            }
            None => None,
        };
        let log: Log = Arc::new(Mutex::new(file));

        let mut inner = cmd
            .spawn()
            .with_context(|| format!("start {}", spec.program.display()))?;

        // The log records the argument list and the removed names. It does not
        // record the environment.
        log_line(
            &log,
            "meta",
            &json!({
                "program": spec.program,
                "args": spec.args,
                "cwd": spec.cwd,
                "pid": inner.id(),
                "removed_env": removed_env,
            })
            .to_string(),
        )
        .await;

        let stdin = inner.stdin.take();
        let out = inner.stdout.take().context("child stdout")?;
        let err = inner.stderr.take().context("child stderr")?;

        let (out_tx, stdout) = mpsc::unbounded_channel();
        let (err_tx, stderr) = mpsc::unbounded_channel();
        for (reader, tx, dir) in [
            (
                Box::new(out) as Box<dyn tokio::io::AsyncRead + Send + Unpin>,
                out_tx,
                "out",
            ),
            (Box::new(err), err_tx, "err"),
        ] {
            let log = log.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    log_line(&log, dir, &line).await;
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }

        Ok(Self {
            inner,
            stdin,
            stdout,
            stderr,
            log,
            removed_env,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.inner.id()
    }

    /// Write one JSON value and a newline to the stdin of the child.
    pub async fn send(&mut self, value: &Value) -> Result<()> {
        self.send_raw(&value.to_string()).await
    }

    /// Write one line of text and a newline to the stdin of the child.
    pub async fn send_raw(&mut self, line: &str) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin is closed")?;
        log_line(&self.log, "in", line).await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        Ok(())
    }

    /// Close the stdin of the child. Many CLIs start a one-shot turn at EOF.
    pub fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// The next stdout line, exactly as the child printed it, with no line
    /// end. `None` when stdout is closed.
    pub async fn recv_raw(&mut self) -> Option<String> {
        self.stdout.recv().await
    }

    /// The next stdout line. `None` when stdout is closed.
    pub async fn recv(&mut self) -> Option<Line> {
        let raw = self.recv_raw().await?;
        Some(match serde_json::from_str::<Value>(&raw) {
            Ok(value) => Line::Json(value),
            Err(_) => Line::Text(raw),
        })
    }

    /// The next stdout line, or `None` after `timeout`.
    pub async fn recv_timeout(&mut self, timeout: std::time::Duration) -> Option<Line> {
        tokio::time::timeout(timeout, self.recv())
            .await
            .ok()
            .flatten()
    }

    /// The stderr lines that are available now. Does not wait.
    pub fn drain_stderr(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        while let Ok(line) = self.stderr.try_recv() {
            lines.push(line);
        }
        lines
    }

    /// Send SIGKILL and wait for the exit. The lifecycle spikes use this to
    /// test resume after a hard kill. This kills one process, not its
    /// children; spike #18 examines process groups.
    pub async fn kill(&mut self) -> Result<ExitStatus> {
        log_line(&self.log, "meta", r#"{"event":"kill"}"#).await;
        self.inner.start_kill().context("send SIGKILL")?;
        let status = self.inner.wait().await?;
        log_line(
            &self.log,
            "meta",
            &json!({ "event": "exit", "status": status.to_string() }).to_string(),
        )
        .await;
        Ok(status)
    }

    /// Wait for the child to exit by itself.
    pub async fn wait(&mut self) -> Result<ExitStatus> {
        let status = self.inner.wait().await?;
        log_line(
            &self.log,
            "meta",
            &json!({ "event": "exit", "status": status.to_string() }).to_string(),
        )
        .await;
        Ok(status)
    }
}

/// Run `<program> --version` and return the first stdout line.
pub async fn cli_version(program: impl Into<PathBuf>) -> Result<String> {
    let program = program.into();
    let mut child = Child::spawn(ChildSpec::new(&program).args(["--version"])).await?;
    child.close_stdin();
    let line = child
        .recv_timeout(std::time::Duration::from_secs(20))
        .await
        .with_context(|| format!("{} --version printed nothing", program.display()))?;
    child.wait().await.ok();
    Ok(line.raw().trim().to_string())
}
