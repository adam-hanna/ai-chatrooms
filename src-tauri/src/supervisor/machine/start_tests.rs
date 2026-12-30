//! Machine tests of the start path of M3 (`docs/design-m3.md`, sections 6.4,
//! 6.5 and 9.3): one test for each row of the table of 6.5, each row of 9.3,
//! and the sequences of 6.4.

use super::*;
use crate::model::{PermissionBy, Route};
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
        // The room events of `context.rs` (#279) have their tests there.
        .filter(|effect| {
            !matches!(
                effect,
                Effect::Log(_) | Effect::SetStatus(_) | Effect::RoomEvent(_)
            )
        })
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

fn batch() -> crate::hub::TurnBatch {
    crate::hub::TurnBatch {
        room_name: "room".to_owned(),
        recipient_name: "impl".to_owned(),
        items: vec![crate::hub::TurnItem {
            seq: 1,
            from_name: "human".to_owned(),
            from_kind: crate::model::MemberKind::Human,
            kind: crate::model::MessageKind::Task,
            reply_to: None,
            body: "Fix the bug.".to_owned(),
            routing: Default::default(),
        }],
        roster: None,
        brief: None,
        needs_routing: 0,
        you: None,
    }
}

fn has_mark_ready(effects: &[Effect]) -> bool {
    effects
        .iter()
        .any(|effect| matches!(effect, Effect::MarkReady { .. }))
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
            .any(|effect| matches!(effect, Effect::Start | Effect::EndSession { .. })),
        "{effects:?}"
    );
    // Retry tries the same session again.
    let effects = main_effects(step(&mut m, Input::Retry));
    assert_eq!(effects, vec![Effect::Resume(session("v7"))]);
}

/// 9.3, #308: `Resumed(Err(SessionBusy))` of an adoption: `error`
/// (`SessionBusy`) and `DropDriver`; no new session and no automatic
/// restart. Retry resumes the same session, and the adoption turn follows.
#[test]
fn a_busy_session_to_adopt_gives_session_busy_and_retry_adopts_it() {
    let mut m = machine(StartFacts {
        adopt: Some(session("v7")),
        ..StartFacts::default()
    });
    step(&mut m, Input::Begin);
    let effects = step(
        &mut m,
        Input::Resumed(Err(DriverError::SessionBusy("held".to_owned()))),
    );
    assert_eq!(m.state(), MemberState::Error);
    let error = m.status().error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::SessionBusy);
    assert!(error.message.contains("held"), "{}", error.message);
    assert_eq!(main_effects(effects), vec![Effect::DropDriver]);
    // Retry tries the same session again, and the adoption goes on.
    let effects = main_effects(step(&mut m, Input::Retry));
    assert_eq!(effects, vec![Effect::Resume(session("v7"))]);
    assert_eq!(
        resume_ok(&mut m, "v7"),
        vec![
            Effect::OpenSession {
                vendor: session("v7"),
                route: ROUTE,
                origin: SessionOrigin::Adopted,
            },
            Effect::PromptFirstTurn(input(1), FirstTurnKind::Adopted),
        ]
    );
}

fn missing_folder() -> DriverError {
    DriverError::Process(crate::process::ProcessError::WorkingDirectory {
        folder: "~/gone".to_owned(),
        problem: crate::process::DirectoryProblem::Missing,
    })
}

/// #471: a missing working directory is not a crash. In an automatic
/// restart (after an exit) it gives `error` (`WorkingDirectoryFailed`), not
/// `ProcessExited`, and no further restart.
#[test]
fn a_missing_folder_in_an_automatic_restart_gives_working_directory_failed() {
    let mut m = machine(StartFacts {
        open_session: open("v5", SessionOrigin::Started, true),
        ..StartFacts::default()
    });
    step(&mut m, Input::Begin);
    resume_ok(&mut m, "v5");
    step(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
    let effects = main_effects(step(&mut m, Input::Resumed(Err(missing_folder()))));
    assert_eq!(m.state(), MemberState::Error);
    let error = m.status().error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::WorkingDirectoryFailed);
    assert!(error.message.contains("~/gone"), "{}", error.message);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Start | Effect::Resume(_))),
        "{effects:?}"
    );
}

