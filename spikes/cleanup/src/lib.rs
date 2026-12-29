//! Spike #18: child process cleanup on macOS. Throwaway. Not product code.
//!
//! - [`procs`]: process facts from the operating system (start time, group,
//!   session, tree, environment marker).
//! - [`record`]: the record file. It stands in for the database table in
//!   which the core records each agent process.
//! - [`kill`]: the identity check, the verified kill of a pid and of a
//!   process group, and the sweep.
//! - [`trigger`]: three ways to see the death of the parent process.

pub mod kill;
pub mod procs;
pub mod record;
pub mod trigger;

/// The name of the environment variable that marks each process of one agent.
/// The value is a random token for each agent start. A child process inherits
/// it. Thus the sweep can find a process that left the process group.
pub const TOKEN_VAR: &str = "AGENTROOMS_SPIKE18_TOKEN";
