//! The output of the live tests of issue #230: the output folder, the result
//! lines, the turn meter of the run, the recording of the CLIs, the scrub of
//! personal data and tokens, and the log file of the core.
//!
//! Rules:
//!
//! - Each file in the output folder is scrubbed: no bus token, no e-mail
//!   address, no home directory path, no host name, no account ID and no plan
//!   name. [`Scrubber::leaks`] checks each file after the write.
//! - The raw recordings stay in the temporary directory of the test, which
//!   the test removes at its end.
//! - The test never opens a settings file or a state file of a CLI. It reads
//!   only their size and modification time (`SettingsFiles`).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::{Captures, Regex};

/// The variable that sets the output folder. With no variable, the folder
/// is `src-tauri/target/tmp/live/<test binary>-<unix seconds>/`.
pub const OUT_VAR: &str = "AICHATROOMS_LIVE_OUT";

/// The most real turns of one run of a live test binary (issue #230). The
/// tests of the binary share the count.
pub const TURN_CAP: usize = 40;

/// The real turns of this run of the test binary, of each test.
static TURNS: AtomicUsize = AtomicUsize::new(0);

/// The real turns of this run so far.
pub fn turns_spent() -> usize {
    TURNS.load(Ordering::SeqCst)
}

/// Counts one real turn. Returns the new total.
pub fn spend_turn() -> usize {
    TURNS.fetch_add(1, Ordering::SeqCst) + 1
}

/// Sets the total, for a test that counts the turn rows of a core: `base` is
/// the total before the test.
pub fn set_turns(base: usize, own: usize) {
    TURNS.store(base + own, Ordering::SeqCst);
}

/// Fails before a step that needs `needed` more turns when the run would go
/// over [`TURN_CAP`].
pub fn check_turn_cap(needed: usize, what: &str) {
    let spent = turns_spent();
    assert!(
        spent + needed <= TURN_CAP,
        "the live run stops at {TURN_CAP} real turns: {spent} are spent, and {what} needs about \
         {needed} more"
    );
}

/// The output folder of this run of the test binary. It makes the folder at
/// the first call and prints where it is, relative to `src-tauri/`.
pub fn out_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = match std::env::var_os(OUT_VAR).filter(|value| !value.is_empty()) {
            Some(dir) => {
                println!("LIVE output folder: the folder of {OUT_VAR}");
                PathBuf::from(dir)
            }
            None => {
                let secs = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                let binary = std::env::current_exe()
                    .ok()
                    .and_then(|exe| {
                        exe.file_stem()
                            .map(|stem| stem.to_string_lossy().into_owned())
                    })
                    .map(|stem| stem.split('-').next().unwrap_or("live").to_owned())
                    .unwrap_or_else(|| "live".to_owned());
                let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
                    .join("live")
                    .join(format!("{binary}-{secs}"));
                println!(
                    "LIVE output folder: src-tauri/target/tmp/live/{binary}-{secs}/ (results.md, \
                     records/, core.log)"
                );
                dir
            }
        };
        std::fs::create_dir_all(&dir).unwrap();
        dir
    })
}

/// Appends text to a file of the output folder. It never panics: a guard
/// calls it while a failed test unwinds.
fn append(file: &str, text: &str) {
    let path = out_dir().join(file);
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut handle| handle.write_all(text.as_bytes()));
    if let Err(error) = written {
        eprintln!("LIVE output: cannot write {file}: {error}");
    }
}

/// One result line of a live check. It prints `RESULT <check>: <text>` and
/// appends the line to `results.md` of the output folder. The text is
/// scrubbed first.
pub fn result(check: &str, text: &str) {
    let text = Scrubber::get().scrub(text);
    println!("RESULT {check}: {text}");
    append("results.md", &format!("- **{check}**: {text}\n"));
}

/// A block of lines for `results.md`, for example the key order of a line.
/// The lines are scrubbed first.
pub fn result_block(check: &str, lines: &[String]) {
    let scrubber = Scrubber::get();
    let mut text = format!("\n**{check}**\n\n```text\n");
    for line in lines {
        println!("RESULT {check}: {}", scrubber.scrub(line));
        text.push_str(&scrubber.scrub(line));
        text.push('\n');
    }
    text.push_str("```\n\n");
    append("results.md", &text);
}

