//! [`UpdateSource`](super::UpdateSource) with `tauri-plugin-updater`
//! (`docs/design-updater.md`, sections 3, 4 and 5.3). The only file that
//! names the plugin, and thus the only code that can send a request.
//!
//! Issue U3 owns this file and builds it. It also gives the function that
//! makes the plugin (section 4, "Who registers the plugin"); `lib.rs` (U5)
//! registers it only when `tauri.conf.json` has `plugins.updater`.
//!
//! Issue U1 has no code here: the line below only marks the dependency as
//! used, so that Cargo does not warn (`cargo::unused_dependencies`). It calls
//! nothing and registers no plugin, so the app sends no request.

use tauri_plugin_updater as _;
