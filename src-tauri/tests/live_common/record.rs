//! The output of the live tests of issue #230: the output folder, the result
//! lines, the turn meter of the run, the recording of the CLIs, the scrub of
//! personal data and tokens, and the log file of the core.
//!
//! Rules:
//!
//! - Each file in the output folder is scrubbed: no bus token, no e-mail
//!   address, no home directory path, no host name, no account ID, no plan
//!   name and no rate limit state of the account (#479). [`Scrubber::leaks`]
//!   checks each file after the write.
//! - The raw recordings stay in the temporary directory of the test, which
//!   the test removes at its end.
//! - The test never opens a settings file or a state file of a CLI. It reads
//!   only their size and modification time (`SettingsFiles`).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::{Captures, Regex};

/// The variable that sets the output folder. It must name a new or empty
/// folder: the end of each test checks each file in it. With no variable,
/// the folder is `src-tauri/target/tmp/live/<test binary>-<unix seconds>/`.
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
                let dir = PathBuf::from(dir);
                assert!(
                    std::fs::read_dir(&dir).map_or(true, |mut entries| entries.next().is_none()),
                    "{OUT_VAR} must name a new or empty folder"
                );
                println!("LIVE output folder: the folder of {OUT_VAR}");
                dir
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
                     records/, core-<test>.log)"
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

/// The raw log file of the live test that runs, in its temporary directory.
/// `None` between two tests.
static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// The writer of the global log subscriber: it writes to [`LOG_FILE`].
struct LogWriter;

impl std::io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut file) = LOG_FILE.lock()
            && let Some(file) = file.as_mut()
        {
            let _ = file.write_all(bytes);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Starts the log of the core for one test. The raw lines go to `path`,
/// which must be in the temporary directory of the test: at the debug level
/// they hold message bodies, stderr lines of the CLIs and paths. The first
/// call installs the global subscriber (`RUST_LOG`, else
/// `ai_chatrooms=debug`). [`finish_log`] writes a scrubbed copy to the output
/// folder.
pub fn start_log(path: &Path) {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let filter = std::env::var("RUST_LOG")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "ai_chatrooms=debug".to_owned());
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
            .with_writer(|| LogWriter)
            .try_init();
    });
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    *LOG_FILE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(file);
}

/// Ends the log of a test: closes the raw file at `path`, finds its lines
/// with a bus token, and writes a scrubbed copy to `core-<test>.log` of the
/// output folder (not when the scrub leaves a leak). Returns the line numbers
/// (from 1) of the raw lines with a token. It never panics: a guard calls it
/// while a failed test unwinds.
pub fn finish_log(test: &str, path: &Path) -> Vec<usize> {
    finish_log_in(Scrubber::get(), out_dir(), test, path)
}

/// [`finish_log`] with a given scrubber and output folder (a test with no
/// CLI uses it).
pub fn finish_log_in(scrubber: &Scrubber, out: &Path, test: &str, path: &Path) -> Vec<usize> {
    *LOG_FILE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    let lines = raw
        .lines()
        .enumerate()
        .filter(|(_, line)| scrubber.has_token(line))
        .map(|(index, _)| index + 1)
        .collect();
    // The filter of the records too: a debug line can hold a raw CLI line
    // with the history of a session.
    let clean = scrubber.scrub(&super::filter::filter_text(&raw));
    let leaks = scrubber.leaks(&clean);
    if leaks.is_empty() {
        if let Err(error) = std::fs::write(out.join(format!("core-{test}.log")), clean) {
            eprintln!("LIVE output: cannot write the core log: {error}");
        }
    } else {
        eprintln!("LIVE output: core-{test}.log not written: it still holds {leaks:?}");
    }
    lines
}

/// Each file of the output folder that holds data that the scrub must
/// remove, with the kinds of data.
pub fn leaks_in_output() -> Vec<String> {
    leaks_in(Scrubber::get(), out_dir())
}

