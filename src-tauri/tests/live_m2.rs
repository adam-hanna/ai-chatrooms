//! The live M2 scenario and the live checks that wait on it (issue #230;
//! PRD 13, M2 "done when"; `docs/design-m2.md`, section 12.2).
//!
//! The tests run only when `AICHATROOMS_LIVE_TESTS=1`, with both CLIs logged
//! in on the subscription, one test at a time (`--test-threads=1`). Without
//! the variable, each test prints "skipped" and starts no process. The model
//! of each provider comes from `AICHATROOMS_LIVE_MODEL_CLAUDE` and
//! `AICHATROOMS_LIVE_MODEL_CODEX` (model names never go in the source): use
//! the cheapest model of each provider. Each agent uses the effort `low`.
//!
//! 1. `m2_1_two_rooms_with_real_agents`: the steps 1 to 4 of section 12.1 with
//!    real agents. Room A: a Claude moderator, one more Claude agent and three
//!    Codex agents, worktrees on. Room B: one Claude agent and two Codex
//!    agents, worktrees off. Depth cap 3 and a room turn budget of 25 in each
//!    room. The two rooms run at the same time. The moderator routes an
//!    unaddressed message, the depth cap stops a reply loop (and Continue
//!    starts it again until the cap stops it again), and a late joiner gets
//!    its catch-up and answers when the human addresses it. The test also
//!    records each Codex and Claude turn error text and each rate-limit hold
//!    (#206). **M5:** retired. Step 2 tests the M2 route of an agent
//!    moderator, which M5 removed (issue 4.1 of M5). The test thus fails at
//!    once, before any process (`m2_1_runs_on_m5`). The live test of the gate
//!    with real moderators is `live_m5` (issue 6.1 of M5, #397).
//! 2. `m2_2_claude_queued_input_at_an_exit_and_recordings`: one Claude agent
//!    through the driver. An input that is `queued` and not `started` when the
//!    process is killed: does `--resume` replay it (#204, P3-2)? Also the
//!    output of the CLI after a `result` while a background task runs, and the
//!    key order of a long `result` line (#182, item 4).
//!
//! The run stops at 40 real turns in total (`record::TURN_CAP`), and each
//! room pauses at its budget of 25 delivery turns. Expected: 25 to 35 turns.
//! Each test prints its count of turns.
//!
//! Each CLI runs behind a wrapper that records its arguments and its stdout
//! in the temporary directory of the test (`record::recording_cli`). At the
//! end, the test writes scrubbed copies (no token, no personal data) and the
//! result lines to the output folder (`record::out_dir`): `results.md`,
//! `records/` and `core.log`. `results.md` names each output kind that no
//! committed fixture has: copy those lines to a fixture.
//!
//! Each test checks at the end that no process that it started is left, that
//! the settings files of the CLIs did not change, that each Claude process
//! had `--strict-mcp-config` and no `--bare`, and that no argument of a
//! process and no line of the core log holds a bus token. The test code never
//! opens a file in `~/.claude`, `~/.claude.json` or `~/.codex`. The Codex
//! driver trusts the working directory in the thread `config` only, so Codex
//! does not write `~/.codex/config.toml` (#194).

mod live_common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_chatrooms::cli_env::{Probe, ProviderOptions};
use ai_chatrooms::commands::{
    add_member_with, continue_message_with, create_room_with, get_room_with, post_message_with,
    read_messages_with, read_room_events_with, set_room_state_with,
};
use ai_chatrooms::drivers::{
    CredentialState, DriverEvent, DriverFactory, StopReason, claude, codex,
};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    ActivityKind, CatchUp, CatchUpKind, DecisionAction, DeliveryState, Effort, HoldReason,
    MemberId, MemberState, MessageDraft, MessageView, NewAgent, NewMember, NewRoom, ProviderId,
    ProviderInstall, RoomAction, RoomEventKind, RoomId, RoomSettings, RoomState, RoutingState,
    TurnState, TurnTrigger, UnixMillis,
};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::{ProcessIdentity, ProcessManager, Signal};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::store::TurnRow;
use live_common::record::{
    RecordSummary, TURN_CAP, check_turn_cap, finish_log, key_offsets, leaks_in_output,
    one_at_a_time, recorded_raw, recording_cli, result, result_block, result_heading,
    save_recordings, set_turns, start_log, turns_spent, version_number,
};
use live_common::{
    EVENT_LIMIT, Rig, STATE_FILES, SettingsFiles, Sink, TURN_LIMIT, input, is_turn_end, key_order,
    live, model_var, probe_env, real_cli, resumed, started, stop_of, text_of, turn, until,
    wait_gone, work_dir,
};

const CLAUDE: &str = claude::factory::PROVIDER_ID;
const CODEX: &str = "codex";

/// The longest wait for one step of the scenario.
const STEP_LIMIT: Duration = Duration::from_secs(600);

/// The time between two checks of a wait.
const POLL: Duration = Duration::from_millis(500);

/// The longest time of the whole scenario test.
const RUN_LIMIT: Duration = Duration::from_secs(45 * 60);

/// The longest hold of a member for a rate limit before the test stops.
const HOLD_LIMIT: Duration = Duration::from_secs(120);

fn unix_millis() -> UnixMillis {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as UnixMillis)
}

/// The guardrails of both rooms (#230): depth cap 3, a budget of 25 delivery
/// turns.
const DEPTH_CAP: u32 = 3;
const ROOM_TURN_BUDGET: u32 = 25;

const ROOM_A: &str = "room-a";
const ROOM_B: &str = "room-b";
const LEAD: &str = "lead";
const W1: &str = "w1";
const PING: &str = "ping";
const PONG: &str = "pong";
const LATE: &str = "late";
/// The catch-up of the late joiner.
const CATCH_UP_COUNT: u32 = 5;

const LEAD_PROMPT: &str = "You are lead, the moderator of this room. You do no work yourself. \
When a message needs routing, call the route tool one time to give it to the one worker that \
fits it best: w1 owns the file hello.py and each question about Python; w2, w3 and w4 own the \
other work. Do not call send for a message that needs routing, and send no other message.";

const WORKER_PROMPT: &str = "Do not edit or create any file. When you get a task, send one \
answer of one short sentence to human with the send tool, then end your turn. Send no other \
message, and do not reply to a message that is not a task for you.";

const PING_PROMPT: &str = "You are ping. Each time you get a message, send exactly one message to \
pong with the send tool. Its body is the word ping and a number: one more than the highest \
number in the message that you got (1 if it has no number). Never send a message to human, and \
never end the exchange yourself.";

const PONG_PROMPT: &str = "You are pong. Each time you get a message, send exactly one message to \
ping with the send tool. Its body is the word pong and a number: one more than the highest \
number in the message that you got (1 if it has no number). Never send a message to human, and \
never end the exchange yourself.";

const UNADDRESSED: &str =
    "Who can tell me what the function hello() in hello.py returns? Answer in one sentence.";
const LOOP_START: &str = "Start the exchange: send ping 1 to pong.";
const LATE_TASK: &str = "late: in one sentence, what does this room work on?";

/// The model of a provider from its variable. The M2 live test needs it: it
/// runs on the cheapest model (#230), and a model name never goes in the
/// source.
fn model_of(provider: &str) -> String {
    let var = model_var(provider);
    std::env::var(&var)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            panic!("set {var} to the cheapest model of {provider} (issue #230 names the models)")
        })
}

fn agent(name: &str, provider: &str, prompt: &str, moderator: bool, worktree: bool) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(provider),
        model: Some(model_of(provider)),
        effort: Some(Effort::Low),
        prompt: prompt.to_owned(),
        is_moderator: moderator,
        worktree,
        permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    }
}

fn room_settings() -> RoomSettings {
    RoomSettings {
        depth_cap: Some(DEPTH_CAP),
        turn_budget: Some(ROOM_TURN_BUDGET),
        ..RoomSettings::default()
    }
}

// ---------------------------------------------------------------------------
// Guards: no process and no raw record outlives a failed test
// ---------------------------------------------------------------------------

/// Stops each child of the core and kills each process of the test that is
/// still alive, when the test fails. After a good end, nothing is left, and
/// the drop does nothing.
struct CoreGuard {
    manager: Arc<ProcessManager>,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
}

impl Drop for CoreGuard {
    fn drop(&mut self) {
        if !self.manager.live_children().is_empty() {
            self.manager.stop_all_blocking(Duration::from_secs(3));
        }
        let seen = self
            .seen
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default();
        for identity in &seen {
            if platform::check(identity) == IdentityCheck::Same {
                platform::signal(identity, Signal::Kill);
            }
        }
    }
}

/// Writes the scrubbed recordings and the scrubbed core log to the output
/// folder, also when the test fails (a failed run is often the one with a
/// new CLI output, for example a rate limit). Declare it after the temporary
/// directories that hold the raw records and the raw log, so that it drops
/// first.
struct RecordGuard {
    test: &'static str,
    /// A label and a folder of raw records.
    dirs: Vec<(String, PathBuf)>,
    /// The raw log of the core, in a temporary directory.
    log: PathBuf,
    /// The version number of each provider.
    versions: BTreeMap<String, String>,
    done: bool,
}

/// What the end of a test found in the recordings and the core log.
struct Saved {
    /// The lines of the raw core log with a bus token.
    log_token_lines: Vec<usize>,
}

