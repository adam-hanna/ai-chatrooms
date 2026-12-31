//! The licence notices of third-party code in the phone app (#611).
//!
//! `build.rs` copies the notices file of the target (`pnpm notices --
//! --target <target>`, `build/notices.rs`) into `OUT_DIR`, and this module
//! puts its text in the program. The command `phone_third_party_notices`
//! gives the text to the screen "This phone". The webview thus gets no
//! permission to read a file or an asset (docs/design-phone.md, section
//! 19.4). The .apk and the .ipa also hold the same file
//! (`tauri.notices.conf.json`). `mobile/scripts/check-apk.sh` and
//! `check-ipa.sh` check the file and its text in the program.

use crate::phone::PhoneError;

/// The text of the notices file of this build. Empty in a build with no file
/// (a host build, or a phone build with no `pnpm notices` before it).
pub const TEXT: &str = include_str!(concat!(env!("OUT_DIR"), "/third-party-notices.txt"));

/// The message of a build with no notices file (the words of the desktop
/// command `third_party_notices`).
pub const NO_NOTICES: &str =
    "this build has no file with the third-party notices; each release package has one";

/// The whole text of `embedded`, or the error `not_found` when it is empty.
pub fn text_of(embedded: &str) -> Result<String, PhoneError> {
    if embedded.is_empty() {
        return Err(PhoneError::new("not_found", NO_NOTICES));
    }
    Ok(embedded.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_comes_whole_and_an_empty_text_is_not_found() {
        let text =
            "Third-party notices of AI Chatrooms phone app 1.0.0 (Rust target t)\n\nlong text";
        assert_eq!(text_of(text), Ok(text.to_owned()));
        let error = text_of("").unwrap_err();
        assert_eq!(error.kind, "not_found");
        assert_eq!(error.message, NO_NOTICES);
    }

    /// A host build puts no text in the program: only an Android or iOS
    /// build reads the file (`build/notices.rs`).
    #[test]
    fn a_host_build_has_no_text() {
        assert_eq!(TEXT, "");
    }
}
