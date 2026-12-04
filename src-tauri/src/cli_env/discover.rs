//! CLI discovery (`docs/design.md`, section 6, "Discovery order").
//!
//! Stub of wave 0 (#56). Issue #58 writes the body: the override variable, the
//! setting, the `PATH` of the probe, then the fallback list.

use std::ffi::OsStr;
use std::path::Path;

use super::{DiscoverError, Discovered};

/// Finds the CLI with the name `executable_name`.
///
/// # Errors
///
/// Returns a [`DiscoverError`]. The stub of wave 0 always returns
/// [`DiscoverError::NotFound`].
pub fn discover(
    _executable_name: &str,
    _override_path: Option<&Path>,
    _setting: Option<&Path>,
    _path_var: Option<&OsStr>,
    _home: &Path,
) -> Result<Discovered, DiscoverError> {
    Err(DiscoverError::NotFound)
}
