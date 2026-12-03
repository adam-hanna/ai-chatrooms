//! Build script. It generates the Tauri context and the permissions for the app commands.

/// Makes `COMMANDS` from the list in `src/command_list.rs`.
macro_rules! command_list {
    ($($name:ident),* $(,)?) => {
        /// The Tauri commands of the app. Tauri generates an `allow-<command>`
        /// permission for each one. A command is not callable from the UI until
        /// a capability file in `capabilities/` grants its permission.
        const COMMANDS: &[&str] = &[$(stringify!($name)),*];
    };
}

include!("src/command_list.rs");

#[allow(
    clippy::panic,
    reason = "A build script reports a failure with a panic."
)]
fn main() {
    // `sqlx::migrate!` embeds the migrations at compile time. Rebuild when they change.
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=src/command_list.rs");

    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .unwrap_or_else(|error| panic!("tauri-build failed: {error:#}"));
}
