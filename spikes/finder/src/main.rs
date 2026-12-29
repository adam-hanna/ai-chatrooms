//! `spike-finder`: the binary of the app bundle for issue #33.
//!
//! A GUI start gives no arguments and no shell environment. So the binary
//! reads its settings from `Contents/Resources/spike-finder.conf` in the
//! bundle. `build-app.sh` writes that file. The binary writes its results to
//! one log file and exits by itself.
//!
//! Safety rules of this spike:
//!
//! - The log holds the names of variables, never their values. The
//!   exceptions are `PATH` of the app, `SHELL`, and two launchd variables
//!   that identify the start (`XPC_SERVICE_NAME`, `__CFBundleIdentifier`).
//! - Each child has a timeout. The binary does not repeat a child that
//!   failed. A hang can be a macOS prompt that waits for the user.
//! - The binary does not read a credential. It never starts a login or a
//!   logout, and it never passes `--bare` to Claude Code.

use std::{
    collections::BTreeSet,
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use spike_finder::{
    cases,
    discover::{self, DiscoverError, Found},
    probe::{self, ProbeEnv, ProbeSpec},
};
use spike_harness::{Child, ChildSpec, Line};

const PROMPT: &str = "Reply with the word ok.";
const SHORT_TIMEOUT: Duration = Duration::from_secs(30);
const TURN_TIMEOUT: Duration = Duration::from_secs(120);

/// Variables that a terminal or a shell sets, and the variables of a parent
/// Claude Code session. Their absence shows that the environment did not
/// come from a shell.
const TERMINAL_VARS: &[&str] = &[
    "TERM",
    "TERM_PROGRAM",
    "TERM_SESSION_ID",
    "ITERM_SESSION_ID",
    "TMUX",
    "SHLVL",
    "PWD",
    "OLDPWD",
    "_",
    "COLORTERM",
    "LANG",
    "EDITOR",
    "HOMEBREW_PREFIX",
    "NVM_DIR",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_PID",
    "AI_AGENT",
];

// ------------------------------------------------------------------ settings

#[derive(Debug, Clone, PartialEq)]
enum Turns {
    None,
    LongLived,
    PerTurn,
}

#[derive(Debug, Clone)]
struct Settings {
    label: String,
    log_dir: PathBuf,
    turns: Turns,
    claude_model: Option<String>,
    codex_model: Option<String>,
    /// `true`: the turns get the environment of the app, with no probe.
    turns_no_probe: bool,
    /// Control experiment only: run one probe and exit.
    probe_only: Option<PathBuf>,
    no_setsid: bool,
    source: String,
}

fn bundle_dir() -> Option<PathBuf> {
    // <bundle>.app/Contents/MacOS/<binary>
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    let bundle = contents.parent()?;
    (contents.file_name()? == "Contents" && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

fn settings() -> Settings {
    let mut s = Settings {
        label: "terminal".into(),
        // The fallback for a run with `cargo run`.
        log_dir: Path::new(env!("CARGO_MANIFEST_DIR")).join("../logs"),
        turns: Turns::None,
        claude_model: None,
        codex_model: None,
        turns_no_probe: false,
        probe_only: None,
        no_setsid: false,
        source: "defaults (no bundle)".into(),
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(bundle) = bundle_dir() {
        let conf = bundle.join("Contents/Resources/spike-finder.conf");
        if let Ok(text) = std::fs::read_to_string(&conf) {
            s.source = "Contents/Resources/spike-finder.conf".into();
            pairs.extend(
                text.lines()
                    .filter_map(|l| l.split_once('='))
                    .map(|(k, v)| (k.trim().to_string(), v.trim().to_string())),
            );
        }
    }
    // Arguments are for a control run from a terminal. A GUI start has none.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let key = args[i].trim_start_matches("--").replace('-', "_");
        if key == "no_setsid" {
            pairs.push((key, "1".into()));
            i += 1;
        } else {
            pairs.push((key, args.get(i + 1).cloned().unwrap_or_default()));
            i += 2;
        }
    }
    for (key, value) in pairs {
        if value.is_empty() {
            continue;
        }
        match key.as_str() {
            "label" => s.label = value,
            "log_dir" => s.log_dir = value.into(),
            "turns" => {
                s.turns = match value.as_str() {
                    "long-lived" => Turns::LongLived,
                    "per-turn" => Turns::PerTurn,
                    _ => Turns::None,
                }
            }
            "claude_model" => s.claude_model = Some(value),
            "codex_model" => s.codex_model = Some(value),
            "turn_env" => s.turns_no_probe = value == "app",
            "probe_only" => s.probe_only = Some(value.into()),
            "no_setsid" => s.no_setsid = true,
            _ => {}
        }
    }
    s
}

// ----------------------------------------------------------------------- log

struct Log {
    file: std::fs::File,
    path: PathBuf,
    home: String,
    user: String,
    started: Instant,
}

impl Log {
    fn open(settings: &Settings) -> Result<Self> {
        std::fs::create_dir_all(&settings.log_dir)
            .with_context(|| format!("make {}", settings.log_dir.display()))?;
        let path = settings.log_dir.join(format!(
            "finder-{}-{}.log",
            settings.label,
            spike_harness::now_ms()
        ));
        let file = std::fs::File::create(&path)?;
        Ok(Self {
            file,
            path,
            home: std::env::var("HOME").unwrap_or_default(),
            user: std::env::var("USER").unwrap_or_default(),
            started: Instant::now(),
        })
    }

    /// Replace the home directory and the user name. This is a second
    /// barrier: no line should hold them in the first place.
    fn scrub(&self, text: &str) -> String {
        let mut out = text.to_string();
        if self.home.len() > 1 {
            out = out.replace(&self.home, "~");
        }
        if self.user.len() > 2 {
            out = out.replace(&self.user, "<user>");
        }
        out
    }

    fn line(&mut self, text: impl AsRef<str>) {
        let text = self.scrub(text.as_ref());
        let _ = writeln!(self.file, "{text}");
        let _ = self.file.flush();
        println!("{text}");
    }

    fn section(&mut self, title: &str) {
        let at = self.started.elapsed().as_millis();
        self.line(format!("\n== {title} (t+{at} ms)"));
    }
}

// ------------------------------------------------------------ short commands

/// The environment for a child: `None` is the environment of the app with no
/// change ("no probe"). `Some` holds the variables of the probe, after the
/// removal of the route variables.
type ChildEnv = Option<Vec<(OsString, OsString)>>;

struct Short {
    code: Option<i32>,
    timed_out: bool,
    spawn_error: Option<String>,
    stdout: String,
    stderr: String,
    ms: u128,
}

impl Short {
    fn outcome(&self) -> String {
        if let Some(e) = &self.spawn_error {
            format!("did not start ({e})")
        } else if self.timed_out {
            format!(
                "TIMEOUT after {} ms, killed. Look at the screen: a macOS prompt can cause this",
                self.ms
            )
        } else {
            format!("exit {:?} after {} ms", self.code, self.ms)
        }
    }
}

/// Run a command to its end, with a timeout. The route variables are always
/// removed, as the harness does for each agent process.
async fn short(program: &Path, args: &[&str], env: &ChildEnv, cwd: Option<&Path>) -> Short {
    let started = Instant::now();
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(vars) = env {
        cmd.envs(vars.iter().map(|(k, v)| (k, v)));
    }
    for name in spike_harness::env::all_api_key_vars() {
        cmd.env_remove(name);
    }
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    let mut out = Short {
        code: None,
        timed_out: false,
        spawn_error: None,
        stdout: String::new(),
        stderr: String::new(),
        ms: 0,
    };
    match cmd.spawn() {
        Err(e) => out.spawn_error = Some(e.kind().to_string()),
        Ok(child) => match tokio::time::timeout(SHORT_TIMEOUT, child.wait_with_output()).await {
            // The drop of the future kills the child (`kill_on_drop`).
            Err(_) => out.timed_out = true,
            Ok(Err(e)) => out.spawn_error = Some(e.to_string()),
            Ok(Ok(output)) => {
                out.code = output.status.code();
                out.stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                out.stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            }
        },
    }
    out.ms = started.elapsed().as_millis();
    out
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").trim().to_string()
}

// ------------------------------------------------------------------ sections

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn env_names() -> Vec<String> {
    let names: BTreeSet<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    names.into_iter().collect()
}

async fn section_context(log: &mut Log, settings: &Settings) {
    log.section("1. How the app started");
    log.line(format!(
        "label: {} | turns: {:?} | settings from: {}",
        settings.label, settings.turns, settings.source
    ));
    log.line(format!(
        "arguments: {} (a GUI start gives none)",
        std::env::args().count() - 1
    ));
    // SAFETY: `getppid` only reads.
    let ppid = unsafe { libc::getppid() };
    let parent = short(
        Path::new("/bin/ps"),
        &["-o", "comm=", "-p", &ppid.to_string()],
        &None,
        None,
    )
    .await;
    log.line(format!(
        "pid: {} | parent pid: {ppid} | parent program: {}",
        std::process::id(),
        first_line(&parent.stdout)
    ));
    log.line(format!(
        "bundle: {}",
        bundle_dir()
            .map(|b| b.display().to_string())
            .unwrap_or_else(|| "none (plain binary)".into())
    ));
    log.line(format!(
        "working directory of the app: {}",
        std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|e| format!("error: {e}"))
    ));
    // SAFETY: `isatty` only reads.
    let tty: Vec<bool> = (0..3).map(|fd| unsafe { libc::isatty(fd) == 1 }).collect();
    log.line(format!(
        "stdin, stdout, stderr are terminals: {tty:?} | controlling terminal: {}",
        probe::has_controlling_tty()
    ));
    for name in ["XPC_SERVICE_NAME", "__CFBundleIdentifier"] {
        log.line(format!(
            "{name}: {}",
            std::env::var(name).unwrap_or_else(|_| "(not set)".into())
        ));
    }
    if let Some(bundle) = bundle_dir() {
        let sign = short(
            Path::new("/usr/bin/codesign"),
            &["-dv", &bundle.to_string_lossy()],
            &None,
            None,
        )
        .await;
        let lines: Vec<&str> = sign
            .stderr
            .lines()
            .filter(|l| {
                [
                    "Signature",
                    "CodeDirectory",
                    "Identifier",
                    "TeamIdentifier",
                    "Sealed",
                    "not signed",
                ]
                .iter()
                .any(|p| l.contains(p))
            })
            .collect();
        log.line(format!(
            "code signature (`codesign -dv`): {}",
            lines.join(" | ")
        ));
    }

    log.section("2. Environment of the app, with no probe");
    let names = env_names();
    log.line(format!("variable count: {}", names.len()));
    log.line(format!("variable names: {}", names.join(" ")));
    log.line(format!(
        "PATH: {}",
        std::env::var("PATH").unwrap_or_else(|_| "(not set)".into())
    ));
    log.line(format!(
        "SHELL: {}",
        std::env::var("SHELL").unwrap_or_else(|_| "(not set)".into())
    ));
    let (present, absent): (Vec<&str>, Vec<&str>) = TERMINAL_VARS
        .iter()
        .partition(|name| std::env::var_os(name).is_some());
    log.line(format!("terminal and shell variables present: {present:?}"));
    log.line(format!("terminal and shell variables absent: {absent:?}"));
    let nested: Vec<&String> = names
        .iter()
        .filter(|n| n.starts_with("CLAUDE") || n.as_str() == "AI_AGENT")
        .collect();
    log.line(format!(
        "variables of a parent Claude Code session: {nested:?}"
    ));
    log.line(format!(
        "route variables in the environment of the app (names): {:?}",
        spike_harness::env::api_key_vars_in_parent()
    ));
}

fn describe(found: &Result<Found, DiscoverError>) -> String {
    match found {
        Ok(f) => format!("{} (found by: {:?})", f.path.display(), f.source),
        Err(DiscoverError::NotFound) => "NOT FOUND".into(),
        Err(DiscoverError::OverrideMissing(p)) => {
            format!("ERROR: the configured path {} does not exist", p.display())
        }
    }
}

/// Find the two CLIs and the tools with a given `PATH`, and run the checks
/// that spend no turn.
async fn section_discovery(
    log: &mut Log,
    title: &str,
    path: Option<OsString>,
    env: &ChildEnv,
) -> (Option<PathBuf>, Option<PathBuf>) {
    log.section(title);
    let home = home_dir();
    let mut cli_paths = Vec::new();
    for name in ["claude", "codex"] {
        let on_path = discover::which(name, path.as_deref());
        let found = discover::discover(
            name,
            None,
            path.as_deref(),
            &discover::fallback_paths(name, home.as_deref()),
        );
        log.line(format!(
            "{name}: on PATH: {} | discovery: {}",
            on_path.is_some(),
            describe(&found)
        ));
        if let Ok(found) = &found {
            let real = std::fs::canonicalize(&found.path).unwrap_or_else(|_| found.path.clone());
            log.line(format!(
                "{name}: file type: {} | resolves to: {}",
                discover::file_kind(&real),
                real.display()
            ));
        }
        // What a child gets when the app starts the CLI by its bare name.
        let bare = short(Path::new(name), &["--version"], env, None).await;
        log.line(format!(
            "{name}: start by the bare name `{name} --version`: {} {}",
            bare.outcome(),
            first_line(&bare.stdout)
        ));
        if let Ok(found) = &found {
            let version = short(&found.path, &["--version"], env, None).await;
            log.line(format!(
                "{name}: start by the full path: {} | {}",
                version.outcome(),
                first_line(&version.stdout)
            ));
        }
        cli_paths.push(found.ok().map(|f| f.path));
    }
    for tool in ["node", "git", "gh", "rg"] {
        log.line(format!(
            "tool `{tool}` on PATH: {}",
            discover::which(tool, path.as_deref())
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "no".into())
        ));
    }
    let codex = cli_paths.pop().flatten();
    let claude = cli_paths.pop().flatten();
    (claude, codex)
}

/// The login checks that spend no turn (`docs/drivers.md`, #32).
async fn section_login(
    log: &mut Log,
    title: &str,
    claude: Option<&Path>,
    codex: Option<&Path>,
    env: &ChildEnv,
    cwd: &Path,
) {
    log.section(title);
    if let Some(claude) = claude {
        let run = short(claude, &["auth", "status", "--json"], env, Some(cwd)).await;
        log.line(format!("claude auth status --json: {}", run.outcome()));
        match serde_json::from_str::<Value>(&run.stdout) {
            Ok(v) => log.line(format!(
                "claude auth status: loggedIn={} authMethod={} apiProvider={} apiKeySource={} subscriptionType present={} storedClaudeAiLogin={} loginExpiresAt present={}",
                v["loggedIn"],
                v["authMethod"],
                v["apiProvider"],
                v["apiKeySource"],
                v["subscriptionType"].is_string(),
                v["storedClaudeAiLogin"],
                v["loginExpiresAt"].is_string(),
            )),
            Err(_) => log.line(format!(
                "claude auth status: stdout is not JSON ({} bytes). stderr has {} bytes",
                run.stdout.len(),
                run.stderr.len()
            )),
        }
    } else {
        log.line("claude auth status: not run, the CLI was not found");
    }
    if let Some(codex) = codex {
        let run = short(codex, &["login", "status"], env, Some(cwd)).await;
        // The line is `Logged in using ChatGPT` or `Not logged in`. It holds
        // no account data.
        log.line(format!(
            "codex login status: {} | stderr: {:?}",
            run.outcome(),
            first_line(&run.stderr)
        ));
    } else {
        log.line("codex login status: not run, the CLI was not found");
    }
}

/// Run the probe with the shell of the user and the real rc files. Return
/// the environment for the agent processes.
fn section_probe(log: &mut Log) -> ChildEnv {
    log.section("4. Login-shell probe with the shell and the rc files of the user");
    let app_names: BTreeSet<String> = env_names().into_iter().collect();
    let route = spike_harness::env::all_api_key_vars();

    let report = |log: &mut Log, what: &str, spec: &ProbeSpec| -> Option<ProbeEnv> {
        match probe::run(spec) {
            Ok(env) => {
                log.line(format!(
                    "{what}: ok. {} | shell killed after the marker: {}",
                    env.summary(),
                    env.shell_killed
                ));
                Some(env)
            }
            Err(e) => {
                log.line(format!(
                    "{what}: FAILED. {e}. The app keeps its own environment"
                ));
                None
            }
        }
    };

    let (shell, source) = match probe::user_shell(std::env::var_os("SHELL")) {
        Ok(found) => found,
        Err(e) => {
            log.line(format!("no shell: {e}"));
            return None;
        }
    };
    log.line(format!("shell: {} (from: {source:?})", shell.display()));
    let main = report(log, "probe 1", &ProbeSpec::new(&shell));
    if let Some(env) = &main {
        let names: BTreeSet<String> = env.names().into_iter().collect();
        let added: Vec<&String> = names.difference(&app_names).collect();
        let lost: Vec<&String> = app_names.difference(&names).collect();
        log.line(format!(
            "probe 1: names that the shell added ({}): {}",
            added.len(),
            added
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        ));
        log.line(format!(
            "probe 1: names of the app that the shell does not have: {lost:?}"
        ));
        let path = env.get("PATH").map(|p| p.to_os_string());
        let entries: Vec<PathBuf> = path
            .as_ref()
            .map(|p| std::env::split_paths(p).collect())
            .unwrap_or_default();
        let home = home_dir().unwrap_or_default();
        log.line(format!(
            "probe 1: PATH has {} entries, {} below the home directory. Has ~/.local/bin: {}. Has /opt/homebrew/bin: {}",
            entries.len(),
            entries.iter().filter(|e| e.starts_with(&home)).count(),
            entries.contains(&home.join(".local/bin")),
            entries.contains(&PathBuf::from("/opt/homebrew/bin")),
        ));
        let keys: Vec<&&str> = route.iter().filter(|n| env.get(n).is_some()).collect();
        log.line(format!(
            "probe 1: route variables that the rc files of the user export (names): {keys:?}"
        ));
        log.line(format!(
            "probe 1: SHELL in the result: {} | SSH_AUTH_SOCK in the result: {}",
            env.get("SHELL").is_some(),
            env.get("SSH_AUTH_SOCK").is_some()
        ));
    }

    // A second run shows if the result is stable, and gives a second time.
    report(log, "probe 2 (same shell)", &ProbeSpec::new(&shell));

    // `SHELL` removed: the shell comes from the account record.
    match probe::user_shell(None) {
        Ok((pw_shell, pw_source)) => {
            log.line(format!(
                "shell with `SHELL` not set: {} (from: {pw_source:?})",
                pw_shell.display()
            ));
            if let Some(env) = report(
                log,
                "probe 3 (`SHELL` removed)",
                &ProbeSpec::new(&pw_shell).remove("SHELL"),
            ) {
                log.line(format!(
                    "probe 3: SHELL in the result: {}",
                    env.get("SHELL").is_some()
                ));
            }
        }
        Err(e) => log.line(format!("shell with `SHELL` not set: {e}")),
    }

    // bash as the login shell, with the bash files of the user (if any).
    for bash in ["/bin/bash", "/opt/homebrew/bin/bash"] {
        if !Path::new(bash).exists() {
            continue;
        }
        if let Some(env) = report(log, &format!("probe with {bash}"), &ProbeSpec::new(bash)) {
            let path = env.get("PATH").map(|p| p.to_os_string());
            log.line(format!(
                "probe with {bash}: PATH has {} entries. `claude` on that PATH: {}. `codex` on that PATH: {}",
                path.as_ref().map(|p| std::env::split_paths(p).count()).unwrap_or(0),
                discover::which("claude", path.as_deref()).is_some(),
                discover::which("codex", path.as_deref()).is_some(),
            ));
        }
    }

    let env = main?;
    let child = env.for_child(&route);
    log.line(format!(
        "environment for the agent processes: {} variables (probe 1, minus {:?}, minus the route variables)",
        child.len(),
        probe::SHELL_INTERNAL_VARS
    ));
    Some(child)
}

fn section_cases(log: &mut Log, work: &Path) {
    log.section("5. Failure modes of the probe, with throwaway rc files");
    let route = spike_harness::env::all_api_key_vars();
    let results = cases::run_all(&work.join("cases"), &route);
    for r in &results {
        log.line(r.to_string());
    }
    let failed = results
        .iter()
        .filter(|r| r.verdict == cases::Verdict::Fail)
        .count();
    log.line(format!("cases: {} run, {failed} failed", results.len()));
}

fn section_override(log: &mut Log, claude: Option<&Path>) {
    log.section("7. Discovery: the configured path");
    let missing = Path::new("/nonexistent/agentrooms-spike33/claude");
    let home = home_dir();
    let fallbacks = discover::fallback_paths("claude", home.as_deref());
    log.line(format!(
        "a configured path that does not exist: {}",
        describe(&discover::discover(
            "claude",
            Some(missing),
            std::env::var_os("PATH").as_deref(),
            &fallbacks
        ))
    ));
    if let Some(claude) = claude {
        log.line(format!(
            "a configured path that exists: {}",
            describe(&discover::discover("claude", Some(claude), None, &[]))
        ));
    }
}

// --------------------------------------------------------------------- turns

fn with_env(mut spec: ChildSpec, env: &ChildEnv) -> ChildSpec {
    for (name, value) in env.iter().flatten() {
        spec = spec.env(name.to_string_lossy(), value.to_string_lossy());
    }
    spec
}

fn keys(v: &Value) -> Vec<String> {
    v.as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

/// Log the route evidence of one Claude Code event. No identity data.
fn note_claude(log: &mut Log, v: &Value) {
    match (v["type"].as_str(), v["subtype"].as_str()) {
        (Some("control_response"), _) => {
            let account = &v["response"]["response"]["account"];
            log.line(format!(
                "claude initialize: account keys={:?} apiProvider={} subscriptionType present={} apiKeySource present={} tokenSource present={}",
                keys(account),
                account["apiProvider"],
                account["subscriptionType"].is_string(),
                !account["apiKeySource"].is_null(),
                !account["tokenSource"].is_null(),
            ));
        }
        (Some("system"), Some("init")) => log.line(format!(
            "claude system/init: apiKeySource={} served_by_anthropic={} cwd={} mcp_servers={}",
            v["apiKeySource"],
            v["served_by_anthropic"],
            v["cwd"],
            v["mcp_servers"].as_array().map(|a| a.len()).unwrap_or(0),
        )),
        (Some("system"), Some(sub)) => log.line(format!("claude system/{sub}")),
        (Some("rate_limit_event"), _) => log.line(format!(
            "claude rate_limit_event: status={} rateLimitType={} isUsingOverage={}",
            v["rate_limit_info"]["status"],
            v["rate_limit_info"]["rateLimitType"],
            v["rate_limit_info"]["isUsingOverage"],
        )),
        (Some("assistant"), _) => {
            let text: String = v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["text"].as_str())
                .collect();
            log.line(format!(
                "claude assistant: error={} text={:?}",
                v["error"],
                text.chars().take(80).collect::<String>()
            ));
        }
        (Some("result"), _) => log.line(format!(
            "claude result: is_error={} api_error_status={} result={:?} credential_expires_at present={} duration_ms={}",
            v["is_error"],
            v["api_error_status"],
            v["result"].as_str().unwrap_or("").chars().take(80).collect::<String>(),
            v["credential_expires_at"].is_string(),
            v["duration_ms"],
        )),
        _ => {}
    }
}

async fn end_child(log: &mut Log, what: &str, child: &mut Child) {
    child.close_stdin();
    match tokio::time::timeout(Duration::from_secs(10), child.wait()).await {
        Ok(Ok(status)) => log.line(format!("{what}: {status}")),
        Ok(Err(e)) => log.line(format!("{what}: wait error: {e}")),
        Err(_) => {
            let _ = child.kill().await;
            log.line(format!(
                "{what}: no exit in 10 s after stdin closed. Killed"
            ));
        }
    }
    let stderr = child.drain_stderr();
    log.line(format!("{what}: stderr lines: {}", stderr.len()));
}

async fn claude_turn(
    log: &mut Log,
    settings: &Settings,
    program: &Path,
    env: &ChildEnv,
    cwd: &Path,
) -> Result<()> {
    let long_lived = settings.turns == Turns::LongLived;
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--tools",
        "",
        "--effort",
        "low",
    ]
    .map(String::from)
    .to_vec();
    if let Some(model) = &settings.claude_model {
        args.extend(["--model".into(), model.clone()]);
    }
    if long_lived {
        args.extend(["--input-format".into(), "stream-json".into()]);
    }
    log.line(format!("claude arguments: {args:?}"));
    let raw_log = log.path.with_extension("claude.jsonl");
    let started = Instant::now();
    let mut child = Child::spawn(with_env(
        ChildSpec::new(program).args(args).cwd(cwd).log(raw_log),
        env,
    ))
    .await?;
    log.line(format!(
        "claude: started. Removed variables: {:?}",
        child.removed_env
    ));

    if long_lived {
        child
            .send(&json!({
                "type": "control_request",
                "request_id": "finder-1",
                "request": { "subtype": "initialize" },
            }))
            .await?;
        let mut replied = false;
        while let Some(line) = child.recv_timeout(SHORT_TIMEOUT).await {
            if let Line::Json(v) = &line {
                note_claude(log, v);
                if v["type"] == "control_response" {
                    replied = true;
                    break;
                }
            }
        }
        if !replied {
            log.line(
                "claude: NO REPLY to `initialize` in 30 s. Look at the screen: a macOS prompt can cause this",
            );
            let _ = child.kill().await;
            return Ok(());
        }
        child
            .send(&json!({
                "type": "user",
                "message": { "role": "user", "content": PROMPT },
            }))
            .await?;
    } else {
        child.send_raw(PROMPT).await?;
        child.close_stdin();
    }

    let deadline = tokio::time::Instant::now() + TURN_TIMEOUT;
    let mut got_result = false;
    loop {
        match tokio::time::timeout_at(deadline, child.recv()).await {
            Ok(Some(Line::Json(v))) => {
                note_claude(log, &v);
                if v["type"] == "result" {
                    got_result = true;
                    break;
                }
            }
            Ok(Some(Line::Text(_))) => log.line("claude: one stdout line that is not JSON"),
            Ok(None) => break,
            Err(_) => {
                log.line(format!(
                    "claude: TIMEOUT. No `result` in {} s. Look at the screen: a macOS prompt can cause this",
                    TURN_TIMEOUT.as_secs()
                ));
                let _ = child.kill().await;
                return Ok(());
            }
        }
    }
    log.line(format!(
        "claude turn: result event: {got_result} | {} ms from the start of the process",
        started.elapsed().as_millis()
    ));
    end_child(log, "claude exit", &mut child).await;
    Ok(())
}