impl RecordGuard {
    /// Starts the raw core log of the test in `log_dir` (a temporary
    /// directory).
    fn new(test: &'static str, log_dir: &Path) -> Self {
        let log = log_dir.join("core.log");
        start_log(&log);
        Self {
            test,
            dirs: Vec::new(),
            log,
            versions: BTreeMap::new(),
            done: false,
        }
    }

    fn save(&self) -> (Vec<RecordSummary>, Vec<usize>) {
        let summaries = self
            .dirs
            .iter()
            .map(|(label, dir)| {
                save_recordings(&format!("{}/{label}", self.test), dir, &self.versions)
            })
            .collect();
        (summaries, finish_log(self.test, &self.log))
    }

    /// Saves the recordings and the log. Fails on a broken launch rule, and
    /// when no Claude process was recorded (the check would then be empty).
    fn finish(mut self) -> Saved {
        self.done = true;
        let (summaries, log_token_lines) = self.save();
        let claude: usize = summaries
            .iter()
            .map(|summary| summary.claude_processes)
            .sum();
        let faults: Vec<String> = summaries
            .into_iter()
            .flat_map(|summary| summary.argv_faults)
            .collect();
        assert!(faults.is_empty(), "launch arguments: {faults:?}");
        assert!(claude > 0, "no Claude process was recorded");
        Saved { log_token_lines }
    }
}

impl Drop for RecordGuard {
    fn drop(&mut self) {
        if !self.done {
            println!(
                "LIVE {}: the test failed; the recordings are saved",
                self.test
            );
            let _ = self.save();
            let leaks = leaks_in_output();
            if !leaks.is_empty() {
                println!(
                    "LIVE {}: the output folder holds data to remove: {leaks:?}",
                    self.test
                );
                result(
                    &format!("{} output folder", self.test),
                    &format!("LEAKS: {leaks:?}"),
                );
            }
        }
    }
}

/// The version number of each provider of the status list.
fn versions_of(statuses: &[ai_chatrooms::model::ProviderStatus]) -> BTreeMap<String, String> {
    statuses
        .iter()
        .filter(|status| status.id.as_str() != live_common::moderator::LIVE_MODERATOR)
        .filter_map(|status| match &status.install {
            ProviderInstall::Installed { version, .. } => {
                Some((status.id.as_str().to_owned(), version_number(version)))
            }
            _ => None,
        })
        .collect()
}

/// The checks at the end of each test that are not about the agents: no
/// token in the core log, the settings files did not change, and the state
/// files (reported only).
fn end_checks(test: &str, saved: &Saved, settings: &SettingsFiles, state: &SettingsFiles) {
    let lines = saved.log_token_lines.clone();
    result(
        &format!("{test} core log"),
        &if lines.is_empty() {
            "no line holds a bus token".to_owned()
        } else {
            format!("lines with a bus token: {lines:?}")
        },
    );
    assert!(
        lines.is_empty(),
        "the core log holds a bus token at the lines {lines:?}"
    );
    let leaks = leaks_in_output();
    result(
        &format!("{test} output folder"),
        &if leaks.is_empty() {
            "the scrub check found no token, e-mail, home path, host name, user name or account \
             fact in any file"
                .to_owned()
        } else {
            format!("LEAKS: {leaks:?}")
        },
    );
    assert!(
        leaks.is_empty(),
        "the output folder holds data to remove: {leaks:?}"
    );
    settings.assert_same();
    result(
        &format!("{test} settings files"),
        "~/.codex/config.toml, ~/.claude/settings.json and ~/.claude/settings.local.json have the \
         same size and modification time",
    );
    let changed = state.changed();
    result(
        &format!("{test} state files of the CLIs (not a failure)"),
        &if changed.is_empty() {
            format!("{STATE_FILES:?} did not change")
        } else {
            format!(
                "{changed:?} changed: the CLI writes its own state there at each start; the test \
                 code never opens it"
            )
        },
    );
}

// ---------------------------------------------------------------------------
// The helpers of the output, with no live CLI (CI runs this test)
// ---------------------------------------------------------------------------

/// The scrub, the line kinds and the key offsets work on the committed
/// fixtures. This test starts no process and needs no CLI.
#[test]
fn m2_0_the_record_helpers_scrub_and_sort_with_no_process() {
    use live_common::record::{Scrubber, is_limit_kind, known_kinds, line_kind};

    // Fake data only: the user "someone" on the host "someones-laptop".
    let token = "ab".repeat(32);
    let scrubber = Scrubber::with(
        vec!["/Users/someone".to_owned()],
        vec!["someones-laptop".to_owned()],
        vec!["someone".to_owned(), "someone".to_owned(), "ab".to_owned()],
    );
    let raw = format!(
        r#"{{"url":"http://127.0.0.1:4000/mcp/{token}","cwd":"/Users/someone/x","email":"a.b@example.com","planType":"example-plan","accountId":"acc-1","serverName":"someones-laptop","note":"on someones-laptop","bare":"{token}","d":"cf-ray: 9abc-XYZ, more"}}"#
    );
    assert_eq!(
        scrubber.leaks(&raw),
        [
            "a bus token",
            "an e-mail address",
            "the home directory",
            "the host name",
            "the user name"
        ]
    );
    let clean = scrubber.scrub(&raw);
    assert_eq!(scrubber.leaks(&clean), Vec::<&str>::new(), "{clean}");
    assert_eq!(
        clean,
        r#"{"url":"http://127.0.0.1:4000/mcp/<token>","cwd":"/HOME/x","email":"EMAIL","planType":"PLAN","accountId":"REMOVED","serverName":"HOST","note":"on HOST","bare":"<token>","d":"cf-ray: SCRUBBED, more"}"#
    );
    // Each probe of the review of PR #266: the input, then the scrubbed
    // text. Each input leaks; no output leaks.
    let probes = [
        (
            "-rw-r--r--  1 someone  staff  33 Dec 10 13:11 hello.py".to_owned(),
            "-rw-r--r--  1 USER  staff  33 Dec 10 13:11 hello.py".to_owned(),
        ),
        (
            "/HOME/.claude/projects/-Users-someone-apps-x/1.jsonl".to_owned(),
            "/HOME/.claude/projects/-HOME-apps-x/1.jsonl".to_owned(),
        ),
        (
            r#"{"organization":{"uuid":"u-1","name":"Acme Corp"},"account":{"email":"x@y.com","organization":"Acme"},"n":1}"#.to_owned(),
            r#"{"organization":"REMOVED","account":"REMOVED","n":1}"#.to_owned(),
        ),
        (
            r#"{"type":"system","subtype":"init","slash_commands":["a","b"],"skills":[],"plugins":[{"name":"p","path":"/x/p"}],"agents": ["x"],"model":"m"}"#.to_owned(),
            r#"{"type":"system","subtype":"init","slash_commands":"REMOVED (2 items)","skills":"REMOVED (0 items)","plugins":"REMOVED (1 items)","agents": "REMOVED (1 items)","model":"m"}"#.to_owned(),
        ),
        (
            r#"{"response":{"commands":[{"name":"c","description":"d, e"}],"models":[]}}"#.to_owned(),
            r#"{"response":{"commands":"REMOVED (1 items)","models":[]}}"#.to_owned(),
        ),
        (
            format!("two tokens {token}.{token} and {token}{token}"),
            "two tokens <token>.<token> and <token>".to_owned(),
        ),
    ];
    for (input, expected) in &probes {
        assert!(!scrubber.leaks(input).is_empty(), "{input}");
        let output = scrubber.scrub(input);
        assert_eq!(&output, expected);
        assert_eq!(scrubber.leaks(&output), Vec::<&str>::new(), "{output}");
    }
    // The probes of round 2: the whole `config/read` result and the whole
    // `initialize` reply go; the user name in other cases and forms goes.
    let config_read = r#"{"id":4,"result":{"config":{"mcp_servers":{"gh":{"command":"gh-mcp","env":{"GITHUB_TOKEN":"ghp_FAKEFAKEFAKE"}},"api":{"url":"https://x.invalid","bearer_token":"FAKE-BEARER"}},"projects":{"/work/secret-project":{"trust_level":"trusted"}}},"origins":{},"layers":[]}}"#;
    let initialize = r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"commands":[],"available_output_styles":["mine"],"models":[]}}}"#;
    for (input, expected) in [
        (config_read, r#"{"id":4,"result":"REMOVED (config/read)"}"#),
        (
            initialize,
            r#"{"response":{"request_id":"r1","response":"REMOVED (initialize)","subtype":"success"},"type":"control_response"}"#,
        ),
        (
            r#"{"terminal_slash_commands":["mine"],"x":"Someone SOMEONE someone_backup someone2 someone-someone"}"#,
            r#"{"terminal_slash_commands":"REMOVED (1 items)","x":"USER USER USER_backup USER2 USER-USER"}"#,
        ),
    ] {
        assert!(!scrubber.leaks(input).is_empty(), "{input}");
        assert_eq!(scrubber.scrub(input), expected);
        assert_eq!(scrubber.leaks(expected), Vec::<&str>::new(), "{expected}");
    }
    // A line that is not JSON does not hide the next line.
    let two = "can't \"parse\n{\"account\":{\"name\":\"Acme\"}}\n";
    assert_eq!(
        scrubber.leaks(two),
        ["account facts or the setup of the user"]
    );
    assert_eq!(
        scrubber.scrub(two),
        "can't \"parse\n{\"account\":\"REMOVED\"}\n"
    );
    // A key in a text value stays; a word that holds a user name stays.
    let quoted = r#"{"text":"the key \"agents\": is text","w":"someones and absent"}"#;
    assert_eq!(scrubber.scrub(quoted), quoted);
    assert_eq!(scrubber.leaks(quoted), Vec::<&str>::new());
    // A path of the vendor docs is not a token, and the bus server name
    // stays.
    let docs = r#"{"u":"https://code.claude.com/docs/en/mcp/configuration","serverName":"room"}"#;
    assert!(!scrubber.has_token(docs));
    assert_eq!(scrubber.scrub(docs), docs);

    // The kinds of lines.
    assert_eq!(
        line_kind(
            CLAUDE,
            r#"{"type":"result","subtype":"success","terminal_reason":"completed"}"#
        )
        .as_deref(),
        Some("result/success/completed")
    );
    assert_eq!(
        line_kind(
            CLAUDE,
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}}"#
        )
        .as_deref(),
        Some("rate_limit_event/rejected")
    );
    let codex_error = r#"{"method":"error","params":{"error":{"message":"x","codexErrorInfo":{"usageLimitExceeded":{}}},"willRetry":false}}"#;
    assert_eq!(
        line_kind(CODEX, codex_error).as_deref(),
        Some("error/usageLimitExceeded/willRetry=false")
    );
    assert_eq!(
        line_kind(CODEX, r#"{"id":3,"result":{}}"#).as_deref(),
        Some("reply")
    );
    assert_eq!(line_kind(CODEX, "not json"), None);
    assert!(is_limit_kind("claude rate_limit_event/rejected"));
    assert!(!is_limit_kind("claude rate_limit_event/allowed"));
    assert!(!is_limit_kind("claude rate_limit_event/allowed_warning"));
    assert!(is_limit_kind(
        "codex error/usageLimitExceeded/willRetry=false"
    ));
    assert!(is_limit_kind("codex account/rateLimits/updated/reached"));
    assert!(!is_limit_kind("codex account/rateLimits/updated"));
    assert_eq!(version_number("2.1.335 (Claude Code)"), "2.1.335");
    assert_eq!(version_number("codex-cli 0.158.0"), "0.158.0");

    // The committed fixtures give the known kinds of each tested version.
    let (claude_kinds, has_claude) = known_kinds(CLAUDE, "2.1.335");
    assert!(has_claude);
    for kind in [
        "system/init",
        "result/success/completed",
        "rate_limit_event/allowed",
        "command_lifecycle/queued",
        "system/task_notification",
    ] {
        assert!(claude_kinds.contains(kind), "{kind}: {claude_kinds:?}");
    }
    let (codex_kinds, has_codex) = known_kinds(CODEX, "0.158.0");
    assert!(has_codex);
    for kind in [
        "turn/completed/completed",
        "account/rateLimits/updated",
        "reply",
    ] {
        assert!(codex_kinds.contains(kind), "{kind}: {codex_kinds:?}");
    }
    let (_, has_new) = known_kinds(CLAUDE, "0.0.0");
    assert!(!has_new, "a version with no folder");

    // The offsets of the top-level keys of a `result` line.
    let line = r#"{"usage":{"type":"x","terminal_reason":"no"},"terminal_reason":"completed","result":"a \"type\" b","type":"result"}"#;
    let offsets = key_offsets(line, &["terminal_reason", "result", "type"]);
    let keys: Vec<&str> = offsets.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["terminal_reason", "result", "type"]);
    for (key, at) in &offsets {
        assert!(line[*at..].starts_with(&format!("\"{key}\"")));
    }
}