/// [`leaks_in_output`] with a given scrubber and folder.
pub fn leaks_in(scrubber: &Scrubber, root: &Path) -> Vec<String> {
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
            let text = std::fs::read_to_string(file).unwrap_or_default();
            let leaks = scrubber.leaks(&text);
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

/// A live test that runs. The live tests share the turn meter and the log,
/// so they must run one at a time (`--test-threads=1`).
static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Holds the place of the one live test that runs. Drop it at the end.
pub struct OneAtATime;

impl Drop for OneAtATime {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Fails when another live test of this binary runs at the same time.
pub fn one_at_a_time(test: &str) -> OneAtATime {
    assert!(
        !RUNNING.swap(true, Ordering::SeqCst),
        "{test}: another live test runs at the same time; run with --test-threads=1"
    );
    OneAtATime
}

// ---------------------------------------------------------------------------
// The scrub
// ---------------------------------------------------------------------------

/// The variables that hold the vendor IDs of the sessions that the owner made
/// for the adoption check of the M3 live test (#285). The scrub replaces
/// each ID with `ADOPTED-SESSION`, so that no output file and no fixture
/// holds them.
pub const SECRET_VARS: &[&str] = &[
    "AICHATROOMS_LIVE_ADOPT_CLAUDE_SESSION",
    "AICHATROOMS_LIVE_ADOPT_CODEX_SESSION",
];

/// The text that replaces a value of [`SECRET_VARS`].
pub const SECRET_MARK: &str = "ADOPTED-SESSION";

/// The variables that name a throwaway folder of an owner step (#293,
/// design-m4 13.3): the folder of the adopted sessions of the M3 live test.
/// The CLIs write the path of that folder into their output (the `cwd` of a
/// Claude `system/init`, the `cwd` of each thread of a Codex `thread/list`,
/// the project slug of Claude Code). The folder can be anywhere, also
/// outside the home folder and the temporary folder of the user, so the
/// scrub replaces it with [`WORK_MARK`].
pub const WORK_DIR_VARS: &[&str] = &["AICHATROOMS_LIVE_ADOPT_DIR"];

/// The text that replaces the path of a folder of [`WORK_DIR_VARS`]. In a
/// project slug (each character that is not a letter or a digit is `-`),
/// the replacement is `-WORK`.
pub const WORK_MARK: &str = "/WORK";

/// A vendor session ID of the owner step: 8 to 64 ASCII letters, digits and
/// `-` (the UUID form of both CLIs).
pub fn valid_session_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The value of a variable of [`SECRET_VARS`] (`value` is
/// `std::env::var_os(var)`): `None` when it is absent. The one rule for the
/// test and for the scrub: trim the white space at the two ends, then
/// refuse an empty value, a value that is not Unicode and a value that is
/// not a session ID (white space inside is not a session ID). The test reads
/// each value with this function before a process starts, so the scrub and
/// the leak check look for the same text that the run uses.
pub fn secret_of(var: &str, value: Option<&std::ffi::OsStr>) -> Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(text) = value.to_str() else {
        return Err(format!("{var} is not Unicode text"));
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{var} is set but empty; remove it or give a value"));
    }
    if !valid_session_id(text) {
        return Err(format!(
            "{var} is not a session ID (8 to 64 letters, digits and -, with no white space inside)"
        ));
    }
    Ok(Some(text.to_owned()))
}

/// The keys whose values the scrub removes: account facts (`account`,
/// `organization`) and the personal setup of the user in the `initialize`
/// reply and in `system/init` of Claude Code (the committed fixtures removed
/// them: "they hold facts of the account").
const REMOVED_KEYS: &[&str] = &[
    "account",
    "agents",
    "available_output_styles",
    "commands",
    "organization",
    "plugins",
    "skills",
    "slash_commands",
    "terminal_slash_commands",
];

/// The keys whose values hold the rate limit state of the account (#479):
/// `rate_limit_info` of a Claude Code `rate_limit_event`, and `rateLimits`,
/// `rateLimitsByLimitId` and `rateLimitResetCredits` of the Codex
/// `account/rateLimits/updated` notification and `account/rateLimits/read`
/// reply, and `rate_limits` of a Codex session file. Their window kinds, usage, reset times, overage and credit state
/// are facts of the account. [`neutral_account_state`] gives each value its
/// neutral form.
pub const ACCOUNT_STATE_KEYS: &[&str] = &[
    "rate_limit_info",
    "rateLimitResetCredits",
    "rateLimits",
    "rateLimitsByLimitId",
    "rate_limits",
];

/// The members of an [`ACCOUNT_STATE_KEYS`] value that keep their values:
/// the protocol state that the drivers read (`status`, `errorCode`), the
/// names of the vendor (`limitId`, `limitName`, `normalModelSlug`,
/// `resetType`, `title`, `description`), and `rateLimitReachedType`, also
/// in the snake case of a Codex session file.
const ACCOUNT_STATE_KEPT: &[&str] = &[
    "description",
    "errorCode",
    "limitId",
    "limitName",
    "limit_id",
    "limit_name",
    "normalModelSlug",
    "rateLimitReachedType",
    "rate_limit_reached_type",
    "resetType",
    "status",
    "title",
];

/// The members of an [`ACCOUNT_STATE_KEYS`] value whose keys are data, and
/// the neutral name of these keys: the window kinds of `unifiedWindows`, and
/// the scope IDs in each group of `usageScopes` (the key of the group stays).
/// The neutral keys are `<name>` for one key, else `<name-1>`, `<name-2>`
/// and so on, in the order of the keys.
const ACCOUNT_STATE_KEY_MAPS: &[(&str, usize, &str)] =
    &[("unifiedWindows", 1, "window"), ("usageScopes", 2, "scope")];

/// The neutral form of the value of an [`ACCOUNT_STATE_KEYS`] key (#479).
/// The shape and the type of each member stay. A member of
/// [`ACCOUNT_STATE_KEPT`] keeps its value. The keys of
/// [`ACCOUNT_STATE_KEY_MAPS`] get their neutral names. Each other value becomes:
/// - a number: `0` (a number that is 0 stays as it is);
/// - `true` or `false`: `false`;
/// - a list: an empty list;
/// - `null`: `null`;
/// - a text: `PLAN` for `planType`, `<window>` for `rateLimitType`,
///   `<overage>` for a key that starts with `overage`, `0` for `balance`,
///   and `<scrubbed>` for each other key.
///
/// The function is idempotent: a neutral value does not change.
pub fn neutral_account_state(key: &str, value: &serde_json::Value) -> serde_json::Value {
    neutral_member(key, value, None)
}

/// [`neutral_account_state`] for one member. `rename`: in a member of
/// [`ACCOUNT_STATE_KEY_MAPS`], the levels down to the keys that are data,
/// and their neutral name.
fn neutral_member(
    key: &str,
    value: &serde_json::Value,
    rename: Option<(usize, &str)>,
) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (index, (name, member)) in map.iter().enumerate() {
                match rename {
                    Some((1, neutral)) => {
                        let neutral = if map.len() == 1 {
                            format!("<{neutral}>")
                        } else {
                            format!("<{neutral}-{}>", index + 1)
                        };
                        out.insert(neutral, neutral_member(name, member, None));
                    }
                    Some((depth, neutral)) => {
                        out.insert(
                            name.clone(),
                            neutral_member(name, member, Some((depth.saturating_sub(1), neutral))),
                        );
                    }
                    None if ACCOUNT_STATE_KEPT.contains(&name.as_str()) => {
                        out.insert(name.clone(), member.clone());
                    }
                    None => {
                        let rename = ACCOUNT_STATE_KEY_MAPS
                            .iter()
                            .find(|(map_key, _, _)| map_key == name)
                            .map(|(_, depth, neutral)| (*depth, *neutral));
                        out.insert(name.clone(), neutral_member(name, member, rename));
                    }
                }
            }
            Value::Object(out)
        }
        Value::Array(_) => Value::Array(Vec::new()),
        Value::Bool(_) => Value::Bool(false),
        Value::Number(number) if number.as_f64() == Some(0.0) => value.clone(),
        Value::Number(_) => Value::from(0),
        Value::String(_) => Value::String(
            match key {
                "planType" | "plan_type" => "PLAN",
                "rateLimitType" => "<window>",
                "balance" => "0",
                _ if key.starts_with("overage") => "<overage>",
                _ => "<scrubbed>",
            }
            .to_owned(),
        ),
        Value::Null => Value::Null,
    }
}

