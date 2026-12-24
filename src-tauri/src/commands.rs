//! Tauri commands: the requests that the UI sends to the core (PRD 5, "Components").
//!
//! Each command lives in a file for its area in `src/commands/`, for example
//! `src/commands/app.rs`. This file only declares the areas and registers the
//! handler. Keep it thin: a command makes one call to a handle or to a store
//! read (`docs/design.md`, section 1). Map each error with the functions of
//! `src/commands/support.rs`, so that no message for the UI holds the text of
//! a database error.
//!
//! To add a command:
//!
//! 1. Write the function in the file of its area. It returns
//!    `Result<T, CommandError>`. For a new area, make the file
//!    `src/commands/<area>.rs` and add its two lines below:
//!    `mod <area>;` and `pub use <area>::*;`, in alphabetical order. The glob
//!    import is necessary: `generate_handler!` needs the hidden macros that
//!    `#[tauri::command]` makes beside each function. A `use` of the function
//!    name alone does not import them.
//! 2. Add its name to `src/command_list.rs`, one name on each line, in
//!    alphabetical order. That file is the only list of commands. `build.rs`
//!    makes the `allow-<command>` permission and grants it to the main window
//!    in the generated `capabilities/commands.json`. [`handler`] registers it.
//! 3. Give each new payload type `#[cfg_attr(test, derive(ts_rs::TS), ts(export))]`,
//!    with a name that is unique in the crate. Run `pnpm --dir <worktree> bindings`
//!    and commit the new file in `src/bindings/`.
//! 4. Add the name to `COMMANDS` in `src/core/commands.ts` and write a typed
//!    wrapper there. A frontend test fails when the names do not agree.
//! 5. Test the command through the IPC layer, as `tests/ipc.rs` does. The test
//!    `each_listed_command_is_registered_and_granted` already covers the
//!    registration and the grant of each listed command.

use tauri::{Runtime, ipc::Invoke};

// The areas. Two lines for each area, in alphabetical order.
mod agent_window;
pub use agent_window::*;
mod app;
pub use app::*;
mod approvals;
pub use approvals::*;
mod context;
pub use context::*;
mod data;
pub use data::*;
mod lifecycle;
pub use lifecycle::*;
mod members;
pub use members::*;
mod moderation;
pub use moderation::*;
mod notify;
pub use notify::*;
mod providers;
pub use providers::*;
mod rooms;
pub use rooms::*;
mod sessions;
pub use sessions::*;
mod settings;
pub use settings::*;
mod templates;
pub use templates::*;
mod transcript;
pub use transcript::*;
mod trust;
pub use trust::*;
mod worktrees;
pub use worktrees::*;

// The error map and the log of the command bodies. It is not an area and has
// no command.
mod support;

/// Makes [`COMMAND_NAMES`] and [`handler`] from the list in `command_list.rs`.
macro_rules! command_list {
    ($($name:ident),* $(,)?) => {
        /// The names of all commands, from `src/command_list.rs`.
        pub const COMMAND_NAMES: &[&str] = &[$(stringify!($name)),*];

        /// Returns the invoke handler with all commands of the app.
        pub fn handler<R: Runtime>() -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
            tauri::generate_handler![$($name),*]
        }
    };
}

/// #459 (`docs/design-agent-view.md`, section 3.2): makes
/// [`AGENT_WINDOW_COMMAND_NAMES`] from the second list in `command_list.rs`.
macro_rules! agent_window_commands {
    ($($name:ident),* $(,)?) => {
        /// The commands that an agent window can call, from
        /// `src/command_list.rs`. `build.rs` grants them to each window with
        /// a label `agent-*`. Each one is also in [`COMMAND_NAMES`].
        pub const AGENT_WINDOW_COMMAND_NAMES: &[&str] = &[$(stringify!($name)),*];
    };
}

include!("command_list.rs");
