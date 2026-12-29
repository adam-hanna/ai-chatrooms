//! Live tests of the Claude Code driver with the real `claude` CLI (issue
//! #76; `docs/design.md`, section 9, "Live tests"; PRD 13).
//!
//! They run only when `AICHATROOMS_LIVE_TESTS=1`, on a machine where `claude`
//! is installed and logged in with the subscription. Each turn is real and
//! counts against the subscription of the user: keep the prompts short. Run
//! them one at a time (`--test-threads=1`). `live_common` has the rules.
//!
//! Set `AICHATROOMS_LIVE_MODEL_CLAUDE` to a model ID of `list_models` to use
//! that model (for example the cheapest one). Each test uses the effort
//! `low` when the model has it.

mod live_common;

use std::path::Path;
use std::time::{Duration, Instant};

use ai_chatrooms::cli_env::missing_flags;
use ai_chatrooms::drivers::claude::factory::{AUTH_STATUS_ARGS, new_factory};
use ai_chatrooms::drivers::{DriverEvent, StopReason};
use live_common::{
    EVENT_LIMIT, Rig, TURN_LIMIT, assert_tool_ok, briefs, input, is_turn_end, key_order, live,
    model, probe_env, recorder, resumed, started, stop_of, text_of, turn, until,
};

/// The instructions of each agent of these tests.
const INSTRUCTIONS: &str =
    "You are a test agent. Do exactly what each user message says. Keep each reply short.";

/// The name of the one agent of each test.
const AGENT: &str = "tester";

/// 1. `start` on an empty directory: the three start checks pass, and
///    `SessionReady` has the subscription route. Also: `claude --help` of the
///    installed CLI has each flag of the driver (issue #76, Claude item 1),
///    and the field names of `claude auth status --json` (Claude item 14).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claude_1_start_on_an_empty_directory() {
    if !live("claude_1_start_on_an_empty_directory") {
        return;
    }
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let env: Vec<(std::ffi::OsString, std::ffi::OsString)> = rig
        .service
        .env()
        .iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();

    // The help text of the installed CLI and the flag check.
    let help = live_common::cli_command(&rig.executable)
        .arg("--help")
        .env_clear()
        .envs(env.iter().cloned())
        .current_dir(rig.work.path())
        .output()
        .unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    let descriptor = rig.factory.descriptor();
    assert_eq!(
        missing_flags(
            &help,
            descriptor.required_flags,
            descriptor.undeclared_flags
        ),
        Vec::<String>::new()
    );
    let undeclared = missing_flags(&help, descriptor.required_flags, &[]);
    println!("LIVE claude: flags not in --help as a flag of their own: {undeclared:?}");
    println!(
        "LIVE claude: --help names \"--append-system-prompt[-file]\": {}",
        help.contains("--append-system-prompt[-file]")
    );
    let version = live_common::cli_command(&rig.executable)
        .arg("--version")
        .env_clear()
        .envs(env.iter().cloned())
        .output()
        .unwrap();
    let version = String::from_utf8(version.stdout).unwrap();
    let recorded = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "tests/fake_cli/claude/help-{}.txt",
        version.split_whitespace().next().unwrap_or_default()
    ));
    match std::fs::read_to_string(&recorded) {
        Ok(text) => {
            assert_eq!(text, help, "the recorded help text differs from the CLI");
            println!("LIVE claude: --help is the same as the recorded fixture");
        }
        Err(_) => println!("LIVE claude: no recorded help text for this version"),
    }

    // The field names of `claude auth status --json`. Only the names, and
    // the values of `loggedIn` and `authMethod`: the output holds the
    // e-mail address.
    let status = live_common::cli_command(&rig.executable)
        .args(AUTH_STATUS_ARGS)
        .env_clear()
        .envs(env.iter().cloned())
        .current_dir(rig.work.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    let mut names: Vec<&String> = value.as_object().unwrap().keys().collect();
    names.sort();
    println!(
        "LIVE claude: auth status exit {:?}, fields {names:?}, loggedIn {}, authMethod {}, \
         subscriptionType present {}",
        status.status.code(),
        value["loggedIn"],
        value["authMethod"],
        !value["subscriptionType"].is_null()
    );
    assert_eq!(value["loggedIn"], serde_json::Value::Bool(true));
    assert_eq!(value["authMethod"], "claude.ai");

    let (model, effort) = model(&rig, &rig.member(AGENT)).await;
    let cfg = rig.config(&rig.member(AGENT), model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) = started(&rig, &rig.member(AGENT), &cfg, None).await;
    driver.shutdown().await.unwrap();
    assert!(
        events
            .try_recv()
            .map_or(true, |event| matches!(event, DriverEvent::Exited { .. })),
        "no event but Exited after the start"
    );
    rig.finish("claude_1_start_on_an_empty_directory").await;
}