/// The text with the value of each [`ACCOUNT_STATE_KEYS`] key (anywhere in
/// a JSON text) in its neutral form ([`neutral_account_state`]). A value
/// that is already neutral, or that is not JSON, stays as it is, and so does
/// the other text.
pub fn neutral_account_state_in(text: &str) -> String {
    replace_values(text, ACCOUNT_STATE_KEYS, |key, value| {
        let parsed = serde_json::from_str::<serde_json::Value>(value).ok()?;
        let neutral = neutral_account_state(key, &parsed);
        (neutral != parsed).then(|| neutral.to_string())
    })
}

/// Removes tokens and personal data from a text. The replacement texts are
/// those of the committed fixtures (`tests/fixtures/codex-0.158.0/README.md`):
/// `/HOME`, `EMAIL`, `HOST`, `PLAN`; and `USER` for the user name. The rate
/// limit state of the account gets its neutral form
/// ([`neutral_account_state`]).
pub struct Scrubber {
    home: Vec<String>,
    /// The home path with `-` for `/`, as in a project slug of Claude Code.
    home_dash: Vec<String>,
    host: Vec<String>,
    /// The user names, as whole words.
    users: Option<Regex>,
    url_token: Regex,
    hex_token: Regex,
    /// The temporary folder of the user (`/var/folders/<a>/<b>`, with or
    /// without `/T`). The two parts are an ID of the user.
    tmp: Regex,
    /// The same folder in a project slug of Claude Code
    /// (`-private-var-folders-<a>-<b>-T-`).
    tmp_dash: Regex,
    email: Regex,
    plan: Regex,
    ids: Regex,
    server_name: Regex,
    cf_ray: Regex,
    /// The values of [`SECRET_VARS`] (at least 8 characters each).
    secrets: Vec<String>,
    /// The paths of the folders of [`WORK_DIR_VARS`], the longest first.
    work: Vec<String>,
    /// The same paths in the form of a project slug of Claude Code.
    work_slug: Vec<String>,
}

