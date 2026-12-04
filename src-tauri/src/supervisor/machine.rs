//! The state machine of one member (`docs/design.md`, section 4.2; PRD 8.1).
//!
//! `step` is a pure function: it does no I/O and reads no clock. The member
//! actor (`actor.rs`) gives it each input and does each effect.
//!
//! Wave 0 (#56) declares the types. Issue #60 writes `step` and the rows of the
//! transition table, and can add fields to [`Machine`] and variants to
//! [`Effect`] (with a change to `docs/design.md`). Until then `step` changes
//! nothing and returns one `Log` effect.

use crate::drivers::{DriverEvent, DriverResult, StopReason};
use crate::hub::TurnBatch;
use crate::model::{InputId, MemberState, MemberStatus, Route, SessionId, TurnId};
use crate::store::InputOutcome;

use super::MemberCommand;

/// The state of one member actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    state: MemberState,
    /// The open session of the member, from the store, or `None`.
    open_session: Option<SessionId>,
}

impl Machine {
    /// A machine for a member whose actor starts. `open_session` is the vendor
    /// session of its open session row. The first `step` with
    /// [`Input::Begin`] gives `Start` (no session) or `Resume`.
    pub fn new(open_session: Option<SessionId>) -> Self {
        Self {
            state: MemberState::Starting,
            open_session,
        }
    }

    /// The current member state.
    pub fn state(&self) -> MemberState {
        self.state
    }

    /// The open session that the machine knows.
    pub fn open_session(&self) -> Option<&SessionId> {
        self.open_session.as_ref()
    }
}

/// An input of the state machine.
#[derive(Debug)]
pub enum Input {
    /// The actor starts: the row "(new) | actor starts" of the table.
    Begin,
    Command(MemberCommand),
    Driver(DriverEvent),
    /// The result of `start`.
    Started(DriverResult<SessionId>),
    /// The result of `resume`.
    Resumed(DriverResult<()>),
    /// The result of `prompt`.
    Prompted(InputId, DriverResult<TurnId>),
    /// The answer of the hub to a claim.
    Claimed(InputId, Option<TurnBatch>),
}

/// One row of the transcript of a turn: a driver event and the turn that it
/// belongs to. The actor joins text deltas and writes the `turn_events` row
/// (`docs/design.md`, section 4.3).
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptItem {
    pub turn: TurnId,
    pub event: DriverEvent,
}

/// An effect that the actor does.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Start,
    Resume(SessionId),
    PromptFirstTurn(InputId),
    Claim(InputId),
    Prompt(InputId, TurnBatch),
    FinishInputs {
        inputs: Vec<InputId>,
        turn: Option<TurnId>,
        outcome: InputOutcome,
    },
    SetStatus(MemberStatus),
    OpenSession {
        vendor: SessionId,
        route: Route,
    },
    BeginTurn {
        turn: TurnId,
        input: InputId,
    },
    EndTurn {
        turn: TurnId,
        stop: StopReason,
    },
    Transcript(TranscriptItem),
    DropDriver,
    Log(String),
}

/// Gives one input to the machine. Returns the effects, in the order in which
/// the actor does them.
///
/// Wave 0 body: it changes nothing and returns one `Log` effect.
pub fn step(_machine: &mut Machine, _input: Input) -> Vec<Effect> {
    vec![Effect::Log(
        "the state machine is not implemented (issue #60)".to_owned(),
    )]
}