/// 2. One turn that calls the bus tool `send`: the real bus gets the message
///    from the member of the token, and the events have the order of the
///    contract. With `ENABLE_TOOL_SEARCH=false` no `ToolSearch` comes first
///    (Claude item 7).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claude_2_one_turn_sends_to_the_bus() {
    if !live("claude_2_one_turn_sends_to_the_bus") {
        return;
    }
    const BODY: &str = "live-send-claude-2";
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let (model, effort) = model(&rig, &rig.member(AGENT)).await;
    let member = rig.member(AGENT);
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) = started(&rig, &rig.member(AGENT), &cfg, None).await;

    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        &format!(
            "Call the tool mcp__room__send with to [\"human\"] and body \"{BODY}\". Then reply \
             with the word done."
        ),
    )
    .await;
    assert!(matches!(out[0], DriverEvent::TurnStarted { .. }));
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    assert!(
        out.iter()
            .any(|event| matches!(event, DriverEvent::Usage { .. }))
    );
    for event in &out[1..out.len() - 1] {
        assert!(
            matches!(
                event,
                DriverEvent::TextDelta { .. }
                    | DriverEvent::ToolCall { .. }
                    | DriverEvent::ToolResult { .. }
                    | DriverEvent::Usage { .. }
            ),
            "an unexpected event in the turn: {:?}",
            briefs(&out)
        );
    }
    assert_tool_ok(&out, "mcp__room__send");
    let first_tool = out.iter().find_map(|event| match event {
        DriverEvent::ToolCall { name, .. } => Some(name.as_str()),
        _ => None,
    });
    assert_eq!(first_tool, Some("mcp__room__send"), "no ToolSearch first");
    assert_eq!(rig.bodies_from(&member).await, [BODY]);

    driver.shutdown().await.unwrap();
    rig.finish("claude_2_one_turn_sends_to_the_bus").await;
}

/// 3. MCP isolation: with a `.mcp.json` in the working directory, the start
///    check passes (only `room` connected), `members` is callable, and the
///    agent calls no tool of another MCP server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claude_3_mcp_isolation() {
    if !live("claude_3_mcp_isolation") {
        return;
    }
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    std::fs::write(
        rig.work.path().join(".mcp.json"),
        r#"{"mcpServers":{"stray":{"command":"/usr/bin/true","args":[]}}}"#,
    )
    .unwrap();
    let (model, effort) = model(&rig, &rig.member(AGENT)).await;
    let member = rig.member(AGENT);
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) = started(&rig, &rig.member(AGENT), &cfg, None).await;

    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        "Call the tool mcp__room__members with no arguments. Then reply with the word done.",
    )
    .await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    assert_tool_ok(&out, "mcp__room__members");
    for event in &out {
        if let DriverEvent::ToolCall { name, .. } = event {
            assert!(
                !name.starts_with("mcp__") || name.starts_with("mcp__room__"),
                "a tool of another MCP server: {name}"
            );
        }
    }
    driver.shutdown().await.unwrap();
    rig.finish("claude_3_mcp_isolation").await;
}

