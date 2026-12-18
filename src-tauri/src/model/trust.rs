//! The trust of the settings of a repository (issue #370;
//! `docs/design-m4.md`, section 20). Types only: the root rule and the file
//! scan are in `crate::worktree::trust`, the record is in the store.

use serde::{Deserialize, Serialize};

/// Whether the CLI of an agent loads the settings files of the repository
/// of the agent. The user decides it in the app, for each repository. The
/// default is [`RepoTrust::NotTrusted`]. The supervisor reads the record at
/// each launch and gives it to the driver in `LaunchConfig`, on each start
/// and each resume. Each driver maps it to the settings of its CLI
/// (`docs/design-m4.md`, section 20.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RepoTrust {
    /// The CLI loads the settings files of the repository, as the CLI does
    /// by itself in headless mode.
    Trusted,
    /// The CLI loads no settings file of the repository. The settings of the
    /// user still apply.
    #[default]
    NotTrusted,
    /// M5 (`docs/design-m5.md`, section 10.1): the working directory is an
    /// empty folder of the app, in no repository. The CLI loads no settings
    /// file of a repository, as for [`RepoTrust::NotTrusted`]. The agent gets
    /// no note that tells it to read the instruction files of a repository:
    /// no repository exists for it. Issue #422: the agent needs no file
    /// outside its folder, so a driver that can limit the reads of the CLI
    /// does it for this value.
    NoRepository,
}

impl RepoTrust {
    /// `true` gives [`RepoTrust::Trusted`].
    pub fn from_trusted(trusted: bool) -> Self {
        if trusted {
            Self::Trusted
        } else {
            Self::NotTrusted
        }
    }

    pub fn is_trusted(self) -> bool {
        self == Self::Trusted
    }
}

/// What a file of a repository is for a CLI (`ProjectFile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectFileKind {
    /// It can run programs or change what an agent can do with no approval
    /// request (hooks, permission rules, environment, configuration).
    Settings,
    /// Text for the model only, for example the instructions of a project.
    Instructions,
}

/// One file or folder in the root of a repository that a CLI loads only
/// when the repository is trusted. Each driver lists its own in its
/// `ProviderDescriptor`; the core only checks that they exist
/// (`crate::worktree::trust::scan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectFile {
    /// Relative to the root, with `/` between the parts. A folder ends with
    /// `/`.
    pub path: &'static str,
    pub kind: ProjectFileKind,
}

impl ProjectFile {
    pub const fn settings(path: &'static str) -> Self {
        Self {
            path,
            kind: ProjectFileKind::Settings,
        }
    }

    pub const fn instructions(path: &'static str) -> Self {
        Self {
            path,
            kind: ProjectFileKind::Instructions,
        }
    }

    /// The text for the user: the path as it is listed.
    pub fn display(&self) -> String {
        self.path.to_owned()
    }
}

/// The trust of one repository, for the UI (`get_repo_trust`,
/// `set_repo_trust`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RepoTrustInfo {
    /// The folder as the UI gave it.
    pub path: String,
    /// The key of the record: the real path of the root of the repository
    /// that holds `path` (the top-level folder of a git repository, else the
    /// folder itself). `None` when the folder does not exist: then nothing
    /// can be trusted.
    pub root: Option<String>,
    /// The user trusted the settings of this repository in the app.
    pub trusted: bool,
    /// The settings files in the root that a CLI loads when the repository
    /// is trusted, and that can run programs or change what an agent can do
    /// with no approval request. One display text for each CLI, from the
    /// driver side, for example "<CLI>: <file>, <folder>/". Empty: none found.
    pub settings: Vec<String>,
    /// The instruction files in the root that a CLI loads only when the
    /// repository is trusted. One display text for each CLI. Empty: none
    /// found.
    pub instructions: Vec<String>,
}