/// The scrubbed copy of the core log and the leak check of a folder, with a
/// fake scrubber and a temporary folder. This test starts no process.
#[test]
fn m2_0_the_log_copy_and_the_folder_check_with_no_process() {
    use live_common::record::{Scrubber, finish_log_in, leaks_in};

    let scrubber = Scrubber::with(
        vec!["/Users/someone".to_owned()],
        vec!["someones-laptop".to_owned()],
        vec!["someone".to_owned()],
    );
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let raw = temp.path().join("core.log");
    let token = "cd".repeat(32);
    std::fs::write(
        &raw,
        format!(
            "found the CLI at /Users/someone/.local/bin/claude\nuser someone, a@b.example\nurl \
             http://127.0.0.1:1/mcp/{token}\n"
        ),
    )
    .unwrap();
    assert_eq!(finish_log_in(&scrubber, &out, "t", &raw), [3]);
    let copy = std::fs::read_to_string(out.join("core-t.log")).unwrap();
    assert_eq!(
        copy,
        "found the CLI at /HOME/.local/bin/claude\nuser USER, EMAIL\nurl \
         http://127.0.0.1:1/mcp/<token>\n"
    );
    assert_eq!(leaks_in(&scrubber, &out), Vec::<String>::new());
    std::fs::create_dir(out.join("records")).unwrap();
    std::fs::write(out.join("records/x.jsonl"), "/Users/someone/x\n").unwrap();
    assert_eq!(
        leaks_in(&scrubber, &out),
        ["records/x.jsonl: [\"the home directory\", \"the user name\"]"]
    );
}

/// #479: the scrub gives the rate limit state of the account its neutral
/// form, in the lines of both CLIs. The values are fake. This test starts no
/// process.
#[test]
fn m2_0_the_scrub_makes_the_rate_limit_state_neutral() {
    use live_common::record::Scrubber;

    let scrubber = Scrubber::with(Vec::new(), Vec::new(), Vec::new());
    let claude = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1800000000,"rateLimitType":"five_hour","utilization":0.9,"overageStatus":"allowed","overageDisabledReason":"out_of_credits","isUsingOverage":true,"surpassedThreshold":0.75,"errorCode":"e","unifiedWindows":{"seven_day":{"utilization":0.5,"resetsAt":1800500000,"status":"allowed"},"five_hour":{"utilization":0.9,"resetsAt":1800000000,"status":"allowed_warning"}}},"uuid":"u"}"#;
    let codex = r#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":42.5,"windowDurationMins":300,"resetsAt":1800000000},"secondary":null,"credits":{"hasCredits":true,"unlimited":false,"balance":"12.50"},"spendControlReached":true,"planType":"example-plan","rateLimitReachedType":null}}}"#;
    let read = r#"{"id":1,"result":{"rateLimitsByLimitId":{"codex":{"limitId":"codex","primary":{"usedPercent":7,"resetsAt":1800000000}}},"rateLimitResetCredits":{"availableCount":2,"credits":[{"id":"c-1","grantedAt":1,"expiresAt":2}]},"rateLimitUpsell":null}}"#;
    let one_window = r#"{"rate_limit_info":{"status":"allowed","unifiedWindows":{"seven_day":{"utilization":0.0,"resetsAt":1800000000}}}}"#;
    let scopes = r#"{"rate_limit_info":{"status":"allowed","usageScopes":{"others":{"scope-b":{"utilization":0.4,"resets_at":1800000000,"at_limit":true},"scope-a":{"utilization":0,"resets_at":0,"at_limit":false}}}}}"#;
    for (input, expected) in [
        (
            claude,
            r#"{"type":"rate_limit_event","rate_limit_info":{"errorCode":"e","isUsingOverage":false,"overageDisabledReason":"<overage>","overageStatus":"<overage>","rateLimitType":"<window>","resetsAt":0,"status":"allowed_warning","surpassedThreshold":0,"unifiedWindows":{"<window-1>":{"resetsAt":0,"status":"allowed_warning","utilization":0},"<window-2>":{"resetsAt":0,"status":"allowed","utilization":0}},"utilization":0},"uuid":"u"}"#,
        ),
        (
            codex,
            r#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"credits":{"balance":"0","hasCredits":false,"unlimited":false},"limitId":"codex","planType":"PLAN","primary":{"resetsAt":0,"usedPercent":0,"windowDurationMins":0},"rateLimitReachedType":null,"secondary":null,"spendControlReached":false}}}"#,
        ),
        (
            read,
            r#"{"id":1,"result":{"rateLimitsByLimitId":{"codex":{"limitId":"codex","primary":{"resetsAt":0,"usedPercent":0}}},"rateLimitResetCredits":{"availableCount":0,"credits":[]},"rateLimitUpsell":null}}"#,
        ),
        // A number that is 0 keeps its form.
        (
            one_window,
            r#"{"rate_limit_info":{"status":"allowed","unifiedWindows":{"<window>":{"resetsAt":0,"utilization":0.0}}}}"#,
        ),
        // The snake case of a Codex session file.
        (
            r#"{"payload":{"type":"token_count","rate_limits":{"limit_id":"codex","primary":{"used_percent":3.5,"window_minutes":300,"resets_at":1800000000},"credits":{"has_credits":true,"balance":"9"},"plan_type":"example-plan","rate_limit_reached_type":null}}}"#,
            r#"{"payload":{"type":"token_count","rate_limits":{"credits":{"balance":"0","has_credits":false},"limit_id":"codex","plan_type":"PLAN","primary":{"resets_at":0,"used_percent":0,"window_minutes":0},"rate_limit_reached_type":null}}}"#,
        ),
        // The group of the scopes keeps its key; the scope IDs go.
        (
            scopes,
            r#"{"rate_limit_info":{"status":"allowed","usageScopes":{"others":{"<scope-1>":{"at_limit":false,"resets_at":0,"utilization":0},"<scope-2>":{"at_limit":false,"resets_at":0,"utilization":0}}}}}"#,
        ),
    ] {
        assert_eq!(
            scrubber.leaks(input),
            ["the rate limit state of the account"],
            "{input}"
        );
        let output = scrubber.scrub(input);
        assert_eq!(output, expected);
        assert_eq!(scrubber.leaks(&output), Vec::<&str>::new(), "{output}");
        // A neutral line does not change.
        assert_eq!(scrubber.scrub(&output), output);
    }
    // A key in a text value, and a value that is not JSON, stay.
    for text in [
        r#"{"text":"the key \"rateLimits\": {\"usedPercent\": 5} is text"}"#,
        r#"rateLimits: {usedPercent: 5}"#,
    ] {
        assert_eq!(scrubber.scrub(text), text);
        assert_eq!(scrubber.leaks(text), Vec::<&str>::new(), "{text}");
    }
}