/// 4. A kill of the process in a turn, through the process manager, then a
///    `resume` on a new driver: the agent knows the earlier turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claude_4_kill_in_a_turn_then_resume() {
    if !live("claude_4_kill_in_a_turn_then_resume") {
        return;
    }
    const WORD: &str = "heron-58";
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let (model, effort) = model(&rig, &rig.member(AGENT)).await;
    let member = rig.member(AGENT);
    let cfg = rig.config(&member, model.clone(), effort, INSTRUCTIONS);
    let (mut driver, mut events, id) = started(&rig, &rig.member(AGENT), &cfg, None).await;
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        &format!("Remember the code word {WORD}. Reply with the word ok."),
    )
    .await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));

    // The second turn runs a long shell command. The kill comes while it
    // runs.
    rig.count_turn();
    let before_tool = rig.descendants_outside_group(|owner| owner == member.as_str());
    driver
        .prompt(input(
            "i2",
            "Run the shell command `sleep 120` with the Bash tool. Then reply with the word done.",
        ))
        .await
        .unwrap();
    let before = until(&mut events, TURN_LIMIT, |event| {
        matches!(event, DriverEvent::ToolCall { .. }) || is_turn_end(event)
    })
    .await;
    assert!(
        matches!(before.last(), Some(DriverEvent::ToolCall { .. })),
        "the turn ended with no tool call: {:?}",
        briefs(&before)
    );
    // Claude Code starts the shell of the Bash tool in a new session, so the
    // group kill does not reach it. Kill only after the descendant recorder
    // saw it: then the stop of the child kills it. A command that the
    // recorder did not see stays alive (`docs/design.md`, section 4.5,
    // "Limits"); a fixed wait of 1 s is shorter than the interval of the
    // recorder (2 s).
    rig.wait_for_recorded_tool(|owner| owner == member.as_str(), &before_tool)
        .await;
    let killed = rig.kill_children(|owner| owner == member.as_str());
    assert_eq!(killed, 1);
    let after = until(&mut events, EVENT_LIMIT, |event| {
        matches!(event, DriverEvent::Exited { .. })
    })
    .await;
    println!("LIVE claude: after the kill: {:?}", briefs(&after));
    if let Some(stop) = stop_of(&after) {
        assert_eq!(stop, StopReason::Failed);
    }
    let _ = driver.shutdown().await;
    drop(driver);

    // A new driver resumes the session with a new bus URL.
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events) = rig.driver(&member, None).await;
    resumed(&rig, &mut driver, &mut events, &cfg, &id).await;
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i3",
        "What is the code word of my first message? Reply with the code word only.",
    )
    .await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    assert!(
        text_of(&out).to_lowercase().contains(WORD),
        "the resumed agent does not know the code word"
    );
    driver.shutdown().await.unwrap();
    rig.finish("claude_4_kill_in_a_turn_then_resume").await;
}

/// 5. A stray API key in the environment of the test: the agent environment
///    does not hold it, and the route is still the subscription.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claude_5_a_stray_api_key_is_removed() {
    if !live("claude_5_a_stray_api_key_is_removed") {
        return;
    }
    const FAKE_KEY: &str = "sk-ant-api03-live-test-fake-key-not-a-real-key";
    let stray = [("ANTHROPIC_API_KEY", FAKE_KEY)];
    assert!(probe_env(&stray).contains_key(std::ffi::OsStr::new("ANTHROPIC_API_KEY")));
    // `Rig::new` asserts that the agent environment has no route variable.
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &stray,
    )
    .await;
    assert!(
        rig.service
            .env()
            .iter()
            .all(|(_, value)| value.to_string_lossy() != FAKE_KEY)
    );
    let (model, effort) = model(&rig, &rig.member(AGENT)).await;
    let cfg = rig.config(&rig.member(AGENT), model, effort, INSTRUCTIONS);
    let (mut driver, _events, _id) = started(&rig, &rig.member(AGENT), &cfg, None).await;
    driver.shutdown().await.unwrap();
    rig.finish("claude_5_a_stray_api_key_is_removed").await;
}

