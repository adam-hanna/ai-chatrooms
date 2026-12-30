//! The folder browser of the wizard on the phone (`docs/design-phone.md`,
//! section 15).
//!
//! Phone issue 0.2 gives the command and its types; the body is a stub that
//! returns "not implemented" (`internal`). Issue 3.3 builds it: the roots
//! (the home folder and the folders of the rooms), folders only, at most 500
//! entries, a blocking read with a limit of 5 s.

use serde::{Deserialize, Serialize};
use tauri::State;

use super::support::{not_implemented, ready};
use crate::error::CommandError;
use crate::state::{Core, CoreState};

/// The folder to list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct FolderQuery {
    /// `None`: the list of the roots.
    pub path: Option<String>,
}

/// One page of the folder browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct FolderPage {
    /// The folder of the page. `None`: the list of the roots.
    pub path: Option<String>,
    /// The folder above, when it is inside a root.
    pub parent: Option<String>,
    pub folders: Vec<FolderItem>,
    /// The folder has more than 500 folders; the page has the first 500.
    pub more: bool,
}

/// One folder of a [`FolderPage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct FolderItem {
    pub name: String,
    pub path: String,
    pub is_git_repo: bool,
}

/// The folders of one folder, or the roots.
///
/// # Errors
///
/// Returns a [`CommandError`]. Until issue 3.3: "not implemented"
/// (`internal`).
#[tauri::command]
pub async fn list_folders(
    core: State<'_, CoreState>,
    query: FolderQuery,
) -> Result<FolderPage, CommandError> {
    list_folders_with(&*ready(&core, "list_folders").await?, query).await
}

/// The body of [`list_folders`]. Remote access calls it for a phone.
///
/// # Errors
///
/// Until issue 3.3: "not implemented" (`internal`).
pub async fn list_folders_with(
    core: &Core,
    query: FolderQuery,
) -> Result<FolderPage, CommandError> {
    let _ = (core, query);
    Err(not_implemented("list_folders"))
}