/// #471: the first start of a member in a missing working directory gives
/// `error` (`WorkingDirectoryFailed`), and no automatic restart.
#[test]
fn a_missing_folder_at_the_first_start_gives_working_directory_failed() {
    let mut m = machine(StartFacts::default());
    let effects = main_effects(step(&mut m, Input::Begin));
    assert!(effects.contains(&Effect::Start), "{effects:?}");
    let effects = main_effects(step(&mut m, Input::Started(Err(missing_folder()))));
    assert_eq!(m.state(), MemberState::Error);
    assert_eq!(
        m.status().error.map(|error| error.kind),
        Some(MemberErrorKind::WorkingDirectoryFailed)
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Start | Effect::Resume(_))),
        "{effects:?}"
    );
}

/// #308: a busy session is not a crash. In an automatic restart (after an
/// exit) it gives `error` (`SessionBusy`), not `ProcessExited`, and no
/// further restart.
#[test]
fn a_busy_session_in_an_automatic_restart_gives_session_busy() {
    let mut m = machine(StartFacts {
        open_session: open("v5", SessionOrigin::Started, true),
        ..StartFacts::default()
    });
    step(&mut m, Input::Begin);
    resume_ok(&mut m, "v5");
    assert_eq!(m.state(), MemberState::Idle);
    let effects = main_effects(step(
        &mut m,
        Input::Driver(DriverEvent::Exited { code: Some(1) }),
    ));
    assert!(
        effects.contains(&Effect::Resume(session("v5"))),
        "{effects:?}"
    );
    let effects = main_effects(step(
        &mut m,
        Input::Resumed(Err(DriverError::SessionBusy("held".to_owned()))),
    ));
    assert_eq!(m.state(), MemberState::Error);
    assert_eq!(
        m.status().error.map(|error| error.kind),
        Some(MemberErrorKind::SessionBusy)
    );
    // `effect_name` keeps the check valid for each form of `EndSession`.
    assert!(
        !effects.iter().any(|effect| {
            matches!(effect, Effect::Start | Effect::Resume(_))
                || effect_name(effect) == "EndSession"
        }),
        "{effects:?}"
    );
}

/// #306 and #308: a busy session is not a lost session. The resume of a
/// `restarted` row that is not ready (a handoff with its note) gives
/// `SessionBusy`: `error`, and the row stays open, with no `EndSession` and
/// thus no note carry. Retry resumes the same row and runs the handoff first
/// turn again (the actor reads the note of the earlier row, 6.5).
#[test]
fn a_busy_handoff_session_stays_open_and_retry_runs_the_handoff_again() {
    let mut m = machine(StartFacts {
        open_session: open("v8", SessionOrigin::Restarted, false),
        handoff_note: Some("note".to_owned()),
        ..StartFacts::default()
    });
    assert_eq!(
        main_effects(step(&mut m, Input::Begin)),
        vec![Effect::Resume(session("v8"))]
    );
    let effects = main_effects(step(
        &mut m,
        Input::Resumed(Err(DriverError::SessionBusy("held".to_owned()))),
    ));
    assert_eq!(effects, vec![Effect::DropDriver]);
    assert_eq!(
        m.status().error.map(|error| error.kind),
        Some(MemberErrorKind::SessionBusy)
    );
    assert_eq!(m.open_session(), Some(&session("v8")));
    let effects = main_effects(step(&mut m, Input::Retry));
    assert_eq!(effects, vec![Effect::Resume(session("v8"))]);
    assert_eq!(
        resume_ok(&mut m, "v8"),
        vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Handoff)]
    );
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
    // Issue #306: the row of the handoff session ends with the note of the
    // old row, so the first turn of the new session finds it.
    assert_eq!(
        effects,
        vec![
            Effect::EndSession {
                vendor: session("v8"),
                keep_note: true,
            },
            Effect::DropDriver,
            Effect::Start
        ]
    );
    assert_eq!(
        start_ok(&mut m, "v9"),
        vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Handoff)]
    );
}