/// One JSON-RPC request to `codex app-server`. Returns the reply.
async fn rpc(child: &mut Child, id: u64, method: &str, params: Value) -> Option<Value> {
    child
        .send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
        .await
        .ok()?;
    let deadline = tokio::time::Instant::now() + SHORT_TIMEOUT;
    loop {
        match tokio::time::timeout_at(deadline, child.recv()).await {
            Ok(Some(Line::Json(v))) if v["id"] == id && v.get("method").is_none() => {
                return Some(v);
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return None,
        }
    }
}

async fn codex_app_turn(
    log: &mut Log,
    settings: &Settings,
    program: &Path,
    env: &ChildEnv,
    cwd: &Path,
) -> Result<()> {
    let raw_log = log.path.with_extension("codex.jsonl");
    let started = Instant::now();
    let mut child = Child::spawn(with_env(
        ChildSpec::new(program)
            .args(["app-server"])
            .cwd(cwd)
            .log(raw_log),
        env,
    ))
    .await?;
    log.line(format!(
        "codex app-server: started. Removed variables: {:?}",
        child.removed_env
    ));
    let init = rpc(
        &mut child,
        1,
        "initialize",
        json!({ "clientInfo": { "name": "spike-finder", "title": "spike-finder", "version": "0.0.0" } }),
    )
    .await;
    if init.is_none() {
        log.line(
            "codex: NO REPLY to `initialize` in 30 s. Look at the screen: a macOS prompt can cause this",
        );
        let _ = child.kill().await;
        return Ok(());
    }
    child
        .send(&json!({ "jsonrpc": "2.0", "method": "initialized" }))
        .await?;
    // `refreshToken: false`: read the state only.
    let account = rpc(
        &mut child,
        2,
        "account/read",
        json!({ "refreshToken": false }),
    )
    .await;
    match &account {
        Some(v) => log.line(format!(
            "codex account/read: account.type={} planType present={} requiresOpenaiAuth={}",
            v["result"]["account"]["type"],
            v["result"]["account"]["planType"].is_string(),
            v["result"]["requiresOpenaiAuth"],
        )),
        None => log.line("codex account/read: no reply in 30 s"),
    }
    let on_login = account.is_some_and(|v| v["result"]["account"]["type"] == "chatgpt");
    if !on_login {
        log.line("codex: the account type is not `chatgpt`. No turn started");
        end_child(log, "codex app-server exit", &mut child).await;
        return Ok(());
    }

    let mut params = json!({
        "cwd": cwd,
        "ephemeral": true,
        "sandbox": "read-only",
        "approvalPolicy": "never",
    });
    if let Some(model) = &settings.codex_model {
        params["model"] = json!(model);
    }
    let thread = rpc(&mut child, 3, "thread/start", params).await;
    let Some(thread) = thread else {
        log.line("codex thread/start: no reply in 30 s");
        let _ = child.kill().await;
        return Ok(());
    };
    log.line(format!(
        "codex thread/start: modelProvider={} model={} cwd={} error={}",
        thread["result"]["modelProvider"],
        thread["result"]["model"],
        thread["result"]["cwd"],
        thread["error"]["message"],
    ));
    let Some(thread_id) = thread["result"]["thread"]["id"].as_str().map(String::from) else {
        end_child(log, "codex app-server exit", &mut child).await;
        return Ok(());
    };
    let turn = rpc(
        &mut child,
        4,
        "turn/start",
        json!({
            "threadId": thread_id,
            "effort": "low",
            "input": [{ "type": "text", "text": PROMPT }],
        }),
    )
    .await;
    log.line(format!(
        "codex turn/start: reply: {} error={}",
        turn.is_some(),
        turn.as_ref()
            .map(|v| v["error"]["message"].clone())
            .unwrap_or(Value::Null)
    ));

    let deadline = tokio::time::Instant::now() + TURN_TIMEOUT;
    loop {
        match tokio::time::timeout_at(deadline, child.recv()).await {
            Ok(Some(Line::Json(v))) => match v["method"].as_str() {
                Some("item/completed") if v["params"]["item"]["type"] == "agentMessage" => {
                    log.line(format!(
                        "codex item/completed: agentMessage text={:?}",
                        v["params"]["item"]["text"]
                            .as_str()
                            .unwrap_or("")
                            .chars()
                            .take(80)
                            .collect::<String>()
                    ));
                }
                Some("error") => log.line(format!(
                    "codex error notification: willRetry={} codexErrorInfo={}",
                    v["params"]["willRetry"], v["params"]["error"]["codexErrorInfo"]
                )),
                Some("turn/completed") => {
                    log.line(format!(
                        "codex turn/completed: status={} | {} ms from the start of the process",
                        v["params"]["turn"]["status"],
                        started.elapsed().as_millis()
                    ));
                    break;
                }
                _ => {}
            },
            Ok(Some(Line::Text(_))) => {}
            Ok(None) => {
                log.line("codex: stdout closed before `turn/completed`");
                break;
            }
            Err(_) => {
                log.line(format!(
                    "codex: TIMEOUT. No `turn/completed` in {} s. Look at the screen: a macOS prompt can cause this",
                    TURN_TIMEOUT.as_secs()
                ));
                break;
            }
        }
    }
    end_child(log, "codex app-server exit", &mut child).await;
    Ok(())
}

async fn codex_exec_turn(
    log: &mut Log,
    settings: &Settings,
    program: &Path,
    env: &ChildEnv,
    cwd: &Path,
) -> Result<()> {
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--ephemeral",
        "--skip-git-repo-check",
        "-s",
        "read-only",
        "-c",
        "model_reasoning_effort=\"low\"",
    ]
    .map(String::from)
    .to_vec();
    if let Some(model) = &settings.codex_model {
        args.extend(["-m".into(), model.clone()]);
    }
    args.push("-".into());
    log.line(format!("codex arguments: {args:?}"));
    let raw_log = log.path.with_extension("codex.jsonl");
    let started = Instant::now();
    let mut child = Child::spawn(with_env(
        ChildSpec::new(program).args(args).cwd(cwd).log(raw_log),
        env,
    ))
    .await?;
    log.line(format!(
        "codex exec: started. Removed variables: {:?}",
        child.removed_env
    ));
    child.send_raw(PROMPT).await?;
    child.close_stdin();
    let deadline = tokio::time::Instant::now() + TURN_TIMEOUT;
    let mut events: Vec<String> = Vec::new();
    loop {
        match tokio::time::timeout_at(deadline, child.recv()).await {
            Ok(Some(Line::Json(v))) => {
                events.push(v["type"].as_str().unwrap_or("?").to_string());
                if v["type"] == "item.completed" {
                    log.line(format!(
                        "codex item.completed: type={} text={:?}",
                        v["item"]["type"],
                        v["item"]["text"]
                            .as_str()
                            .unwrap_or("")
                            .chars()
                            .take(80)
                            .collect::<String>()
                    ));
                }
                if v["type"] == "turn.failed" || v["type"] == "error" {
                    log.line(format!(
                        "codex {}: {:?}",
                        v["type"],
                        v.to_string().chars().take(200).collect::<String>()
                    ));
                }
            }
            Ok(Some(Line::Text(_))) => events.push("(text line)".into()),
            Ok(None) => break,
            Err(_) => {
                log.line(format!(
                    "codex exec: TIMEOUT. No end in {} s. Look at the screen: a macOS prompt can cause this",
                    TURN_TIMEOUT.as_secs()
                ));
                let _ = child.kill().await;
                return Ok(());
            }
        }
    }
    log.line(format!(
        "codex exec events: {events:?} | {} ms from the start of the process",
        started.elapsed().as_millis()
    ));
    end_child(log, "codex exec exit", &mut child).await;
    Ok(())
}

