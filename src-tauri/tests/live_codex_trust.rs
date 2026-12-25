//! The live check of the trust keys of Codex (issue #370; `docs/windows.md`,
//! "Codex and the trust of a folder"; the review of PR #446, P1-3).
//!
//! The rule: for a repository that the user did not trust in the app, Codex
//! loads no project layer and no `AGENTS.md` of the repository, also when
//! the user's own `config.toml` trusts the folder. Codex compares the keys
//! of `projects` as text, and on Windows a folder has more than one
//! spelling. This test gives Codex a user entry in each spelling and checks
//! that the `projects` table of the driver (`thread_start_params`) wins.
//!
//! It runs the real `codex app-server`, so it runs only with
//! `AICHATROOMS_LIVE_TESTS=1`. It makes no turn and uses no login: each
//! Codex process gets a new, empty `CODEX_HOME` in a temporary folder, and
//! the test sends only `initialize` and `thread/start`. It does not read or
//! write `~/.codex`.
//!
//! ```sh
//! AICHATROOMS_LIVE_TESTS=1 pnpm --dir <worktree> test:rust --test live_codex_trust -- --nocapture
//! ```

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use ai_chatrooms::drivers::codex::protocol::{McpIsolation, thread_start_params};
use ai_chatrooms::drivers::{BusUrl, LaunchConfig};
use ai_chatrooms::model::{LaunchEnv, PermissionPreset, RepoTrust};
use ai_chatrooms::process::platform;
use serde_json::{Value, json};

/// The variable that turns the live tests on.
const LIVE_VAR: &str = "AICHATROOMS_LIVE_TESTS";

/// The model that only the project layer of the test repository sets.
const MARKER: &str = "project-layer-marker";

/// The longest wait for one response of Codex.
const RESPONSE_LIMIT: Duration = Duration::from_secs(60);

/// The first `codex` on the `PATH`, in a form that the app can start.
fn find_codex() -> Option<PathBuf> {
    let names = platform::executable_names("codex");
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| platform::is_executable_file(candidate))
}

/// One `codex app-server` process with its own `CODEX_HOME`.
struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    next_id: u64,
}