/// Issue #306: only the lost session of a handoff keeps the note. A lost
/// Start fresh session that was not ready, and a lost session that was
/// ready, end with no note (section 9.4: no old note comes back).
#[test]
fn only_an_unknown_handoff_session_keeps_the_note() {
    for (ready, note, kind) in [
        (false, None, FirstTurnKind::StartFresh),
        (true, None, FirstTurnKind::Plain),
        (true, Some("note"), FirstTurnKind::Plain),
    ] {
        let mut m = machine(StartFacts {
            open_session: open("v8", SessionOrigin::Restarted, ready),
            handoff_note: note.map(str::to_owned),
            ..StartFacts::default()
        });
        step(&mut m, Input::Begin);
        let effects = main_effects(step(
            &mut m,
            Input::Resumed(Err(DriverError::UnknownSession("v8".to_owned()))),
        ));
        assert_eq!(
            effects[0],
            Effect::EndSession {
                vendor: session("v8"),
                keep_note: false,
            },
            "ready {ready}"
        );
        assert_eq!(
            start_ok(&mut m, "v9"),
            vec![Effect::PromptFirstTurn(input(1), kind)],
            "ready {ready}"
        );
    }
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

/// Gives `HandoffEnded(Ok)`, then `Started(Ok)` and `SessionReady` of
/// `vendor`. Returns the effects after the write.
fn handoff_ok(m: &mut Machine, vendor: &str) -> Vec<Effect> {
    let mut effects = main_effects(step(m, Input::HandoffEnded(Ok(()))));
    effects.extend(start_ok(m, vendor));
    effects
}

/// Section 8.6 (review of PR #289, P1-1): one write ends the old row with
/// the note, and the new session starts only after its success.
#[test]
fn restart_with_handoff_ends_the_old_row_with_the_note_then_starts() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.restart_with_handoff("the note".to_owned(), &mut out);
    assert_eq!(
        main_effects(out),
        vec![Effect::EndSessionWithNote {
            vendor: session("s0"),
            note: "the note".to_owned(),
        }]
    );
    // No claim while the write is pending.
    assert!(main_effects(step(&mut m, Input::Wake)).is_empty());
    assert_eq!(
        handoff_ok(&mut m, "n1"),
        vec![
            Effect::DropDriver,
            Effect::Start,
            Effect::PromptFirstTurn(input(2), FirstTurnKind::Handoff),
        ]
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

/// A failed write: the restart does not go on. No `EndSession`, no new
/// driver; the old session stays open, and the member claims again.
#[test]
fn a_failed_handoff_write_keeps_the_old_session() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.restart_with_handoff("the note".to_owned(), &mut out);
    let effects = main_effects(step(
        &mut m,
        Input::HandoffEnded(Err(StoreError::Corrupt("locked".to_owned()))),
    ));
    assert!(
        !effects.iter().any(|effect| matches!(
            effect,
            Effect::EndSession { .. } | Effect::DropDriver | Effect::Start | Effect::Resume(_)
        )),
        "{effects:?}"
    );
    assert_eq!(m.open_session(), Some(&session("s0")));
    assert_eq!(m.start_kind(), FirstTurnKind::Plain);
    assert_eq!(
        main_effects(step(&mut m, Input::Wake)),
        vec![Effect::Claim(input(2))]
    );
}

/// An exit of the old process while the write is pending: at the success
/// the new session starts, and the exit is moot. At a failure the exit
/// restarts the old session.
#[test]
fn an_exit_during_the_handoff_write_waits_for_its_result() {
    let exited = || Input::Driver(DriverEvent::Exited { code: Some(1) });
    let mut m = idle_member();
    m.restart_with_handoff("note".to_owned(), &mut Vec::new());
    assert!(main_effects(step(&mut m, exited())).is_empty());
    assert_eq!(
        main_effects(step(&mut m, Input::HandoffEnded(Ok(())))),
        vec![Effect::DropDriver, Effect::Start]
    );

    let mut m = idle_member();
    m.restart_with_handoff("note".to_owned(), &mut Vec::new());
    step(&mut m, exited());
    let effects = main_effects(step(
        &mut m,
        Input::HandoffEnded(Err(StoreError::Corrupt("locked".to_owned()))),
    ));
    assert!(
        effects.contains(&Effect::Resume(session("s0"))),
        "{effects:?}"
    );
}

/// Section 6.5, first bullet (review of PR #289, P2-1): a session that the
/// machine started in this actor keeps its first turn kind. An exit in the
/// `Handoff` first turn resumes the new session and runs that turn again.
#[test]
fn an_exit_in_a_handoff_first_turn_resumes_with_the_same_kind() {
    let mut m = idle_member();
    m.restart_with_handoff("note".to_owned(), &mut Vec::new());
    handoff_ok(&mut m, "n1");
    step(&mut m, Input::Prompted(input(2), Ok(TurnId::from("t2"))));
    let effects = main_effects(step(&mut m, turn_started("t2")));
    assert!(
        effects.contains(&Effect::OpenSession {
            vendor: session("n1"),
            route: ROUTE,
            origin: SessionOrigin::Restarted,
        }),
        "{effects:?}"
    );
    let effects = main_effects(step(
        &mut m,
        Input::Driver(DriverEvent::Exited { code: Some(1) }),
    ));
    assert!(
        effects.contains(&Effect::Resume(session("n1"))),
        "{effects:?}"
    );
    assert_eq!(
        resume_ok(&mut m, "n1"),
        vec![Effect::PromptFirstTurn(input(3), FirstTurnKind::Handoff)]
    );
}

/// Review of PR #289, P3-1: an interrupted first turn does not make the
/// session ready; it runs again at the next start.
#[test]
fn an_interrupted_first_turn_gives_no_mark_ready() {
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
        turn_completed("t1", StopReason::Interrupted, vec![input(1)]),
    );
    assert!(!has_mark_ready(&effects), "{effects:?}");
}