fn file_stamp(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) => format!(
            "{} bytes, modified {:?}",
            m.len(),
            m.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
        ),
        Err(e) => format!("no file ({})", e.kind()),
    }
}

async fn section_turns(
    log: &mut Log,
    settings: &Settings,
    claude: Option<&Path>,
    codex: Option<&Path>,
    env: &ChildEnv,
    cwd: &Path,
) {
    log.section("9. One real turn for each CLI on the subscription login");
    if settings.turns == Turns::None {
        log.line("turns: none (setting `turns`). No turn spent");
        return;
    }
    log.line(format!(
        "process model: {:?} | working directory of each child: {} | prompt: {PROMPT:?}",
        settings.turns,
        cwd.display()
    ));
    let codex_config = home_dir().map(|h| h.join(".codex/config.toml"));
    let before = codex_config.as_deref().map(file_stamp);

    match claude {
        Some(program) => {
            if let Err(e) = claude_turn(log, settings, program, env, cwd).await {
                log.line(format!("claude turn: error: {e:#}"));
            }
        }
        None => log.line("claude turn: not run, the CLI was not found"),
    }
    match codex {
        Some(program) => {
            let run = if settings.turns == Turns::LongLived {
                codex_app_turn(log, settings, program, env, cwd).await
            } else {
                codex_exec_turn(log, settings, program, env, cwd).await
            };
            if let Err(e) = run {
                log.line(format!("codex turn: error: {e:#}"));
            }
        }
        None => log.line("codex turn: not run, the CLI was not found"),
    }
    let after = codex_config.as_deref().map(file_stamp);
    log.line(format!(
        "~/.codex/config.toml has the same size and time as before the turns: {}",
        before == after
    ));
}

