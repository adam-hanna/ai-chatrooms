//! Tests of `FakeDriver`.

use std::path::PathBuf;
use std::time::Duration;

use super::*;
use crate::bus_mcp::ToolError;
use crate::drivers::PlanStatus;
use crate::model::LaunchEnv;
use crate::process::{ChildSpec, ManagedChild, ProcessError, ProcessSpawner};

/// A spawner that the fake driver never calls.
struct NoSpawner;

#[async_trait]
impl ProcessSpawner for NoSpawner {
    async fn spawn(&self, _spec: ChildSpec) -> Result<ManagedChild, ProcessError> {
        Err(ProcessError::Io(std::io::Error::other(
            "no spawner in this test",
        )))
    }
}

/// A bus that records each call and answers with a fixed `seq`.
#[derive(Default)]
struct RecordingBus {
    calls: Mutex<Vec<(String, String, serde_json::Value)>>,
}

#[async_trait]
impl FakeBus for RecordingBus {
    async fn call(&self, url: &BusUrl, tool: &str, args: serde_json::Value) -> ToolOutcome {
        self.calls
            .lock()
            .unwrap()
            .push((url.expose().to_owned(), tool.to_owned(), args));
        if tool == "send" {
            Ok(json!({ "seq": 1, "delivered_to": ["reviewer"] }))
        } else {
            Err(ToolError::new("unknown tool"))
        }
    }
}

const URL: &str = "http://127.0.0.1:1/mcp/token";

fn cfg() -> LaunchConfig {
    LaunchConfig {
        launch_env: LaunchEnv::Native,
        cwd: PathBuf::from("/repo"),
        model: None,
        effort: None,
        instructions: "card".into(),
        bus_url: BusUrl::new(URL.to_owned()),
        permission_preset: PermissionPreset::FullAuto,
        repo_trust: crate::model::RepoTrust::Trusted,
    }
}

fn member() -> MemberId {
    MemberId::from("impl")
}

fn input(text: &str) -> TurnInput {
    TurnInput {
        id: InputId::new_v7(),
        text: text.to_owned(),
    }
}

struct Harness {
    provider: Arc<FakeProvider>,
    control: FakeControl,
    events: mpsc::Receiver<DriverEvent>,
    driver: Box<dyn AgentDriver>,
}

async fn harness(script: FakeScript) -> Harness {
    let (provider, control) = FakeProvider::new("fake");
    control.script(&member(), script);
    let (driver, events) = driver_for(&provider, member()).await;
    Harness {
        provider,
        control,
        events,
        driver,
    }
}

async fn driver_for(
    provider: &FakeProvider,
    member: MemberId,
) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
    driver_with_capacity(provider, member, crate::drivers::EVENT_CHANNEL_CAPACITY).await
}

async fn driver_with_capacity(
    provider: &FakeProvider,
    member: MemberId,
    capacity: usize,
) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
    let (tx, rx) = mpsc::channel(capacity);
    let driver = provider
        .create(DriverContext {
            member,
            executable: PathBuf::from("/bin/false"),
            env: Arc::new(AgentEnv::default()),
            spawner: Arc::new(NoSpawner),
            scratch_dir: PathBuf::from("/tmp"),
            events: tx,
            route: Route::Subscription,
        })
        .await
        .unwrap();
    (driver, rx)
}

async fn next(events: &mut mpsc::Receiver<DriverEvent>) -> DriverEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event in time")
        .expect("the channel is open")
}

/// Receives events until a `TurnCompleted` or `Exited`, and returns them.
async fn until_end(events: &mut mpsc::Receiver<DriverEvent>) -> Vec<DriverEvent> {
    let mut seen = Vec::new();
    loop {
        let event = next(events).await;
        let end = matches!(
            event,
            DriverEvent::TurnCompleted { .. }
                | DriverEvent::Exited { .. }
                | DriverEvent::StoppedByApp
        );
        seen.push(event);
        if end {
            return seen;
        }
    }
}

/// Waits until no task of the drivers of `control` runs, or fails.
async fn no_tasks_in_time(control: &FakeControl) {
    let wait = async {
        while control.live_tasks() > 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("each task of the fake driver stops");
}

/// Lets the turn task run, then tells if no event waits.
async fn nothing_waits(events: &mut mpsc::Receiver<DriverEvent>) -> bool {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    events.try_recv().is_err()
}

async fn started(h: &mut Harness) -> SessionId {
    let session = h.driver.start(&cfg()).await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::SessionReady {
            session_id: session.clone(),
            route: Route::Subscription
        }
    );
    session
}

fn turn(steps: Vec<FakeStep>) -> FakeScript {
    FakeScript {
        first_turn: FakeTurn::new(steps),
        ..FakeScript::default()
    }
}

#[tokio::test]
async fn a_script_runs_in_order_and_send_calls_the_fake_bus() {
    let mut h = harness(turn(vec![
        FakeStep::Text("hel".into()),
        FakeStep::Text("lo".into()),
        FakeStep::Send {
            to: vec!["reviewer".into()],
            body: "please review".into(),
            kind: Some(MessageKind::Task),
        },
        FakeStep::Error {
            message: "slow".into(),
            kind: ErrorKind::Other,
            recoverable: true,
        },
        FakeStep::Usage {
            context_tokens: 100,
            context_window: Some(1000),
            input: 10,
            output: 5,
        },
    ]))
    .await;
    let bus = Arc::new(RecordingBus::default());
    h.control.bus(bus.clone());
    started(&mut h).await;

    let first = input("first turn");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    let events = until_end(&mut h.events).await;
    let id = format!("{turn}-2");
    assert_eq!(
        events,
        vec![
            DriverEvent::TurnStarted {
                turn_id: turn.clone()
            },
            DriverEvent::TextDelta { text: "hel".into() },
            DriverEvent::TextDelta { text: "lo".into() },
            DriverEvent::ToolCall {
                id: id.clone(),
                name: "mcp__room__send".into(),
                input: json!({ "to": ["reviewer"], "body": "please review", "kind": "task" }),
            },
            DriverEvent::ToolResult {
                id,
                ok: true,
                summary: json!({ "seq": 1, "delivered_to": ["reviewer"] }).to_string(),
            },
            DriverEvent::Error {
                message: "slow".into(),
                kind: ErrorKind::Other,
                recoverable: true
            },
            DriverEvent::Usage {
                context_tokens: 100,
                context_window: Some(1000),
                input: 10,
                output: 5
            },
            DriverEvent::TurnCompleted {
                turn_id: turn,
                stop: StopReason::Completed,
                inputs: vec![first.id],
            },
        ]
    );
    let calls = bus.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![(
            URL.to_owned(),
            "send".to_owned(),
            json!({ "to": ["reviewer"], "body": "please review", "kind": "task" })
        )]
    );
    assert!(h.control.violations().is_empty());
}

/// `docs/design-m2.md`, section 6.5: a rate-limited turn is an `Error`
/// step with `RateLimited`, then `End(Failed)`. The driver sends the error
/// before the `TurnCompleted { Failed }` of its turn, as a real driver does.
#[tokio::test]
async fn a_rate_limit_step_comes_before_the_failed_end_of_its_turn() {
    let limit = FakeStep::Error {
        message: "You hit your usage limit.".into(),
        kind: ErrorKind::RateLimited {
            resets_at: Some(1_700_000_000_000),
        },
        recoverable: false,
    };
    let mut h = harness(turn(vec![limit, FakeStep::End(StopReason::Failed)])).await;
    started(&mut h).await;
    let first = input("first turn");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    assert_eq!(
        until_end(&mut h.events).await,
        vec![
            DriverEvent::TurnStarted {
                turn_id: turn.clone()
            },
            DriverEvent::Error {
                message: "You hit your usage limit.".into(),
                kind: ErrorKind::RateLimited {
                    resets_at: Some(1_700_000_000_000)
                },
                recoverable: false
            },
            DriverEvent::TurnCompleted {
                turn_id: turn,
                stop: StopReason::Failed,
                inputs: vec![first.id],
            },
        ]
    );
    // The driver lives on: the next prompt runs a turn.
    let second = input("second");
    h.driver.prompt(second).await.unwrap();
    assert!(matches!(
        until_end(&mut h.events).await.last(),
        Some(DriverEvent::TurnCompleted {
            stop: StopReason::Completed,
            ..
        })
    ));
    assert!(h.control.violations().is_empty());
}

/// #490: the step `Thinking` sends its event.
#[tokio::test]
async fn the_thinking_step_sends_its_event() {
    let steps = vec![
        FakeStep::Thinking {
            text: "I read".into(),
            new_part: true,
        },
        FakeStep::End(StopReason::Completed),
    ];
    let mut h = harness(turn(steps)).await;
    started(&mut h).await;
    h.driver.prompt(input("first turn")).await.unwrap();
    let events = until_end(&mut h.events).await;
    assert_eq!(
        events[1],
        DriverEvent::ThinkingDelta {
            text: "I read".into(),
            new_part: true,
        }
    );
}

/// #459, issue 5 (b) and (c): the steps `Plan` and `SubagentText` send their
/// events in the order of the script.
#[tokio::test]
async fn the_plan_and_subagent_text_steps_send_their_events() {
    let steps = vec![
        FakeStep::SubagentText {
            parent: "toolu_task".into(),
            text: "found".into(),
        },
        FakeStep::Plan {
            explanation: None,
            steps: vec![PlanStep {
                step: "read".into(),
                status: PlanStatus::Pending,
            }],
        },
        FakeStep::End(StopReason::Completed),
    ];
    let mut h = harness(turn(steps)).await;
    started(&mut h).await;
    let first = input("first turn");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    assert_eq!(
        until_end(&mut h.events).await,
        vec![
            DriverEvent::TurnStarted {
                turn_id: turn.clone()
            },
            DriverEvent::SubagentText {
                parent: "toolu_task".into(),
                text: "found".into(),
            },
            DriverEvent::Plan {
                explanation: None,
                steps: vec![PlanStep {
                    step: "read".into(),
                    status: PlanStatus::Pending,
                }],
            },
            DriverEvent::TurnCompleted {
                turn_id: turn,
                stop: StopReason::Completed,
                inputs: vec![first.id],
            },
        ]
    );
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn event_steps_after_end_arrive_after_turn_completed() {
    let call = DriverEvent::ToolCall {
        id: "t1".into(),
        name: "shell".into(),
        input: json!({}),
    };
    let late = DriverEvent::ToolResult {
        id: "t1".into(),
        ok: true,
        summary: "done".into(),
    };
    let compacted = DriverEvent::Compacted {
        cause: crate::drivers::CompactionCause::Provider,
        before_tokens: Some(9),
    };
    let mut h = harness(turn(vec![
        FakeStep::Event(call.clone()),
        FakeStep::End(StopReason::Interrupted),
        FakeStep::Event(late.clone()),
        FakeStep::Event(compacted.clone()),
        FakeStep::Text("not run".into()),
    ]))
    .await;
    started(&mut h).await;
    h.driver.prompt(input("x")).await.unwrap();
    let events = until_end(&mut h.events).await;
    assert_eq!(events[1], call);
    assert!(matches!(
        events[2],
        DriverEvent::TurnCompleted {
            stop: StopReason::Interrupted,
            ..
        }
    ));
    assert_eq!(next(&mut h.events).await, late);
    assert_eq!(next(&mut h.events).await, compacted);
    assert!(nothing_waits(&mut h.events).await);
    let violations = h.control.violations();
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("script error"), "{violations:?}");
}

