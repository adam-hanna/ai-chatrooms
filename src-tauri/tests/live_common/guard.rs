//! The exact-match guards of the live tests (#271, #285): the path and
//! command checks that decide whether a test allows an action of an agent.
//!
//! Rules:
//!
//! - A path is absolute, with no `.` or `..` part. The two forms of a
//!   temporary path on macOS (`/private/var/...` and `/var/...`) are the
//!   same path.
//! - A command matches only as the whole text (inside one known shell
//!   wrapper), never as a part of a text.

use std::path::Path;

/// An absolute path in a plain form: no `/private` at the start (macOS gives
/// both forms of a temporary path) and no `/` at the end. `None` for a path
/// that is not absolute or that has a `.` or `..` part.
pub fn clean_path(path: &str) -> Option<String> {
    // The text parts: `Path::components` drops a `.` in the middle.
    if !path.starts_with('/') || path.split('/').any(|part| part == "." || part == "..") {
        return None;
    }
    let text = match path.strip_prefix("/private/") {
        Some(rest) => format!("/{rest}"),
        None => path.to_owned(),
    };
    Some(text.trim_end_matches('/').to_owned())
}

/// The text of a path of the test with `/` between its parts on each
/// system. On Unix it is the same text.
fn slash_text(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// `path` is the path `want`.
pub fn same_path(path: &str, want: &Path) -> bool {
    match (clean_path(path), clean_path(&slash_text(want))) {
        (Some(path), Some(want)) => path == want,
        _ => false,
    }
}

/// `path` is `root` or below it.
pub fn inside(path: &str, root: &Path) -> bool {
    match (clean_path(path), clean_path(&slash_text(root))) {
        (Some(path), Some(root)) => path == root || path.starts_with(&format!("{root}/")),
        _ => false,
    }
}

/// The command inside one known shell wrapper (`/bin/zsh -lc '<command>'`,
/// `bash -c "<command>"`), or the command itself when it has no wrapper.
/// The argument of the wrapper is one quoted word, or one plain word with
/// only letters, digits, `.`, `_`, `/` and `-` (Codex quotes a word only
/// when it must: `/bin/zsh -lc ls`). `None` for each other argument (a
/// quote that ends early, an expansion in double quotes). It trims only
/// ASCII white space.
pub fn shell_inner(command: &str) -> Option<String> {
    let wrapper = regex::Regex::new(r"^(?:/(?:usr/)?bin/)?(?:ba|z)?sh -l?c (.+)$").unwrap();
    let plain = regex::Regex::new(r"^[A-Za-z0-9._/-]+$").unwrap();
    let command = command.trim_ascii();
    let Some(caps) = wrapper.captures(command) else {
        return Some(command.to_owned());
    };
    let arg = caps[1].trim_ascii();
    if plain.is_match(arg) {
        return Some(arg.to_owned());
    }
    if arg.len() < 2 {
        return None;
    }
    let body = &arg[1..arg.len() - 1];
    if arg.starts_with('\'') && arg.ends_with('\'') {
        // The two escapes of a single quote in a single-quoted word.
        let escaped = ["'\\''", "'\"'\"'"];
        let mut rest = body.to_owned();
        for escape in escaped {
            rest = rest.replace(escape, "");
        }
        if rest.contains('\'') {
            return None;
        }
        let mut inner = body.to_owned();
        for escape in escaped {
            inner = inner.replace(escape, "'");
        }
        Some(inner.trim_ascii().to_owned())
    } else if arg.starts_with('"') && arg.ends_with('"') {
        if body.contains(['"', '\\', '$', '`']) {
            return None;
        }
        Some(body.trim_ascii().to_owned())
    } else {
        None
    }
}