/// A heading in `results.md` for one test.
pub fn result_heading(test: &str) {
    append("results.md", &format!("\n## {test}\n\n"));
}

/// Installs a global log subscriber that writes the log of the core to
/// `core.log` in the output folder: `RUST_LOG`, else `ai_chatrooms=debug`.
/// The debug level holds message bodies; the file stays in the output folder.
/// The test checks the file for a bus token. A second call does nothing.
pub fn init_log_file() -> PathBuf {
    static LOG: OnceLock<PathBuf> = OnceLock::new();
    LOG.get_or_init(|| {
        let path = out_dir().join("core.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let filter = std::env::var("RUST_LOG")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "ai_chatrooms=debug".to_owned());
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
            .with_writer(Mutex::new(file))
            .try_init();
        path
    })
    .clone()
}

/// The line numbers (from 1) of the log file that hold text in the form of a
/// bus token: a bus URL with a token, or 64 hex characters.
pub fn token_lines_in_log() -> Vec<usize> {
    let text = std::fs::read_to_string(init_log_file()).unwrap_or_default();
    let scrubber = Scrubber::get();
    text.lines()
        .enumerate()
        .filter(|(_, line)| scrubber.has_token(line))
        .map(|(index, _)| index + 1)
        .collect()
}

// ---------------------------------------------------------------------------
// The scrub
// ---------------------------------------------------------------------------

/// Removes tokens and personal data from a text. The replacement texts are
/// those of the committed fixtures (`tests/fixtures/codex-0.158.0/README.md`):
/// `/HOME`, `EMAIL`, `HOST`, `PLAN`.
pub struct Scrubber {
    home: Vec<String>,
    host: Vec<String>,
    url_token: Regex,
    hex_token: Regex,
    tmp: Regex,
    email: Regex,
    plan: Regex,
    ids: Regex,
    server_name: Regex,
    cf_ray: Regex,
}

impl Scrubber {
    /// The scrubber of this machine: the home directory and the host name of
    /// the user. The first call runs `hostname` one time.
    pub fn get() -> &'static Self {
        static SCRUBBER: OnceLock<Scrubber> = OnceLock::new();
        SCRUBBER.get_or_init(|| {
            let mut home = Vec::new();
            if let Some(value) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
                let path = PathBuf::from(&value);
                if let Ok(real) = path.canonicalize() {
                    home.push(real.to_string_lossy().into_owned());
                }
                home.push(path.to_string_lossy().into_owned());
            }
            let mut host = Vec::new();
            if let Ok(output) = std::process::Command::new("hostname")
                .stdin(std::process::Stdio::null())
                .output()
            {
                let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if let Some(short) = name.split('.').next() {
                    host.push(short.to_owned());
                }
                host.push(name);
            }
            Self::with(home, host)
        })
    }

    /// A scrubber for these home directories and host names.
    pub fn with(mut home: Vec<String>, mut host: Vec<String>) -> Self {
        home.retain(|path| path.len() > 1);
        home.sort_by_key(|path| std::cmp::Reverse(path.len()));
        home.dedup();
        // A short name can be a part of a common word.
        host.retain(|name| name.len() >= 5);
        host.sort_by_key(|name| std::cmp::Reverse(name.len()));
        host.dedup();
        Self {
            home,
            host,
            // The bus URL is `http://127.0.0.1:<port>/mcp/<64 hex>`.
            url_token: Regex::new(r"/mcp/[0-9a-fA-F]{16,}").unwrap(),
            hex_token: Regex::new(r"(^|[^0-9a-fA-F])[0-9a-fA-F]{64}([^0-9a-fA-F]|$)").unwrap(),
            tmp: Regex::new(r"(/private)?/var/folders/[^/]+/[^/]+/T").unwrap(),
            email: Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")
                .unwrap(),
            plan: Regex::new(
                r#""(planType|plan_type|subscriptionType|subscription_type|rateLimitTier)"\s*:\s*"[^"]*""#,
            )
            .unwrap(),
            ids: Regex::new(
                r#""(chatgptAccountId|accountId|account_id|accountUuid|account_uuid|installationId|orgId|org_id|organizationId|organization_id|organizationUuid|organization_uuid|organization|orgName|organizationName|organization_name|userId|user_id|userEmail)"\s*:\s*"[^"]*""#,
            )
            .unwrap(),
            server_name: Regex::new(r#""serverName"\s*:\s*"([^"]*)""#).unwrap(),
            cf_ray: Regex::new(r"(cf-ray|request[-_ ]id|x-request-id)(: |=)[^,\x22\s]+").unwrap(),
        }
    }

    /// The text with each token and each piece of personal data replaced.
    pub fn scrub(&self, text: &str) -> String {
        let mut out = self
            .url_token
            .replace_all(text, "/mcp/<token>")
            .into_owned();
        out = self
            .hex_token
            .replace_all(&out, |caps: &Captures<'_>| {
                format!("{}<token>{}", &caps[1], &caps[2])
            })
            .into_owned();
        for home in &self.home {
            out = out.replace(home.as_str(), "/HOME");
        }
        out = self.tmp.replace_all(&out, "/TMP").into_owned();
        out = self.email.replace_all(&out, "EMAIL").into_owned();
        out = self
            .plan
            .replace_all(&out, |caps: &Captures<'_>| {
                format!("\"{}\":\"PLAN\"", &caps[1])
            })
            .into_owned();
        out = self
            .ids
            .replace_all(&out, |caps: &Captures<'_>| {
                format!("\"{}\":\"REMOVED\"", &caps[1])
            })
            .into_owned();
        out = self
            .server_name
            .replace_all(&out, |caps: &Captures<'_>| {
                if ["room", "bus", "HOST"].contains(&&caps[1]) {
                    caps[0].to_owned()
                } else {
                    "\"serverName\":\"HOST\"".to_owned()
                }
            })
            .into_owned();
        out = self
            .cf_ray
            .replace_all(&out, |caps: &Captures<'_>| {
                format!("{}{}SCRUBBED", &caps[1], &caps[2])
            })
            .into_owned();
        for host in &self.host {
            out = out.replace(host.as_str(), "HOST");
        }
        out
    }

    /// `true` when the text holds a bus URL with a token, or 64 hex
    /// characters (the form of a token).
    pub fn has_token(&self, text: &str) -> bool {
        self.url_token.is_match(text) || self.hex_token.is_match(text)
    }

    /// The kinds of data that a scrubbed text must not hold and still holds.
    pub fn leaks(&self, text: &str) -> Vec<&'static str> {
        let mut found = Vec::new();
        if self.has_token(text) {
            found.push("a bus token");
        }
        if self.email.is_match(text) {
            found.push("an e-mail address");
        }
        if self.home.iter().any(|home| text.contains(home.as_str())) {
            found.push("the home directory");
        }
        if self.host.iter().any(|host| text.contains(host.as_str())) {
            found.push("the host name");
        }
        found
    }
}