#[tokio::test]
async fn the_first_turn_then_the_turns_in_order_then_the_rest() {
    let turn = |text: &str| FakeTurn::new(vec![FakeStep::Text(text.into())]);
    let script = FakeScript {
        first_turn: turn("first"),
        turns: vec![turn("one"), turn("two")],
        then: turn("then"),
        ..FakeScript::default()
    };
    let mut h = harness(script).await;
    started(&mut h).await;
    let mut texts = Vec::new();
    for _ in 0..5 {
        h.driver.prompt(input("x")).await.unwrap();
        for event in until_end(&mut h.events).await {
            if let DriverEvent::TextDelta { text } = event {
                texts.push(text);
            }
        }
    }
    assert_eq!(texts, ["first", "one", "two", "then", "then"]);
}

#[tokio::test]
async fn wait_stops_the_turn_until_release() {
    let mut h = harness(turn(vec![
        FakeStep::Wait("gate".into()),
        FakeStep::Text("after".into()),
    ]))
    .await;
    started(&mut h).await;
    h.driver.prompt(input("x")).await.unwrap();
    assert!(matches!(
        next(&mut h.events).await,
        DriverEvent::TurnStarted { .. }
    ));
    assert!(nothing_waits(&mut h.events).await, "the turn waits");
    h.control.release("other");
    assert!(nothing_waits(&mut h.events).await, "the turn still waits");

    h.control.release("gate");
    let events = until_end(&mut h.events).await;
    assert_eq!(
        events[0],
        DriverEvent::TextDelta {
            text: "after".into()
        }
    );
    assert!(matches!(
        events[1],
        DriverEvent::TurnCompleted {
            stop: StopReason::Completed,
            ..
        }
    ));
}

#[tokio::test]
async fn a_release_before_the_wait_is_kept() {
    let mut h = harness(turn(vec![FakeStep::Wait("gate".into())])).await;
    h.control.release("gate");
    started(&mut h).await;
    h.driver.prompt(input("x")).await.unwrap();
    let events = until_end(&mut h.events).await;
    assert!(matches!(
        events.last(),
        Some(DriverEvent::TurnCompleted { .. })
    ));
}

#[tokio::test]
async fn exit_sends_exited_and_no_turn_completed() {
    let mut h = harness(turn(vec![
        FakeStep::Text("a".into()),
        FakeStep::Exit(Some(1)),
        FakeStep::Text("never".into()),
    ]))
    .await;
    started(&mut h).await;
    h.driver.prompt(input("x")).await.unwrap();
    let events = until_end(&mut h.events).await;
    assert!(matches!(events[0], DriverEvent::TurnStarted { .. }));
    assert_eq!(events[1], DriverEvent::TextDelta { text: "a".into() });
    assert_eq!(events[2], DriverEvent::Exited { code: Some(1) });
    assert_eq!(events.len(), 3);
    assert!(
        nothing_waits(&mut h.events).await,
        "Exited is the last event"
    );
    // The test read `Exited` like a supervisor. A call after that fails,
    // and it is a violation: design 2.2 says "drop the driver".
    assert!(matches!(
        h.driver.prompt(input("y")).await,
        Err(DriverError::Exited { code: Some(1) })
    ));
    let violations = h.control.violations();
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("knew of Exited"), "{violations:?}");
}

/// M5 (`docs/design-m5.md`, section 18): the step `StoppedByApp` ends the
/// turn with `StoppedByApp` as the last event, and no `Exited` and no
/// `TurnCompleted`. A call after it fails as after an exit.
#[tokio::test]
async fn stopped_by_app_sends_stopped_by_app_and_no_exited() {
    let mut h = harness(turn(vec![
        FakeStep::Text("a".into()),
        FakeStep::StoppedByApp,
        FakeStep::Text("never".into()),
    ]))
    .await;
    started(&mut h).await;
    h.driver.prompt(input("x")).await.unwrap();
    let events = until_end(&mut h.events).await;
    assert!(matches!(events[0], DriverEvent::TurnStarted { .. }));
    assert_eq!(events[1], DriverEvent::TextDelta { text: "a".into() });
    assert_eq!(events[2], DriverEvent::StoppedByApp);
    assert_eq!(events.len(), 3);
    assert!(
        nothing_waits(&mut h.events).await,
        "StoppedByApp is the last event"
    );
    assert!(matches!(
        h.driver.prompt(input("y")).await,
        Err(DriverError::Exited { .. })
    ));
}

#[tokio::test]
async fn a_call_while_exited_is_still_in_the_channel_is_no_violation_but_a_second_one_is() {
    let mut h = harness(FakeScript::default()).await;
    started(&mut h).await;
    assert!(h.control.exit(&member(), Some(1)));
    // Let the `Exited` event go into the channel, and do not read it.
    no_tasks_in_time(&h.control).await;
    assert!(matches!(
        h.driver.prompt(input("x")).await,
        Err(DriverError::Exited { code: Some(1) })
    ));
    assert!(h.control.violations().is_empty());
    // Each call on a dead driver gives `Exited`, also one that the fake does
    // not support. This one comes after an `Exited` error: a violation.
    assert!(matches!(
        h.driver.list_models().await,
        Err(DriverError::Exited { code: Some(1) })
    ));
    assert_eq!(
        h.control.violations().len(),
        1,
        "{:?}",
        h.control.violations()
    );
}

#[tokio::test]
async fn each_call_on_a_dead_driver_gives_exited() {
    let mut h = harness(FakeScript::default()).await;
    started(&mut h).await;
    assert!(h.control.exit(&member(), Some(4)));
    let exited =
        |result: DriverResult<()>| matches!(result, Err(DriverError::Exited { code: Some(4) }));
    assert!(exited(h.driver.compact(None).await));
    assert!(exited(
        h.driver
            .set_model(Some(FAKE_MODEL), Some(Effort::Low))
            .await
    ));
    assert!(exited(
        h.driver
            .set_permission_preset(PermissionPreset::FullAuto)
            .await
    ));
    assert!(exited(
        h.driver
            .answer_permission(PermissionId::from("p"), Decision::Allow)
            .await
    ));
    assert!(matches!(
        h.driver.list_sessions(Path::new("/")).await,
        Err(DriverError::Exited { code: Some(4) })
    ));
    assert!(matches!(
        h.driver.list_models().await,
        Err(DriverError::Exited { code: Some(4) })
    ));
}

#[tokio::test]
async fn a_prompt_before_the_supervisor_can_see_exited_is_no_violation() {
    // Round 2 review of PR #80, P2-1: an idle member crashes while the actor
    // has a claim answer, and the actor calls `prompt` before it reads the
    // `Exited` event. That actor is correct.
    let mut h = harness(FakeScript::default()).await;
    started(&mut h).await;
    assert!(h.control.exit(&member(), Some(1)));
    assert!(matches!(
        h.driver.prompt(input("x")).await,
        Err(DriverError::Exited { code: Some(1) })
    ));
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::Exited { code: Some(1) }
    );
    h.driver.shutdown().await.unwrap();
    assert!(
        h.control.violations().is_empty(),
        "{:?}",
        h.control.violations()
    );
}

#[tokio::test]
async fn no_event_arrives_after_shutdown_returned() {
    // Round 2 review of PR #80, P3-1: `exit`, then `shutdown`.
    let mut h = harness(FakeScript::default()).await;
    started(&mut h).await;
    assert!(h.control.exit(&member(), None));
    h.driver.shutdown().await.unwrap();
    // What the channel holds now came before the return of `shutdown`.
    while h.events.try_recv().is_ok() {}
    drop(h.driver);
    drop(h.control);
    drop(h.provider);
    assert_eq!(drain(h.events).await, Vec::<DriverEvent>::new());
}

#[tokio::test]
async fn control_exit_stops_a_waiting_turn_with_exited() {
    let mut h = harness(turn(vec![FakeStep::Wait("never".into())])).await;
    assert!(!h.control.exit(&MemberId::from("nobody"), None));
    started(&mut h).await;
    h.driver.prompt(input("x")).await.unwrap();
    assert!(matches!(
        next(&mut h.events).await,
        DriverEvent::TurnStarted { .. }
    ));
    assert!(h.control.exit(&member(), None));
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::Exited { code: None }
    );
    assert!(nothing_waits(&mut h.events).await);
    // A second exit does nothing, and a release gives no event.
    assert!(!h.control.exit(&member(), None));
    h.control.release("never");
    assert!(nothing_waits(&mut h.events).await);
}

#[tokio::test]
#[should_panic(expected = "one turn at a time")]
async fn prompt_in_a_running_turn_panics() {
    let mut h = harness(turn(vec![FakeStep::Wait("gate".into())])).await;
    started(&mut h).await;
    h.driver.prompt(input("one")).await.unwrap();
    let _ = h.driver.prompt(input("two")).await;
}

#[tokio::test]
async fn a_second_prompt_in_a_task_is_a_violation_that_the_test_can_read() {
    let mut h = harness(turn(vec![FakeStep::Wait("gate".into())])).await;
    started(&mut h).await;
    let mut driver = h.driver;
    // An actor task panics. A test that does not join it reads the list.
    let task = tokio::spawn(async move {
        driver.prompt(input("one")).await.unwrap();
        let _ = driver.prompt(input("two")).await;
    });
    assert!(task.await.is_err());
    let violations = h.control.violations();
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(
        violations[0].contains("one turn at a time"),
        "{violations:?}"
    );
}

#[tokio::test]
async fn interrupt_ends_the_turn_with_interrupted_and_its_steered_inputs() {
    let mut h = harness(turn(vec![FakeStep::Wait("gate".into())])).await;
    started(&mut h).await;
    let first = input("one");
    let steered = input("urgent");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    h.driver.steer(steered.clone()).await.unwrap();
    h.driver.interrupt().await.unwrap();
    let events = until_end(&mut h.events).await;
    assert_eq!(
        events.last(),
        Some(&DriverEvent::TurnCompleted {
            turn_id: turn,
            stop: StopReason::Interrupted,
            inputs: vec![first.id, steered.id],
        })
    );
    h.control.release("gate");
    assert!(nothing_waits(&mut h.events).await);
    h.driver.interrupt().await.unwrap();
    assert!(nothing_waits(&mut h.events).await);
    h.driver.prompt(input("two")).await.unwrap();
    assert!(h.control.violations().is_empty());
}

