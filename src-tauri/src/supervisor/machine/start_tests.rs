//! Machine tests of the start path of M3 (`docs/design-m3.md`, sections 6.4,
//! 6.5 and 9.3): one test for each row of the table of 6.5, each row of 9.3,
//! and the sequences of 6.4.

use super::*;
use crate::model::Route;
use crate::store::OpenSessionFacts;

const ROUTE: Route = Route::Subscription;

fn counter() -> InputIdSource {
    let mut n = 0u32;
    Box::new(move || {
        n += 1;
        InputId::from(format!("in-{n}"))
    })
}

fn input(n: u32) -> InputId {
    InputId::from(format!("in-{n}"))
}

fn session(text: &str) -> SessionId {
    SessionId::from(text)
}

fn machine(facts: StartFacts) -> Machine {
    let setup = MachineSetup {
        facts,
        ..MachineSetup::default()
    };
    Machine::with_setup(setup, counter())
}

fn open(vendor: &str, origin: SessionOrigin, ready: bool) -> Option<OpenSessionFacts> {
    Some(OpenSessionFacts {
        vendor: session(vendor),
        origin,
        ready,
    })
}

fn ready_event(vendor: &str) -> Input {
    Input::Driver(DriverEvent::SessionReady {
        session_id: session(vendor),
        route: ROUTE,
    })
}

fn turn_started(id: &str) -> Input {
    Input::Driver(DriverEvent::TurnStarted {
        turn_id: TurnId::from(id),
    })
}

fn turn_completed(id: &str, stop: StopReason, inputs: Vec<InputId>) -> Input {
    Input::Driver(DriverEvent::TurnCompleted {
        turn_id: TurnId::from(id),
        stop,
        inputs,
    })
}

/// The effects with no `Log` and no `SetStatus`.
fn main_effects(effects: Vec<Effect>) -> Vec<Effect> {
    effects
        .into_iter()
        .filter(|effect| !matches!(effect, Effect::Log(_) | Effect::SetStatus(_)))
        .collect()
}

/// Gives `Resumed(Ok)` and `SessionReady`.
fn resume_ok(m: &mut Machine, vendor: &str) -> Vec<Effect> {
    let mut effects = main_effects(step(m, Input::Resumed(Ok(()))));
    effects.extend(main_effects(step(m, ready_event(vendor))));
    effects
}

/// Gives `Started(Ok)` and `SessionReady`.
fn start_ok(m: &mut Machine, vendor: &str) -> Vec<Effect> {
    let mut effects = main_effects(step(m, Input::Started(Ok(session(vendor)))));
    effects.extend(main_effects(step(m, ready_event(vendor))));
    effects
}

/// Runs the first turn `in-<n>` to its completion, with the turn ID `t`.
fn complete_first_turn(m: &mut Machine, n: u32, t: &str) -> Vec<Effect> {
    let mut effects = main_effects(step(m, Input::Prompted(input(n), Ok(TurnId::from(t)))));
    effects.extend(main_effects(step(m, turn_started(t))));
    effects.extend(main_effects(step(
        m,
        turn_completed(t, StopReason::Completed, vec![input(n)]),
    )));
    effects
}

fn has_mark_ready(effects: &[Effect]) -> bool {
    effects.contains(&Effect::MarkReady)
}

// ---- section 6.5 ----

/// Row 1: an open session that is ready, or with the origin `started`: the
/// M1 `Resume`, and no first turn.
#[test]
fn an_open_ready_session_or_a_started_one_resumes_with_no_first_turn() {
    for (origin, ready) in [
        (SessionOrigin::Started, true),
        (SessionOrigin::Adopted, true),
        (SessionOrigin::Restarted, true),
        (SessionOrigin::Started, false),
    ] {
        let mut m = machine(StartFacts {
            open_session: open("s0", origin, ready),
            ..StartFacts::default()
        });
        assert_eq!(
            main_effects(step(&mut m, Input::Begin)),
            vec![Effect::Resume(session("s0"))]
        );
        assert_eq!(
            resume_ok(&mut m, "s0"),
            vec![Effect::Claim(input(1))],
            "{origin:?} {ready}"
        );
        assert_eq!(m.state(), MemberState::Idle);
    }
}

/// Row 2: an open `adopted` session that is not ready: `Resume`, then the
/// first turn `Adopted` again (a crash in the adoption turn).
#[test]
fn an_open_adopted_session_that_is_not_ready_runs_the_adoption_turn_again() {
    let mut m = machine(StartFacts {
        open_session: open("v1", SessionOrigin::Adopted, false),
        ..StartFacts::default()
    });
    assert_eq!(
        main_effects(step(&mut m, Input::Begin)),
        vec![Effect::Resume(session("v1"))]
    );
    // The row is open: no second `OpenSession`.
    assert_eq!(
        resume_ok(&mut m, "v1"),
        vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Adopted)]
    );
    let effects = complete_first_turn(&mut m, 1, "t1");
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::OpenSession { .. })),
        "{effects:?}"
    );
    assert!(has_mark_ready(&effects), "{effects:?}");
    assert_eq!(m.state(), MemberState::Idle);
}

