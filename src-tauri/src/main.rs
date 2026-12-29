// Do not open a console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The watchdog is this binary with a hidden argument (docs/design.md,
    // section 4.5). It must run before Tauri or logging starts.
    if ai_chatrooms::process::watchdog::run_if_requested() {
        return;
    }
    ai_chatrooms::run();
}