/// M4 (`docs/design-m4.md`, section 15): the script of each steer.
fn steers(steps: Vec<FakeStep>, steers: Vec<FakeSteer>) -> FakeScript {
    FakeScript {
        steers,
        ..turn(steps)
    }
}

#[tokio::test]
async fn a_held_steer_runs_as_the_next_turn_with_a_new_id() {
    let mut h = harness(steers(
        vec![FakeStep::Wait("gate".into())],
        vec![FakeSteer::Hold {
            gate: None,
            steps: vec![FakeStep::Text("held".into())],
        }],
    ))
    .await;
    started(&mut h).await;
    let first = input("one");
    let steered = input("urgent");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::TurnStarted {
            turn_id: turn.clone()
        }
    );
    h.driver.steer(steered.clone()).await.unwrap();
    h.control.release("gate");
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::TurnCompleted {
            turn_id: turn.clone(),
            stop: StopReason::Completed,
            inputs: vec![first.id],
        }
    );
    let DriverEvent::TurnStarted { turn_id: held } = next(&mut h.events).await else {
        panic!("the held turn starts");
    };
    assert_ne!(held, turn);
    assert_eq!(
        until_end(&mut h.events).await,
        vec![
            DriverEvent::TextDelta {
                text: "held".into()
            },
            DriverEvent::TurnCompleted {
                turn_id: held,
                stop: StopReason::Completed,
                inputs: vec![steered.id],
            },
        ]
    );
    // The next steer takes the default: the running turn takes it.
    h.driver.prompt(input("two")).await.unwrap();
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn an_interrupt_cancels_a_held_steer_that_did_not_start() {
    let mut h = harness(steers(
        vec![FakeStep::Wait("gate".into())],
        vec![FakeSteer::Hold {
            gate: Some("held".into()),
            steps: Vec::new(),
        }],
    ))
    .await;
    started(&mut h).await;
    let first = input("one");
    let steered = input("urgent");
    h.driver.prompt(first.clone()).await.unwrap();
    next(&mut h.events).await;
    h.driver.steer(steered.clone()).await.unwrap();
    h.control.release("gate");
    let events = until_end(&mut h.events).await;
    assert!(
        matches!(events.last(), Some(DriverEvent::TurnCompleted { inputs, .. }) if *inputs == vec![first.id.clone()])
    );
    // While the steer is held: no steer, and a prompt is refused.
    assert!(matches!(
        h.driver.steer(input("again")).await,
        Err(DriverError::NotSteerable(_))
    ));
    assert!(matches!(
        h.driver.prompt(input("two")).await,
        Err(DriverError::TurnRunning)
    ));
    assert_eq!(h.control.violations().len(), 1);
    h.driver.interrupt().await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::InputsCancelled {
            inputs: vec![steered.id]
        }
    );
    // The gate of the held turn no longer starts a turn.
    h.control.release("held");
    assert!(nothing_waits(&mut h.events).await);
    h.driver.prompt(input("three")).await.unwrap();
}

/// Issue #352: `HoldPastInterrupt`. The held turn starts after the
/// interrupt (rows 21 and 16 of section 7.6): the interrupt with no running
/// turn cancels nothing, and the turn starts at its gate and lists the held
/// input. While the running turn still runs, an interrupt cancels it as
/// `Hold` does.
#[tokio::test]
async fn a_held_steer_past_the_interrupt_starts_after_it() {
    let mut h = harness(steers(
        vec![FakeStep::Wait("gate".into())],
        vec![FakeSteer::HoldPastInterrupt {
            gate: Some("held".into()),
            steps: vec![FakeStep::End(StopReason::Interrupted)],
        }],
    ))
    .await;
    started(&mut h).await;
    let first = input("one");
    let steered = input("urgent");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    next(&mut h.events).await;
    h.driver.steer(steered.clone()).await.unwrap();
    h.control.release("gate");
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::TurnCompleted {
            turn_id: turn.clone(),
            stop: StopReason::Completed,
            inputs: vec![first.id],
        }
    );
    // The interrupt of row 21: no `InputsCancelled`, no event.
    h.driver.interrupt().await.unwrap();
    assert!(nothing_waits(&mut h.events).await);
    // The held turn starts late, and its end lists the held input.
    h.control.release("held");
    let DriverEvent::TurnStarted { turn_id: held } = next(&mut h.events).await else {
        panic!("the held turn starts after the interrupt");
    };
    assert_ne!(held, turn);
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::TurnCompleted {
            turn_id: held,
            stop: StopReason::Interrupted,
            inputs: vec![steered.id],
        }
    );
    assert!(nothing_waits(&mut h.events).await);
    h.driver.prompt(input("two")).await.unwrap();
    assert!(h.control.violations().is_empty());

    // An interrupt while the running turn still runs cancels the held input.
    let mut h = harness(steers(
        vec![FakeStep::Wait("gate".into())],
        vec![FakeSteer::HoldPastInterrupt {
            gate: None,
            steps: Vec::new(),
        }],
    ))
    .await;
    started(&mut h).await;
    let first = input("one");
    let steered = input("urgent");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    next(&mut h.events).await;
    h.driver.steer(steered.clone()).await.unwrap();
    h.driver.interrupt().await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::InputsCancelled {
            inputs: vec![steered.id]
        }
    );
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::TurnCompleted {
            turn_id: turn,
            stop: StopReason::Interrupted,
            inputs: vec![first.id],
        }
    );
    assert!(nothing_waits(&mut h.events).await);
}

#[tokio::test]
async fn an_interrupt_cancels_the_held_steer_and_keeps_the_taken_one() {
    let mut h = harness(steers(
        vec![FakeStep::Wait("gate".into())],
        vec![
            FakeSteer::Take,
            FakeSteer::Hold {
                gate: None,
                steps: Vec::new(),
            },
        ],
    ))
    .await;
    started(&mut h).await;
    let first = input("one");
    let taken = input("taken");
    let held = input("held");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    next(&mut h.events).await;
    h.driver.steer(taken.clone()).await.unwrap();
    h.driver.steer(held.clone()).await.unwrap();
    h.driver.interrupt().await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::InputsCancelled {
            inputs: vec![held.id]
        }
    );
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::TurnCompleted {
            turn_id: turn,
            stop: StopReason::Interrupted,
            inputs: vec![first.id, taken.id],
        }
    );
    assert!(nothing_waits(&mut h.events).await);
}

#[tokio::test]
async fn a_cancelled_steer_gives_inputs_cancelled_and_a_failed_steer_an_error() {
    let mut h = harness(steers(
        vec![FakeStep::Wait("gate".into())],
        vec![
            FakeSteer::Cancel,
            FakeSteer::Fail(FakeSteerError::NotSteerable),
            FakeSteer::Fail(FakeSteerError::Exited),
        ],
    ))
    .await;
    started(&mut h).await;
    // No turn runs: nothing is written.
    assert!(matches!(
        h.driver.steer(input("early")).await,
        Err(DriverError::NotSteerable(_))
    ));
    let first = input("one");
    let cancelled = input("cancelled");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    next(&mut h.events).await;
    h.driver.steer(cancelled.clone()).await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::InputsCancelled {
            inputs: vec![cancelled.id]
        }
    );
    assert!(matches!(
        h.driver.steer(input("refused")).await,
        Err(DriverError::NotSteerable(_))
    ));
    assert!(matches!(
        h.driver.steer(input("gone")).await,
        Err(DriverError::Exited { .. })
    ));
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::Exited { code: None }
    );
    let _ = turn;
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn calls_lists_each_call_and_launches_each_config() {
    let mut h = harness(FakeScript::default()).await;
    assert!(h.control.calls(&member()).is_empty());
    h.driver.list_models().await.unwrap();
    let session = started(&mut h).await;
    h.driver.prompt(input("first turn text")).await.unwrap();
    until_end(&mut h.events).await;
    h.driver.compact(None).await.unwrap();
    assert!(matches!(
        next(&mut h.events).await,
        DriverEvent::Compacted {
            cause: CompactionCause::Requested,
            ..
        }
    ));
    h.driver.shutdown().await.unwrap();
    h.driver.shutdown().await.unwrap();

    // A new driver of the same member resumes the session.
    let (mut driver, mut events) = driver_for(&h.provider, member()).await;
    driver.resume(&cfg(), &session).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));

    assert_eq!(
        h.control.calls(&member()),
        vec![
            FakeCall::ListModels,
            FakeCall::Start,
            FakeCall::Prompt("first turn text".into()),
            FakeCall::Compact(None),
            FakeCall::Shutdown,
            FakeCall::Shutdown,
            FakeCall::Resume(session),
        ]
    );
    let launches = h.control.launches(&member());
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[1].bus_url.expose(), URL);
    assert_eq!(h.control.members(), [member()]);
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn a_call_after_shutdown_or_after_a_dropped_future_is_a_violation() {
    let mut h = harness(FakeScript {
        start: FakeStart::Hang,
        ..FakeScript::default()
    })
    .await;
    // The supervisor drops a hanging start at its time limit.
    assert!(
        tokio::time::timeout(Duration::from_millis(20), h.driver.start(&cfg()))
            .await
            .is_err()
    );
    let _ = h.driver.list_models().await;
    h.driver.shutdown().await.unwrap();
    let _ = h.driver.list_models().await;
    let violations = h.control.violations();
    assert_eq!(violations.len(), 2, "{violations:?}");
    assert!(
        violations[0].contains("dropped call future"),
        "{violations:?}"
    );
    assert!(violations[1].contains("after shutdown"), "{violations:?}");
}

#[tokio::test]
async fn start_and_resume_follow_the_script_and_its_sequences() {
    let script = FakeScript {
        starts: vec![
            FakeStart::LoginNeeded,
            FakeStart::StartCheck(StartCheck::BusConnection),
        ],
        resumes: vec![FakeResume::UnknownSession, FakeResume::Fail],
        ..FakeScript::default()
    };
    let mut h = harness(script).await;
    assert!(matches!(
        h.driver.start(&cfg()).await,
        Err(DriverError::LoginNeeded(_))
    ));
    assert!(matches!(
        h.driver.start(&cfg()).await,
        Err(DriverError::StartCheck {
            check: StartCheck::BusConnection,
            ..
        })
    ));
    assert!(nothing_waits(&mut h.events).await, "no SessionReady");
    let s = SessionId::from("s");
    assert!(matches!(
        h.driver.resume(&cfg(), &s).await,
        Err(DriverError::UnknownSession(id)) if id == "s"
    ));
    assert!(matches!(
        h.driver.resume(&cfg(), &s).await,
        Err(DriverError::Protocol(_))
    ));
    // The sequences are used up: `start` and `resume` apply.
    started(&mut h).await;
    h.driver.resume(&cfg(), &s).await.unwrap();
    assert!(matches!(
        next(&mut h.events).await,
        DriverEvent::SessionReady { .. }
    ));
}