// ---------------------------------------------------------------------------
// The recording of the CLIs
// ---------------------------------------------------------------------------

fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// A wrapper script for the CLI of `provider` that runs the real CLI in its
/// own place (`exec`: the CLI keeps the pid and the process group). For a
/// long-lived agent process (arguments with ` stream-json ` or
/// ` app-server `) it first writes the arguments to
/// `<dir>/<provider>-<pid>.argv` (NUL between them) and copies stdout to
/// `<dir>/<provider>-<pid>.stdout.jsonl`. It records nothing for the short
/// commands of the provider check (`--version`, `--help`, the credential
/// check), because their output can hold account facts.
///
/// The raw record can hold a bus URL with a token or account facts. It stays
/// in `dir`, which must be in the temporary directory of the test.
/// [`save_recordings`] writes scrubbed copies to the output folder.
pub fn recording_cli(dir: &Path, provider: &str, real: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = dir.join(format!("record-{provider}"));
    let prefix = dir.join(provider);
    let text = format!(
        "#!/bin/bash\n\
         case \" $* \" in\n  \
           *\" stream-json \"*|*\" app-server \"*)\n    \
             printf '%s\\0' \"$@\" > {prefix}-\"$$\".argv\n    \
             exec > >(exec /usr/bin/tee -a {prefix}-\"$$\".stdout.jsonl)\n    \
             ;;\n\
         esac\n\
         exec {real} \"$@\"\n",
        prefix = quote(&prefix),
        real = quote(real),
    );
    std::fs::write(&script, text).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    script
}

