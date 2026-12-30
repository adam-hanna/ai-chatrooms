//! The refusal lines of the bus peer check in a core log (issue #565,
//! `docs/design-agent-identity.md`, section 11.2, L1 and L2).
//!
//! The bus writes a warning for the first refusal with a class and a debug
//! line for each other refusal (`bus_mcp/server.rs`, `finish_refusal`). The
//! supervisor writes an info line for each `PeerRefused` event that it gets
//! (`supervisor/manager.rs`). A live test reads its own core log at the end
//! and fails on each such line. On a system with no peer check (Linux and
//! Windows in v0.2.0) the bus writes no such line, so the check passes.
//!
//! The output names the member ID, the reason, the class of the owner and
//! the phase only: never a token, a URL, an address, a pid or a path.

use std::path::Path;

/// The text of each refusal line of the bus (the warning and the debug line).
pub const REFUSAL_TEXT: &str = "the bus refused a request with the token of a member";

/// The text of the log line of the supervisor for each `PeerRefused` event.
pub const PEER_REFUSED_TEXT: &str = "the bus refused a request of the member (peer check)";

/// The writer of a refusal line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A line of the bus (`REFUSAL_TEXT`).
    Bus,
    /// A line of the supervisor for a `PeerRefused` event (`PEER_REFUSED_TEXT`).
    Supervisor,
}

/// One refusal line of a core log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub source: Source,
    pub member: Option<String>,
    pub reason: Option<String>,
    /// The class of the owner. The debug line of the bus has none.
    pub owner: Option<String>,
    pub before_seal: Option<String>,
}

impl Refusal {
    /// "before the seal", "after the seal" or "unknown phase".
    pub fn phase(&self) -> &'static str {
        match self.before_seal.as_deref() {
            Some("true") => "before the seal",
            Some("false") => "after the seal",
            _ => "unknown phase",
        }
    }

    /// One line for a result: the writer, the member (`name` gives the text
    /// of a member ID), the reason, the class and the phase.
    pub fn describe(&self, name: &dyn Fn(&str) -> String) -> String {
        format!(
            "{} of {}: reason {}, class {}, {}",
            match self.source {
                Source::Bus => "a refusal of the bus",
                Source::Supervisor => "a PeerRefused event",
            },
            self.member
                .as_deref()
                .map_or_else(|| "(no member)".to_owned(), name),
            self.reason.as_deref().unwrap_or("-"),
            self.owner.as_deref().unwrap_or("not classified"),
            self.phase()
        )
    }
}

/// The value of the field `name` of a log line of the `fmt` subscriber, with
/// no quotes.
pub fn field(line: &str, name: &str) -> Option<String> {
    let start = line.find(&format!(" {name}="))? + name.len() + 2;
    let value: String = line[start..]
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect();
    Some(value.trim_matches('"').to_owned())
}

/// Each refusal line of the log text `text`, in its order.
pub fn refusals_in(text: &str) -> Vec<Refusal> {
    text.lines()
        .filter_map(|line| {
            let source = if line.contains(REFUSAL_TEXT) {
                Source::Bus
            } else if line.contains(PEER_REFUSED_TEXT) {
                Source::Supervisor
            } else {
                return None;
            };
            Some(Refusal {
                source,
                member: field(line, "member"),
                reason: field(line, "reason"),
                owner: field(line, "owner"),
                before_seal: field(line, "before_seal"),
            })
        })
        .collect()
}

/// A fault for each refusal line of `text`.
pub fn faults_in(text: &str, name: &dyn Fn(&str) -> String) -> Vec<String> {
    refusals_in(text)
        .iter()
        .map(|refusal| refusal.describe(name))
        .collect()
}

/// [`faults_in`] for the raw core log at `path`. A log that the test cannot
/// read is a fault too: the check then saw nothing.
pub fn log_faults(path: &Path) -> Vec<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => faults_in(&text, &|id| format!("the member {id}")),
        Err(error) => vec![format!(
            "the core log cannot be read for the refusal check: {}",
            error.kind()
        )],
    }
}