/// Row 3: an open `restarted` session that is not ready: `Resume`, then the
/// first turn `Handoff` again with the note of the earlier row. With no
/// note, the row is of a Start fresh.
#[test]
fn an_open_restarted_session_that_is_not_ready_runs_its_first_turn_again() {
    for (note, kind) in [
        (Some("the note".to_owned()), FirstTurnKind::Handoff),
        (None, FirstTurnKind::StartFresh),
    ] {
        let mut m = machine(StartFacts {
            open_session: open("v2", SessionOrigin::Restarted, false),
            handoff_note: note,
            ..StartFacts::default()
        });
        assert_eq!(
            main_effects(step(&mut m, Input::Begin)),
            vec![Effect::Resume(session("v2"))]
        );
        assert_eq!(
            resume_ok(&mut m, "v2"),
            vec![Effect::PromptFirstTurn(input(1), kind)]
        );
        assert!(has_mark_ready(&complete_first_turn(&mut m, 1, "t1")));
    }
}

/// Row 4 (and 9.3, rows 1, 2 and 4): no open session and `adopt`:
/// `Resume(adopt)`, then at once `OpenSession { Adopted }` and the first turn
/// `Adopted`. Its completion gives `MarkReady`.
#[test]
fn an_adopted_session_resumes_opens_its_row_and_runs_the_adoption_turn() {
    let mut m = machine(StartFacts {
        adopt: Some(session("v3")),
        ..StartFacts::default()
    });
    assert_eq!(
        main_effects(step(&mut m, Input::Begin)),
        vec![Effect::Resume(session("v3"))]
    );
    assert_eq!(
        resume_ok(&mut m, "v3"),
        vec![
            Effect::OpenSession {
                vendor: session("v3"),
                route: ROUTE,
                origin: SessionOrigin::Adopted,
            },
            Effect::PromptFirstTurn(input(1), FirstTurnKind::Adopted),
        ]
    );
    assert_eq!(m.open_session(), Some(&session("v3")));
    let effects = complete_first_turn(&mut m, 1, "t1");
    assert!(has_mark_ready(&effects), "{effects:?}");
    assert_eq!(m.state(), MemberState::Idle);
}

/// Row 5: no open session and a handoff note: `Start`, then the first turn
/// `Handoff`. The row opens as `restarted`, and is ready at the end of the
/// first turn.
#[test]
fn a_handoff_note_with_no_open_session_starts_with_the_handoff_turn() {
    let mut m = machine(StartFacts {
        handoff_note: Some("note".to_owned()),
        ..StartFacts::default()
    });
    assert_eq!(m.start_kind(), FirstTurnKind::Handoff);
    assert_eq!(
        main_effects(step(&mut m, Input::Begin)),
        vec![Effect::Start]
    );
    assert_eq!(
        start_ok(&mut m, "v4"),
        vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Handoff)]
    );
    let effects = complete_first_turn(&mut m, 1, "t1");
    assert!(
        effects.contains(&Effect::OpenSession {
            vendor: session("v4"),
            route: ROUTE,
            origin: SessionOrigin::Restarted,
        }),
        "{effects:?}"
    );
    assert!(has_mark_ready(&effects), "{effects:?}");
    assert_eq!(m.start_kind(), FirstTurnKind::Plain);
}

/// Row 6: no open session: the M1 `Start` and the first turn `Plain`. The
/// row opens as `started`, with no `MarkReady` (M1 and M2).
#[test]
fn no_open_session_starts_with_the_plain_first_turn() {
    let mut m = machine(StartFacts::default());
    assert_eq!(
        main_effects(step(&mut m, Input::Begin)),
        vec![Effect::Start]
    );
    assert_eq!(
        start_ok(&mut m, "v5"),
        vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain)]
    );
    let effects = complete_first_turn(&mut m, 1, "t1");
    assert!(
        effects.contains(&Effect::OpenSession {
            vendor: session("v5"),
            route: ROUTE,
            origin: SessionOrigin::Started,
        }),
        "{effects:?}"
    );
    assert!(!has_mark_ready(&effects), "{effects:?}");
}