/// One recorded process: its arguments and its stdout lines (raw).
#[derive(Debug, Clone)]
pub struct Recording {
    pub provider: String,
    pub pid: u32,
    pub argv: Vec<String>,
    pub lines: Vec<String>,
}

/// Each recording of [`recording_cli`] in `dir`, in the order of the pid.
pub fn recordings(dir: &Path) -> Vec<Recording> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".argv") else {
            continue;
        };
        let Some((provider, pid)) = stem.rsplit_once('-') else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        let argv = std::fs::read(entry.path())
            .map(|bytes| {
                bytes
                    .split(|byte| *byte == 0)
                    .filter(|arg| !arg.is_empty())
                    .map(|arg| String::from_utf8_lossy(arg).into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let lines = std::fs::read_to_string(dir.join(format!("{stem}.stdout.jsonl")))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        out.push(Recording {
            provider: provider.to_owned(),
            pid,
            argv,
            lines,
        });
    }
    out.sort_by_key(|recording| recording.pid);
    out
}

/// The stdout lines of each recording of `provider` in `dir`, in the order of
/// the pid.
pub fn recorded_raw(dir: &Path, provider: &str) -> Vec<String> {
    recordings(dir)
        .into_iter()
        .filter(|recording| recording.provider == provider)
        .flat_map(|recording| recording.lines)
        .collect()
}

fn text_at<'a>(value: &'a serde_json::Value, path: &[&str]) -> &'a str {
    let mut at = value;
    for key in path {
        at = &at[*key];
    }
    at.as_str().unwrap_or("-")
}

/// The kind of a Claude stdout line: `type/subtype`, with the facts that
/// tell a new form (the state of a rate limit, the end of a `result`).
pub fn claude_kind(value: &serde_json::Value) -> String {
    let kind = text_at(value, &["type"]);
    match kind {
        "system" => format!("system/{}", text_at(value, &["subtype"])),
        "result" => format!(
            "result/{}/{}",
            text_at(value, &["subtype"]),
            text_at(value, &["terminal_reason"])
        ),
        "rate_limit_event" => format!(
            "rate_limit_event/{}",
            text_at(value, &["rate_limit_info", "status"])
        ),
        "control_request" => format!(
            "control_request/{}",
            text_at(value, &["request", "subtype"])
        ),
        "control_response" => format!(
            "control_response/{}",
            text_at(value, &["response", "subtype"])
        ),
        "stream_event" => format!("stream_event/{}", text_at(value, &["event", "type"])),
        "command_lifecycle" => format!("command_lifecycle/{}", text_at(value, &["state"])),
        other => other.to_owned(),
    }
}

/// The kind of a Codex stdout line (JSON-RPC): the method, with the facts
/// that tell a new form. A reply to a request has the kind `reply`, or
/// `reply-error/<code>`.
pub fn codex_kind(value: &serde_json::Value) -> String {
    let Some(method) = value["method"].as_str() else {
        return match value.get("error") {
            Some(error) => format!("reply-error/{}", error["code"]),
            None => "reply".to_owned(),
        };
    };
    match method {
        "error" => {
            let info = &value["params"]["error"]["codexErrorInfo"];
            let variant = match info {
                serde_json::Value::String(text) => text.clone(),
                serde_json::Value::Object(map) => map.keys().next().cloned().unwrap_or_default(),
                _ => "none".to_owned(),
            };
            format!("error/{variant}/willRetry={}", value["params"]["willRetry"])
        }
        "turn/completed" => format!(
            "turn/completed/{}",
            text_at(value, &["params", "turn", "status"])
        ),
        "item/started" | "item/completed" => {
            format!("{method}/{}", text_at(value, &["params", "item", "type"]))
        }
        "account/rateLimits/updated" => {
            if value["params"]["rateLimits"]["rateLimitReachedType"].is_null() {
                method.to_owned()
            } else {
                format!("{method}/reached")
            }
        }
        other => other.to_owned(),
    }
}

