//! The recordings of #459, issue 5 (`docs/design-agent-view.md`, section 12,
//! issue 5): one real turn of each CLI.
//!
//! - `gaps_1_codex_plan`: a Codex turn with the `update_plan` tool. It
//!   records `turn/plan/updated` and checks that the driver gives
//!   `DriverEvent::Plan`.
//! - `gaps_2_claude_subagent`: a Claude Code turn with a subagent (the tool
//!   `Agent`, also named `Task`). It records the `assistant` lines with a
//!   `parent_tool_use_id` and checks that the driver gives
//!   `DriverEvent::SubagentText` with the ID of the tool call.
//!
//! They run only when `AICHATROOMS_LIVE_TESTS=1`, on a machine where the CLI
//! is installed and logged in with the subscription. Each test spends one
//! real turn; the run spends at most [`TURN_CAP`] (2). Use the cheapest
//! model: `AICHATROOMS_LIVE_MODEL_CODEX` and `AICHATROOMS_LIVE_MODEL_CLAUDE`.
//!
//! Each test writes a scrubbed copy of the stdout of the CLI to
//! `records/<test>.stdout.jsonl` of the output folder (`AICHATROOMS_LIVE_OUT`,
//! else `src-tauri/target/tmp/live/live_history_gaps-<unix seconds>/`) and
//! the results to `results.md`. Before a copy goes into
//! `tests/fixtures/`, read each line: the repository is public.

mod live_common;

use std::path::Path;

use ai_chatrooms::drivers::{DriverEvent, StopReason};
use live_common::record::{Scrubber, leaks_in_output, out_dir, result};
use live_common::{Rig, live, model, recorder, started, stop_of, turn};

/// The most real turns of one run of this file.
const TURN_CAP: usize = 2;

/// The instructions of each agent of these tests.
const INSTRUCTIONS: &str =
    "You are a test agent. Do exactly what each user message says. Keep each reply short.";

/// The name of the one agent of each test.
const AGENT: &str = "tester";

/// Writes a scrubbed copy of the record file to the output folder, and fails
/// when the copy still has personal data or a token.
fn save(test: &str, record: &Path) -> Vec<serde_json::Value> {
    let raw = std::fs::read_to_string(record).unwrap_or_default();
    let clean = Scrubber::get().scrub(&raw);
    let dir = out_dir().join("records");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{test}.stdout.jsonl")), &clean).unwrap();
    let leaks = leaks_in_output();
    assert!(leaks.is_empty(), "the output folder has leaks: {leaks:?}");
    result(
        test,
        &format!(
            "{} lines in records/{test}.stdout.jsonl",
            clean.lines().count()
        ),
    );
    raw.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Fails before a turn when the run would go over [`TURN_CAP`].
fn check_cap(rig: &Rig) {
    assert!(
        rig.turns() < TURN_CAP,
        "the run stops at {TURN_CAP} real turns"
    );
}

/// 1. Codex: a turn with a plan of three steps (issue 5 (b)).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gaps_1_codex_plan() {
    if !live("gaps_1_codex_plan") {
        return;
    }
    const KEEPER: &str = "keeper";
    let rig = Rig::new(
        ai_chatrooms::drivers::codex::factory::new_factory(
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
    // The keeper starts the shared process behind the wrapper and keeps it.
    let (keeper, _keeper_events) = rig.driver(&rig.member(KEEPER), Some(&script)).await;
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) = started(&rig, &member, &cfg, None).await;
    check_cap(&rig);
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        "Use your plan tool (update_plan) to make a plan of exactly three short steps for \
         writing a haiku: mark the first step completed, the second in progress and the third \
         pending. Do not run any command and do not edit any file. Then reply with the word done.",
    )
    .await;
    driver.shutdown().await.unwrap();
    drop(keeper);
    let lines = save("gaps_1_codex_plan", &record);
    let updates = lines
        .iter()
        .filter(|line| line["method"] == "turn/plan/updated")
        .count();
    let plans: Vec<String> = out
        .iter()
        .filter_map(|event| match event {
            DriverEvent::Plan { explanation, steps } => Some(format!(
                "explanation {}, steps {:?}",
                explanation.is_some(),
                steps
                    .iter()
                    .map(|step| step.status.as_str())
                    .collect::<Vec<_>>()
            )),
            _ => None,
        })
        .collect();
    result(
        "gaps_1_codex_plan",
        &format!("turn/plan/updated lines {updates}; Plan events {plans:?}"),
    );
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    assert!(updates > 0, "the turn has no turn/plan/updated");
    assert_eq!(plans.len(), updates, "one Plan event for each update");
    rig.finish("gaps_1_codex_plan").await;
}

/// 2. Claude Code: a turn with a subagent that replies with text (issue 5
///    (c)).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gaps_2_claude_subagent() {
    if !live("gaps_2_claude_subagent") {
        return;
    }
    let rig = Rig::new(
        ai_chatrooms::drivers::claude::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::claude::factory::PROVIDER_ID,
            )
            .unwrap(),
        ),
        &[AGENT],
        &[],
    )
    .await;
    let member = rig.member(AGENT);
    let (model, effort) = model(&rig, &member).await;
    let (script, record) = recorder(rig.data.path(), &rig.executable);
    let cfg = rig.config(&member, model, effort, INSTRUCTIONS);
    let (mut driver, mut events, _id) = started(&rig, &member, &cfg, Some(&script)).await;
    check_cap(&rig);
    let out = turn(
        &rig,
        &mut driver,
        &mut events,
        "i1",
        "Start exactly one subagent with your Agent tool (also named Task), of the type \
         general-purpose. Its prompt: \"Reply with one short sentence about the sea. Use no \
         tool.\" Do not run any other tool. Then reply with the word done.",
    )
    .await;
    driver.shutdown().await.unwrap();
    let lines = save("gaps_2_claude_subagent", &record);
    let subagent_lines = lines
        .iter()
        .filter(|line| line["type"] == "assistant" && line["parent_tool_use_id"].is_string())
        .count();
    let calls: Vec<(String, String)> = out
        .iter()
        .filter_map(|event| match event {
            DriverEvent::ToolCall { id, name, .. } => Some((id.clone(), name.clone())),
            _ => None,
        })
        .collect();
    let texts: Vec<(String, usize)> = out
        .iter()
        .filter_map(|event| match event {
            DriverEvent::SubagentText { parent, text } => Some((parent.clone(), text.len())),
            _ => None,
        })
        .collect();
    let parents_known = texts
        .iter()
        .all(|(parent, _)| calls.iter().any(|(id, _)| id == parent));
    result(
        "gaps_2_claude_subagent",
        &format!(
            "assistant lines of a subagent {subagent_lines}; tool calls {:?}; SubagentText \
             (bytes) {:?}; each parent is a tool call of the turn: {parents_known}",
            calls.iter().map(|(_, name)| name).collect::<Vec<_>>(),
            texts.iter().map(|(_, len)| len).collect::<Vec<_>>()
        ),
    );
    assert_eq!(stop_of(&out), Some(StopReason::Completed));
    assert!(
        subagent_lines > 0,
        "the turn has no assistant line of a subagent"
    );
    assert!(!texts.is_empty(), "the driver gave no SubagentText");
    assert!(
        parents_known,
        "a SubagentText names no tool call of the turn"
    );
    rig.finish("gaps_2_claude_subagent").await;
}