/// A path in the form of a project slug of Claude Code: each character that
/// is not an ASCII letter or digit becomes `-`.
pub fn slug_of(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

impl Scrubber {
    /// The scrubber of this machine: the home directory, the host name and
    /// the user name. The first call runs `hostname` one time.
    pub fn get() -> &'static Self {
        static SCRUBBER: OnceLock<Scrubber> = OnceLock::new();
        SCRUBBER.get_or_init(|| {
            let mut home = Vec::new();
            let mut users = Vec::new();
            // The home folder, and on a system with a profile variable
            // (Windows) also the folder and the user name of the profile.
            let profile = ai_chatrooms::process::platform::PROFILE_VARIABLE;
            for var in std::iter::once("HOME").chain(profile) {
                let Some(value) = std::env::var_os(var).filter(|value| !value.is_empty()) else {
                    continue;
                };
                let path = PathBuf::from(&value);
                if let Ok(real) = ai_chatrooms::process::platform::canonicalize(&path) {
                    home.push(real.to_string_lossy().into_owned());
                }
                if let Some(last) = path.file_name() {
                    users.push(last.to_string_lossy().into_owned());
                }
                home.push(path.to_string_lossy().into_owned());
            }
            let user_vars = ["USER", "LOGNAME"].into_iter();
            for var in user_vars.chain(profile.map(|_| "USERNAME")) {
                if let Ok(name) = std::env::var(var) {
                    users.push(name);
                }
            }
            let mut host = Vec::new();
            // No API key of a live run reaches a helper process.
            if let Ok(output) = std::process::Command::new("hostname")
                .env_remove("ANTHROPIC_API_KEY")
                .env_remove("OPENAI_API_KEY")
                .stdin(std::process::Stdio::null())
                .output()
            {
                let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if let Some(short) = name.split('.').next() {
                    host.push(short.to_owned());
                }
                host.push(name);
            }
            // A value that `secret_of` refuses stops the test before a
            // process starts, so no output exists for it.
            let secrets = SECRET_VARS
                .iter()
                .filter_map(|var| {
                    secret_of(var, std::env::var_os(var).as_deref())
                        .ok()
                        .flatten()
                })
                .collect();
            let work = WORK_DIR_VARS
                .iter()
                .filter_map(std::env::var_os)
                .filter_map(|value| value.into_string().ok())
                .map(|value| value.trim().to_owned())
                .collect();
            Self::with(home, host, users)
                .with_secrets(secrets)
                .with_work_dirs(work)
        })
    }

    /// The scrubber, which also replaces each folder of `dirs` (and its real
    /// path, and the project slug of each) with [`WORK_MARK`]. Only an
    /// absolute path with at least two parts is kept: `/` or `/tmp` alone
    /// would replace a part of each path.
    pub fn with_work_dirs(mut self, dirs: Vec<String>) -> Self {
        let mut work: Vec<String> = Vec::new();
        for dir in dirs {
            let dir = dir.trim_end_matches('/').to_owned();
            let path = Path::new(&dir);
            let parts = path
                .components()
                .filter(|part| matches!(part, std::path::Component::Normal(_)))
                .count();
            // A path with `/` at its start also counts on a system where
            // it is not absolute (Windows): a CLI can print such a path.
            if !(path.is_absolute() || dir.starts_with('/')) || parts < 2 {
                continue;
            }
            if let Ok(real) = ai_chatrooms::process::platform::canonicalize(path) {
                work.push(real.to_string_lossy().into_owned());
            }
            work.push(dir);
        }
        work.sort_by_key(|path| std::cmp::Reverse(path.len()));
        work.dedup();
        let mut work_slug: Vec<String> = work.iter().map(|path| slug_of(path)).collect();
        work_slug.sort_by_key(|slug| std::cmp::Reverse(slug.len()));
        work_slug.dedup();
        self.work = work;
        self.work_slug = work_slug;
        self
    }

    /// A scrubber for these home directories, host names and user names.
    pub fn with(mut home: Vec<String>, mut host: Vec<String>, mut users: Vec<String>) -> Self {
        home.retain(|path| path.len() > 1);
        home.sort_by_key(|path| std::cmp::Reverse(path.len()));
        home.dedup();
        let mut home_dash: Vec<String> = home.iter().map(|path| path.replace('/', "-")).collect();
        home_dash.dedup();
        // A short name can be a part of a common word.
        host.retain(|name| name.len() >= 5);
        host.sort_by_key(|name| std::cmp::Reverse(name.len()));
        host.dedup();
        users.retain(|name| name.len() >= 3);
        users.sort_by_key(|name| std::cmp::Reverse(name.len()));
        users.dedup();
        let users = (!users.is_empty()).then(|| {
            let names: Vec<String> = users.iter().map(|name| regex::escape(name)).collect();
            // Case-insensitive. A letter next to the name makes another
            // word; `_`, a digit or a sign does not.
            Regex::new(&format!(r"(?i)(^|[^a-z])(?:{})([^a-z]|$)", names.join("|"))).unwrap()
        });
        Self {
            home,
            home_dash,
            host,
            users,
            // The bus URL is `http://127.0.0.1:<port>/mcp/<64 hex>`.
            url_token: Regex::new(r"/mcp/[0-9a-fA-F]{16,}").unwrap(),
            // A token is 64 hex characters. A longer run is also removed,
            // so that two tokens next to each other go too.
            hex_token: Regex::new(r"[0-9a-fA-F]{64,}").unwrap(),
            // Also a folder with one part after `folders`: the `projects`
            // entries of an untrusted Codex launch name each folder above
            // the working directory (the trust run of 15 December 2026).
            tmp: Regex::new(r#"(/private)?/var/folders/[^/\s"]+(/[^/\s"]+)?(/T\b)?"#).unwrap(),
            tmp_dash: Regex::new(r"(-private)?-var-folders-[A-Za-z0-9_-]*?-T-").unwrap(),
            email: Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")
                .unwrap(),
            plan: Regex::new(
                r#""(planType|plan_type|subscriptionType|subscription_type|rateLimitTier)"\s*:\s*"[^"]*""#,
            )
            .unwrap(),
            ids: Regex::new(
                r#""(chatgptAccountId|accountId|account_id|accountUuid|account_uuid|installationId|orgId|org_id|organizationId|organization_id|organizationUuid|organization_uuid|orgName|organizationName|organization_name|userId|user_id|userEmail)"\s*:\s*"[^"]*""#,
            )
            .unwrap(),
            server_name: Regex::new(r#""serverName"\s*:\s*"([^"]*)""#).unwrap(),
            cf_ray: Regex::new(r"(cf-ray|request[-_ ]id|x-request-id)(: |=)[^,\x22\s]+").unwrap(),
            secrets: Vec::new(),
            work: Vec::new(),
            work_slug: Vec::new(),
        }
    }

    /// The scrubber, which also replaces each text of `secrets` with
    /// [`SECRET_MARK`]. A text shorter than 8 characters is not kept: it can
    /// be a part of a common word.
    pub fn with_secrets(mut self, mut secrets: Vec<String>) -> Self {
        secrets.retain(|secret| secret.trim().len() >= 8);
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.dedup();
        self.secrets = secrets;
        self
    }

    /// The text with each token and each piece of personal data replaced,
    /// one line at a time (a line that is not JSON does not change the next
    /// line).
    pub fn scrub(&self, text: &str) -> String {
        text.split_inclusive('\n')
            .map(|line| match line.strip_suffix('\n') {
                Some(body) => format!("{}\n", self.scrub_line(body)),
                None => self.scrub_line(line),
            })
            .collect()
    }

    fn scrub_line(&self, line: &str) -> String {
        let mut line = personal_reply(line).unwrap_or_else(|| line.to_owned());
        for secret in &self.secrets {
            line = line.replace(secret.as_str(), SECRET_MARK);
        }
        let mut out = remove_values(&line, REMOVED_KEYS);
        out = neutral_account_state_in(&out);
        out = self
            .url_token
            .replace_all(&out, "/mcp/<token>")
            .into_owned();
        out = self.hex_token.replace_all(&out, "<token>").into_owned();
        // The throwaway folder first: it can be below the home folder.
        for dir in &self.work {
            out = out.replace(dir.as_str(), WORK_MARK);
        }
        for slug in &self.work_slug {
            out = out.replace(slug.as_str(), "-WORK");
        }
        for home in &self.home {
            out = out.replace(home.as_str(), "/HOME");
        }
        for dash in &self.home_dash {
            out = out.replace(dash.as_str(), "-HOME");
        }
        out = self.tmp.replace_all(&out, "/TMP").into_owned();
        out = self.tmp_dash.replace_all(&out, "-TMP-").into_owned();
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
        if let Some(users) = &self.users {
            // Two names with one character between them: the first match
            // takes that character, so replace again.
            for _ in 0..3 {
                let next = users.replace_all(&out, "${1}USER${2}").into_owned();
                if next == out {
                    break;
                }
                out = next;
            }
        }
        out
    }

    /// `true` when the text holds a bus URL with a token, or 64 hex
    /// characters (the form of a token).
    pub fn has_token(&self, text: &str) -> bool {
        self.url_token.is_match(text) || self.hex_token.is_match(text)
    }

    /// The kinds of data that a scrubbed text must not hold and still holds,
    /// from each line.
    pub fn leaks(&self, text: &str) -> Vec<&'static str> {
        let mut found = Vec::new();
        for line in text.lines() {
            for kind in self.leaks_in_line(line) {
                if !found.contains(&kind) {
                    found.push(kind);
                }
            }
        }
        found
    }

    fn leaks_in_line(&self, text: &str) -> Vec<&'static str> {
        let mut found = Vec::new();
        if personal_reply(text).is_some() {
            found.push("the configuration or the setup of the user");
        }
        if self
            .secrets
            .iter()
            .any(|secret| text.contains(secret.as_str()))
        {
            found.push("an adopted session ID");
        }
        if self.work.iter().any(|dir| text.contains(dir.as_str()))
            || self
                .work_slug
                .iter()
                .any(|slug| text.contains(slug.as_str()))
        {
            found.push("the throwaway folder of the owner step");
        }
        if self.has_token(text) {
            found.push("a bus token");
        }
        if self.email.is_match(text) {
            found.push("an e-mail address");
        }
        if self.home.iter().any(|home| text.contains(home.as_str()))
            || self
                .home_dash
                .iter()
                .any(|dash| text.contains(dash.as_str()))
        {
            found.push("the home directory");
        }
        if text.contains("/var/folders/") || text.contains("-var-folders-") {
            found.push("the temporary folder of the user");
        }
        if self.host.iter().any(|host| text.contains(host.as_str())) {
            found.push("the host name");
        }
        if self
            .users
            .as_ref()
            .is_some_and(|users| users.is_match(text))
        {
            found.push("the user name");
        }
        if REMOVED_KEYS
            .iter()
            .any(|key| remove_values(text, &[key]) != text)
        {
            found.push("account facts or the setup of the user");
        }
        if neutral_account_state_in(text) != text {
            found.push("the rate limit state of the account");
        }
        found
    }
}