/// The kind of a stdout line of the CLI of `provider`, or `None` for a line
/// that is not JSON.
pub fn line_kind(provider: &str, line: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    Some(if provider == "codex" {
        codex_kind(&value)
    } else {
        claude_kind(&value)
    })
}

/// A kind that tells of a rate or usage limit, or of a failure of the
/// provider (#206, #211).
pub fn is_limit_kind(kind: &str) -> bool {
    let lower = kind.to_lowercase();
    if let Some((_, status)) = lower.split_once("rate_limit_event/") {
        return status != "allowed" && status != "allowed_warning";
    }
    lower.ends_with("/reached")
        || lower.contains("error/")
        || lower.contains("usagelimit")
        || lower.contains("api_error")
}

/// The byte offset of each of `keys` where it is a top-level key of a JSON
/// line, in the order of the line. A key that is not at the top level is not
/// in the list. `serde_json` with no `preserve_order` sorts the keys, so a
/// small scanner reads the text.
pub fn key_offsets(line: &str, keys: &[&str]) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let (mut depth, mut i) = (0usize, 0usize);
    let mut expect_key = false;
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                expect_key = depth == 1 && bytes[i] == b'{';
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 1 => expect_key = true,
            b'"' => {
                let at = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if depth == 1 && expect_key {
                    let key = &line[at + 1..i.min(line.len())];
                    if keys.contains(&key) {
                        out.push((key.to_owned(), at));
                    }
                    expect_key = false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// The version part of a version text of a CLI: the first word that starts
/// with a digit (`2.1.335 (Claude Code)` gives `2.1.335`, `codex-cli 0.158.0`
/// gives `0.158.0`).
pub fn version_number(text: &str) -> String {
    text.split_whitespace()
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(text)
        .to_owned()
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn jsonl_below(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            jsonl_below(&path, out);
        } else if path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name == "stdout.jsonl" || name == "responses.jsonl")
        {
            out.push(path);
        }
    }
}

/// The kinds of the stdout lines of the committed fixtures of `provider`:
/// those of `<provider>-<version>/` when that folder exists, else those of
/// each version. The flag tells whether the version has a folder.
pub fn known_kinds(provider: &str, version: &str) -> (BTreeSet<String>, bool) {
    let root = fixtures_root();
    let exact = root.join(format!("{provider}-{version}"));
    let has_version = exact.is_dir();
    let mut dirs = Vec::new();
    if has_version {
        dirs.push(exact);
    } else if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{provider}-"))
            {
                dirs.push(entry.path());
            }
        }
    }
    let mut files = Vec::new();
    for dir in &dirs {
        jsonl_below(dir, &mut files);
    }
    let mut kinds = BTreeSet::new();
    for file in files {
        for line in std::fs::read_to_string(&file).unwrap_or_default().lines() {
            if let Some(kind) = line_kind(provider, line) {
                kinds.insert(kind);
            }
        }
    }
    (kinds, has_version)
}

/// What [`save_recordings`] found.
#[derive(Debug, Default)]
pub struct RecordSummary {
    /// Each saved record file, relative to the output folder.
    pub files: Vec<String>,
    /// A broken launch rule in the arguments of a process: a bus token, no
    /// `--strict-mcp-config` for Claude, or `--bare`.
    pub argv_faults: Vec<String>,
    /// Each output kind that no committed fixture has: the kind, the file
    /// and the line (from 1).
    pub new_kinds: Vec<(String, String, usize)>,
    /// The count of raw stdout lines that held a bus token.
    pub token_lines: usize,
}

