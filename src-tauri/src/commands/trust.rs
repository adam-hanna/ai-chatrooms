//! Commands about the trust of the settings of a repository (issue #370;
//! `docs/design-m4.md`, section 20).
//!
//! The record is in the database of the app, never in a file of a CLI. The
//! key is the root of the folder ([`trust_root`]). The scan of the files that
//! the CLIs load only reads the file system: it runs no program and follows
//! no symbolic link. A change applies at the next start or resume of each
//! agent: the supervisor reads the record at each launch.

use std::path::Path;

use tauri::State;

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::events::DataPart;
use crate::model::RepoTrustInfo;
use crate::state::{Core, CoreState};
use crate::worktree::trust::{scan_down, trust_root};

/// Returns the trust of the repository that holds a folder, and the files of
/// that repository that the CLIs load only when it is trusted.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `invalid` for a path that is not
/// absolute, and of the kind `io` for a folder that the app cannot read (for
/// example no permission; issue #444). A folder that does not exist is no
/// error: `root` is `None`.
#[tauri::command]
pub async fn get_repo_trust(
    core: State<'_, CoreState>,
    path: String,
) -> Result<RepoTrustInfo, CommandError> {
    get_repo_trust_with(&*ready(&core, "get_repo_trust").await?, path).await
}

/// The body of [`get_repo_trust`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_repo_trust_with(core: &Core, path: String) -> Result<RepoTrustInfo, CommandError> {
    const COMMAND: &str = "get_repo_trust";
    // The path can name the account: log only that the command ran.
    tracing::debug!(command = COMMAND, "command");
    info_of(core, COMMAND, path).await
}

/// Writes the trust of the repository that holds a folder, then returns its
/// new state. The agents get the change at their next start or resume.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `invalid` for a path that is not
/// absolute, and for `trusted: true` on a folder that does not exist. A
/// folder that the app cannot read gives the kind `io`.
#[tauri::command]
pub async fn set_repo_trust(
    core: State<'_, CoreState>,
    path: String,
    trusted: bool,
) -> Result<RepoTrustInfo, CommandError> {
    set_repo_trust_with(&*ready(&core, "set_repo_trust").await?, path, trusted).await
}

/// The body of [`set_repo_trust`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_repo_trust_with(
    core: &Core,
    path: String,
    trusted: bool,
) -> Result<RepoTrustInfo, CommandError> {
    const COMMAND: &str = "set_repo_trust";
    tracing::debug!(command = COMMAND, trusted, "command");
    let info = info_of(core, COMMAND, path).await?;
    let Some(root) = info.root.as_deref() else {
        if trusted {
            return Err(CommandError::new(
                ErrorKind::Invalid,
                "the folder does not exist; choose the folder of a repository",
            ));
        }
        return Ok(info);
    };
    core.store()
        .set_repo_trust(root, trusted)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    core.data_changed(DataPart::RepoTrust);
    tracing::info!(
        command = COMMAND,
        trusted,
        "the trust of a repository changed"
    );
    Ok(RepoTrustInfo { trusted, ..info })
}

/// The trust and the scan of the repository of `path`.
async fn info_of(
    core: &Core,
    command: &'static str,
    path: String,
) -> Result<RepoTrustInfo, CommandError> {
    if !Path::new(&path).is_absolute() {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the repository path is not an absolute path",
        ));
    }
    let files = core.providers().project_files();
    let folder = path.clone();
    let scan = tokio::task::spawn_blocking(move || {
        // Issue #444: only a folder that does not exist has no root. Each
        // other failure of the read, for example a folder in Documents that
        // macOS does not let the app read, is an error. Else the UI shows it
        // as a missing folder, and the room header shows nothing.
        let real = match crate::process::platform::canonicalize(&folder) {
            Ok(real) => real,
            Err(error) if is_missing(&error) => return Ok((None, Vec::new(), Vec::new())),
            Err(error) => return Err(error),
        };
        // `None` here: the path is a file, not a folder.
        let Some(root) = trust_root(&real) else {
            return Ok((None, Vec::new(), Vec::new()));
        };
        let mut settings = Vec::new();
        let mut instructions = Vec::new();
        for (name, list) in files {
            let (found_settings, found_instructions) = scan_down(&root, &real, list);
            if !found_settings.is_empty() {
                settings.push(format!("{name}: {}", found_settings.join(", ")));
            }
            if !found_instructions.is_empty() {
                instructions.push(format!("{name}: {}", found_instructions.join(", ")));
            }
        }
        // A root that is not text cannot be a key: it is never trusted.
        let root = root.to_str().map(str::to_owned);
        Ok((root, settings, instructions))
    })
    .await;
    // The log gets no path: it can name the account.
    let (root, settings, instructions) = match scan {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => {
            tracing::warn!(command, %error, "the command failed: the folder cannot be read");
            return Err(CommandError::new(
                ErrorKind::Io,
                format!(
                    "the app cannot read the folder ({error}); check that the app has access to it"
                ),
            ));
        }
        Err(error) => {
            tracing::warn!(command, %error, "the command failed: the scan of the repository stopped");
            return Err(CommandError::new(
                ErrorKind::Internal,
                "the scan of the repository failed",
            ));
        }
    };
    let trusted = match &root {
        Some(root) => core
            .store()
            .repo_trusted(root)
            .await
            .map_err(|error| store_error(command, error))?,
        None => false,
    };
    Ok(RepoTrustInfo {
        path,
        root,
        trusted,
        settings,
        instructions,
    })
}

/// `true` for an error that says that the folder does not exist: no entry,
/// or a part of the path that is a file. Each other error is a failed read.
fn is_missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}
