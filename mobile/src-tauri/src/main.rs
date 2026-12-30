//! A run of the phone app on a computer, for development. A phone loads the
//! library (`lib.rs`) and does not use this file.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    aichatrooms_phone::run();
}
