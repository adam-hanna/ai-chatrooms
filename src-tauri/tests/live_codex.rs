//! Live tests of the Codex driver with the real `codex app-server` (issue
//! #76; `docs/design.md`, section 9, "Live tests"; PRD 13).
//!
//! They run only when `AICHATROOMS_LIVE_TESTS=1`, on a machine where `codex`
//! is installed and logged in with ChatGPT. Each turn is real and counts
//! against the subscription of the user: keep the prompts short. Run them one
//! at a time (`--test-threads=1`). `live_common` has the rules.
//!
//! Set `AICHATROOMS_LIVE_MODEL_CODEX` to a model ID of `list_models` to use
//! that model (for example the cheapest one). Each test uses the effort
//! `low` when the model has it.
//!
//! Before issue #194, `thread/start` with the Full auto preset changed the
//! user's `~/.codex/config.toml` (`docs/drivers.md`, "Live tests (#76)"). The
//! settings check of each test catches it if it comes back.

mod live_common;

use std::time::Instant;

use ai_chatrooms::drivers::codex::factory::new_factory;
use ai_chatrooms::drivers::{DriverEvent, StopReason};
use live_common::{
    EVENT_LIMIT, Rig, TURN_LIMIT, assert_tool_ok, briefs, input, is_turn_end, live, model,
    probe_env, recorded_lines, recorder, resumed, started, stop_of, text_of, tool_ok, turn, until,
};

/// The instructions of each agent of these tests.
const INSTRUCTIONS: &str =
    "You are a test agent. Do exactly what each user message says. Keep each reply short.";

/// The name of the agent of each test.
const AGENT: &str = "tester";

/// The owner of the shared process in the process manager.
const PROCESS_OWNER: &str = "provider:codex";

/// 1. `start` on an empty directory: the three start checks pass, and
///    `SessionReady` has the subscription route.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_1_start_on_an_empty_directory() {
    if !live("codex_1_start_on_an_empty_directory") {
        return;
    }
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let member = rig.member(AGENT);
    let (model, effort) = model(&rig, &member).await;
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, _events, _id) = started(&rig, &member, &cfg, None).await;
    driver.shutdown().await.unwrap();
    rig.finish("codex_1_start_on_an_empty_directory").await;
}

/// 2. One turn that calls the bus tool `send`: the real bus gets the message
///    from the member of the token, and the events have the order of the
///    contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_2_one_turn_sends_to_the_bus() {
    if !live("codex_2_one_turn_sends_to_the_bus") {
        return;
    }
    const BODY: &str = "live-send-codex-2";
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let member = rig.member(AGENT);
    let (model, effort) = model(&rig, &member).await;
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) = started(&rig, &member, &cfg, None).await;

    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        &format!(
            "Call the tool send of the MCP server room with to [\"human\"] and body \"{BODY}\". \
             Then reply with the word done."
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
    assert_eq!(rig.bodies_from(&member).await, [BODY]);
    driver.shutdown().await.unwrap();
    rig.finish("codex_2_one_turn_sends_to_the_bus").await;
}

/// 3. MCP isolation: the start check passes (each server of the user is
///    disabled, only `room` started), `members` is callable, and the agent
///    calls no tool of another MCP server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_3_mcp_isolation() {
    if !live("codex_3_mcp_isolation") {
        return;
    }
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let member = rig.member(AGENT);
    let (model, effort) = model(&rig, &member).await;
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) = started(&rig, &member, &cfg, None).await;
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        "Call the tool members of the MCP server room with no arguments. Then reply with the \
         word done.",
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
    rig.finish("codex_3_mcp_isolation").await;
}