/// A JSON line that is a whole reply with the configuration or the setup of
/// the user, with that part replaced, as the committed fixtures do
/// (`docs/drivers.md`, "Never log"):
/// - the Codex `config/read` reply (`result.config`): the `result` becomes
///   `"REMOVED (config/read)"`;
/// - the Claude `initialize` reply (`response.response` with `account`,
///   `commands`, `agents` or `available_output_styles`): that object becomes
///   `"REMOVED (initialize)"`.
///
/// `None` for each other line.
fn personal_reply(line: &str) -> Option<String> {
    if !line.contains("\"config\"") && !line.contains("\"response\"") {
        return None;
    }
    let mut value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    if value
        .get("result")
        .and_then(|result| result.get("config"))
        .is_some()
    {
        value["result"] = serde_json::json!("REMOVED (config/read)");
        return Some(value.to_string());
    }
    let inner = value
        .get("response")
        .and_then(|response| response.get("response"))?;
    if ["account", "commands", "agents", "available_output_styles"]
        .iter()
        .any(|key| inner.get(key).is_some())
    {
        value["response"]["response"] = serde_json::json!("REMOVED (initialize)");
        return Some(value.to_string());
    }
    None
}

/// The index after the JSON value that starts at `start` (an object, an
/// array, a string, or a plain value).
fn value_end(bytes: &[u8], start: usize) -> usize {
    let skip_string = |mut i: usize| {
        i += 1;
        while i < bytes.len() && bytes[i] != b'"' {
            if bytes[i] == b'\\' {
                i += 1;
            }
            i += 1;
        }
        (i + 1).min(bytes.len())
    };
    match bytes.get(start) {
        Some(b'{' | b'[') => {
            let mut depth = 0usize;
            let mut i = start;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => {
                        i = skip_string(i);
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return i + 1;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            bytes.len()
        }
        Some(b'"') => skip_string(start),
        _ => {
            let mut i = start;
            while i < bytes.len() && !matches!(bytes[i], b',' | b'}' | b']') {
                i += 1;
            }
            i
        }
    }
}

/// Replaces the value of each key of `keys` (anywhere in a JSON text) with
/// `"REMOVED"`, or `"REMOVED (<n> items)"` for a list. A value that is
/// already a `"REMOVED..."` text stays. The other text, and the order of the
/// keys, stay as they are.
fn remove_values(text: &str, keys: &[&str]) -> String {
    replace_values(text, keys, |_, value| {
        if value.starts_with("\"REMOVED") {
            return None;
        }
        Some(match serde_json::from_str::<serde_json::Value>(value) {
            Ok(serde_json::Value::Array(items)) => format!("\"REMOVED ({} items)\"", items.len()),
            _ => "\"REMOVED\"".to_owned(),
        })
    })
}

/// Replaces the value of each key of `keys` (anywhere in a JSON text) with
/// the text that `replace` gives for the key and the text of the value. A
/// value for which `replace` gives `None` stays. The other text, and the
/// order of the keys, stay as they are.
fn replace_values(
    text: &str,
    keys: &[&str],
    replace: impl Fn(&str, &str) -> Option<String>,
) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut last) = (0usize, 0usize);
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let start = i;
        i = value_end(bytes, i);
        let end = i.saturating_sub(1).max(start + 1).min(text.len());
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let key = text.get(start + 1..end).unwrap_or("");
        if j >= bytes.len() || bytes[j] != b':' || !keys.contains(&key) {
            continue;
        }
        let mut k = j + 1;
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        let stop = value_end(bytes, k);
        let Some(replacement) = replace(key, &text[k..stop]) else {
            i = stop;
            continue;
        };
        out.push_str(&text[last..k]);
        out.push_str(&replacement);
        last = stop;
        i = stop;
    }
    out.push_str(&text[last..]);
    out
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
    wrapper(dir, provider, real, false)
}

