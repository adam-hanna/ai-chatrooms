//! Build script. It generates the Tauri context and the permissions for the app commands.

/// The Tauri commands of the app. Tauri generates an `allow-<command>` permission
/// for each one. A command is not callable from the UI until a capability file in
/// `capabilities/` grants its permission. Keep this list equal to the list in
/// `commands::handler`.
const COMMANDS: &[&str] = &["app_info"];

#[allow(
    clippy::panic,
    reason = "A build script reports a failure with a panic."
)]
fn main() {
    // `sqlx::migrate!` embeds the migrations at compile time. Rebuild when they change.
    println!("cargo:rerun-if-changed=migrations");

    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .unwrap_or_else(|error| panic!("tauri-build failed: {error:#}"));
}
