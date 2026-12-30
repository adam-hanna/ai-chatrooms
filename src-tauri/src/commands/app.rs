//! Commands about the app itself.

use std::path::Path;

use serde::Serialize;
use tauri::{AppHandle, Manager as _, Runtime, State};

use super::support::{core_error, ready};
use crate::error::{CommandError, ErrorKind};
use crate::state::{Core, CoreState};

/// The facts about the app that the UI shows. The `core://ready` event carries
/// the same value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    /// The product name from `tauri.conf.json`.
    pub name: String,
    /// The version of the app.
    pub version: String,
    /// The version of the last database migration that is applied.
    pub schema_version: i64,
}

/// Returns the facts about the app. Waits until the core has started.
///
/// # Errors
///
/// Returns a [`CommandError`] when the core did not start or the database fails.
#[tauri::command]
pub async fn app_info(core: State<'_, CoreState>) -> Result<AppInfo, CommandError> {
    app_info_with(&*ready(&core, "app_info").await?).await
}

/// The body of [`app_info`]. Remote access calls it for a phone
/// (`docs/design-phone.md`, section 4.2).
///
/// # Errors
///
/// Returns a [`CommandError`] when the database fails.
pub async fn app_info_with(core: &Core) -> Result<AppInfo, CommandError> {
    const COMMAND: &str = "app_info";
    tracing::debug!(command = COMMAND, "command");
    core.app_info()
        .await
        .map_err(|error| core_error(COMMAND, error))
}

/// The file with the licence notices of the third-party code, in the resources
/// of each package (#605). `scripts/third-party-notices.mjs` writes it, and
/// `tauri build --config src-tauri/tauri.notices.conf.json` puts it in the
/// package.
pub const NOTICES_FILE: &str = "THIRD-PARTY-NOTICES.txt";

/// The largest notices file that [`third_party_notices`] reads. The file of
/// December 2026 has less than 1 MiB.
const NOTICES_LIMIT: u64 = 32 * 1024 * 1024;

/// The message when the build has no notices file: a dev run, or a build with
/// no `tauri.notices.conf.json`.
const NO_NOTICES: &str =
    "this build has no file with the third-party notices; each release package has one";

/// Returns the text of the notices file in the resources of the app. The UI
/// shows it in the settings. The command takes no argument: the core finds the
/// file itself, and the webview gets no file permission.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` when the build has no
/// notices file, and `io` when the file cannot be read.
#[tauri::command]
pub async fn third_party_notices<R: Runtime>(app: AppHandle<R>) -> Result<String, CommandError> {
    const COMMAND: &str = "third_party_notices";
    tracing::debug!(command = COMMAND, "command");
    let folder = app.path().resource_dir().map_err(|error| {
        tracing::warn!(command = COMMAND, %error, "no resource folder");
        CommandError::new(ErrorKind::NotFound, NO_NOTICES)
    })?;
    read_notices(&folder.join(NOTICES_FILE)).await
}

/// The body of [`third_party_notices`]: reads the notices file at `path`.
async fn read_notices(path: &Path) -> Result<String, CommandError> {
    const COMMAND: &str = "third_party_notices";
    let size = match tokio::fs::metadata(path).await {
        Ok(facts) if facts.is_file() => facts.len(),
        Ok(_) => return Err(CommandError::new(ErrorKind::NotFound, NO_NOTICES)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(command = COMMAND, "the build has no notices file");
            return Err(CommandError::new(ErrorKind::NotFound, NO_NOTICES));
        }
        Err(error) => {
            tracing::warn!(command = COMMAND, %error, "cannot read the notices file");
            return Err(CommandError::new(
                ErrorKind::Io,
                "the file with the third-party notices cannot be read",
            ));
        }
    };
    if size > NOTICES_LIMIT {
        tracing::warn!(command = COMMAND, size, "the notices file is too large");
        return Err(CommandError::new(
            ErrorKind::Io,
            "the file with the third-party notices is too large",
        ));
    }
    tokio::fs::read_to_string(path).await.map_err(|error| {
        tracing::warn!(command = COMMAND, %error, "cannot read the notices file");
        CommandError::new(
            ErrorKind::Io,
            "the file with the third-party notices cannot be read",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_notices_file_is_read_and_a_missing_file_is_not_found() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(NOTICES_FILE);

        let missing = read_notices(&path).await.unwrap_err();
        assert_eq!(missing.kind, ErrorKind::NotFound);
        assert_eq!(missing.message, NO_NOTICES);

        std::fs::write(&path, "Third-party notices of AI Chatrooms\n").unwrap();
        assert_eq!(
            read_notices(&path).await.unwrap(),
            "Third-party notices of AI Chatrooms\n"
        );

        // A folder with the name of the file is no notices file.
        let other = folder.path().join("folder");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(
            read_notices(&other).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
    }

    #[tokio::test]
    async fn a_notices_file_that_is_not_text_is_an_io_error_with_no_path() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(NOTICES_FILE);
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        let error = read_notices(&path).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Io);
        assert!(!error.message.contains(&*folder.path().to_string_lossy()));
    }
}