/// Writes a scrubbed copy of each recording of `dir` to
/// `records/<test>/<provider>-<n>.stdout.jsonl` and `.argv.txt` of the output
/// folder, checks the arguments, and finds each output kind that no committed
/// fixture of the version has. `versions` maps a provider ID to its version
/// number. It writes result lines and returns the facts. It never panics, so
/// that a guard can call it while a failed test unwinds.
pub fn save_recordings(
    test: &str,
    dir: &Path,
    versions: &BTreeMap<String, String>,
) -> RecordSummary {
    let scrubber = Scrubber::get();
    let mut summary = RecordSummary::default();
    let target = out_dir().join("records").join(test);
    if std::fs::create_dir_all(&target).is_err() {
        return summary;
    }
    let mut known: BTreeMap<String, (BTreeSet<String>, bool)> = BTreeMap::new();
    let mut new_seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for recording in recordings(dir) {
        let provider = recording.provider.clone();
        let n = {
            let count = counts.entry(provider.clone()).or_default();
            *count += 1;
            *count
        };
        let base = format!("{provider}-{n}");
        // The arguments.
        for arg in &recording.argv {
            if scrubber.has_token(arg) {
                summary
                    .argv_faults
                    .push(format!("{base}: an argument holds a bus token"));
            }
        }
        if provider == "claude" {
            if !recording
                .argv
                .iter()
                .any(|arg| arg == "--strict-mcp-config")
            {
                summary
                    .argv_faults
                    .push(format!("{base}: no --strict-mcp-config"));
            }
            if recording.argv.iter().any(|arg| arg == "--bare") {
                summary.argv_faults.push(format!("{base}: --bare"));
            }
        }
        let argv_text: String = recording
            .argv
            .iter()
            .map(|arg| format!("{}\n", scrubber.scrub(arg)))
            .collect();
        // The stdout lines.
        let mut text = String::new();
        let version = versions.get(&provider).cloned().unwrap_or_default();
        let (kinds, _) = known
            .entry(provider.clone())
            .or_insert_with(|| known_kinds(&provider, &version));
        let file = format!("records/{test}/{base}.stdout.jsonl");
        for (index, line) in recording.lines.iter().enumerate() {
            if scrubber.has_token(line) {
                summary.token_lines += 1;
            }
            if let Some(kind) = line_kind(&provider, line)
                && !kinds.contains(&kind)
                && new_seen.insert((provider.clone(), kind.clone()))
            {
                summary
                    .new_kinds
                    .push((format!("{provider} {kind}"), file.clone(), index + 1));
            }
            text.push_str(&scrubber.scrub(line));
            text.push('\n');
        }
        for (name, body) in [
            (format!("{base}.stdout.jsonl"), text),
            (format!("{base}.argv.txt"), argv_text),
        ] {
            let leaks = scrubber.leaks(&body);
            if !leaks.is_empty() {
                // Keep no file that the scrub could not clean.
                eprintln!("LIVE records: {name} not written: it still holds {leaks:?}");
                continue;
            }
            if std::fs::write(target.join(&name), body).is_ok() {
                summary.files.push(format!("records/{test}/{name}"));
            }
        }
    }
    let processes = counts.values().sum::<usize>();
    result(
        &format!("{test} recordings"),
        &format!(
            "{processes} CLI processes recorded ({}); {} saved files in records/{test}/; raw \
             stdout lines with a bus token: {} (scrubbed in the copies)",
            counts
                .iter()
                .map(|(provider, n)| format!("{provider} {n}"))
                .collect::<Vec<_>>()
                .join(", "),
            summary.files.len(),
            summary.token_lines
        ),
    );
    if summary.argv_faults.is_empty() {
        result(
            &format!("{test} launch arguments"),
            "each Claude process has --strict-mcp-config and no --bare; no argument holds a bus \
             token",
        );
    } else {
        result(
            &format!("{test} launch arguments"),
            &format!("FAULTS: {:?}", summary.argv_faults),
        );
    }
    for (provider, (_, has_version)) in &known {
        if !has_version {
            result(
                &format!("{test} fixtures"),
                &format!(
                    "{provider} {}: no fixture folder for this version; the kinds are compared \
                     with each other version",
                    versions.get(provider).map_or("?", String::as_str)
                ),
            );
        }
    }
    if summary.new_kinds.is_empty() {
        result(
            &format!("{test} new CLI output"),
            "none: each output kind is in a committed fixture",
        );
    } else {
        let lines: Vec<String> = summary
            .new_kinds
            .iter()
            .map(|(kind, file, line)| {
                let mark = if is_limit_kind(kind) {
                    " (a limit or an error: record it as a fixture)"
                } else {
                    ""
                };
                format!("{kind}: first at {file} line {line}{mark}")
            })
            .collect();
        result_block(
            &format!("{test} new CLI output (kinds with no committed fixture)"),
            &lines,
        );
    }
    summary
}
