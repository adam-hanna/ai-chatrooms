// The licence notices of third-party code in the program of the phone app
// (#611). Before an Android or iOS build, `pnpm notices -- --target
// <target>` writes the file `FILE`. `build.rs` copies its text to `OUT_NAME`
// in `OUT_DIR`, and `src/licences.rs` puts that text in the program, so that
// the screen "This phone" shows it with no file access of the webview. The
// Tauri overlay `tauri.notices.conf.json` puts the same file in the .apk and
// the .ipa. `src/lib.rs` includes this file too, so that a host test checks
// the rule.

/// The file of `pnpm notices -- --target <target>`, from the folder of the
/// crate (`PHONE_OUT` of scripts/third-party-notices.mjs).
pub const FILE: &str = "target/third-party-notices/THIRD-PARTY-NOTICES.txt";

/// The name of the copy in `OUT_DIR`. An empty copy means "no notices in
/// this build".
pub const OUT_NAME: &str = "third-party-notices.txt";

/// The start of the first line of the file (`FIRST_LINE` of
/// scripts/third-party-notices.mjs).
pub const FIRST_LINE: &str = "Third-party notices of ";

/// True for the `CARGO_CFG_TARGET_OS` of a phone build: only such a build
/// puts the notices in the program. A host build (the tests) gets no text.
pub fn is_phone_os(target_os: &str) -> bool {
    target_os == "android" || target_os == "ios"
}

/// Checks that `text` is the notices file of the Rust target `target`. An
/// error names the command that writes the right file: the file of another
/// target lists other crates.
pub fn check(text: &str, target: &str) -> Result<(), String> {
    let first = text.lines().next().unwrap_or_default();
    if !first.starts_with(FIRST_LINE) {
        return Err(format!(
            "{FILE} does not start with \"{FIRST_LINE}\". Run `pnpm notices -- --target {target}`"
        ));
    }
    if !first.ends_with(&format!("(Rust target {target})")) {
        return Err(format!(
            "{FILE} is not the file of the target {target} (its first line: \"{first}\"). Run `pnpm notices -- --target {target}`"
        ));
    }
    Ok(())
}