/// #479: no committed fixture holds the rate limit state of the account. Each
/// value of an account state key (`live_common::record::ACCOUNT_STATE_KEYS`)
/// in each file below `src-tauri/tests/fixtures/` and `spikes/fixtures/`
/// (each CLI and each version) must be in its neutral form, and each
/// `planType` and `plan_type` is `PLAN`. Run the scrub of the live tests on a
/// new recording before you commit it.
#[test]
fn m2_0_each_fixture_has_a_neutral_rate_limit_state() {
    use live_common::record::{ACCOUNT_STATE_KEYS, neutral_account_state_in};

    fn files_below(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_below(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let plan = regex::Regex::new(r#""(planType|plan_type)"\s*:\s*"([^"]*)""#).unwrap();
    let (mut faults, mut seen) = (Vec::new(), BTreeMap::new());
    for root in [
        manifest.join("tests/fixtures"),
        manifest.join("../spikes/fixtures"),
    ] {
        let mut files = Vec::new();
        files_below(&root, &mut files);
        files.sort();
        let name = root.parent().map(Path::to_path_buf).unwrap_or_default();
        let count = seen.entry(name.display().to_string()).or_insert(0usize);
        for file in &files {
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            let at = file.strip_prefix(manifest).unwrap_or(file).display();
            let before = faults.len();
            for (number, line) in text.lines().enumerate() {
                *count += ACCOUNT_STATE_KEYS
                    .iter()
                    .map(|key| line.matches(&format!("\"{key}\":")).count())
                    .sum::<usize>();
                if neutral_account_state_in(line) != line {
                    faults.push(format!("{at}:{}: account state", number + 1));
                }
                if plan.captures_iter(line).any(|found| &found[2] != "PLAN") {
                    faults.push(format!("{at}:{}: a plan name", number + 1));
                }
            }
            // A JSON file over several lines.
            if faults.len() == before && neutral_account_state_in(&text) != text {
                faults.push(format!("{at}: account state"));
            }
        }
    }
    assert!(
        faults.is_empty(),
        "values that are not neutral (run the scrub of \
         `tests/live_common/record.rs` on the file): {faults:?}"
    );
    // The check found the values: the fixtures of both folders hold them.
    assert!(seen.values().all(|count| *count > 0), "{seen:?}");
}

// ---------------------------------------------------------------------------
// The scenario
// ---------------------------------------------------------------------------

/// Each live child of the core and its descendants, added to `seen`.
fn note_processes(core: &Core, seen: &Mutex<Vec<ProcessIdentity>>) {
    let Some(manager) = core.processes() else {
        return;
    };
    let mut seen = seen.lock().unwrap();
    for child in manager.live_children() {
        for identity in std::iter::once(child.leader).chain(platform::descendants(&child.leader)) {
            if !seen.contains(&identity) {
                seen.push(identity);
            }
        }
    }
}

async fn messages(core: &Core, room: &RoomId) -> Vec<MessageView> {
    read_messages_with(core, room.clone(), Some(0), None)
        .await
        .unwrap()
}

async fn room_events(core: &Core, room: &RoomId) -> Vec<RoomEventKind> {
    read_room_events_with(core, room.clone(), None, None, None)
        .await
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect()
}

async fn post(core: &Core, room: &RoomId, to: &[&str], body: &str) -> i64 {
    let draft = MessageDraft {
        to: to.iter().map(|name| (*name).to_owned()).collect(),
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    post_message_with(core, room.clone(), draft)
        .await
        .unwrap()
        .seq
}

/// The room is at rest: each agent is idle with nothing pending, no delivery
/// is `pending` or `in_turn`, and no turn runs.
async fn at_rest(core: &Core, room: &RoomId) -> bool {
    let snapshot = get_room_with(core, room.clone()).await.unwrap();
    let idle = snapshot.members.iter().all(|member| {
        member.name == "human"
            || member.removed
            || (member.state == MemberState::Idle && member.pending_deliveries == 0)
    });
    if !idle {
        return false;
    }
    for message in messages(core, room).await {
        for delivery in core.store().deliveries(room, message.seq).await.unwrap() {
            if matches!(
                delivery.state,
                DeliveryState::Pending | DeliveryState::InTurn
            ) {
                return false;
            }
        }
    }
    for member in &snapshot.members {
        let turns = core
            .store()
            .supervisor()
            .turns_of(&member.id)
            .await
            .unwrap();
        if turns.iter().any(|turn| turn.state == TurnState::Running) {
            return false;
        }
    }
    true
}

/// The text of an error, cut to 300 characters. `result` scrubs it.
fn cut(text: &str) -> String {
    text.chars().take(300).collect()
}

/// The state of one live scenario: the core, the rooms, the names of the
/// members, the turn meter and the error and hold records (#206).
struct Scenario<'a> {
    core: &'a Core,
    sink: &'a Sink,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
    rooms: Vec<RoomId>,
    /// The name and the provider ID of each member ("" for the human).
    members: BTreeMap<MemberId, (String, String)>,
    /// The turns of the run before this test.
    base_turns: usize,
    events_read: usize,
    /// Each member that is held for a rate limit now: since when, and the
    /// time of the end of the hold when the CLI gave it.
    held: BTreeMap<MemberId, (Instant, Option<UnixMillis>)>,
    ever_held: BTreeSet<MemberId>,
    errors: usize,
    /// The end of the time of the whole test.
    deadline: Instant,
}

impl Scenario<'_> {
    fn name(&self, id: &MemberId) -> &str {
        self.members.get(id).map_or("?", |(name, _)| name.as_str())
    }

    fn provider(&self, id: &MemberId) -> &str {
        self.members
            .get(id)
            .map_or("", |(_, provider)| provider.as_str())
    }

    fn id(&self, name: &str) -> MemberId {
        self.members
            .iter()
            .find(|(_, (n, _))| n == name)
            .map(|(id, _)| id.clone())
            .unwrap_or_else(|| panic!("no member {name}"))
    }

    /// Reads the members of each room again (after a create or a join).
    async fn read_members(&mut self) {
        for room in &self.rooms {
            let snapshot = get_room_with(self.core, room.clone()).await.unwrap();
            for member in snapshot.members {
                let provider = member
                    .provider
                    .as_ref()
                    .map(|provider| provider.as_str().to_owned())
                    .unwrap_or_default();
                self.members
                    .insert(member.id.clone(), (member.name.clone(), provider));
            }
        }
    }

    /// Each turn row of each member.
    async fn turn_rows(&self) -> Vec<TurnRow> {
        let mut rows = Vec::new();
        for member in self.members.keys() {
            rows.extend(
                self.core
                    .store()
                    .supervisor()
                    .turns_of(member)
                    .await
                    .unwrap(),
            );
        }
        rows
    }

    /// The log of a room without bodies: seq, sender, recipients, depth and
    /// routing state.
    async fn log_lines(&self, room: &RoomId) -> Vec<String> {
        messages(self.core, room)
            .await
            .iter()
            .map(|message| {
                let to: Vec<&str> = message.to.iter().map(|id| self.name(id)).collect();
                format!(
                    "#{} {} -> {to:?} depth {} {:?}",
                    message.seq,
                    self.name(&message.from),
                    message.depth,
                    message.routing_state
                )
            })
            .collect()
    }

    /// The state of each member and the log of each room, for a failure text.
    async fn describe(&self) -> String {
        let mut out = Vec::new();
        for room in &self.rooms {
            let snapshot = get_room_with(self.core, room.clone()).await.unwrap();
            let used = self
                .core
                .store()
                .room(room)
                .await
                .unwrap()
                .map_or(0, |row| row.turns_used);
            out.push(format!(
                "room {}: {:?}, turns used {used}",
                snapshot.room.name, snapshot.room.state
            ));
            for member in &snapshot.members {
                out.push(format!(
                    "  {} ({}): {:?}, error {:?}, hold {:?}, pending {}",
                    member.name,
                    self.provider(&member.id),
                    member.state,
                    member
                        .error
                        .as_ref()
                        .map(|error| (error.kind, cut(&error.message))),
                    member.hold,
                    member.pending_deliveries
                ));
            }
            for line in self.log_lines(room).await {
                out.push(format!("  {line}"));
            }
        }
        live_common::record::Scrubber::get().scrub(&out.join("\n"))
    }

    /// Closes each room (this stops each agent), then fails.
    async fn stop_and_fail(&self, reason: String) -> ! {
        for room in &self.rooms {
            let _ = set_room_state_with(self.core, room.clone(), RoomAction::Close).await;
        }
        let state = self.describe().await;
        result("m2_1 stopped", &reason);
        panic!("{reason}\n{state}");
    }

    /// The count of `failed` deliveries of a member in each room.
    async fn failed_deliveries_of(&self, member: &MemberId) -> usize {
        let mut failed = 0;
        for room in &self.rooms {
            for message in messages(self.core, room).await {
                failed += self
                    .core
                    .store()
                    .deliveries(room, message.seq)
                    .await
                    .unwrap()
                    .iter()
                    .filter(|delivery| {
                        delivery.recipient == *member && delivery.state == DeliveryState::Failed
                    })
                    .count();
            }
        }
        failed
    }

    /// The #206 line of a member that was held for a rate limit.
    async fn rate_limit_line(&self, member: &MemberId) -> usize {
        let failed = self.failed_deliveries_of(member).await;
        result(
            "#206",
            &format!(
                "{} ({}) was held for a rate limit; failed deliveries of it: {failed}",
                self.name(member),
                self.provider(member)
            ),
        );
        failed
    }

    /// One check of a wait: the turn meter and the hard stop, the time of
    /// the test, the new error texts and holds (#206), a room paused at its
    /// turn budget, a long rate-limit hold, a member in `error` or a
    /// `failed` delivery. Each of these stops the test at once.
    async fn watch(&mut self) {
        note_processes(self.core, &self.seen);
        let own = self.turn_rows().await.len();
        set_turns(self.base_turns, own);
        if self.base_turns + own >= TURN_CAP {
            self.stop_and_fail(format!(
                "the hard stop: the run reached {} real turns ({own} in this test)",
                self.base_turns + own
            ))
            .await;
        }
        if Instant::now() >= self.deadline {
            self.stop_and_fail(format!("the test did not end in {RUN_LIMIT:?}"))
                .await;
        }
        self.read_events();
        // A hold for a rate limit is the answer of #206: write its line. A
        // short hold (the backoff of the supervisor) can end; a long one
        // ends the test, so that it does not wait for the step limit.
        let now = unix_millis();
        let long_hold = self.held.iter().find_map(|(member, (since, until))| {
            let long = since.elapsed() >= HOLD_LIMIT
                || until.is_some_and(|until| until - now >= HOLD_LIMIT.as_millis() as i64);
            long.then(|| member.clone())
        });
        if let Some(member) = long_hold {
            let failed = self.rate_limit_line(&member).await;
            self.stop_and_fail(format!(
                "{} is held for a rate limit for more than {HOLD_LIMIT:?} (failed deliveries of \
                 it: {failed})",
                self.name(&member)
            ))
            .await;
        }
        for room in self.rooms.clone() {
            let snapshot = get_room_with(self.core, room.clone()).await.unwrap();
            if snapshot.room.state == RoomState::Paused {
                self.stop_and_fail(format!(
                    "room {} paused ({:?}); the room turn budget is {ROOM_TURN_BUDGET}",
                    snapshot.room.name, snapshot.room.pause_reason
                ))
                .await;
            }
            if let Some(member) = snapshot
                .members
                .iter()
                .find(|member| member.state == MemberState::Error)
            {
                self.stop_and_fail(format!("{} is in error", member.name))
                    .await;
            }
            for message in messages(self.core, &room).await {
                for delivery in self
                    .core
                    .store()
                    .deliveries(&room, message.seq)
                    .await
                    .unwrap()
                {
                    if delivery.state == DeliveryState::Failed {
                        self.stop_and_fail(format!(
                            "the delivery of #{} to {} failed after {} attempts",
                            message.seq,
                            self.name(&delivery.recipient),
                            delivery.attempts
                        ))
                        .await;
                    }
                }
            }
        }
    }

    /// Records each new error text and each new rate-limit hold (#206).
    fn read_events(&mut self) {
        let events = self.sink.events();
        for event in &events[self.events_read.min(events.len())..] {
            match event {
                UiEvent::Activity(activity) if activity.kind == ActivityKind::Error => {
                    self.errors += 1;
                    let who = format!(
                        "{} ({})",
                        self.name(&activity.member_id),
                        self.provider(&activity.member_id)
                    );
                    result(
                        "#206 turn error text",
                        &format!(
                            "{who}: {}",
                            activity.text.as_deref().map_or("<no text>".to_owned(), cut)
                        ),
                    );
                }
                UiEvent::MemberChanged(view) => {
                    let limited = view
                        .hold
                        .is_some_and(|hold| hold.reason == HoldReason::RateLimited);
                    if limited && !self.held.contains_key(&view.id) {
                        let until = view.hold.and_then(|hold| hold.until);
                        self.held.insert(view.id.clone(), (Instant::now(), until));
                        self.ever_held.insert(view.id.clone());
                        result(
                            "#206 rate limit",
                            &format!(
                                "{} ({}) is held with RateLimited, until {:?}",
                                view.name,
                                self.provider(&view.id),
                                view.hold.and_then(|hold| hold.until)
                            ),
                        );
                    } else if !limited && self.held.remove(&view.id).is_some() {
                        result(
                            "#206 rate limit",
                            &format!("{} is no longer held: {:?}", view.name, view.state),
                        );
                    }
                }
                _ => {}
            }
        }
        self.events_read = events.len();
    }

    /// Waits until `done` is true, with a check of [`watch`](Self::watch)
    /// before each try.
    async fn wait(&mut self, what: &str, mut done: impl AsyncFnMut() -> bool) {
        let begin = Instant::now();
        loop {
            self.watch().await;
            if done().await {
                println!("LIVE m2: {what} ({:.0?})", begin.elapsed());
                return;
            }
            if begin.elapsed() >= STEP_LIMIT {
                self.stop_and_fail(format!("{what}: not done in {STEP_LIMIT:?}"))
                    .await;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    async fn wait_at_rest(&mut self, what: &str) {
        let core = self.core;
        let rooms = self.rooms.clone();
        self.wait(what, async || {
            for room in &rooms {
                if !at_rest(core, room).await {
                    return false;
                }
            }
            true
        })
        .await;
    }
}

/// A git repository with one commit, outside the repository of the app. The
/// commit has its own author, so the git configuration of the user is not
/// needed.
fn repo_with_commit() -> tempfile::TempDir {
    let repo = work_dir();
    std::fs::write(
        repo.path().join("hello.py"),
        "def hello():\n    return \"hello\"\n",
    )
    .unwrap();
    for args in [
        &["add", "hello.py"][..],
        &[
            "-c",
            "user.name=Live Test",
            "-c",
            "user.email=live@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--no-verify",
            "-m",
            "init",
        ][..],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .stdin(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }
    repo
}

/// M5 (issue 4.1 of M5; review of PR #419, P1-2): step 2 of `m2_1` tests the
/// route of an unaddressed message of the human by an agent moderator (M2,
/// `docs/design-m2.md`, section 5). M5 removed that rule: a message of the
/// human with no recipient is refused (`NoRecipient`), and the moderator is
/// not an agent of the room. `m2_1` is thus retired: it fails at once,
/// before any process starts and before any turn. `live_m5` (issue 6.1 of
/// M5, #397) runs a real moderator of each CLI through the product launch,
/// with the gate; it replaces this scenario.
fn m2_1_runs_on_m5() -> Result<(), String> {
    Err(
        "retired: step 2 tests the M2 route of an agent moderator, which M5 removed. \
         Run live_m5 (issue 6.1 of M5, #397) for the gate with real moderators."
            .to_owned(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m2_1_two_rooms_with_real_agents() {
    const TEST: &str = "m2_1_two_rooms_with_real_agents";
    if !live(TEST) {
        return;
    }
    if let Err(text) = m2_1_runs_on_m5() {
        panic!("{TEST}: {text}");
    }
    // The models first: with no model variable, no process starts.
    let (claude_model, codex_model) = (model_of(CLAUDE), model_of(CODEX));
    let _one = one_at_a_time(TEST);
    let started = Instant::now();
    result_heading(TEST);
    // The first turns (9), the route (2), two capped loops (8), the late
    // joiner (1): about 20, more when an agent sends more.
    check_turn_cap(20, TEST);
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let data = tempfile::tempdir().unwrap();
    let repo = repo_with_commit();
    let sink = Arc::new(Sink::default());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut records = RecordGuard::new("m2_1", data.path());
    let record_dir = data.path().join("records");
    records.dirs.push(("rooms".to_owned(), record_dir.clone()));

    // The core, with each CLI behind the recording wrapper.
    let (moderator, _control) = live_common::moderator::moderator_factory();
    let factories: Vec<Arc<dyn DriverFactory>> = vec![
        claude::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ) as Arc<dyn DriverFactory>,
        codex::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
    ];
    let mut cli_paths = BTreeMap::new();
    for factory in &factories {
        let id = factory.descriptor().id.clone();
        let wrapper = recording_cli(&record_dir, id.as_str(), &real_cli(factory));
        cli_paths.insert(id, wrapper);
    }
    let factories: Vec<Arc<dyn DriverFactory>> = factories.into_iter().chain([moderator]).collect();
    let core_dir = data.path().join("core");
    std::fs::create_dir(&core_dir).unwrap();
    let config = CoreConfig::new(
        "live",
        "0",
        &core_dir,
        factories,
        Arc::clone(&sink) as Arc<dyn EventSink>,
        live_common::moderator::with_moderator(
            ProviderOptions {
                probe: Probe::Given(probe_env(&[])),
                cli_paths,
                check_cli: true,
                catalog: ai_chatrooms::cli_env::test_catalog(&[]),
            },
            &[],
        ),
    );
    let core = Core::start_with(config).await.unwrap();
    let _guard = CoreGuard {
        manager: Arc::clone(core.processes().unwrap()),
        seen: Arc::clone(&seen),
    };
    let statuses = core.providers().statuses();
    for status in &statuses {
        assert!(
            status.usable && status.credential == CredentialState::Subscription,
            "{} is not usable on the subscription: installed {:?}, missing flags {:?}, \
             credential {:?}",
            status.id,
            status.install,
            status.missing_flags,
            status.credential
        );
    }
    records.versions = versions_of(&statuses);
    result(
        &format!("{TEST} CLIs"),
        &format!(
            "versions {:?}; models: claude {}, codex {}; effort low",
            records.versions, claude_model, codex_model
        ),
    );

    // -----------------------------------------------------------------
    // Step 1: room A and room B, created one after the other: they run
    // their first turns at the same time.
    // -----------------------------------------------------------------
    let a_agents = vec![
        // M5: `lead` is a plain agent (a create refuses a marked agent);
        // the moderator of the room is the fake of `live_common::moderator`.
        agent(LEAD, CLAUDE, LEAD_PROMPT, false, true),
        agent(W1, CLAUDE, WORKER_PROMPT, false, true),
        agent("w2", CODEX, WORKER_PROMPT, false, true),
        agent("w3", CODEX, WORKER_PROMPT, false, true),
        agent("w4", CODEX, WORKER_PROMPT, false, true),
    ];
    let b_agents = vec![
        agent(PING, CLAUDE, PING_PROMPT, false, false),
        agent(PONG, CODEX, PONG_PROMPT, false, false),
        agent("third", CODEX, WORKER_PROMPT, false, false),
    ];
    let mut room_ids = Vec::new();
    for (name, agents) in [(ROOM_A, a_agents), (ROOM_B, b_agents)] {
        let spec = NewRoom {
            full_auto: false,
            name: name.to_owned(),
            brief: "A small Python project with the file hello.py. Keep each message short."
                .to_owned(),
            repo_path: repo.path().to_string_lossy().into_owned(),
            agents,
            base_branch: None,
            settings: room_settings(),
            moderator: Some(live_common::moderator::moderator()),
        };
        room_ids.push(create_room_with(&core, spec).await.unwrap().room.id);
    }
    let (room_a, room_b) = (room_ids[0].clone(), room_ids[1].clone());
    let mut run = Scenario {
        core: &core,
        sink: &sink,
        seen: Arc::clone(&seen),
        rooms: room_ids,
        members: BTreeMap::new(),
        base_turns: turns_spent(),
        events_read: 0,
        held: BTreeMap::new(),
        ever_held: BTreeSet::new(),
        errors: 0,
        deadline: started + RUN_LIMIT,
    };
    run.read_members().await;
    run.wait_at_rest("step 1: each agent of both rooms is idle after its first turn")
        .await;
    let a_view = get_room_with(&core, room_a.clone()).await.unwrap();
    let mut worktrees = 0;
    for member in a_view
        .members
        .iter()
        .filter(|member| member.name != "human")
    {
        let path = member
            .worktree_path
            .as_deref()
            .unwrap_or_else(|| panic!("{} has no worktree", member.name));
        assert!(
            Path::new(path).is_dir() && member.branch.is_some(),
            "the worktree of {} exists on its branch",
            member.name
        );
        worktrees += 1;
    }
    let b_view = get_room_with(&core, room_b.clone()).await.unwrap();
    assert!(
        b_view
            .members
            .iter()
            .all(|member| member.worktree_path.is_none()),
        "room B has no worktree"
    );
    result(
        "M2 step 1",
        &format!(
            "room A: 5 agents idle after the first turn, {worktrees} worktrees on their \
             branches; room B: 3 agents idle, no worktree"
        ),
    );

    // -----------------------------------------------------------------
    // Steps 2 and 3 at the same time: an unaddressed message in room A, and
    // a reply loop in room B.
    // -----------------------------------------------------------------
    let unaddressed = post(&core, &room_a, &[], UNADDRESSED).await;
    let loop_start = post(&core, &room_b, &[PING], LOOP_START).await;
    let core_ref = &core;
    let (ra, rb) = (room_a.clone(), room_b.clone());
    run.wait(
        "step 2: the moderator decides the unaddressed message",
        async || {
            messages(core_ref, &ra)
                .await
                .iter()
                .any(|message| message.seq == unaddressed && message.decision.is_some())
        },
    )
    .await;
    let decided = messages(&core, &room_a)
        .await
        .into_iter()
        .find(|message| message.seq == unaddressed)
        .unwrap();
    let decision = decided.decision.clone().unwrap();
    let routed_to: Vec<String> = decision
        .to
        .iter()
        .map(|id| run.name(id).to_owned())
        .collect();
    result(
        "M2 step 2 decision",
        &format!(
            "{} decided #{unaddressed}: {:?} to {routed_to:?}, note {}; routing state {:?}",
            run.name(&decision.decided_by),
            decision.action,
            if decision.note.is_some() {
                "present"
            } else {
                "none"
            },
            decided.routing_state
        ),
    );
    assert_eq!(decision.decided_by, run.id(LEAD), "the moderator decided");
    assert_eq!(
        decision.action,
        DecisionAction::Route,
        "the moderator routed the message"
    );
    let targets = decision.to.clone();
    run.wait("step 2: a routed worker answers", async || {
        messages(core_ref, &ra)
            .await
            .iter()
            .any(|message| message.seq > unaddressed && targets.contains(&message.from))
    })
    .await;
    // The routed worker got the message with the routed-by header
    // (design-m2 7.2).
    let header = format!("routed to you by \"{LEAD}\"");
    let mut with_header = false;
    for target in &targets {
        for row in core.store().supervisor().turns_of(target).await.unwrap() {
            with_header |= row.trigger != TurnTrigger::Start
                && row
                    .input
                    .contains(&format!("#{unaddressed} from \"human\""))
                && row.input.contains(&header);
        }
    }
    assert!(with_header, "the routed worker got the routed-by header");
    result(
        "M2 step 2",
        &format!(
            "the routed worker {routed_to:?} got #{unaddressed} with the header `{header}` and \
             answered; the decision is in read_messages"
        ),
    );

    let capped_in = async |room: &RoomId, after: i64| -> Option<MessageView> {
        messages(core_ref, room)
            .await
            .into_iter()
            .find(|message| message.seq > after && message.routing_state == RoutingState::Capped)
    };
    run.wait("step 3: the depth cap stops the reply loop", async || {
        capped_in(&rb, loop_start).await.is_some()
    })
    .await;
    let capped = capped_in(&room_b, loop_start).await.unwrap();
    assert!(
        core.store()
            .deliveries(&room_b, capped.seq)
            .await
            .unwrap()
            .is_empty(),
        "no delivery of the capped message"
    );
    let events = room_events(&core, &room_b).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            RoomEventKind::DepthCapped { seq, cap: DEPTH_CAP, .. } if *seq == capped.seq
        )),
        "a DepthCapped event: {events:?}"
    );
    result(
        "M2 step 3",
        &format!(
            "#{} from {} capped at depth {} (cap {DEPTH_CAP}); no delivery; room event \
             DepthCapped; log {:?}",
            capped.seq,
            run.name(&capped.from),
            capped.depth,
            run.log_lines(&room_b).await
        ),
    );
    // Continue: the capped message goes out at depth 0, and the loop runs
    // until the cap stops it again.
    continue_message_with(&core, room_b.clone(), capped.seq)
        .await
        .unwrap();
    run.wait(
        "step 3: Continue, and the cap stops the loop again",
        async || capped_in(&rb, capped.seq).await.is_some(),
    )
    .await;
    let again = capped_in(&room_b, capped.seq).await.unwrap();
    let continued = messages(&core, &room_b)
        .await
        .into_iter()
        .find(|message| message.seq == capped.seq)
        .unwrap();
    assert_eq!(continued.depth, 0, "Continue sets the depth to 0");
    result(
        "M2 step 3 continue",
        &format!(
            "Continue delivered #{} at depth 0; the cap stopped the loop again at #{} (depth {})",
            capped.seq, again.seq, again.depth
        ),
    );
    run.wait_at_rest("steps 2 and 3: both rooms at rest").await;

    // Both rooms ran at the same time: a turn of room A and a turn of room B
    // overlap.
    let rows = run.turn_rows().await;
    let a_ids: BTreeSet<MemberId> = a_view
        .members
        .iter()
        .map(|member| member.id.clone())
        .collect();
    let now = i64::MAX;
    let span = |row: &TurnRow| (row.started_at, row.ended_at.unwrap_or(now));
    let overlaps = rows
        .iter()
        .filter(|a| a_ids.contains(&a.member))
        .flat_map(|a| {
            rows.iter()
                .filter(|b| !a_ids.contains(&b.member))
                .map(move |b| (span(a), span(b)))
        })
        .filter(|((a0, a1), (b0, b1))| a0 < b1 && b0 < a1)
        .count();
    result(
        "M2 rooms at the same time",
        &format!("{overlaps} pairs of a room A turn and a room B turn overlap in time"),
    );
    assert!(overlaps > 0, "the two rooms ran at the same time");

    // -----------------------------------------------------------------
    // Step 4: a late joiner with the catch-up "last 5 messages".
    // -----------------------------------------------------------------
    let before_join = messages(&core, &room_a).await.len();
    let joined = add_member_with(
        &core,
        room_a.clone(),
        NewMember {
            agent: agent(LATE, CLAUDE, WORKER_PROMPT, false, true),
            catch_up: CatchUp {
                kind: CatchUpKind::LastMessages,
                count: CATCH_UP_COUNT,
            },
            adopt: None,
        },
    )
    .await
    .unwrap();
    let late = joined.id.clone();
    run.read_members().await;
    run.wait_at_rest("step 4: the late joiner did its first turn")
        .await;
    let late_turns = core.store().supervisor().turns_of(&late).await.unwrap();
    let catch_up = late_turns
        .iter()
        .filter(|turn| turn.trigger == TurnTrigger::Start)
        .find(|turn| turn.input.contains("You joined the room"))
        .expect("the first turn of late is the catch-up");
    // Each message of the catch-up ends with a line `<<<<marker> end #<seq>>>>`.
    let expected = before_join.min(CATCH_UP_COUNT as usize);
    let items = catch_up.input.matches(" end #").count();
    assert_eq!(
        items, expected,
        "the catch-up holds the last {expected} messages"
    );
    assert!(
        catch_up
            .input
            .contains(&format!("The last {expected} messages before you joined")),
        "the catch-up header names {expected} messages"
    );
    assert!(
        room_events(&core, &room_a)
            .await
            .contains(&RoomEventKind::MemberJoined {
                member: late.clone(),
                catch_up: CatchUpKind::LastMessages,
                adopted: false,
            })
    );
    let task = post(&core, &room_a, &[LATE], LATE_TASK).await;
    let late_id = late.clone();
    run.wait("step 4: the late joiner answers", async || {
        messages(core_ref, &ra)
            .await
            .iter()
            .any(|message| message.seq > task && message.from == late_id)
    })
    .await;
    run.wait_at_rest("step 4: both rooms at rest").await;
    result(
        "M2 step 4",
        &format!(
            "late joined with the catch-up \"last {CATCH_UP_COUNT}\": its first turn held \
             {items} messages ({before_join} in the room), room event MemberJoined; it answered \
             the task #{task}"
        ),
    );

    // -----------------------------------------------------------------
    // The turns, and the checks of #206.
    // -----------------------------------------------------------------
    let rows = run.turn_rows().await;
    let mut by_trigger: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_state: BTreeMap<String, usize> = BTreeMap::new();
    for row in &rows {
        *by_trigger.entry(format!("{:?}", row.trigger)).or_default() += 1;
        *by_state.entry(format!("{:?}", row.state)).or_default() += 1;
    }
    for room in [&room_a, &room_b] {
        let row = core.store().room(room).await.unwrap().unwrap();
        result(
            &format!("M2 turns of {}", row.name),
            &format!(
                "delivery turns used {} of the budget {ROOM_TURN_BUDGET}",
                row.turns_used
            ),
        );
    }
    let first_turns = rows
        .iter()
        .filter(|row| row.trigger == TurnTrigger::Start)
        .count();
    result(
        "M2 turns",
        &format!(
            "{} turns in this test ({first_turns} first turns); by trigger {by_trigger:?}; by \
             state {by_state:?}",
            rows.len()
        ),
    );
    for row in &rows {
        if run.provider(&row.member) == CODEX
            && row.state == TurnState::Failed
            && row.usage.is_none()
        {
            result(
                "#206 failed Codex turn with no usage",
                &format!(
                    "{}: {:?} turn failed after {} ms",
                    run.name(&row.member),
                    row.trigger,
                    row.ended_at.unwrap_or(row.started_at) - row.started_at
                ),
            );
        }
    }
    if run.ever_held.is_empty() {
        result(
            "#206",
            &format!(
                "no rate limit in this run; {} turn error texts recorded above",
                run.errors
            ),
        );
    } else {
        for member in run.ever_held.clone() {
            let failed = run.rate_limit_line(&member).await;
            assert_eq!(failed, 0, "a rate limit fails no delivery");
        }
    }

    // -----------------------------------------------------------------
    // The end: shutdown, no process left, the recordings, the logs and the
    // settings files.
    // -----------------------------------------------------------------
    let total = rows.len();
    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("the shutdown returns in its limit");
    let mut processes = seen.lock().unwrap().clone();
    processes.sort_by_key(|identity| identity.pid);
    processes.dedup();
    wait_gone(&processes).await;
    tokio::time::timeout(Duration::from_secs(30), core.abort())
        .await
        .expect("no task of the core is left after the shutdown");
    assert!(core.processes().unwrap().live_children().is_empty());
    result(
        &format!("{TEST} processes"),
        &format!("{} processes seen, none left", processes.len()),
    );
    let saved = records.finish();
    end_checks(TEST, &saved, &settings, &state);
    println!(
        "LIVE {TEST}: passed; {total} turns (run total {}); {:.0?}",
        turns_spent(),
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// #204 P3-2 and #182 item 4: one Claude agent through the driver
// ---------------------------------------------------------------------------

const AGENT: &str = "tester";

const INSTRUCTIONS: &str =
    "You are a test agent. Do exactly what each user message says. Keep each reply short.";

/// A foreground command of 90 s that the CLI does not refuse as a long
/// `sleep`.
const WAIT_SH: &str = "n=0\nwhile [ \"$n\" -lt 90 ]; do sleep 1; n=$((n + 1)); done\necho waited\n";

const FIRST: &str = "Use the Bash tool with run_in_background set to true to run the command \
`sleep 8`. Do not wait for it, and reply with the word started. Later, when you get the notice \
that this background task ended, run the command `sh wait.sh` with the Bash tool in the \
foreground (not in the background). It takes 90 seconds. Then reply with the word done.";

/// The code word of the input that is queued at the kill.
const CODE: &str = "lantern-k7q";

fn queued_text() -> String {
    format!("Reply with the code word {CODE} and nothing else.")
}

const ASK: &str = "Answer on two lines. Line 1: did an earlier user message in this \
conversation ask you to reply with a code word? If yes, write that code word; if no, write the \
word none. Line 2: the numbers from 1 to 300 in order, separated by spaces.";

/// The kind (`type/subtype`) of a Claude stdout line.
fn kind(line: &str) -> String {
    live_common::record::line_kind(CLAUDE, line).unwrap_or_else(|| "not-json".to_owned())
}

/// The states of each `command_lifecycle` command, in order.
fn lifecycles(lines: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in lines {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value["type"] == "command_lifecycle" {
            out.entry(value["command_uuid"].as_str().unwrap_or("?").to_owned())
                .or_default()
                .push(value["state"].as_str().unwrap_or("?").to_owned());
        }
    }
    out
}

/// The key order and the offsets of a long `result` line (#182, item 4).
fn long_result(lines: &[String]) {
    let Some(longest) = lines
        .iter()
        .filter(|line| kind(line).starts_with("result/"))
        .max_by_key(|line| line.len())
    else {
        result("#182 long result line", "no result line in the recordings");
        return;
    };
    let offsets = key_offsets(longest, &["terminal_reason", "is_error", "result", "type"]);
    let at = |key: &str| {
        offsets
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, at)| *at)
    };
    // The driver reads only the start of a line that is too long, and takes a
    // start with a top-level `terminal_reason` and no `type` as a `result`
    // (#170). The facts that matter: what comes before the text.
    let before = |key: &str| match (at(key), at("result")) {
        (Some(key_at), Some(text_at)) => {
            if key_at < text_at {
                "yes"
            } else {
                "no"
            }
        }
        _ => "the key is missing",
    };
    result_block(
        "#182 key order of the longest result line",
        &[
            format!(
                "bytes {}; byte offsets of the top-level keys: {offsets:?}",
                longest.len()
            ),
            format!(
                "before the result text: terminal_reason {}, is_error {}, type {}",
                before("terminal_reason"),
                before("is_error"),
                before("type")
            ),
            format!("keys: {:?}", key_order(longest)),
        ],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m2_2_claude_queued_input_at_an_exit_and_recordings() {
    const TEST: &str = "m2_2_claude_queued_input_at_an_exit_and_recordings";
    if !live(TEST) {
        return;
    }
    // The model first: with no model variable, no process starts.
    let wanted = model_of(CLAUDE);
    let _one = one_at_a_time(TEST);
    result_heading(TEST);
    // The first turn, the queued input, the turn of the CLI, a turn after the
    // resume, the question.
    check_turn_cap(5, TEST);
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    // The raw log and the raw records. The guard drops after the rig (which
    // stops each process) and before this directory.
    let temp = tempfile::tempdir().unwrap();
    let mut records = RecordGuard::new("m2_2", temp.path());
    let first_dir = temp.path().join("records-first");
    let resume_dir = temp.path().join("records-resume");
    records.dirs.push(("first".to_owned(), first_dir.clone()));
    records.dirs.push(("resume".to_owned(), resume_dir.clone()));
    let rig = Rig::new(
        claude::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    records.versions = versions_of(&rig.service.statuses());
    let member = rig.member(AGENT);
    std::fs::write(rig.work.path().join("wait.sh"), WAIT_SH).unwrap();
    let (model, effort) = live_common::model(&rig, &member).await;
    assert_eq!(
        model.as_deref(),
        Some(wanted.as_str()),
        "the test runs on the model of the variable"
    );
    let first_cli = recording_cli(&first_dir, CLAUDE, &rig.executable);
    let cfg = rig.config(&member, model.clone(), effort, INSTRUCTIONS);
    let (mut driver, mut events, session) = started(&rig, &member, &cfg, Some(&first_cli)).await;
    let raw_first = || recorded_raw(&first_dir, CLAUDE);

    // The first turn starts a background task and ends.
    let out = turn(&rig, &mut driver, &mut events, "i1", FIRST).await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    // The index after the `result` line: the lines that came in the same
    // read as the `result` are after it.
    let at_result = {
        let lines = raw_first();
        lines
            .iter()
            .rposition(|line| kind(line).starts_with("result/"))
            .map_or(lines.len(), |at| at + 1)
    };

    // #182 item 4: what the CLI prints after the `result` while the task
    // runs. When the task ends, write the next prompt at once, so that it is
    // `queued` while the CLI runs its own turn (the race of #201).
    let deadline = Instant::now() + Duration::from_secs(90);
    let task_end = loop {
        let lines = raw_first();
        if let Some(at) = lines.iter().skip(at_result).position(|line| {
            matches!(
                kind(line).as_str(),
                "system/task_updated" | "system/task_notification"
            )
        }) {
            break Some(at_result + at);
        }
        if Instant::now() >= deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    };
    let mut wrote = None;
    if let Some(end) = task_end {
        check_turn_cap(3, "the queued input");
        let written = driver.prompt(input("i2", &queued_text())).await;
        if written.is_ok() {
            rig.count_turn();
        }
        let lines = raw_first();
        let while_task: Vec<String> = lines[at_result..end].iter().map(|l| kind(l)).collect();
        result(
            "#182 output after a result while a background task runs",
            &format!(
                "while the task ran, the CLI printed {while_task:?}; at its end: {:?}",
                lines[end..].iter().map(|l| kind(l)).collect::<Vec<_>>()
            ),
        );
        wrote = Some(written);
    } else {
        result(
            "#182 output after a result while a background task runs",
            &format!(
                "no end of the background task in 90 s after the result; lines of the turn: {:?}",
                raw_first().iter().map(|l| kind(l)).collect::<Vec<_>>()
            ),
        );
    }

    let mut queued_at_exit = false;
    match wrote {
        Some(Ok(prompt_turn)) => {
            // The turn of the CLI: `TurnStarted` with another turn ID, then
            // the command of `wait.sh`. The agent can call another tool
            // first (for example to read the output of the task).
            let cli = until(&mut events, TURN_LIMIT, |event| match event {
                DriverEvent::ToolCall { input, .. } => input.to_string().contains("wait.sh"),
                other => is_turn_end(other),
            })
            .await;
            let cli_turn = cli.iter().find_map(|event| match event {
                DriverEvent::TurnStarted { turn_id } if *turn_id != prompt_turn => Some(turn_id),
                _ => None,
            });
            if cli_turn.is_some() {
                rig.count_turn();
            }
            result(
                "#182 the driver and the turn of the CLI (#195)",
                &format!(
                    "the driver reported a turn of the CLI: {}; events {:?}",
                    cli_turn.is_some(),
                    live_common::briefs(&cli)
                ),
            );
            if matches!(cli.last(), Some(DriverEvent::ToolCall { .. })) && cli_turn.is_some() {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let states = lifecycles(&raw_first());
                queued_at_exit = states
                    .values()
                    .any(|states| states == &["queued".to_owned()]);
                result(
                    "#204 P3-2 state at the kill",
                    &format!(
                        "command_lifecycle states of each input: {:?}; an input queued and not \
                         started: {queued_at_exit}",
                        states.values().collect::<Vec<_>>()
                    ),
                );
                if !queued_at_exit {
                    result(
                        "#204 P3-2",
                        "not answered in this run: the CLI started the input before the kill (it \
                         took it at a tool boundary). Run the test again.",
                    );
                }
                assert_eq!(rig.kill_children(|owner| owner == member.as_str()), 1);
                let after = until(&mut events, EVENT_LIMIT, |event| {
                    matches!(event, DriverEvent::Exited { .. })
                })
                .await;
                println!(
                    "LIVE claude: after the kill: {:?}",
                    live_common::briefs(&after)
                );
            } else {
                let tool_call = matches!(cli.last(), Some(DriverEvent::ToolCall { .. }));
                let why = match (tool_call, cli_turn.is_some()) {
                    (true, _) => {
                        // A tool call with no separate turn of the CLI: the
                        // CLI may have run its own turn as a part of the
                        // turn of the input. Count it.
                        rig.count_turn();
                        "the driver reported no separate turn of the CLI, and `sh wait.sh` ran in \
                         the turn of the input, so the input started before an exit"
                    }
                    (false, true) => {
                        "the turn of the CLI ended with no call of `sh wait.sh`, so the input \
                         started after it, before an exit"
                    }
                    (false, false) => {
                        "the input ran with no turn of the CLI before it, so it started before an \
                         exit"
                    }
                };
                result(
                    "#204 P3-2",
                    &format!("not answered in this run: {why}. Run the test again."),
                );
                let prompt_done = cli.iter().any(|event| {
                    matches!(event, DriverEvent::TurnCompleted { turn_id, .. } if *turn_id == prompt_turn)
                });
                if !prompt_done {
                    let rest = until(&mut events, TURN_LIMIT, |event| {
                        matches!(event, DriverEvent::TurnCompleted { turn_id, .. } if *turn_id == prompt_turn)
                    })
                    .await;
                    println!("LIVE claude: the rest: {:?}", live_common::briefs(&rest));
                }
            }
        }
        Some(Err(error)) => result(
            "#204 P3-2",
            &format!(
                "not answered in this run: the driver refused the prompt ({error}): it read the \
                 turn of the CLI first. Run the test again."
            ),
        ),
        None => result(
            "#204 P3-2",
            "not answered in this run: the background task did not end",
        ),
    }
    let _ = driver.shutdown().await;
    drop(driver);

    if queued_at_exit {
        // Resume the session on a new process and a new bus URL. For 20 s,
        // send nothing: does the CLI run the queued input by itself?
        let resume_cli = recording_cli(&resume_dir, CLAUDE, &rig.executable);
        let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
        let (mut driver, mut events) = rig.driver(&member, Some(&resume_cli)).await;
        resumed(&rig, &mut driver, &mut events, &cfg, &session).await;
        let begin = Instant::now();
        let mut later = Vec::new();
        while begin.elapsed() < Duration::from_secs(20) {
            match tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
                Ok(Some(event)) => {
                    if matches!(event, DriverEvent::TurnStarted { .. }) {
                        rig.count_turn();
                    }
                    later.push(event);
                }
                Ok(None) => break,
                Err(_) => {}
            }
        }
        if later
            .iter()
            .any(|event| matches!(event, DriverEvent::TurnStarted { .. }))
            && !later.iter().any(is_turn_end)
        {
            later.extend(until(&mut events, TURN_LIMIT, is_turn_end).await);
        }
        let ran_by_itself = later
            .iter()
            .any(|event| matches!(event, DriverEvent::TurnStarted { .. }));
        let ran_text = text_of(&later).to_lowercase().contains(CODE);
        let resume_lines = recorded_raw(&resume_dir, CLAUDE);
        let printed = resume_lines.iter().any(|line| line.contains(CODE));
        let kinds: Vec<String> = resume_lines.iter().map(|l| kind(l)).collect();
        check_turn_cap(1, "the question after the resume");
        let out = turn(&rig, &mut driver, &mut events, "i3", ASK).await;
        let knows = text_of(&out).to_lowercase().contains(CODE);
        let answer = match (ran_by_itself && ran_text, knows) {
            (true, _) => {
                "YES: --resume replays it: the CLI ran the input by itself after the resume. A \
                 retry of its delivery gives the agent the input a second time (a duplicate)."
            }
            (false, true) => {
                "PARTLY: the resumed session holds the input (the agent knows its text), but the \
                 CLI did not run it by itself. A retry of its delivery gives the agent the input \
                 a second time."
            }
            (false, false) => {
                "NO: the input is lost with the process: the resumed session does not hold it, \
                 and the CLI did not run it. The retry of the supervisor is needed and gives no \
                 duplicate."
            }
        };
        result("#204 P3-2", answer);
        result(
            "#204 P3-2 facts",
            &format!(
                "a turn by itself in 20 s after the resume: {ran_by_itself} (with the code word: \
                 {ran_text}, events {:?}); the stdout after the resume holds the code word: \
                 {printed}; the agent knows the code word: {knows}; stdout kinds after the \
                 resume, before the question: {kinds:?}",
                live_common::briefs(&later)
            ),
        );
        assert_eq!(stop_of(&out), Some(StopReason::Completed));
        driver.shutdown().await.unwrap();
    }

    let mut lines = recorded_raw(&first_dir, CLAUDE);
    lines.extend(recorded_raw(&resume_dir, CLAUDE));
    long_result(&lines);
    let turns = rig.turns();
    // The log also holds the lines of the shutdown.
    rig.finish(TEST).await;
    let saved = records.finish();
    end_checks(TEST, &saved, &settings, &state);
    result(
        &format!("{TEST} turns"),
        &format!("{turns} turns (run total {})", turns_spent()),
    );
}