/// Recordings for `docs/drivers.md` (issue #76, Claude item 7 and the note of
/// PR #143; issue #182, item 4). The CLI runs behind a wrapper that copies
/// its stdout to a file. Three turns:
///
/// - A long reply: the field order of its `result` line.
/// - After 15 s of idle time (the bus closes an idle connection at 10 s): a
///   bus call. The `status` of the bus in `system/init` of that turn.
/// - A background shell task: what the CLI prints after the `result` while
///   the task runs and when it ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn claude_6_recordings() {
    if !live("claude_6_recordings") {
        return;
    }
    const BODY: &str = "live-after-idle-claude";
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let (model, effort) = model(&rig, &rig.member(AGENT)).await;
    let member = rig.member(AGENT);
    let (script, record) = recorder(rig.data.path(), &rig.executable);
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) =
        started(&rig, &rig.member(AGENT), &cfg, Some(&script)).await;
    let raw = || -> Vec<String> {
        std::fs::read_to_string(&record)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let kind = |line: &str| -> String {
        let value: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
        format!(
            "{}/{}",
            value["type"].as_str().unwrap_or("?"),
            value["subtype"].as_str().unwrap_or("-")
        )
    };

    // A long reply.
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        "Reply with the numbers from 1 to 200 in order, separated by spaces, and nothing else.",
    )
    .await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    let lines = raw();
    let result = lines
        .iter()
        .rev()
        .find(|line| kind(line).starts_with("result/"))
        .unwrap();
    println!(
        "LIVE claude: a result line of {} bytes, key order {:?}",
        result.len(),
        key_order(result)
    );

    // A bus call after 15 s of idle time.
    tokio::time::sleep(Duration::from_secs(15)).await;
    let mark = raw().len();
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i2",
        &format!(
            "Call the tool mcp__room__send with to [\"human\"] and body \"{BODY}\". Then reply \
             with the word done."
        ),
    )
    .await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    assert_tool_ok(&out, "mcp__room__send");
    for line in &raw()[mark..] {
        if kind(line) == "system/init" {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            println!(
                "LIVE claude: system/init after 15 s idle: mcp_servers {}",
                value["mcp_servers"]
            );
        }
    }

    // A background task.
    let mark = raw().len();
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i3",
        "Use the Bash tool with run_in_background set to true to run the command `sleep 20`. Do \
         not wait for it. Reply with the word started.",
    )
    .await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    let at_result = raw().len();
    let begin = Instant::now();
    let mut later = Vec::new();
    while begin.elapsed() < Duration::from_secs(35) {
        if let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        {
            if matches!(event, DriverEvent::TurnStarted { .. }) {
                rig.count_turn();
            }
            later.push(event);
        }
    }
    println!(
        "LIVE claude: driver events in 35 s after the background turn: {:?}",
        briefs(&later)
    );
    let kinds: Vec<String> = raw()[mark..at_result].iter().map(|l| kind(l)).collect();
    println!("LIVE claude: lines of the background turn: {kinds:?}");
    let kinds: Vec<String> = raw()[at_result..].iter().map(|l| kind(l)).collect();
    println!("LIVE claude: lines after its result (35 s): {kinds:?}");
    // On 2.1.335 the CLI starts a turn by itself when the background task
    // ends. Since issue #195 the driver reports it: `TurnStarted`, its
    // events, and `TurnCompleted` with no input. Each turn counts.
    let results = kinds
        .iter()
        .filter(|kind| kind.starts_with("result/"))
        .count();
    let seen = later
        .iter()
        .filter(|event| matches!(event, DriverEvent::TurnStarted { .. }))
        .count();
    for _ in seen..results {
        rig.count_turn();
    }
    if seen > 0 && stop_of(&later).is_none() {
        later.extend(until(&mut events, TURN_LIMIT, is_turn_end).await);
    }
    assert_eq!(seen, results, "a TurnStarted for each turn of the CLI");
    for event in &later {
        if let DriverEvent::TurnCompleted { inputs, .. } = event {
            assert!(inputs.is_empty(), "a turn of the CLI lists no input");
        }
    }
    driver.shutdown().await.unwrap();
    rig.finish("claude_6_recordings").await;
}