/// [`recording_cli`] that also copies the stdin of a long-lived agent
/// process to `<dir>/<provider>-<pid>.stdin.jsonl` (issue #285: the launch
/// settings and the control requests that the driver sent, for example the
/// model of `set_model` and the parameters of a Codex `turn/start`). The
/// copy runs in a `tee` in the process group of the CLI, as the stdout
/// copy does. The raw stdin holds the bus URL of a Codex thread: it stays
/// in `dir`.
pub fn recording_cli_with_stdin(dir: &Path, provider: &str, real: &Path) -> PathBuf {
    wrapper(dir, provider, real, true)
}

fn wrapper(dir: &Path, provider: &str, real: &Path, stdin: bool) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    ai_chatrooms::process::platform::set_mode(dir, 0o700).unwrap();
    let script = dir.join(format!("record-{provider}"));
    let prefix = dir.join(provider);
    let stdin_copy = if stdin {
        format!(
            "exec < <(exec /usr/bin/tee -a {}-\"$$\".stdin.jsonl)\n    ",
            quote(&prefix)
        )
    } else {
        String::new()
    };
    let text = format!(
        // `bash -p`: no `BASH_ENV` file and no imported shell function
        // (review of PR #615, verify round 2, P3-3; `live_common::recorder`).
        "#!/bin/bash -p\n\
         case \" $* \" in\n  \
           *\" stream-json \"*|*\" app-server \"*)\n    \
             printf '%s\\0' \"$@\" > {prefix}-\"$$\".argv\n    \
             exec > >(exec /usr/bin/tee -a {prefix}-\"$$\".stdout.jsonl)\n    \
             {stdin_copy};;\n\
         esac\n\
         exec {real} \"$@\"\n",
        prefix = quote(&prefix),
        real = quote(real),
    );
    std::fs::write(&script, text).unwrap();
    ai_chatrooms::process::platform::set_mode(&script, 0o700).unwrap();
    script
}

