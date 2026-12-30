//! The package type, the place of the app, and the action of section 6
//! (`docs/design-updater.md`, sections 4 and 6.1): pure rules, no request
//! and no Tauri type.
//!
//! Issue U3 owns this file and builds it. Issue U1 only declares the module
//! (`pub mod place;` in `update/mod.rs`, which U5 owns), so that U3 does not
//! edit a file of U5.
