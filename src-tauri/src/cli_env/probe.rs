//! The probe of the login shell (`docs/design.md`, section 6, "Probe").
//!
//! Stub of wave 0 (#56). Issue #58 writes the body: it runs
//! `<shell> -l -i -c "printf <m>; /usr/bin/env -0; printf <m>"` in a new
//! session (`process::platform::new_session`), reads only the bytes between
//! the markers, and kills the process group of the shell on a timeout
//! (`process::platform::signal_group`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

use super::{ProbeError, ProbeOptions, ProbeReport};

/// Runs the login shell of the app and returns its environment.
///
/// # Errors
///
/// Returns a [`ProbeError`].
pub async fn probe_login_shell(
    limit: Duration,
) -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError> {
    probe_login_shell_with(&ProbeOptions::from_app_env(limit)).await
}

/// Runs the login shell with these options and returns its environment.
///
/// # Errors
///
/// Returns a [`ProbeError`]. The stub of wave 0 always fails with
/// [`ProbeError::Spawn`], so that the core uses the environment of the app.
pub async fn probe_login_shell_with(
    _options: &ProbeOptions,
) -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError> {
    Err(ProbeError::Spawn(
        "the login-shell probe is not implemented (issue #58)".to_owned(),
    ))
}
