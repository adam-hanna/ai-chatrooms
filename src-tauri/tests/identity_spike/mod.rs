//! The parts of spike S1 and S1-T (issue #560; design
//! `docs/design-agent-identity.md`, section 11.2). `tests/live_identity.rs`
//! runs them.

pub mod bus;
pub mod cli;
pub mod owner;
pub mod scan;

use ai_chatrooms::process::platform::ProcessIdentity;

use bus::ConnRecord;
use owner::{OwnerChain, Relation, relation};

/// The most real turns of the group S1-T (design section 11.2).
pub const S1T_TURN_CAP: usize = 3;

/// The most compaction steps of the group S1-T.
pub const S1T_COMPACTION_CAP: usize = 1;

/// The meter of S1-T. A step over the cap fails before it starts.
#[derive(Debug, Default)]
pub struct Budget {
    turns: usize,
    compactions: usize,
}

impl Budget {
    /// Counts one real turn, or refuses it when the cap is reached.
    ///
    /// # Errors
    ///
    /// The text of the refusal, when the cap is reached.
    pub fn turn(&mut self, what: &str) -> Result<(), String> {
        if self.turns >= S1T_TURN_CAP {
            return Err(format!(
                "{what}: the group stops at {S1T_TURN_CAP} real turns, and {} are spent",
                self.turns
            ));
        }
        self.turns += 1;
        Ok(())
    }

    /// Counts one compaction step, or refuses it when the cap is reached.
    ///
    /// # Errors
    ///
    /// The text of the refusal, when the cap is reached.
    pub fn compaction(&mut self, what: &str) -> Result<(), String> {
        if self.compactions >= S1T_COMPACTION_CAP {
            return Err(format!(
                "{what}: the group stops at {S1T_COMPACTION_CAP} compaction step"
            ));
        }
        self.compactions += 1;
        Ok(())
    }

    pub fn spent(&self) -> (usize, usize) {
        (self.turns, self.compactions)
    }
}

/// The three results of a case (review of PR #576, P2-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The pass criterion holds.
    Pass,
    /// A found owner breaks the pass criterion: R1 as designed cannot bind
    /// the token.
    Fail,
    /// The spike or the run could not decide: no connection, a lookup error
    /// or time-out, no leader, or a client that closed before the lookup.
    NotDecided,
}

impl Outcome {
    /// The answer to "can R1 as designed ship?".
    pub fn ship(self) -> &'static str {
        match self {
            Self::Pass => "yes",
            Self::Fail => "no",
            Self::NotDecided => "not decided",
        }
    }

    /// The worst of two outcomes: a fail before a "not decided", a "not
    /// decided" before a pass.
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Fail, _) | (_, Self::Fail) => Self::Fail,
            (Self::NotDecided, _) | (_, Self::NotDecided) => Self::NotDecided,
            _ => Self::Pass,
        }
    }
}

/// The result of the pass criterion for a set of connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub outcome: Outcome,
    pub text: String,
}

/// The label of the owner of one connection: its relation to the leader of
/// its case, or why the spike cannot tell.
pub fn owner_label(conn: &ConnRecord, leader: Option<&ProcessIdentity>) -> String {
    if let Some(error) = &conn.owner.error {
        return format!("cannot tell ({error})");
    }
    match (conn.owner.holders.as_slice(), leader) {
        ([], _) => "not found (the client closed before the lookup)".to_owned(),
        ([one], Some(leader)) => relation(one, leader).label().to_owned(),
        ([_], None) => "no leader known".to_owned(),
        (many, _) => format!("{} holders (an inherited socket)", many.len()),
    }
}

/// The pass criterion of S1 (design section 11.2): each connection has one
/// owner; the owner is the leader of its case or a direct child of it; and
/// all the connections of one leader have one and the same owner.
///
/// - `Fail`: a found owner that R1 cannot bind (a grandchild, a deeper
///   process, another process), two owners for one leader, or a socket with
///   more than one holder.
/// - `NotDecided`, when nothing fails: no connection at all, a lookup error
///   or time-out, no leader for the case, or no holder.
/// - `Pass`: else.
pub fn verdict(
    conns: &[ConnRecord],
    leader_of: impl Fn(&str) -> Option<ProcessIdentity>,
) -> Verdict {
    if conns.is_empty() {
        return Verdict {
            outcome: Outcome::NotDecided,
            text: "no connection to the bus: the case proves nothing".to_owned(),
        };
    }
    let mut failed = false;
    let mut fault = false;
    let mut labels: Vec<String> = Vec::new();
    let mut owners: Vec<(ProcessIdentity, ProcessIdentity)> = Vec::new();
    for conn in conns {
        let leader = leader_of(&conn.case);
        let label = owner_label(conn, leader.as_ref());
        labels.push(label);
        if conn.owner.error.is_some() {
            fault = true;
            continue;
        }
        let one = match conn.owner.holders.as_slice() {
            [] => {
                fault = true;
                continue;
            }
            [one] => one,
            _ => {
                failed = true;
                continue;
            }
        };
        let Some(leader) = leader else {
            fault = true;
            continue;
        };
        if !relation(one, &leader).r1_can_bind() {
            failed = true;
        }
        match owners.iter().find(|(known, _)| *known == leader) {
            Some((_, owner)) if *owner != one.identity => failed = true,
            Some(_) => {}
            None => owners.push((leader, one.identity)),
        }
    }
    let distinct: Vec<&ProcessIdentity> = {
        let mut seen: Vec<&ProcessIdentity> = Vec::new();
        for conn in conns {
            if let [one] = conn.owner.holders.as_slice()
                && !seen.contains(&&one.identity)
            {
                seen.push(&one.identity);
            }
        }
        seen
    };
    let mut counts: Vec<(String, usize)> = Vec::new();
    for label in labels {
        match counts.iter_mut().find(|(known, _)| *known == label) {
            Some((_, count)) => *count += 1,
            None => counts.push((label, 1)),
        }
    }
    let summary: Vec<String> = counts
        .iter()
        .map(|(label, count)| format!("{label} ×{count}"))
        .collect();
    let outcome = if failed {
        Outcome::Fail
    } else if fault {
        Outcome::NotDecided
    } else {
        Outcome::Pass
    };
    Verdict {
        outcome,
        text: format!(
            "{} connections; owners: {}; distinct owner processes: {}",
            conns.len(),
            summary.join(", "),
            distinct.len()
        ),
    }
}

/// A chain for the pure tests: `pid` with the parents `parents` (nearest
/// first), each with the start time 1.
pub fn chain(pid: u32, parents: &[u32]) -> OwnerChain {
    let id = |pid: u32| ProcessIdentity {
        pid,
        started_at_us: 1,
    };
    OwnerChain {
        identity: id(pid),
        parents: parents.iter().copied().map(id).collect(),
    }
}

/// The relation of `chain` to the leader `leader` (start time 1), for the
/// pure tests.
pub fn relation_of(chain: &OwnerChain, leader: u32) -> Relation {
    relation(
        chain,
        &ProcessIdentity {
            pid: leader,
            started_at_us: 1,
        },
    )
}
