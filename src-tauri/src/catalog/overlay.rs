//! The user file of the catalog: `<data dir>/providers.json`
//! (`docs/design-m4.md`, section 5.3, decision 4).
//!
//! The file may set only the fallback model list of a provider whose
//! built-in entry has one. The app never writes the file and never makes it.
//!
//! Issue 1.1 builds the reader. Until then the reader does not open the
//! file and gives [`OverlayState::Absent`].

use std::path::Path;

use super::{Catalog, OverlayState};

/// The name of the user file in the data directory.
pub const USER_FILE: &str = "providers.json";

/// Applies the user file in `data_dir` to `catalog` and tells what happened.
/// An ignored file changes nothing in `catalog`.
pub(super) fn apply(catalog: &mut Catalog, data_dir: &Path) -> OverlayState {
    // Stub of issue 0.1a: issue 1.1 reads `data_dir.join(USER_FILE)`.
    let _ = (catalog, data_dir);
    OverlayState::Absent
}