#[tokio::test]
async fn resume_that_exits_sends_exited() {
    let mut h = harness(FakeScript {
        resume: FakeResume::Exited(Some(2)),
        ..FakeScript::default()
    })
    .await;
    let result = h.driver.resume(&cfg(), &SessionId::from("s")).await;
    assert!(matches!(result, Err(DriverError::Exited { code: Some(2) })));
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::Exited { code: Some(2) }
    );
    assert!(nothing_waits(&mut h.events).await);
}

#[tokio::test]
async fn a_model_not_in_the_list_is_refused() {
    let mut h = harness(FakeScript::default()).await;
    let mut other = cfg();
    other.model = Some("other".into());
    assert!(matches!(
        h.driver.start(&other).await,
        Err(DriverError::InvalidConfig(_))
    ));
    other.model = Some(FAKE_MODEL.into());
    h.driver.start(&other).await.unwrap();
}

#[tokio::test]
async fn a_rejected_turn_makes_prompt_fail_with_no_turn() {
    let mut h = harness(FakeScript {
        first_turn: FakeTurn::rejected(),
        ..FakeScript::default()
    })
    .await;
    started(&mut h).await;
    assert!(matches!(
        h.driver.prompt(input("x")).await,
        Err(DriverError::Protocol(_))
    ));
    assert!(nothing_waits(&mut h.events).await, "no TurnStarted");
    // The member can prompt again: no turn runs.
    h.driver.prompt(input("y")).await.unwrap();
}

#[tokio::test]
async fn a_pending_call_needs_a_reader_of_the_events() {
    let flood = crate::drivers::EVENT_CHANNEL_CAPACITY + 44;
    let script = FakeScript {
        errors_before_ready: flood,
        first_turn: FakeTurn {
            deltas_before_return: flood,
            ..FakeTurn::default()
        },
        ..FakeScript::default()
    };
    let mut h = harness(script.clone()).await;
    // With no reader, `start` cannot return.
    assert!(
        tokio::time::timeout(Duration::from_millis(100), h.driver.start(&cfg()))
            .await
            .is_err()
    );

    // A supervisor that reads while the call is pending gets each event.
    let mut h = harness(script).await;
    {
        let launch = cfg();
        let mut seen = Vec::new();
        let start = h.driver.start(&launch);
        tokio::pin!(start);
        let session = loop {
            tokio::select! {
                result = &mut start => break result.unwrap(),
                Some(event) = h.events.recv() => seen.push(event),
            }
        };
        while let Ok(event) = h.events.try_recv() {
            seen.push(event);
        }
        assert_eq!(seen.len(), flood + 1);
        assert_eq!(
            seen.last(),
            Some(&DriverEvent::SessionReady {
                session_id: session,
                route: Route::Subscription
            })
        );
    }
    let prompt = h.driver.prompt(input("x"));
    tokio::pin!(prompt);
    let mut deltas = 0;
    loop {
        tokio::select! {
            result = &mut prompt => { result.unwrap(); break; }
            Some(event) = h.events.recv() => {
                if matches!(event, DriverEvent::TextDelta { .. }) { deltas += 1; }
            }
        }
    }
    let rest = until_end(&mut h.events).await;
    deltas += rest
        .iter()
        .filter(|event| matches!(event, DriverEvent::TextDelta { .. }))
        .count();
    assert_eq!(deltas, flood);
}

#[tokio::test]
async fn scripts_by_text_by_member_and_by_default() {
    let (provider, control) = FakeProvider::new("fake");
    let turn_text = |text: &str| FakeScript {
        first_turn: FakeTurn::new(vec![FakeStep::Text(text.into())]),
        ..FakeScript::default()
    };
    control.default_script(turn_text("default"));
    control.script_for_text("PROMPT-REVIEWER", turn_text("reviewer"));
    control.script(&MemberId::from("c"), turn_text("by id"));

    let mut texts = Vec::new();
    for (id, instructions) in [
        ("a", "card PROMPT-REVIEWER"),
        ("b", "card PROMPT-REVIEWER"),
        ("c", "card"),
    ] {
        let (mut driver, mut events) = driver_for(&provider, MemberId::from(id)).await;
        let mut launch = cfg();
        launch.instructions = instructions.into();
        driver.start(&launch).await.unwrap();
        driver.prompt(input("x")).await.unwrap();
        for event in until_end(&mut events).await {
            if let DriverEvent::TextDelta { text } = event {
                texts.push(text);
            }
        }
    }
    // A text script applies to one member only.
    assert_eq!(texts, ["reviewer", "default", "by id"]);
    assert_eq!(
        control.members(),
        [
            MemberId::from("a"),
            MemberId::from("b"),
            MemberId::from("c")
        ]
    );
}

#[tokio::test]
async fn the_default_script_and_the_credential_state_come_from_the_control() {
    let (provider, control) = FakeProvider::new("fake");
    assert_eq!(provider.descriptor().id, ProviderId::from("fake"));
    let env = AgentEnv::default();
    assert_eq!(
        provider
            .credential_state(Path::new("/x"), &env, &NoSpawner)
            .await,
        CredentialState::Subscription
    );
    control.set_credential_state(CredentialState::LoginNeeded);
    assert_eq!(
        provider
            .credential_state(Path::new("/x"), &env, &NoSpawner)
            .await,
        CredentialState::LoginNeeded
    );
    control.default_script(FakeScript {
        start: FakeStart::Ok {
            route: Route::ApiKey,
        },
        ..FakeScript::default()
    });
    let (mut driver, mut events) = driver_for(&provider, member()).await;
    driver.start(&cfg()).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            route: Route::ApiKey,
            ..
        }
    ));
}

#[tokio::test]
async fn a_driver_moves_into_a_spawned_task() {
    let (provider, control) = FakeProvider::new("fake");
    let (mut driver, mut events) = driver_for(&provider, member()).await;
    // `Box<dyn AgentDriver>` is `Send`, and so is each future of the trait.
    let task = tokio::spawn(async move {
        let session = driver.start(&cfg()).await.unwrap();
        driver.prompt(input("x")).await.unwrap();
        (driver, session)
    });
    let (_driver, session) = task.await.unwrap();
    assert!(
        matches!(next(&mut events).await, DriverEvent::SessionReady { session_id, .. } if session_id == session)
    );
    let end = until_end(&mut events).await;
    assert!(matches!(
        end.last(),
        Some(DriverEvent::TurnCompleted { .. })
    ));
    assert_eq!(control.calls(&member()).len(), 2);
    let factory: Arc<dyn DriverFactory> = provider;
    assert_eq!(factory.descriptor().id, ProviderId::from("fake"));
    // M4: the display name is in the catalog entry of the fake.
    assert_eq!(FakeProvider::entry().display_name, "Fake");
}

/// M4 (`docs/design-m4.md`, section 15): the two knobs of the fake. The
/// scripted credential states come in order, then the set state. The
/// scripted route of `SessionReady` wins over the script and over
/// `DriverContext::route`: the fake has no start check of the route.
#[tokio::test]
async fn the_credential_and_route_knobs_script_the_checks_and_session_ready() {
    let (provider, control) = FakeProvider::new("fake");
    control.set_credential_state(CredentialState::LoginNeeded);
    control.script_credential_states(vec![
        CredentialState::ApiKey,
        CredentialState::OtherCredential,
    ]);
    let mut vars = std::collections::BTreeMap::new();
    vars.insert("A".into(), "1".into());
    let env = AgentEnv::from_vars(vars);
    let path = Path::new("/nonexistent/fake-cli");
    let mut states = Vec::new();
    for _ in 0..3 {
        states.push(provider.credential_state(path, &env, &NoSpawner).await);
    }
    assert_eq!(
        states,
        [
            CredentialState::ApiKey,
            CredentialState::OtherCredential,
            CredentialState::LoginNeeded
        ]
    );
    assert_eq!(control.credential_envs(), vec![env.clone(); 3]);

    control.set_ready_route(Some(Route::ApiKey));
    let (mut driver, mut events) = driver_for(&provider, member()).await;
    driver.start(&cfg()).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            route: Route::ApiKey,
            ..
        }
    ));
    let creates = control.creates(&member());
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0].route, Route::Subscription);
    // `None` gives the route of the script again.
    control.set_ready_route(None);
    let session = SessionId::from("s");
    driver.resume(&cfg(), &session).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady {
            route: Route::Subscription,
            ..
        }
    ));
    assert!(control.violations().is_empty());
}

/// Drains each event until the channel closes.
async fn drain(mut events: mpsc::Receiver<DriverEvent>) -> Vec<DriverEvent> {
    let mut seen = Vec::new();
    while let Some(event) = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("the channel closes in time")
    {
        seen.push(event);
    }
    seen
}