/// One recorded process: its arguments and its stdout lines (raw).
#[derive(Debug, Clone)]
pub struct Recording {
    pub provider: String,
    pub pid: u32,
    pub argv: Vec<String>,
    pub lines: Vec<String>,
    /// The stdin lines, for a wrapper of [`recording_cli_with_stdin`].
    pub stdin: Vec<String>,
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
        let read_lines = |suffix: &str| -> Vec<String> {
            std::fs::read_to_string(dir.join(format!("{stem}.{suffix}")))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        };
        out.push(Recording {
            provider: provider.to_owned(),
            pid,
            argv,
            lines: read_lines("stdout.jsonl"),
            stdin: read_lines("stdin.jsonl"),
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
    /// The count of recorded Claude processes.
    pub claude_processes: usize,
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
        let mut copies = vec![
            (format!("{base}.stdout.jsonl"), text),
            (format!("{base}.argv.txt"), argv_text),
        ];
        if !recording.stdin.is_empty() {
            let stdin_text: String = recording
                .stdin
                .iter()
                .map(|line| format!("{}\n", scrubber.scrub(line)))
                .collect();
            copies.push((format!("{base}.stdin.jsonl"), stdin_text));
        }
        for (name, body) in copies {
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
    summary.claude_processes = counts.get("claude").copied().unwrap_or(0);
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
            &format!(
                "each of the {} recorded Claude processes has --strict-mcp-config and no --bare; \
                 no argument holds a bus token",
                summary.claude_processes
            ),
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