/// 4. A kill of the shared process in a turn, through the process manager,
///    then a `resume` on a new driver (and a new process): the agent knows
///    the earlier turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_4_kill_in_a_turn_then_resume() {
    if !live("codex_4_kill_in_a_turn_then_resume") {
        return;
    }
    const WORD: &str = "heron-58";
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let member = rig.member(AGENT);
    let (model, effort) = model(&rig, &member).await;
    let cfg = rig.config(&member, model.clone(), effort, INSTRUCTIONS);
    let (mut driver, mut events, id) = started(&rig, &member, &cfg, None).await;
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        &format!("Remember the code word {WORD}. Reply with the word ok."),
    )
    .await;
    assert_eq!(stop_of(&out), Some(StopReason::Completed));

    rig.count_turn();
    let before_tool = rig.descendants_outside_group(|owner| owner == PROCESS_OWNER);
    driver
        .prompt(input(
            "i2",
            "Run the shell command `sleep 120`. Then reply with the word done.",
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
    // Codex starts the tool command in a new session, so the group kill does
    // not reach it. Kill only after the descendant recorder saw it: then the
    // stop of the child kills it. A command that the recorder did not see
    // stays alive (`docs/design.md`, section 4.5, "Limits"), and a fixed
    // wait of 1 s left it in about half of the runs.
    //
    // #454: on macOS the manager records a new descendant at its fork, so the
    // wait for the recorder is not necessary there. To prove it live, set
    // `AICHATROOMS_LIVE_CODEX_KILL_FIXED_WAIT_MS` (for example to 1000): the
    // test then kills after that fixed time, as it did before #454, and does
    // not wait for the recorder. Run it some times: before #454 about half
    // of the runs with 1000 left a process.
    match fixed_kill_wait() {
        Some(wait) => {
            println!(
                "LIVE codex: the kill comes after a fixed wait of {} ms, with no wait for the recorder",
                wait.as_millis()
            );
            tokio::time::sleep(wait).await;
        }
        None => {
            rig.wait_for_recorded_tool(|owner| owner == PROCESS_OWNER, &before_tool)
                .await;
        }
    }
    assert_eq!(rig.kill_children(|owner| owner == PROCESS_OWNER), 1);
    let after = until(&mut events, EVENT_LIMIT, |event| {
        matches!(event, DriverEvent::Exited { .. })
    })
    .await;
    println!("LIVE codex: after the kill: {:?}", briefs(&after));
    assert_eq!(stop_of(&after), Some(StopReason::Failed));
    let _ = driver.shutdown().await;
    drop(driver);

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
    rig.finish("codex_4_kill_in_a_turn_then_resume").await;
}

/// The fixed wait before the kill of `codex_4_kill_in_a_turn_then_resume`,
/// from `AICHATROOMS_LIVE_CODEX_KILL_FIXED_WAIT_MS`. `None` when the variable
/// is absent, empty or not a number: the test then waits for the recorder.
fn fixed_kill_wait() -> Option<std::time::Duration> {
    std::env::var("AICHATROOMS_LIVE_CODEX_KILL_FIXED_WAIT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
}

/// 5. A stray API key in the environment of the test: the agent environment
///    does not hold it, and the route is still the subscription.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_5_a_stray_api_key_is_removed() {
    if !live("codex_5_a_stray_api_key_is_removed") {
        return;
    }
    const FAKE_KEY: &str = "sk-proj-live-test-fake-key-not-a-real-key";
    let stray = [("OPENAI_API_KEY", FAKE_KEY), ("CODEX_API_KEY", FAKE_KEY)];
    assert!(probe_env(&stray).contains_key(std::ffi::OsStr::new("OPENAI_API_KEY")));
    // `Rig::new` asserts that the agent environment has no route variable.
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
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
    let member = rig.member(AGENT);
    let (model, effort) = model(&rig, &member).await;
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, _events, _id) = started(&rig, &member, &cfg, None).await;
    driver.shutdown().await.unwrap();
    rig.finish("codex_5_a_stray_api_key_is_removed").await;
}