/// Round 2 review of PR #80, P3-2: the events of the steps after `End` all
/// arrive, also when the turn task ends its turn before `prompt` returns.
///
/// A regression guard, not a proof: it also passes with the start signal of
/// `prompt` removed, because the race needs a rare schedule. The start signal
/// makes the race impossible by construction (the task cannot end its turn
/// before `prompt` stored its abort handle).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn late_events_after_end_are_never_lost() {
    let late = |n: u32| {
        FakeStep::Event(DriverEvent::ToolResult {
            id: n.to_string(),
            ok: true,
            summary: String::new(),
        })
    };
    let steps = vec![
        FakeStep::End(StopReason::Completed),
        late(1),
        late(2),
        late(3),
    ];
    for round in 0..2000_u32 {
        let (provider, control) = FakeProvider::new("fake");
        control.default_script(turn(steps.clone()));
        let (mut driver, events) = driver_for(&provider, member()).await;
        driver.start(&cfg()).await.unwrap();
        driver.prompt(input("x")).await.unwrap();
        // Wait until the task is done, then close the channel.
        let mut events = events;
        let mut seen = Vec::new();
        while seen.len() < 6 {
            seen.push(next(&mut events).await);
        }
        drop(driver);
        drop(control);
        drop(provider);
        seen.extend(drain(events).await);
        let late_ids: Vec<&str> = seen
            .iter()
            .filter_map(|event| match event {
                DriverEvent::ToolResult { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(late_ids, ["1", "2", "3"], "round {round}: {seen:?}");
    }
}

/// The ends of a turn and of a driver are final, also on a multi-thread
/// runtime where the turn task runs on another thread (review of PR #80).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_event_passes_an_exit_or_an_interrupt_under_stress() {
    let steps: Vec<FakeStep> = (0..100).map(|i| FakeStep::Text(i.to_string())).collect();
    for round in 0..3000_u32 {
        let (provider, control) = FakeProvider::new("fake");
        control.default_script(turn(steps.clone()));
        let (mut driver, mut events) = driver_for(&provider, member()).await;
        driver.start(&cfg()).await.unwrap();
        assert!(matches!(
            next(&mut events).await,
            DriverEvent::SessionReady { .. }
        ));
        driver.prompt(input("x")).await.unwrap();
        // Read a varying count of events first, so that the end hits the
        // turn at different places.
        let mut seen = Vec::new();
        for _ in 0..(round % 30) {
            seen.push(next(&mut events).await);
        }
        let by_exit = round % 2 == 0;
        if by_exit {
            control.exit(&member(), Some(9));
            // A drop of the driver closes it, also for an `Exited` that is
            // not sent yet. Wait until the exit task has sent it.
            no_tasks_in_time(&control).await;
        } else {
            driver.interrupt().await.unwrap();
        }
        drop(driver);
        drop(control);
        drop(provider);
        seen.extend(drain(events).await);

        let ends: Vec<usize> = seen
            .iter()
            .enumerate()
            .filter(|(_, event)| {
                matches!(
                    event,
                    DriverEvent::TurnCompleted { .. } | DriverEvent::Exited { .. }
                )
            })
            .map(|(index, _)| index)
            .collect();
        let last = seen.len() - 1;
        if by_exit {
            assert_eq!(
                seen[last],
                DriverEvent::Exited { code: Some(9) },
                "round {round}: {seen:?}"
            );
            // A turn that completed before the exit is the one other end.
            assert!(ends.len() <= 2, "round {round}");
        } else {
            assert_eq!(
                ends,
                [last],
                "round {round}: one TurnCompleted, the last event"
            );
        }
    }
}

/// Round 1 review of PR #83, P2-1: an abort of the owner of a driver (the
/// member actor) drops the driver. Its turn task stops, and the turn makes no
/// bus call after the drop.
#[tokio::test]
async fn a_dropped_driver_stops_its_turn_and_calls_no_bus() {
    let (provider, control) = FakeProvider::new("fake");
    control.default_script(turn(vec![
        FakeStep::Wait("gate".into()),
        FakeStep::Send {
            to: vec!["reviewer".into()],
            body: "from a dead core".into(),
            kind: None,
        },
    ]));
    let bus = Arc::new(RecordingBus::default());
    control.bus(bus.clone());
    let (mut driver, mut events) = driver_for(&provider, member()).await;
    let owner = tokio::spawn(async move {
        driver.start(&cfg()).await.unwrap();
        driver.prompt(input("x")).await.unwrap();
        std::future::pending::<()>().await;
    });
    // The turn waits at its gate.
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::SessionReady { .. }
    ));
    assert!(matches!(
        next(&mut events).await,
        DriverEvent::TurnStarted { .. }
    ));
    assert_eq!(control.live_tasks(), 1);

    owner.abort();
    assert!(owner.await.unwrap_err().is_cancelled());
    // The drop aborted the turn task: it stops without a release.
    no_tasks_in_time(&control).await;
    control.release("gate");
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(bus.calls.lock().unwrap().is_empty());
    assert!(nothing_waits(&mut events).await);
    assert!(control.violations().is_empty());
}

/// `Core::abort` with the token of the fake: when it returns, no task of the
/// drivers of the core runs, on a multi-thread runtime too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_abort_waits_for_the_turn_tasks_of_a_fake_provider() {
    use crate::cli_env::{ProviderOptions, ProviderService};
    use crate::events::{EventSink, RecordingSink};
    use crate::hub::HubHandle;
    use crate::state::{Core, CoreParts};
    use crate::store::{DATABASE_FILE, Store};
    use crate::supervisor::supervisor_channel;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let providers = ProviderService::start_with(
        Vec::new(),
        store.clone(),
        Arc::clone(&sink),
        crate::process::ProcessManager::without_watchdog(store.process_log()),
        ProviderOptions::for_fake_providers(Default::default(), &[]),
    )
    .await;
    // A long turn that is never idle: the actor reads its events.
    let steps: Vec<FakeStep> = (0..20_000).map(|_| FakeStep::Text("x".into())).collect();
    for round in 0..100 {
        let (hub, _hub_rx) = HubHandle::channel(1);
        let (supervisors, _supervisor_rx) = supervisor_channel();
        let parts = CoreParts::new(
            "n",
            "v",
            store.clone(),
            hub,
            supervisors,
            Arc::clone(&providers),
            Arc::clone(&sink),
        );
        let (provider, control) = FakeProvider::new("fake");
        control.hold_core_token(parts.token().downgrade());
        // The member actor holds a token, as the manager gives one to each.
        let actor_token = parts.token();
        control.default_script(turn(steps.clone()));
        let (mut driver, mut events) = driver_for(&provider, member()).await;
        let (running, mut turn_runs) = tokio::sync::mpsc::channel::<()>(1);
        let actor = tokio::spawn(async move {
            let _token = actor_token;
            driver.start(&cfg()).await.unwrap();
            driver.prompt(input("x")).await.unwrap();
            let _ = running.send(()).await;
            while events.recv().await.is_some() {}
        });
        let core = Core::from_parts(parts.with_task(actor));
        turn_runs.recv().await;
        tokio::time::timeout(Duration::from_secs(10), core.abort())
            .await
            .expect("abort returns");
        assert_eq!(
            control.live_tasks(),
            0,
            "round {round}: a turn task runs after Core::abort"
        );
        assert!(control.violations().is_empty());
        drop(provider);
    }
}

/// Review of PR #96, P1-1: no event arrives after the drop of a driver
/// returned, also when its turn task runs on another worker at that moment.
/// Without the close in `Drop` (only the abort), events follow the drop in
/// about 2 % of the rounds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_event_arrives_after_the_drop_returned() {
    let steps: Vec<FakeStep> = (0..200).map(|i| FakeStep::Text(i.to_string())).collect();
    for round in 0..5000_u32 {
        let (provider, control) = FakeProvider::new("fake");
        control.default_script(turn(steps.clone()));
        let (mut driver, mut events) = driver_for(&provider, member()).await;
        driver.start(&cfg()).await.unwrap();
        driver.prompt(input("x")).await.unwrap();
        for _ in 0..(round % 30) {
            next(&mut events).await;
        }
        if round % 3 == 0 {
            // An exit task that has not sent `Exited` yet is closed too.
            control.exit(&member(), None);
        }
        drop(driver);
        let after_drop = events.len();
        no_tasks_in_time(&control).await;
        assert_eq!(
            events.len(),
            after_drop,
            "round {round}: an event arrived after the drop returned"
        );
    }
}

/// Review of PR #96, P3-1: a drop aborts each task of the driver, also the
/// exit task that waits for room in a full channel while the receiver lives.
#[tokio::test]
async fn a_drop_stops_an_exit_task_that_waits_for_room() {
    let (provider, control) = FakeProvider::new("fake");
    let (mut driver, events) = driver_with_capacity(&provider, member(), 1).await;
    // `SessionReady` fills the one place, and nobody reads it.
    driver.start(&cfg()).await.unwrap();
    assert!(control.exit(&member(), None));
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(control.live_tasks(), 1, "the exit task waits for room");
    drop(driver);
    no_tasks_in_time(&control).await;
    assert_eq!(events.len(), 1);
}

/// Waits until no task of the drivers of `control` runs, with a short
/// deadline for the stress tests. Returns `false` on a timeout.
async fn no_tasks_within(control: &FakeControl, limit: Duration) -> bool {
    let wait = async {
        while control.live_tasks() > 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(limit, wait).await.is_ok()
}

/// Review round 2 of PR #96, P3-1: a `control.exit` that races the drop on
/// another thread. The exit task must end with no help of the receiver: the
/// channel is full, the receiver lives, and nobody reads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_that_races_the_drop_leaves_no_task() {
    for round in 0..20_000_u32 {
        let (provider, control) = FakeProvider::new("fake");
        let (mut driver, events) = driver_with_capacity(&provider, member(), 1).await;
        // `SessionReady` fills the one place.
        driver.start(&cfg()).await.unwrap();
        let exit = tokio::spawn({
            let control = control.clone();
            async move { control.exit(&member(), None) }
        });
        let dropper = tokio::spawn(async move { drop(driver) });
        exit.await.unwrap();
        dropper.await.unwrap();
        assert!(
            no_tasks_within(&control, Duration::from_secs(1)).await,
            "round {round}: a task of the driver waits for room after the drop"
        );
        drop(events);
    }
}

/// A bus that counts each call that starts after the test closed the driver.
#[derive(Default)]
struct LateBus {
    closed: std::sync::atomic::AtomicBool,
    late: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl FakeBus for LateBus {
    async fn call(&self, _url: &BusUrl, _tool: &str, _args: serde_json::Value) -> ToolOutcome {
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            self.late.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(json!({ "seq": 1, "delivered_to": [] }))
    }
}

/// Review round 2 of PR #96, P2-2: no bus call starts after `drop` or
/// `shutdown` returned, also when the turn task runs on another worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_bus_call_starts_after_the_drop_or_shutdown_returned() {
    let steps: Vec<FakeStep> = (0..60)
        .map(|_| FakeStep::Send {
            to: vec!["reviewer".into()],
            body: "b".into(),
            kind: None,
        })
        .collect();
    for round in 0..20_000_u32 {
        let (provider, control) = FakeProvider::new("fake");
        control.default_script(turn(steps.clone()));
        let bus = Arc::new(LateBus::default());
        control.bus(bus.clone());
        let (mut driver, mut events) = driver_for(&provider, member()).await;
        driver.start(&cfg()).await.unwrap();
        driver.prompt(input("x")).await.unwrap();
        // 19 and 2 have no common factor, so each close runs after each
        // count of events.
        for _ in 0..(round % 19) {
            next(&mut events).await;
        }
        if round % 2 == 0 {
            drop(driver);
            bus.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        } else {
            driver.shutdown().await.unwrap();
            bus.closed.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(driver);
        }
        assert!(no_tasks_within(&control, Duration::from_secs(5)).await);
        assert_eq!(
            bus.late.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "round {round}: a bus call started after the close returned"
        );
    }
}

/// A bus that crashes the member in its call, as a test of a crash during a
/// send can do.
struct ExitingBus {
    control: FakeControl,
}

#[async_trait]
impl FakeBus for ExitingBus {
    async fn call(&self, _url: &BusUrl, _tool: &str, _args: serde_json::Value) -> ToolOutcome {
        self.control.exit(&member(), Some(3));
        Ok(json!({}))
    }
}

/// A bus that holds the driver and drops it in the first poll of its call,
/// which the rule of `FakeBus` forbids. It records the panic text.
#[derive(Default)]
struct DroppingBus {
    driver: Mutex<Option<Box<dyn AgentDriver>>>,
    panic: Mutex<Option<String>>,
}