/// Review of PR #289, P2-3: an exit in the handoff request turn reaches the
/// hook of `context.rs`.
#[test]
fn an_aborted_handoff_turn_reaches_its_hook() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.prompt_handoff(&mut out);
    step(&mut m, Input::Prompted(input(2), Ok(TurnId::from("h1"))));
    step(&mut m, turn_started("h1"));
    let effects = step(&mut m, Input::Driver(DriverEvent::Exited { code: Some(1) }));
    assert!(
        effects.contains(&Effect::Log(
            "the handoff turn was aborted; the session stays".to_owned()
        )),
        "{effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::FinishInputs { .. })),
        "{effects:?}"
    );
}

/// Review of PR #289, P2-3: a `CompactDone` in `error` reaches the hook.
#[test]
fn a_compact_result_in_error_reaches_its_hook() {
    let mut m = idle_member();
    m.issue_compact(None, &mut Vec::new());
    step(
        &mut m,
        Input::Driver(DriverEvent::Error {
            message: "log in".to_owned(),
            kind: ErrorKind::LoginNeeded,
            recoverable: false,
        }),
    );
    assert_eq!(m.state(), MemberState::Error);
    let effects = step(&mut m, Input::CompactDone(Ok(())));
    assert!(
        effects.contains(&Effect::Log(
            "CompactDone after the member error".to_owned()
        )),
        "{effects:?}"
    );
}

/// Review of PR #289, P1-2: a permission request gives its `permission`
/// rows (design 7.5) in the turn of the request.
#[test]
fn a_permission_request_gives_its_transcript_rows() {
    let mut m = idle_member();
    step(&mut m, Input::Claimed(input(2), Some(batch())));
    step(&mut m, Input::Prompted(input(2), Ok(TurnId::from("t2"))));
    step(&mut m, turn_started("t2"));
    let effects = main_effects(step(
        &mut m,
        Input::Driver(DriverEvent::PermissionRequest(Box::new(
            crate::drivers::PermissionRequest {
                id: PermissionId::from("p1"),
                tool: "Bash".to_owned(),
                input: serde_json::json!({}),
                key: "Bash".to_owned(),
                note: None,
                shell: None,
            },
        ))),
    ));
    let rows: Vec<_> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::PermissionLog { turn, log } => Some((turn.clone(), log.decision, log.by)),
            _ => None,
        })
        .collect();
    // Issue #278: the request opens a tray row; its answer comes later.
    assert_eq!(
        rows,
        vec![(TurnId::from("t2"), ApprovalState::Open, PermissionBy::App)]
    );
}