impl Server {
    fn start(codex: &Path, home: &Path, cwd: &Path) -> Self {
        let (program, first) = platform::test_program_command(codex);
        let mut command = Command::new(program);
        command
            .args(first)
            .arg("app-server")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // No key and no setting of the user reaches the process: only the
        // new home.
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy().to_ascii_uppercase();
            if text.contains("API_KEY") || text.starts_with("OPENAI") || text.starts_with("CODEX") {
                command.env_remove(&name);
            }
        }
        command.env("CODEX_HOME", home);
        let mut child = command.spawn().expect("codex app-server starts");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout is a pipe");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            next_id: 0,
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        writeln!(stdin, "{message}").expect("a write to codex");
        stdin.flush().expect("a flush to codex");
    }

    /// Sends a request and returns its result. Panics on an error response
    /// and at the time limit.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "id": id, "method": method, "params": params }));
        loop {
            let line = self
                .lines
                .recv_timeout(RESPONSE_LIMIT)
                .unwrap_or_else(|_| panic!("no response to {method} in time"));
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message["id"] != json!(id) {
                continue;
            }
            if let Some(result) = message.get("result") {
                return result.clone();
            }
            // Only the code and the message: an error has no secret.
            panic!("{method} failed: {}", message["error"]["message"]);
        }
    }

    fn initialize(&mut self) {
        self.request(
            "initialize",
            json!({
                "clientInfo": { "name": "aichatrooms-test", "title": "test", "version": "0.0.1" },
                "capabilities": { "experimentalApi": true },
            }),
        );
        self.send(&json!({ "method": "initialized" }));
    }

    /// Starts a thread in `cwd` with the thread `config`, and tells what of
    /// the repository Codex loaded: the project layer (the model of
    /// [`MARKER`]) and the instruction files.
    fn loaded(&mut self, cwd: &Path, config: Value) -> Loaded {
        let result = self.request(
            "thread/start",
            json!({
                "cwd": cwd,
                "approvalPolicy": "on-request",
                "sandbox": "read-only",
                "config": config,
            }),
        );
        let sources = result["instructionSources"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Loaded {
            layer: result["model"] == json!(MARKER),
            instructions: sources.iter().any(|source| {
                source
                    .as_str()
                    .is_some_and(|text| text.to_ascii_lowercase().contains("agents.md"))
            }),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The server ends at the end of its input. A kill is the fallback.
        drop(self.stdin.take());
        for _ in 0..50 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What Codex loaded from the test repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Loaded {
    layer: bool,
    instructions: bool,
}

const NOTHING: Loaded = Loaded {
    layer: false,
    instructions: false,
};

#[test]
fn an_untrusted_repository_loads_nothing_for_each_spelling_of_a_user_entry() {
    // Upper-case and lower-case letters, so that each spelling differs.
    check_each_spelling("RepoMixedCase");
}

/// Issue #450: a folder name with upper-case letters that are not ASCII.
/// The source of codex-cli 0.180.0 folds only ASCII letters. The table of
/// the driver has the ASCII lower-case form and the lower-case forms of
/// Unicode, so it must win for each fold. A letter whose fold is not
/// certain (`platform::uncertain_spelling_letter`) is refused by the driver
/// and is not in this test.
#[test]
fn an_untrusted_repository_with_letters_that_are_not_ascii_loads_nothing() {
    let name = "RepoÄrgerÖlÜber";
    assert_eq!(platform::uncertain_spelling_letter(name), None);
    check_each_spelling(name);
}

/// Gives Codex a user entry that trusts the repository `name` in each
/// spelling, and checks that the table of the driver wins.
fn check_each_spelling(name: &str) {
    if std::env::var(LIVE_VAR).as_deref() != Ok("1") {
        eprintln!("skipped: set {LIVE_VAR}=1 to run the real codex (no turn, no login)");
        return;
    }
    let codex = find_codex().expect("codex is on the PATH");
    let dir = tempfile::tempdir().unwrap();
    let root = platform::canonicalize(dir.path()).unwrap();
    let repo = root.join(name);
    std::fs::create_dir_all(repo.join(".codex")).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(
        repo.join(".codex").join("config.toml"),
        format!("model = \"{MARKER}\"\n"),
    )
    .unwrap();
    std::fs::write(repo.join("AGENTS.md"), "marker\n").unwrap();

    // The table of the driver for a repository that is not trusted.
    let cfg = LaunchConfig {
        launch_env: LaunchEnv::Native,
        cwd: repo.clone(),
        model: None,
        effort: None,
        instructions: "test".to_owned(),
        bus_url: BusUrl::new("http://127.0.0.1:1/mcp/token".to_owned()),
        permission_preset: PermissionPreset::Ask,
        repo_trust: RepoTrust::NotTrusted,
    };
    let params = thread_start_params(&cfg, &McpIsolation::default()).unwrap();
    let projects = params["config"]["projects"].clone();
    assert!(projects.is_object(), "{projects}");

    // The spellings of the entry of the user. Codex itself writes the
    // lower-case form on Windows.
    let given = repo.to_str().unwrap().to_owned();
    let mut spellings = vec![
        ("as given", given.clone()),
        ("lower case", given.to_ascii_lowercase()),
        ("upper case", given.to_ascii_uppercase()),
        ("Unicode lower case", given.to_lowercase()),
        ("Unicode upper case", given.to_uppercase()),
    ];
    for other in platform::other_spellings(&given) {
        spellings.push(("other spelling", other.clone()));
        spellings.push(("other spelling, upper case", other.to_ascii_uppercase()));
        spellings.push(("other spelling, Unicode upper case", other.to_uppercase()));
    }
    let mut seen = Vec::new();
    spellings.retain(|(_, key)| {
        let new = !seen.contains(key);
        seen.push(key.clone());
        new
    });

    let mut control_loaded = 0;
    let mut failures = Vec::new();
    for (index, (label, key)) in spellings.iter().enumerate() {
        assert!(!key.contains('\''), "the key goes into a TOML literal");
        let home = root.join(format!("home-{index}"));
        std::fs::create_dir(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!("[projects.'{key}']\ntrust_level = \"trusted\"\n"),
        )
        .unwrap();
        let mut server = Server::start(&codex, &home, &root);
        server.initialize();
        // The control: with no table of the driver, the entry of the user
        // can load the repository. Else the case proves nothing.
        let control = server.loaded(&repo, json!({}));
        let with_driver = server.loaded(&repo, json!({ "projects": projects.clone() }));
        eprintln!("{label}: control {control:?}, with the driver table {with_driver:?}");
        if control != NOTHING {
            control_loaded += 1;
        }
        if with_driver != NOTHING {
            failures.push(format!("{label}: {with_driver:?}"));
        }
    }
    assert!(
        control_loaded > 0,
        "no entry of the user loaded the repository: the test proves nothing"
    );
    assert!(
        failures.is_empty(),
        "the table of the driver did not win: {failures:?}"
    );
}