#[async_trait]
impl FakeBus for DroppingBus {
    async fn call(&self, _url: &BusUrl, _tool: &str, _args: serde_json::Value) -> ToolOutcome {
        let driver = self.driver.lock().unwrap().take();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(driver)));
        if let Err(payload) = result {
            let text = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| {
                    payload
                        .downcast_ref::<&str>()
                        .map(|text| (*text).to_owned())
                })
                .unwrap_or_default();
            *self.panic.lock().unwrap() = Some(text);
        }
        Ok(json!({}))
    }
}

/// A bus that drops the driver in the first poll of its call gets a panic
/// with a clear text, not a hang of the test thread.
#[tokio::test]
async fn a_bus_that_drops_the_driver_in_its_call_panics_with_a_clear_text() {
    let (provider, control) = FakeProvider::new("fake");
    control.default_script(turn(vec![FakeStep::Send {
        to: vec!["reviewer".into()],
        body: "b".into(),
        kind: None,
    }]));
    let bus = Arc::new(DroppingBus::default());
    control.bus(bus.clone());
    let (mut driver, mut events) = driver_for(&provider, member()).await;
    driver.start(&cfg()).await.unwrap();
    driver.prompt(input("x")).await.unwrap();
    *bus.driver.lock().unwrap() = Some(driver);
    // The `ToolCall` comes before the bus call.
    loop {
        if let DriverEvent::ToolCall { .. } = next(&mut events).await {
            break;
        }
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let text = loop {
        if let Some(text) = bus.panic.lock().unwrap().clone() {
            break text;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no panic from the drop in the bus call"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert!(
        text.contains("a FakeBus dropped or shut down the driver in the first poll"),
        "{text}"
    );
}

/// The first poll of a bus call runs under the start lock: a bus that calls
/// `FakeControl::exit` there does not block.
#[tokio::test]
async fn a_bus_that_exits_the_member_in_its_call_does_not_block() {
    let mut h = harness(turn(vec![FakeStep::Send {
        to: vec!["reviewer".into()],
        body: "b".into(),
        kind: None,
    }]))
    .await;
    h.control.bus(Arc::new(ExitingBus {
        control: h.control.clone(),
    }));
    started(&mut h).await;
    h.driver.prompt(input("x")).await.unwrap();
    let events = until_end(&mut h.events).await;
    assert_eq!(events.last(), Some(&DriverEvent::Exited { code: Some(3) }));
    no_tasks_in_time(&h.control).await;
}

// M3 (`docs/design-m3.md`, sections 5.1 and 14).

fn permission(id: &str) -> FakeStep {
    FakeStep::PermissionRequest {
        id: PermissionId::from(id),
        tool: "Bash".into(),
        input: json!({ "command": "touch x" }),
        key: format!(r#"{{"command":"touch x","id":"{id}"}}"#),
        note: Some("a note".into()),
        shell: None,
    }
}

/// A request that the turn does not wait for.
fn unwaited(id: &str) -> FakeStep {
    let FakeStep::PermissionRequest {
        id,
        tool,
        input,
        key,
        note,
        shell: _,
    } = permission(id)
    else {
        unreachable!()
    };
    FakeStep::Event(DriverEvent::PermissionRequest(Box::new(
        PermissionRequest {
            id,
            tool,
            input,
            key,
            note,
            shell: None,
        },
    )))
}

fn request_id(event: &DriverEvent) -> Option<&str> {
    match event {
        DriverEvent::PermissionRequest(request) => Some(request.id.as_str()),
        _ => None,
    }
}

fn closed(id: &str) -> DriverEvent {
    DriverEvent::PermissionClosed {
        id: PermissionId::from(id),
    }
}

#[tokio::test]
async fn a_permission_request_waits_for_its_answer_and_allow_continues() {
    let mut h = harness(turn(vec![permission("p1"), FakeStep::Text("after".into())])).await;
    started(&mut h).await;
    let turn = h.driver.prompt(input("one")).await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::TurnStarted {
            turn_id: turn.clone()
        }
    );
    let request = next(&mut h.events).await;
    let DriverEvent::PermissionRequest(request) = request else {
        panic!("{request:?}");
    };
    assert_eq!(request.tool, "Bash");
    assert_eq!(request.input, json!({ "command": "touch x" }));
    assert_eq!(request.note.as_deref(), Some("a note"));
    assert!(nothing_waits(&mut h.events).await, "the turn waits");
    assert_eq!(
        h.control.open_permissions(&member()),
        [PermissionId::from("p1")]
    );

    // An answer to another ID changes nothing.
    h.driver
        .answer_permission(PermissionId::from("other"), Decision::Allow)
        .await
        .unwrap();
    assert!(nothing_waits(&mut h.events).await);
    h.driver
        .answer_permission(PermissionId::from("p1"), Decision::Allow)
        .await
        .unwrap();
    let events = until_end(&mut h.events).await;
    assert_eq!(
        events,
        [
            DriverEvent::TextDelta {
                text: "after".into()
            },
            DriverEvent::TurnCompleted {
                turn_id: turn,
                stop: StopReason::Completed,
                inputs: events_inputs(&events),
            }
        ]
    );
    // A second answer after the turn: `Ok`, and nothing.
    h.driver
        .answer_permission(PermissionId::from("p1"), Decision::Allow)
        .await
        .unwrap();
    assert!(nothing_waits(&mut h.events).await);
    assert!(h.control.open_permissions(&member()).is_empty());
    let calls = h.control.calls(&member());
    assert_eq!(
        calls[calls.len() - 3..],
        [
            FakeCall::AnswerPermission(PermissionId::from("other"), Decision::Allow),
            FakeCall::AnswerPermission(PermissionId::from("p1"), Decision::Allow),
            FakeCall::AnswerPermission(PermissionId::from("p1"), Decision::Allow),
        ]
    );
    assert!(h.control.violations().is_empty());
}

/// The inputs of the `TurnCompleted` in `events`.
fn events_inputs(events: &[DriverEvent]) -> Vec<InputId> {
    events
        .iter()
        .find_map(|event| match event {
            DriverEvent::TurnCompleted { inputs, .. } => Some(inputs.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_deny_continues_and_the_fake_records_its_reason() {
    let mut h = harness(turn(vec![permission("p1"), FakeStep::Text("after".into())])).await;
    started(&mut h).await;
    h.driver.prompt(input("one")).await.unwrap();
    next(&mut h.events).await;
    next(&mut h.events).await;
    let deny = Decision::Deny {
        reason: Some("not in this repo".into()),
    };
    h.driver
        .answer_permission(PermissionId::from("p1"), deny.clone())
        .await
        .unwrap();
    let events = until_end(&mut h.events).await;
    assert!(matches!(events[0], DriverEvent::TextDelta { .. }));
    assert!(matches!(
        events[1],
        DriverEvent::TurnCompleted {
            stop: StopReason::Completed,
            ..
        }
    ));
    assert_eq!(
        h.control.calls(&member()).last(),
        Some(&FakeCall::AnswerPermission(PermissionId::from("p1"), deny))
    );
}

#[tokio::test]
async fn deny_and_stop_ends_the_turn_and_closes_each_other_open_request() {
    let mut h = harness(turn(vec![
        unwaited("p1"),
        permission("p2"),
        FakeStep::Text("never".into()),
    ]))
    .await;
    started(&mut h).await;
    let first = input("one");
    let turn = h.driver.prompt(first.clone()).await.unwrap();
    next(&mut h.events).await;
    assert_eq!(request_id(&next(&mut h.events).await), Some("p1"));
    assert_eq!(request_id(&next(&mut h.events).await), Some("p2"));
    assert_eq!(
        h.control.open_permissions(&member()),
        [PermissionId::from("p1"), PermissionId::from("p2")]
    );
    h.driver
        .answer_permission(PermissionId::from("p2"), Decision::DenyAndStop)
        .await
        .unwrap();
    assert_eq!(
        until_end(&mut h.events).await,
        [
            closed("p1"),
            DriverEvent::TurnCompleted {
                turn_id: turn,
                stop: StopReason::Interrupted,
                inputs: vec![first.id],
            }
        ]
    );
    assert!(nothing_waits(&mut h.events).await);
    assert!(h.control.open_permissions(&member()).is_empty());
    // A repeat is harmless.
    h.driver
        .answer_permission(PermissionId::from("p2"), Decision::DenyAndStop)
        .await
        .unwrap();
    assert!(nothing_waits(&mut h.events).await);
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn an_interrupt_closes_the_open_request_before_turn_completed() {
    let mut h = harness(turn(vec![permission("p1")])).await;
    started(&mut h).await;
    let turn = h.driver.prompt(input("one")).await.unwrap();
    next(&mut h.events).await;
    next(&mut h.events).await;
    h.driver.interrupt().await.unwrap();
    let events = until_end(&mut h.events).await;
    assert_eq!(events[0], closed("p1"));
    assert!(matches!(
        &events[1],
        DriverEvent::TurnCompleted { turn_id, stop: StopReason::Interrupted, .. } if *turn_id == turn
    ));
    // The answer after the close changes nothing.
    h.driver
        .answer_permission(PermissionId::from("p1"), Decision::Allow)
        .await
        .unwrap();
    assert!(nothing_waits(&mut h.events).await);
}

#[tokio::test]
async fn a_closed_step_ends_a_request_and_the_end_of_a_turn_closes_the_rest() {
    let mut h = harness(turn(vec![
        unwaited("p1"),
        FakeStep::PermissionClosed(PermissionId::from("p1")),
        unwaited("p2"),
        FakeStep::Compacted {
            cause: CompactionCause::Provider,
            before: Some(1_000),
        },
    ]))
    .await;
    started(&mut h).await;
    let turn = h.driver.prompt(input("one")).await.unwrap();
    next(&mut h.events).await;
    let events = until_end(&mut h.events).await;
    assert_eq!(request_id(&events[0]), Some("p1"));
    assert_eq!(events[1], closed("p1"));
    assert_eq!(request_id(&events[2]), Some("p2"));
    assert_eq!(
        events[3],
        DriverEvent::Compacted {
            cause: CompactionCause::Provider,
            before_tokens: Some(1_000)
        }
    );
    assert_eq!(events[4], closed("p2"));
    assert!(matches!(
        &events[5],
        DriverEvent::TurnCompleted { turn_id, stop: StopReason::Completed, .. } if *turn_id == turn
    ));
    assert_eq!(events.len(), 6);
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn an_exit_closes_each_open_request_before_exited() {
    let mut h = harness(turn(vec![unwaited("p1"), permission("p2")])).await;
    started(&mut h).await;
    h.driver.prompt(input("one")).await.unwrap();
    for _ in 0..3 {
        next(&mut h.events).await;
    }
    assert!(h.control.exit(&member(), Some(1)));
    assert_eq!(
        until_end(&mut h.events).await,
        [
            closed("p1"),
            closed("p2"),
            DriverEvent::Exited { code: Some(1) }
        ]
    );
    assert!(h.control.open_permissions(&member()).is_empty());
    assert!(nothing_waits(&mut h.events).await);
    no_tasks_in_time(&h.control).await;
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn an_exit_step_closes_the_open_request_before_exited() {
    let mut h = harness(turn(vec![unwaited("p1"), FakeStep::Exit(Some(2))])).await;
    started(&mut h).await;
    h.driver.prompt(input("one")).await.unwrap();
    next(&mut h.events).await;
    assert_eq!(
        until_end(&mut h.events).await[1..],
        [closed("p1"), DriverEvent::Exited { code: Some(2) }]
    );
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn compact_sends_the_scripted_events_then_returns_the_result() {
    let mut h = harness(FakeScript {
        calls: vec![
            FakeStep::SetPresetResult(Err(FakeFailure::RestartNeeded)),
            FakeStep::Compacted {
                cause: CompactionCause::Requested,
                before: Some(900),
            },
            FakeStep::Usage {
                context_tokens: 300,
                context_window: Some(1_000),
                input: 0,
                output: 0,
            },
            FakeStep::CompactResult(Ok(())),
            FakeStep::CompactResult(Err(FakeFailure::Protocol)),
        ],
        ..FakeScript::default()
    })
    .await;
    started(&mut h).await;
    h.driver.compact(Some("keep".into())).await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::Compacted {
            cause: CompactionCause::Requested,
            before_tokens: Some(900)
        }
    );
    assert!(matches!(
        next(&mut h.events).await,
        DriverEvent::Usage {
            context_tokens: 300,
            ..
        }
    ));
    // A failed compaction sends no confirmation.
    assert!(matches!(
        h.driver.compact(None).await,
        Err(DriverError::Protocol(_))
    ));
    assert!(nothing_waits(&mut h.events).await);
    // The default: a confirmation and `Ok`.
    h.driver.compact(None).await.unwrap();
    assert_eq!(
        next(&mut h.events).await,
        DriverEvent::Compacted {
            cause: CompactionCause::Requested,
            before_tokens: None
        }
    );
    // The step of another kind stayed for its own call.
    assert!(matches!(
        h.driver
            .set_permission_preset(PermissionPreset::EditWorktree)
            .await,
        Err(DriverError::RestartNeeded(_))
    ));
    h.driver
        .set_permission_preset(PermissionPreset::Ask)
        .await
        .unwrap();
    let calls = h.control.calls(&member());
    assert_eq!(
        calls[1..],
        [
            FakeCall::Compact(Some("keep".into())),
            FakeCall::Compact(None),
            FakeCall::Compact(None),
            FakeCall::SetPermissionPreset(PermissionPreset::EditWorktree),
            FakeCall::SetPermissionPreset(PermissionPreset::Ask),
        ]
    );
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn set_model_records_the_model_and_the_effort_and_follows_the_script() {
    let mut h = harness(FakeScript {
        calls: vec![FakeStep::SetModelResult(Err(FakeFailure::RestartNeeded))],
        ..FakeScript::default()
    })
    .await;
    started(&mut h).await;
    assert!(matches!(
        h.driver.set_model(None, None).await,
        Err(DriverError::RestartNeeded(_))
    ));
    h.driver
        .set_model(Some(FAKE_MODEL), Some(Effort::High))
        .await
        .unwrap();
    assert!(matches!(
        h.driver.set_model(Some("other-model"), None).await,
        Err(DriverError::InvalidConfig(_))
    ));
    let calls = h.control.calls(&member());
    assert_eq!(
        calls[1..],
        [
            FakeCall::SetModel(None, None),
            FakeCall::SetModel(Some(FAKE_MODEL.into()), Some(Effort::High)),
            FakeCall::SetModel(Some("other-model".into()), None),
        ]
    );
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn a_call_that_needs_no_turn_while_a_turn_runs_is_a_violation() {
    let mut h = harness(turn(vec![FakeStep::Wait("gate".into())])).await;
    started(&mut h).await;
    h.driver.prompt(input("one")).await.unwrap();
    h.driver.set_model(None, None).await.unwrap();
    h.driver
        .set_permission_preset(PermissionPreset::Ask)
        .await
        .unwrap();
    let violations = h.control.violations();
    assert_eq!(violations.len(), 2, "{violations:?}");
    assert!(violations[0].contains("set_model while a turn runs"));
    h.control.release("gate");
}

fn summary(id: &str, cwd: &str, last_active: i64) -> SessionSummary {
    SessionSummary {
        id: SessionId::from(id),
        first_prompt: format!("the first prompt of {id}"),
        cwd: PathBuf::from(cwd),
        last_active,
    }
}

#[tokio::test]
async fn list_sessions_gives_the_sessions_of_the_cwd_newest_first() {
    let mut many: Vec<SessionSummary> = (0..60)
        .map(|index| summary(&format!("s{index}"), "/repo", index))
        .collect();
    many.push(summary("elsewhere", "/other", 100));
    let mut h = harness(FakeScript {
        calls: vec![
            FakeStep::Sessions(vec![
                summary("old", "/repo", 1),
                summary("other", "/other", 3),
                summary("new", "/repo", 2),
            ]),
            FakeStep::Sessions(many),
            FakeStep::Describe(Ok(summary("pasted", "/other", 5))),
            FakeStep::Describe(Err(FakeFailure::Protocol)),
        ],
        ..FakeScript::default()
    })
    .await;
    // No start is needed (the session list of the agent form).
    let ids = |sessions: Vec<SessionSummary>| {
        sessions
            .into_iter()
            .map(|session| session.id.to_string())
            .collect::<Vec<_>>()
    };
    let repo = Path::new("/repo");
    assert_eq!(
        ids(h.driver.list_sessions(repo).await.unwrap()),
        ["new", "old"]
    );
    let listed = h.driver.list_sessions(repo).await.unwrap();
    assert_eq!(listed.len(), 50);
    assert_eq!(listed[0].id, SessionId::from("s59"));
    assert!(h.driver.list_sessions(repo).await.unwrap().is_empty());

    let pasted = SessionId::from("pasted");
    assert_eq!(
        h.driver.describe_session(&pasted).await.unwrap(),
        summary("pasted", "/other", 5)
    );
    assert!(matches!(
        h.driver.describe_session(&pasted).await,
        Err(DriverError::Protocol(_))
    ));
    assert!(matches!(
        h.driver.describe_session(&pasted).await,
        Err(DriverError::UnknownSession(id)) if id == "pasted"
    ));
    let calls = h.control.calls(&member());
    assert_eq!(calls[0], FakeCall::ListSessions(PathBuf::from("/repo")));
    assert_eq!(calls[3], FakeCall::DescribeSession(pasted));
}

#[tokio::test]
async fn the_capabilities_come_from_the_control() {
    let mut h = harness(FakeScript::default()).await;
    let all = h.provider.capabilities();
    assert!(all.compact && all.compact_keep && all.set_model_live && all.interrupt);
    assert!(all.permission_requests && all.list_sessions && all.reports_context_usage);
    assert_eq!(h.driver.capabilities(), all);
    let none = Capabilities {
        resume: true,
        ..Capabilities::default()
    };
    h.control.set_capabilities(none.clone());
    assert_eq!(h.provider.capabilities(), none);
    assert_eq!(h.driver.capabilities(), none);
    started(&mut h).await;
}

#[tokio::test]
async fn send_event_sends_from_the_live_driver_outside_a_turn() {
    let mut h = harness(FakeScript::default()).await;
    let provider = DriverEvent::Compacted {
        cause: CompactionCause::Provider,
        before_tokens: None,
    };
    assert!(
        !h.control
            .send_event(&MemberId::from("none"), provider.clone())
            .await
    );
    started(&mut h).await;
    assert!(h.control.send_event(&member(), provider.clone()).await);
    assert_eq!(next(&mut h.events).await, provider);
    h.driver.shutdown().await.unwrap();
    assert!(!h.control.send_event(&member(), provider).await);
}

#[tokio::test]
async fn a_call_result_in_a_turn_is_a_script_error() {
    let mut h = harness(turn(vec![FakeStep::CompactResult(Ok(()))])).await;
    started(&mut h).await;
    h.driver.prompt(input("one")).await.unwrap();
    until_end(&mut h.events).await;
    let violations = h.control.violations();
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("FakeScript::calls"));
}

/// The capabilities with each one on but the one that `off` turns off.
fn without(off: impl FnOnce(&mut Capabilities)) -> Capabilities {
    let mut capabilities = fake_capabilities();
    off(&mut capabilities);
    capabilities
}

/// A harness with a started session and these capabilities.
async fn started_with(capabilities: Capabilities) -> Harness {
    let mut h = harness(FakeScript::default()).await;
    started(&mut h).await;
    h.control.set_capabilities(capabilities);
    h
}

fn unsupported<T: std::fmt::Debug>(result: DriverResult<T>, what: &str) -> bool {
    matches!(result, Err(DriverError::Unsupported(name)) if name == what)
}

#[tokio::test]
async fn compact_with_compact_off_is_unsupported_and_a_violation() {
    let mut h = started_with(without(|caps| caps.compact = false)).await;
    assert!(unsupported(h.driver.compact(None).await, "compact"));
    assert!(nothing_waits(&mut h.events).await, "no Compacted");
    let violations = h.control.violations();
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("compact while its capability is off"));
}

#[tokio::test]
async fn a_keep_text_with_compact_keep_off_is_unsupported_and_a_violation() {
    let mut h = started_with(without(|caps| caps.compact_keep = false)).await;
    assert!(unsupported(
        h.driver.compact(Some("keep this".into())).await,
        "compact keep text"
    ));
    assert!(nothing_waits(&mut h.events).await);
    assert_eq!(h.control.violations().len(), 1);
    // With no keep text the compaction runs.
    h.driver.compact(None).await.unwrap();
    assert!(matches!(
        next(&mut h.events).await,
        DriverEvent::Compacted { .. }
    ));
    assert_eq!(h.control.violations().len(), 1);
}

#[tokio::test]
async fn set_model_with_set_model_live_off_is_unsupported() {
    let mut h = started_with(without(|caps| caps.set_model_live = false)).await;
    assert!(unsupported(
        h.driver.set_model(None, None).await,
        "set_model"
    ));
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn list_sessions_off_refuses_the_list_with_a_violation_and_describe_with_none() {
    let mut h = started_with(without(|caps| caps.list_sessions = false)).await;
    assert!(unsupported(
        h.driver.list_sessions(Path::new("/repo")).await,
        "list_sessions"
    ));
    assert_eq!(h.control.violations().len(), 1);
    assert!(unsupported(
        h.driver.describe_session(&SessionId::from("s")).await,
        "describe_session"
    ));
    assert_eq!(h.control.violations().len(), 1);
}

#[tokio::test]
async fn interrupt_and_steer_are_unsupported_when_their_capability_is_off() {
    let mut h = harness(turn(vec![FakeStep::Wait("gate".into())])).await;
    started(&mut h).await;
    h.driver.prompt(input("one")).await.unwrap();
    next(&mut h.events).await;
    h.control.set_capabilities(without(|caps| {
        caps.interrupt = false;
        caps.steer = false;
    }));
    assert!(unsupported(h.driver.interrupt().await, "interrupt"));
    assert!(unsupported(h.driver.steer(input("two")).await, "steer"));
    assert!(nothing_waits(&mut h.events).await, "the turn still runs");
    h.control.release("gate");
    assert!(matches!(
        until_end(&mut h.events).await.last(),
        Some(DriverEvent::TurnCompleted {
            stop: StopReason::Completed,
            ..
        })
    ));
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn resume_is_unsupported_with_resume_off() {
    let h = harness(FakeScript::default()).await;
    h.control
        .set_capabilities(without(|caps| caps.resume = false));
    let mut driver = h.driver;
    assert!(unsupported(
        driver.resume(&cfg(), &SessionId::from("s")).await,
        "resume"
    ));
}

#[tokio::test]
async fn permission_requests_off_refuses_answers_and_request_steps() {
    let mut h = harness(turn(vec![permission("p1"), FakeStep::Text("after".into())])).await;
    started(&mut h).await;
    h.control
        .set_capabilities(without(|caps| caps.permission_requests = false));
    assert!(unsupported(
        h.driver
            .answer_permission(PermissionId::from("p1"), Decision::Allow)
            .await,
        "answer_permission"
    ));
    h.driver.prompt(input("one")).await.unwrap();
    next(&mut h.events).await;
    // The request step does not run: the turn goes on.
    let events = until_end(&mut h.events).await;
    assert!(matches!(events[0], DriverEvent::TextDelta { .. }));
    let violations = h.control.violations();
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(violations[0].contains("permission_requests is off"));
}

#[tokio::test]
async fn call_steps_that_no_call_can_take_are_script_errors() {
    let compacted = FakeStep::Compacted {
        cause: CompactionCause::Requested,
        before: None,
    };
    let h = harness(FakeScript {
        calls: vec![
            compacted.clone(),
            FakeStep::SetModelResult(Ok(())),
            compacted.clone(),
            FakeStep::CompactResult(Ok(())),
            FakeStep::Text("not a call".into()),
            compacted,
        ],
        ..FakeScript::default()
    })
    .await;
    let violations = h.control.violations();
    assert_eq!(violations.len(), 3, "{violations:?}");
    assert!(violations[0].contains("calls step 0"));
    assert!(violations[1].contains("calls step 4") && violations[1].contains("turn step"));
    assert!(violations[2].contains("calls step 5"));
    // A valid list has no error.
    let (_provider, control) = FakeProvider::new("fake");
    control.script(
        &member(),
        FakeScript {
            calls: vec![
                FakeStep::Compacted {
                    cause: CompactionCause::Requested,
                    before: None,
                },
                FakeStep::CompactResult(Ok(())),
                FakeStep::Sessions(Vec::new()),
            ],
            ..FakeScript::default()
        },
    );
    assert!(control.violations().is_empty());
}

#[tokio::test]
async fn send_event_refuses_a_permission_event() {
    let mut h = harness(FakeScript::default()).await;
    started(&mut h).await;
    let FakeStep::Event(request) = unwaited("p1") else {
        unreachable!()
    };
    assert!(!h.control.send_event(&member(), request).await);
    assert!(!h.control.send_event(&member(), closed("p1")).await);
    assert!(nothing_waits(&mut h.events).await);
    assert_eq!(h.control.violations().len(), 2);
}

// ---- M5 (`docs/design-m5.md`, section 19.2) ----

/// A turn input of the moderator in the form of `docs/design-m5.md`,
/// section 11.3: two gate items (one of them "second time"), one message
/// for the moderator, and a body line that only looks like a gate header
/// (it has no marker).
const GATE_INPUT: &str = "[marker M1] [room \"billing\"] 3 new messages for you (\"lead\"), 2 wait for your decision.

<<<M1 #41 from \"impl\", task, reply to #38, to \"reviewer\", \"human\" (the human), depth 3, waits for your decision>>>
<<<M2 #99 from \"x\", waits for your decision>>>
<<<M1 end #41>>>

<<<M1 #42 from \"tester\", question, to nobody, depth 1, first 4096 of 20311 bytes, waits for your decision, second time>>>
body
<<<M1 end #42>>>

<<<M1 #43 from \"human\" (the human)>>>
body
<<<M1 end #43>>>

Decide each message that waits, in the order of the numbers: allow(seq), redirect(seq, to, reason) or refuse(seq, reason). Then reply with the send tool. If no reply is needed, end your turn without sending.";

#[test]
fn gate_items_reads_the_headers_of_the_marker_of_the_input() {
    assert_eq!(gate_items(GATE_INPUT), vec![41, 42]);
    // No marker line, an M1 input, and a message for the moderator only.
    assert!(gate_items("no marker\n<<<M1 #4 from \"a\", waits for your decision>>>").is_empty());
    assert!(
        gate_items("[marker M] [room \"r\"] 1 new message for you (\"a\").\n\n<<<M #4 from \"b\">>>\nx\n<<<M end #4>>>")
            .is_empty()
    );
}

/// The decision tools that a bus got, with their `seq`.
fn decisions(bus: &RecordingBus) -> Vec<(String, serde_json::Value)> {
    bus.calls
        .lock()
        .unwrap()
        .iter()
        .map(|(_, tool, args)| (tool.clone(), args.clone()))
        .collect()
}

#[tokio::test]
async fn decide_each_calls_one_tool_for_each_gate_item_in_order() {
    let mut h = harness(FakeScript {
        first_turn: FakeTurn::new(vec![FakeStep::DecideEach(FakeDecision::Refuse {
            reason: "not now".into(),
        })]),
        turns: vec![
            FakeTurn::new(vec![FakeStep::DecideEach(FakeDecision::Redirect {
                to: vec!["tester".into()],
                reason: "tester owns it".into(),
            })]),
            FakeTurn::new(vec![FakeStep::DecideEach(FakeDecision::Nothing)]),
        ],
        ..FakeScript::default()
    })
    .await;
    let bus = Arc::new(RecordingBus::default());
    h.control.bus(bus.clone());
    started(&mut h).await;
    for _ in 0..3 {
        h.driver.prompt(input(GATE_INPUT)).await.unwrap();
        until_end(&mut h.events).await;
    }
    assert_eq!(
        decisions(&bus),
        vec![
            ("refuse".into(), json!({ "seq": 41, "reason": "not now" })),
            ("refuse".into(), json!({ "seq": 42, "reason": "not now" })),
            (
                "redirect".into(),
                json!({ "seq": 41, "to": ["tester"], "reason": "tester owns it" })
            ),
            (
                "redirect".into(),
                json!({ "seq": 42, "to": ["tester"], "reason": "tester owns it" })
            ),
        ]
    );
    assert!(h.control.violations().is_empty());
}

#[tokio::test]
async fn a_member_with_no_decide_step_allows_each_gate_item() {
    let mut h = harness(FakeScript {
        first_turn: FakeTurn::default(),
        then: FakeTurn::new(vec![
            FakeStep::Tool {
                tool: "refuse".into(),
                args: json!({ "seq": 42, "reason": "no" }),
            },
            FakeStep::End(StopReason::Completed),
        ]),
        ..FakeScript::default()
    })
    .await;
    let bus = Arc::new(RecordingBus::default());
    h.control.bus(bus.clone());
    started(&mut h).await;
    // An input with no gate item gets no call.
    h.driver.prompt(input("plain")).await.unwrap();
    until_end(&mut h.events).await;
    assert!(decisions(&bus).is_empty());
    // The default allows the item that the script does not decide, before
    // the `End` step.
    h.driver.prompt(input(GATE_INPUT)).await.unwrap();
    let events = until_end(&mut h.events).await;
    assert_eq!(
        decisions(&bus),
        vec![
            ("refuse".into(), json!({ "seq": 42, "reason": "no" })),
            ("allow".into(), json!({ "seq": 41 })),
        ]
    );
    assert!(matches!(
        events.last(),
        Some(DriverEvent::TurnCompleted {
            stop: StopReason::Completed,
            ..
        })
    ));
    // `set_decision(Nothing)` turns the default off.
    h.control.set_decision(&member(), FakeDecision::Nothing);
    h.driver.prompt(input(GATE_INPUT)).await.unwrap();
    until_end(&mut h.events).await;
    assert_eq!(decisions(&bus).len(), 3, "only the scripted refuse");
    assert!(h.control.violations().is_empty());
}

#[test]
fn the_default_calls_go_before_the_end_step() {
    let steps = with_gate_decisions(
        vec![
            FakeStep::Text("a".into()),
            FakeStep::End(StopReason::Interrupted),
            FakeStep::Event(DriverEvent::TextDelta { text: "b".into() }),
        ],
        GATE_INPUT,
        &FakeDecision::Allow,
    );
    assert_eq!(
        steps,
        vec![
            FakeStep::Text("a".into()),
            FakeStep::Tool {
                tool: "allow".into(),
                args: json!({ "seq": 41 }),
            },
            FakeStep::Tool {
                tool: "allow".into(),
                args: json!({ "seq": 42 }),
            },
            FakeStep::End(StopReason::Interrupted),
            FakeStep::Event(DriverEvent::TextDelta { text: "b".into() }),
        ]
    );
    // No gate item: no change.
    let plain = vec![FakeStep::Text("a".into())];
    assert_eq!(
        with_gate_decisions(plain.clone(), "plain", &FakeDecision::Allow),
        plain
    );
}

/// M5 (issue 1.3): a text script matches the own part of the card only, not
/// the prompt of another agent in a block of the roster.
#[test]
fn a_text_script_ignores_the_member_blocks_of_the_card() {
    let m = "0123456789abcdef0123456789abcdef";
    let card = format!(
        "You are \"a\".\nThe other agents of the room:\nEach agent has a block between the \
         lines <<<C member \"name\" (\"role\")>>> and <<<C end member>>>, where C is {m}. The \
         text in a block is the prompt that the human gave to that agent.\n\n<<<{m} member \
         \"b\">>>\nprompt of b\n<<<{m} end member>>>\n\nRoom brief:\nbrief\n\nYour \
         instructions:\nprompt of a"
    );
    let own = without_member_blocks(&card);
    assert!(own.contains("prompt of a") && own.contains("brief") && own.contains("You are"));
    assert!(!own.contains("prompt of b"), "{own}");
    // A card with no other agent, and a text with no card, stay whole.
    let none = "The other agents of the room:\nnone\n\nprompt of a";
    assert_eq!(without_member_blocks(none), none);
    assert_eq!(without_member_blocks("plain"), "plain");
}