#[test]
fn start_fresh_ends_the_session_and_starts_with_the_start_fresh_turn() {
    let mut m = idle_member();
    let mut out = Vec::new();
    m.start_fresh_session(&mut out);
    assert_eq!(
        main_effects(out),
        vec![
            Effect::EndSession {
                vendor: session("s0"),
                keep_note: false,
            },
            Effect::DropDriver,
            Effect::Start
        ]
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
        // #459, issue 5 (c): the text of a subagent is never a part of the
        // note.
        step(
            &mut m,
            Input::Driver(DriverEvent::SubagentText {
                parent: "toolu_task".to_owned(),
                text: "subagent".to_owned(),
            }),
        );
        // #490: the thinking summary neither.
        step(
            &mut m,
            Input::Driver(DriverEvent::ThinkingDelta {
                text: "thinking".to_owned(),
                new_part: true,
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

/// #490: a thinking delta in a turn goes to the transcript. After the end of
/// the turn (a stop too), it gives nothing. A log text has only its size.
#[test]
fn a_thinking_delta_with_no_turn_gives_no_effect() {
    let secret = "the thinking of the model";
    let delta = || {
        Input::Driver(DriverEvent::ThinkingDelta {
            text: secret.to_owned(),
            new_part: true,
        })
    };
    let mut m = idle_member();
    let mut out = Vec::new();
    m.prompt_handoff(&mut out);
    step(&mut m, Input::Prompted(input(2), Ok(TurnId::from("h1"))));
    step(&mut m, turn_started("h1"));
    let effects = step(&mut m, delta());
    assert!(
        matches!(
            &effects[..],
            [Effect::Transcript(TranscriptItem {
                event: DriverEvent::ThinkingDelta { .. },
                ..
            })]
        ),
        "{effects:?}"
    );
    let logged = format!("{effects:?} {:?}", delta());
    assert!(!logged.contains(secret), "{logged}");
    step(
        &mut m,
        turn_completed("h1", StopReason::Interrupted, vec![input(2)]),
    );
    let effects = step(&mut m, delta());
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Transcript(_))),
        "{effects:?}"
    );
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
        Input::StopTurn(StopBy::Human),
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
        main_effects(step(&mut fresh, Input::StopTurn(StopBy::Human))),
        vec![Effect::Reply(Err(SupervisorError::NotRunning))]
    );
}

#[test]
fn debug_of_the_new_values_holds_no_text() {
    let secret = "secret text";
    let values = [
        format!(
            "{:?}",
            Effect::EndSessionWithNote {
                vendor: session("s0"),
                note: secret.to_owned(),
            }
        ),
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
                    keep: Some(KeepNote::human(secret)),
                },
            )
        ),
    ];
    for text in values {
        assert!(!text.contains("secret"), "{text}");
    }
}

/// Review of PR #289, round 2, P2-A: the success of the handoff write
/// reaches the hook of `context.rs` before the new session starts, also in
/// `error`.
#[test]
fn the_success_of_the_handoff_write_reaches_its_hook_first() {
    let done = Effect::Log("the handoff note is written; the new session starts".to_owned());
    let mut m = idle_member();
    m.restart_with_handoff("note".to_owned(), &mut Vec::new());
    let effects = step(&mut m, Input::HandoffEnded(Ok(())));
    let hook = effects.iter().position(|effect| *effect == done);
    let start = effects.iter().position(|effect| *effect == Effect::Start);
    assert!(hook.is_some() && hook < start, "{effects:?}");

    let mut m = idle_member();
    m.restart_with_handoff("note".to_owned(), &mut Vec::new());
    step(
        &mut m,
        Input::Driver(DriverEvent::Error {
            message: "log in".to_owned(),
            kind: ErrorKind::LoginNeeded,
            recoverable: false,
        }),
    );
    let effects = step(&mut m, Input::HandoffEnded(Ok(())));
    assert!(effects.contains(&done), "{effects:?}");
    assert_eq!(m.start_kind(), FirstTurnKind::Handoff);
}

/// Review of PR #289, round 2, P2-B: a failed `Interrupt` reaches the hook
/// of `control.rs`.
#[test]
fn a_failed_interrupt_reaches_its_hook() {
    let mut m = idle_member();
    let effects = step(&mut m, Input::EffectFailed(Effect::Interrupt));
    assert!(
        effects.contains(&Effect::Log("the interrupt failed".to_owned())),
        "{effects:?}"
    );
}

/// M4 (`docs/design-m4.md`, section 7.6), P3-3 of the review of PR #338:
/// the `Debug` of the new inputs and effects holds no body, no name and no
/// text of the driver.
#[test]
fn debug_of_the_m4_values_holds_no_text() {
    let secret = "secret text";
    let mut secret_batch = batch();
    secret_batch.room_name = secret.to_owned();
    secret_batch.recipient_name = secret.to_owned();
    secret_batch.items[0].body = secret.to_owned();
    secret_batch.items[0].from_name = secret.to_owned();
    let values = [
        format!("{:?}", Effect::Steer(input(1), secret_batch.clone())),
        format!(
            "{:?}",
            Input::UrgentClaimed(input(1), Some(secret_batch.clone()))
        ),
        format!(
            "{:?}",
            Input::Steered(input(1), Err(DriverError::Protocol(secret.to_owned())))
        ),
        format!(
            "{:?}",
            Effect::SteerTranscript {
                turn: crate::model::TurnId::from("t1"),
                input: input(1),
            }
        ),
        format!("{:?}", Effect::ClaimUrgent(input(1))),
        format!("{:?}", Input::Urgent),
        format!("{:?}", Input::ReleaseKeyRoute),
        format!("{:?}", Effect::DropHandoffNote),
    ];
    for value in values {
        assert!(!value.contains(secret), "{value}");
    }
}