/// A failed first turn does not make the session ready: the next resume
/// runs it again.
#[test]
fn a_failed_first_turn_gives_no_mark_ready() {
    let mut m = machine(StartFacts {
        adopt: Some(session("v6")),
        ..StartFacts::default()
    });
    step(&mut m, Input::Begin);
    resume_ok(&mut m, "v6");
    step(&mut m, Input::Prompted(input(1), Ok(TurnId::from("t1"))));
    step(&mut m, turn_started("t1"));
    let effects = step(
        &mut m,
        turn_completed("t1", StopReason::Failed, vec![input(1)]),
    );
    assert!(!has_mark_ready(&effects), "{effects:?}");
    // An exit now resumes the open row and runs the adoption turn again.
    let effects = main_effects(step(
        &mut m,
        Input::Driver(DriverEvent::Exited { code: Some(1) }),
    ));
    assert!(
        effects.contains(&Effect::Resume(session("v6"))),
        "{effects:?}"
    );
    assert_eq!(
        resume_ok(&mut m, "v6"),
        vec![Effect::PromptFirstTurn(input(3), FirstTurnKind::Adopted)]
    );
}

// ---- section 9.3 ----

/// 9.3, row 3: `Resumed(Err(UnknownSession))` of an adoption: `error`
/// (`SessionNotFound`) and `DropDriver`; no new session.
#[test]
fn an_unknown_session_to_adopt_gives_session_not_found_and_no_new_session() {
    let mut m = machine(StartFacts {
        adopt: Some(session("v7")),
        ..StartFacts::default()
    });
    step(&mut m, Input::Begin);
    let effects = step(
        &mut m,
        Input::Resumed(Err(DriverError::UnknownSession("v7".to_owned()))),
    );
    assert_eq!(m.state(), MemberState::Error);
    assert_eq!(
        m.status().error.map(|error| error.kind),
        Some(MemberErrorKind::SessionNotFound)
    );
    assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Start | Effect::EndSession)),
        "{effects:?}"
    );
    // Retry tries the same session again.
    let effects = main_effects(step(&mut m, Input::Retry));
    assert_eq!(effects, vec![Effect::Resume(session("v7"))]);
}

/// The M1 row "resume gives `UnknownSession`: start a new session" keeps the
/// kind of a session that was not ready.
#[test]
fn an_unknown_restarted_session_starts_a_new_session_with_its_first_turn_kind() {
    let mut m = machine(StartFacts {
        open_session: open("v8", SessionOrigin::Restarted, false),
        handoff_note: Some("note".to_owned()),
        ..StartFacts::default()
    });
    step(&mut m, Input::Begin);
    let effects = main_effects(step(
        &mut m,
        Input::Resumed(Err(DriverError::UnknownSession("v8".to_owned()))),
    ));
    assert_eq!(
        effects,
        vec![Effect::EndSession, Effect::DropDriver, Effect::Start]
    );
    assert_eq!(
        start_ok(&mut m, "v9"),
        vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Handoff)]
    );
}

// ---- section 6.4 ----

/// An idle member of an M1 session, with no call pending.
fn idle_member() -> Machine {
    let mut m = Machine::new(Some(session("s0")), counter());
    step(&mut m, Input::Begin);
    resume_ok(&mut m, "s0");
    assert_eq!(m.state(), MemberState::Idle);
    // The claim of `in-1` gets nothing.
    step(&mut m, Input::Claimed(input(1), None));
    m
}

#[test]
fn restart_with_handoff_saves_the_note_before_the_session_ends() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.restart_with_handoff("the note".to_owned(), &mut out);
    assert_eq!(
        main_effects(out),
        vec![
            Effect::SaveHandoff("the note".to_owned()),
            Effect::EndSession,
            Effect::DropDriver,
            Effect::Start,
        ]
    );
    assert_eq!(m.state(), MemberState::Starting);
    assert_eq!(
        start_ok(&mut m, "n1"),
        vec![Effect::PromptFirstTurn(input(2), FirstTurnKind::Handoff)]
    );
    let effects = complete_first_turn(&mut m, 2, "t2");
    assert!(
        effects.contains(&Effect::OpenSession {
            vendor: session("n1"),
            route: ROUTE,
            origin: SessionOrigin::Restarted,
        }),
        "{effects:?}"
    );
    assert!(has_mark_ready(&effects));
}

#[test]
fn start_fresh_ends_the_session_and_starts_with_the_start_fresh_turn() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.start_fresh_session(&mut out);
    assert_eq!(
        main_effects(out),
        vec![Effect::EndSession, Effect::DropDriver, Effect::Start]
    );
    assert_eq!(
        start_ok(&mut m, "n2"),
        vec![Effect::PromptFirstTurn(input(2), FirstTurnKind::StartFresh)]
    );
}

