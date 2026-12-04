//! The build of the agent environment (`docs/design.md`, section 6, "Build").
//!
//! Stub of wave 0 (#56). Issue #58 writes the body: take the probe result,
//! remove `_`, `SHLVL`, `PWD` and `OLDPWD`, remove each route variable, and set
//! `SHELL` if it is absent.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use super::AgentEnv;

/// Builds the environment of agent processes. `base` is the probe result, or
/// the environment of the app when the probe failed.
///
/// The stub of wave 0 fails closed: it returns an empty environment, so that
/// no route variable can reach an agent.
pub fn build_agent_env(
    _base: BTreeMap<OsString, OsString>,
    _route_variables: &[&str],
    _shell: Option<&Path>,
) -> AgentEnv {
    tracing::warn!("the agent environment is not implemented (issue #58)");
    AgentEnv::default()
}