// ---------------------------------------------------------------------- main

/// Control experiment for failure mode 5, from a terminal only: one probe,
/// with or without `setsid`.
fn probe_only(settings: &Settings, shell: &Path) {
    let mut spec = ProbeSpec::new(shell).timeout(Duration::from_secs(5));
    spec.setsid = !settings.no_setsid;
    println!(
        "probe-only: shell={} setsid={} controlling terminal={}",
        shell.display(),
        spec.setsid,
        probe::has_controlling_tty()
    );
    match probe::run(&spec) {
        Ok(env) => println!("probe-only: ok. {env:?}"),
        Err(e) => println!("probe-only: FAILED. {e}"),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let settings = settings();
    if let Some(shell) = &settings.probe_only {
        probe_only(&settings, shell);
        return Ok(());
    }
    let mut log = Log::open(&settings)?;
    log.line(format!(
        "spike-finder (issue #33). Log file: {}",
        log.path.display()
    ));

    let work = std::env::temp_dir().join(format!(
        "agentrooms-spike33-{}-{}",
        settings.label,
        spike_harness::now_ms()
    ));
    let cwd = work.join("work");
    std::fs::create_dir_all(&cwd)?;

    section_context(&mut log, &settings).await;

    let (claude_raw, codex_raw) = section_discovery(
        &mut log,
        "3. Discovery and login checks with no probe",
        std::env::var_os("PATH"),
        &None,
    )
    .await;
    section_login(
        &mut log,
        "3b. Login checks with no probe (the environment of the app)",
        claude_raw.as_deref(),
        codex_raw.as_deref(),
        &None,
        &cwd,
    )
    .await;

    let child_env = section_probe(&mut log);
    section_cases(&mut log, &work);

    let probe_path = child_env
        .as_ref()
        .and_then(|vars| vars.iter().find(|(k, _)| k == "PATH"))
        .map(|(_, v)| v.clone());
    let (claude, codex) = match &child_env {
        Some(_) => {
            section_discovery(
                &mut log,
                "6. Discovery with the environment of the probe",
                probe_path,
                &child_env,
            )
            .await
        }
        None => {
            log.section("6. Discovery with the environment of the probe");
            log.line(
                "not run: the probe gave no environment. The fallback result of step 3 applies",
            );
            (claude_raw.clone(), codex_raw.clone())
        }
    };
    section_override(&mut log, claude.as_deref());
    section_login(
        &mut log,
        "8. Login checks with the environment of the probe, route variables removed",
        claude.as_deref(),
        codex.as_deref(),
        &child_env,
        &cwd,
    )
    .await;

    log.section("8b. Keychain item of Claude Code (attributes only, no secret)");
    // No `-w` and no `-g`: the command reads no secret. The output has the
    // account name, so the spike discards it and logs the exit code.
    let keychain = short(
        Path::new("/usr/bin/security"),
        &["find-generic-password", "-s", "Claude Code-credentials"],
        &None,
        None,
    )
    .await;
    log.line(format!(
        "security find-generic-password -s \"Claude Code-credentials\": {} (0 = the item is visible)",
        keychain.outcome()
    ));
    log.line(format!(
        "~/.claude/.credentials.json exists: {} | ~/.codex/auth.json exists: {}",
        home_dir().is_some_and(|h| h.join(".claude/.credentials.json").exists()),
        home_dir().is_some_and(|h| h.join(".codex/auth.json").exists()),
    ));

    if settings.turns_no_probe {
        log.section("9a. The turns use the environment of the app, with no probe");
        log.line("setting `turn_env=app`: each CLI comes from the discovery of step 3");
        section_turns(
            &mut log,
            &settings,
            claude_raw.as_deref(),
            codex_raw.as_deref(),
            &None,
            &cwd,
        )
        .await;
    } else {
        section_turns(
            &mut log,
            &settings,
            claude.as_deref(),
            codex.as_deref(),
            &child_env,
            &cwd,
        )
        .await;
    }

    log.section("10. End");
    let _ = std::fs::remove_dir_all(&work);
    let text = std::fs::read_to_string(&log.path).unwrap_or_default();
    log.line(format!(
        "the log holds the fake key value of the cases: {}",
        text.contains(cases::FAKE_KEY)
    ));
    log.line(format!(
        "total time: {} ms",
        log.started.elapsed().as_millis()
    ));
    log.line("DONE");
    Ok(())
}
