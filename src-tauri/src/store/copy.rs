//! The database copy before an update (`docs/design-updater.md`, section 8).
//!
//! Issue U1 gives the contract. Each function returns
//! [`StoreError::NotImplemented`] until issue U2 builds this file: the copy
//! in `Store::open_with_clock` before the migrator, the removal rules of
//! section 8.3, and the list and the delete of the settings group "Data".
//! U2 owns this file and `commands/data.rs`, so it can change these
//! signatures.

use std::path::Path;

use super::{StoreError, StoreResult};
use crate::model::DatabaseCopy;

/// The folder of the copies in the data directory (section 8.2), mode 0700.
pub const BACKUPS_DIR: &str = "backups";

/// Each database copy in the data directory `data_dir`, newest first
/// (`DataInfo.copies`).
///
/// # Errors
///
/// Returns a [`StoreError`]. Until issue U2:
/// [`StoreError::NotImplemented`].
pub fn list_copies(data_dir: &Path) -> StoreResult<Vec<DatabaseCopy>> {
    let _ = data_dir;
    Err(StoreError::NotImplemented)
}

/// Deletes each database copy in the data directory `data_dir`
/// (`delete_database_copies`, section 8.3). It takes no name and no path
/// from the UI.
///
/// # Errors
///
/// Returns a [`StoreError`]. Until issue U2:
/// [`StoreError::NotImplemented`].
pub fn delete_copies(data_dir: &Path) -> StoreResult<()> {
    let _ = data_dir;
    Err(StoreError::NotImplemented)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue U1: the stubs. Issue U2 replaces this test.
    #[test]
    fn each_function_is_a_stub_until_u2() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            list_copies(dir.path()),
            Err(StoreError::NotImplemented)
        ));
        assert!(matches!(
            delete_copies(dir.path()),
            Err(StoreError::NotImplemented)
        ));
    }
}