#[test]
fn a_reload_resumes_the_open_session_with_no_first_turn() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.reload(&mut out);
    assert_eq!(
        main_effects(out),
        vec![Effect::DropDriver, Effect::Resume(session("s0"))]
    );
    assert_eq!(resume_ok(&mut m, "s0"), vec![Effect::Claim(input(2))]);
}

#[test]
fn the_handoff_request_turn_joins_its_text_and_reaches_the_hook() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.prompt_handoff(&mut out);
    assert_eq!(m.state(), MemberState::Compacting);
    assert_eq!(main_effects(out), vec![Effect::PromptHandoff(input(2))]);
    step(&mut m, Input::Prompted(input(2), Ok(TurnId::from("h1"))));
    step(&mut m, turn_started("h1"));
    for text in ["part one, ", "part two"] {
        step(
            &mut m,
            Input::Driver(DriverEvent::TextDelta {
                text: text.to_owned(),
            }),
        );
    }
    assert_eq!(
        m.turn.as_ref().map(|turn| turn.text.as_str()),
        Some("part one, part two")
    );
    // The stub of `context.rs` makes the member idle; no delivery finishes.
    let effects = step(
        &mut m,
        turn_completed("h1", StopReason::Completed, vec![input(2)]),
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::FinishInputs { .. })),
        "{effects:?}"
    );
    assert_eq!(m.state(), MemberState::Idle);
}

#[test]
fn the_handoff_text_is_cut_at_its_limit_on_a_char_boundary() {
    let mut turn = Turn::new(input(1), false, Vec::new());
    turn.join_text(&"a".repeat(MAX_HANDOFF_NOTE_BYTES - 1));
    turn.join_text("é and more");
    assert_eq!(turn.text.len(), MAX_HANDOFF_NOTE_BYTES - 1);
    turn.join_text("b");
    assert_eq!(turn.text.len(), MAX_HANDOFF_NOTE_BYTES);
    turn.join_text("c");
    assert_eq!(turn.text.len(), MAX_HANDOFF_NOTE_BYTES);
}

// ---- the stubs of wave 0 ----

#[test]
fn each_command_with_a_reply_gets_one_reply() {
    let mut m = idle_member();
    for input in [
        Input::StopTurn,
        Input::StartFresh,
        Input::Context {
            request: ContextRequest::ByPolicy,
            trigger: ContextTrigger::Human,
        },
        Input::Answer {
            approval: ApprovalId::from("a1"),
            answer: ApprovalAnswer::AllowOnce,
        },
    ] {
        let replies = step(&mut m, input)
            .into_iter()
            .filter(|effect| matches!(effect, Effect::Reply(_)))
            .count();
        assert_eq!(replies, 1);
    }
    // Before `Begin`, a command gets `NotRunning`.
    let mut fresh = machine(StartFacts::default());
    assert_eq!(
        main_effects(step(&mut fresh, Input::StopTurn)),
        vec![Effect::Reply(Err(SupervisorError::NotRunning))]
    );
}

#[test]
fn debug_of_the_new_values_holds_no_text() {
    let secret = "secret text";
    let values = [
        format!("{:?}", Effect::SaveHandoff(secret.to_owned())),
        format!("{:?}", Effect::Compact(Some(secret.to_owned()))),
        format!(
            "{:?}",
            Effect::Apply {
                model: Some(Some(secret.to_owned())),
                effort: None,
                preset: None,
            }
        ),
        format!(
            "{:?}",
            Effect::AnswerPermission {
                id: PermissionId::from("p1"),
                decision: Decision::Deny {
                    reason: Some(secret.to_owned()),
                },
                record: None,
            }
        ),
        format!(
            "{:?}",
            Input::Context {
                request: ContextRequest::Compact {
                    keep: Some(secret.to_owned()),
                },
                trigger: ContextTrigger::Human,
            }
        ),
        format!(
            "{:?}",
            Input::Edited(AgentSettings {
                prompt: secret.to_owned(),
                ..AgentSettings::default()
            })
        ),
        format!(
            "{:?}",
            Input::Answer {
                approval: ApprovalId::from("a1"),
                answer: ApprovalAnswer::Deny {
                    reason: Some(secret.to_owned()),
                },
            }
        ),
        format!(
            "{:?}",
            Effect::Prompt(
                input(1),
                crate::hub::TurnBatch {
                    room_name: "r".to_owned(),
                    recipient_name: "a".to_owned(),
                    roster: None,
                    brief: None,
                    items: Vec::new(),
                    needs_routing: 0,
                    you: None,
                },
                TurnExtras {
                    output_lost: false,
                    keep: Some(secret.to_owned()),
                },
            )
        ),
    ];
    for text in values {
        assert!(!text.contains("secret"), "{text}");
    }
}
