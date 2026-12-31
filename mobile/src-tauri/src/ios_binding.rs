// The binding of the Swift class of the barcode plugin, for the camera scan
// of the pairing code on iOS (`docs/design-phone.md`, section 8.1).
//
// This file is one of the two places of the phone crate where a macro of
// Tauri makes unchecked code (the rule of `AGENTS.md`; the other one is the
// entry point on `run` in `src/app.rs`): owner decision of 30 December 2026
// on issue #613 ("way 1"). The crate `tauri-plugin-barcode-scanner` 2.5.3 has
// no Rust API, and its Swift class loads only through the macro below. The
// macro declares the C function `init_plugin_barcode_scanner` of the Swift
// package of that crate (its `@_cdecl`), as the crate itself does for its
// own `init`. `src/camera.rs` includes this file on iOS only, so the
// function is a private item of that module, and gives it to
// `register_ios_plugin`.
//
// Keep this file to the one macro call, with plain comments (an included
// file cannot have inner doc comments). `tests/one_binding.rs` fails when
// another file of the crate uses the macro or the keyword of unchecked code,
// and when this file holds other code.

tauri::ios_plugin_binding!(init_plugin_barcode_scanner);