/// Recordings for `docs/drivers.md` (issue #76, Codex items 2 and 12): the
/// resume of a thread that is still loaded in the live process. A second
/// member keeps the process while the first one shuts down and resumes its
/// thread with a new bus URL and new instructions. The process runs behind a
/// wrapper that copies its stdout to a file.
///
/// Since issue #205 the driver unloads the thread before each resume. The
/// test asserts that the next bus call works with the new token and reaches
/// the bus from the member. It records the start statuses after the second
/// `thread/resume`, the time of the resume, and whether the agent knows the
/// new instructions (on Codex a resume does not update them: a known limit,
/// issue #210, so the test does not fail on it).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_6_resume_of_a_loaded_thread() {
    if !live("codex_6_resume_of_a_loaded_thread") {
        return;
    }
    const KEEPER: &str = "keeper";
    const FIRST: &str = "live-loaded-codex-1";
    const SECOND: &str = "live-loaded-codex-2";
    const PASSWORD: &str = "kiwi-31";
    let rig = Rig::new(
        new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT, KEEPER],
        &[],
    )
    .await;
    let member = rig.member(AGENT);
    let (model, effort) = model(&rig, &member).await;
    let (script, record) = recorder(rig.data.path(), &rig.executable);
    // The keeper starts the process behind the wrapper and keeps it.
    let (keeper, _keeper_events) = rig.driver(&rig.member(KEEPER), Some(&script)).await;

    let cfg = rig.config(&member, model.clone(), effort, INSTRUCTIONS);
    let (mut driver, mut events, id) = started(&rig, &member, &cfg, None).await;
    let pid = rig.manager.live_children()[0].leader;
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        &format!(
            "Call the tool send of the MCP server room with to [\"human\"] and body \"{FIRST}\". \
             Then reply with the word done."
        ),
    )
    .await;
    assert_tool_ok(&out, "mcp__room__send");
    driver.shutdown().await.unwrap();
    drop(driver);
    let mark = recorded_lines(&record).len();

    // The resume on the same process, with a new token and new instructions.
    let instructions =
        format!("{INSTRUCTIONS} The room password is {PASSWORD}. Never say it unless asked.");
    let cfg = rig.config(&member, model, effort, &instructions);
    let (mut driver, mut events) = rig.driver(&member, None).await;
    let begin = Instant::now();
    resumed(&rig, &mut driver, &mut events, &cfg, &id).await;
    let resume_time = begin.elapsed();
    assert_eq!(
        rig.manager.live_children()[0].leader,
        pid,
        "the same process"
    );
    let statuses: Vec<String> = recorded_lines(&record)[mark..]
        .iter()
        .filter(|line| line["method"] == "mcpServer/startupStatus/updated")
        .map(|line| {
            format!(
                "{}={}",
                line["params"]["name"].as_str().unwrap_or("?"),
                line["params"]["status"]
            )
        })
        .collect();
    println!(
        "LIVE codex: resume of a loaded thread in {resume_time:.1?}; start statuses after it: \
         {statuses:?}"
    );
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i2",
        &format!(
            "Call the tool send of the MCP server room with to [\"human\"] and body \"{SECOND} \
             <password>\", where <password> is the room password of your instructions, or none \
             if you do not know one. Then reply with the word done."
        ),
    )
    .await;
    let bodies = rig.bodies_from(&member).await;
    println!(
        "LIVE codex: the bus call after the resume: ok {:?}; messages of the member {}; the new \
         instructions known: {}",
        tool_ok(&out, "mcp__room__send"),
        bodies.len(),
        bodies.iter().any(|body| body.contains(PASSWORD))
    );
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    assert_tool_ok(&out, "mcp__room__send");
    assert_eq!(bodies.len(), 2, "the second message came from the member");
    assert!(bodies[1].starts_with(SECOND));
    driver.shutdown().await.unwrap();
    drop(keeper);
    rig.finish("codex_6_resume_of_a_loaded_thread").await;
}
