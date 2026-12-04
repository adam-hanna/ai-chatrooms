//! Architecture rules that the compiler does not check (`docs/design.md`,
//! sections 1 and 3.2). The test reads the source files as text.
//!
//! 1. The texts `claude` and `codex` (in any case) do not occur in `hub/`,
//!    `supervisor/`, `bus_mcp/`, `store/` or `model/`, also not in comments.
//!    A provider is a `ProviderId` value, never a literal.
//! 2. An SQL write to a hub table (`rooms`, `members`, `messages`,
//!    `deliveries`) occurs only in `store/hub.rs`. The check reads the code and
//!    its string literals, not the comments. It finds `INSERT [OR x] INTO`,
//!    `REPLACE INTO`, `UPDATE [OR x] ... SET` and `DELETE FROM`, also with a
//!    quoted name or a schema prefix such as `main.`.
//! 3. The keyword `unsafe` and the word `target_os` occur only in
//!    `process/platform.rs`. The check reads only code: no comment and no
//!    string literal.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// The directories that must not name a provider.
const PROVIDER_FREE: &[&str] = &["hub", "supervisor", "bus_mcp", "store", "model"];

/// The only file that writes the hub tables.
const HUB_WRITER_FILE: &str = "store/hub.rs";

/// The only file with platform-specific process code.
const PLATFORM_FILE: &str = "process/platform.rs";

/// An SQL write to a hub table.
static HUB_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    let table =
        r#"(?:(?:main|temp)\s*\.\s*)?\\?["`\[]?(?:rooms|members|messages|deliveries)\\?["`\]]?"#;
    let end = r"(?:[^A-Za-z0-9_]|$)";
    Regex::new(&format!(
        r"(?is)\b(?:(?:insert(?:\s+or\s+\w+)?|replace)\s+into\s+{table}{end}|update(?:\s+or\s+\w+)?\s+{table}\s+set\b|delete\s+from\s+{table}{end})"
    ))
    .unwrap()
});

/// Platform-specific code.
static PLATFORM_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:unsafe|target_os)\b").unwrap());

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Each `.rs` file under `dir`, with its path relative to `src/` (with `/`).
fn rust_files(dir: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path
                    .strip_prefix(src_dir())
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                files.push((relative, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The source with each comment replaced by spaces. With `strings: false`,
/// each string and char literal is also replaced by spaces. Newlines stay,
/// so that a line number stays correct.
fn strip(source: &str, strings: bool) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };
        // A line comment.
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        // A block comment, also nested.
        if c == '/' && next == Some('*') {
            let mut depth = 0;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.push_str("  ");
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.push_str("  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(blank(chars[i]));
                    i += 1;
                }
            }
            continue;
        }
        // A raw string: r"..", r#".."#, br#".."#.
        if (c == 'r' || (c == 'b' && next == Some('r'))) && !prev.is_some_and(is_ident) {
            let start = if c == 'b' { i + 2 } else { i + 1 };
            let mut hashes = 0;
            while chars.get(start + hashes) == Some(&'#') {
                hashes += 1;
            }
            if chars.get(start + hashes) == Some(&'"') {
                let body = start + hashes + 1;
                let mut end = body;
                loop {
                    if end >= chars.len() {
                        break;
                    }
                    if chars[end] == '"'
                        && (0..hashes).all(|h| chars.get(end + 1 + h) == Some(&'#'))
                    {
                        break;
                    }
                    end += 1;
                }
                let close = (end + 1 + hashes).min(chars.len());
                for (index, &ch) in chars.iter().enumerate().take(close).skip(i) {
                    out.push(if strings || index < body || index >= end {
                        ch
                    } else {
                        blank(ch)
                    });
                }
                i = close;
                continue;
            }
        }
        // A string.
        if c == '"' {
            out.push('"');
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                let width = if chars[i] == '\\' { 2 } else { 1 };
                for ch in chars.iter().skip(i).take(width) {
                    out.push(if strings { *ch } else { blank(*ch) });
                }
                i += width;
            }
            if i < chars.len() {
                out.push('"');
                i += 1;
            }
            continue;
        }
        // A char literal ('x', '\n', '\u{..}'), not a lifetime ('a).
        if c == '\'' {
            let close = if next == Some('\\') {
                (i + 2..chars.len()).find(|&j| chars[j] == '\'')
            } else if chars.get(i + 2) == Some(&'\'') {
                Some(i + 2)
            } else {
                None
            };
            if let Some(close) = close {
                out.push('\'');
                for &ch in &chars[i + 1..close] {
                    out.push(if strings { ch } else { blank(ch) });
                }
                out.push('\'');
                i = close + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Rule 1: each line that names a provider.
fn provider_names(source: &str) -> Vec<String> {
    source
        .lines()
        .filter(|line| {
            let lower = line.to_lowercase();
            lower.contains("claude") || lower.contains("codex")
        })
        .map(str::to_owned)
        .collect()
}

/// The line number (from 1) of a byte offset.
fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

/// Rule 2: each SQL write to a hub table, with its line.
fn hub_table_writes(source: &str) -> Vec<String> {
    let code = strip(source, true);
    HUB_WRITE
        .find_iter(&code)
        .map(|hit| {
            let text = hit
                .as_str()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            format!("line {}: {text}", line_of(&code, hit.start()))
        })
        .collect()
}

/// Rule 3: each line with `unsafe` or `target_os` in code.
fn platform_code(source: &str) -> Vec<String> {
    let code = strip(source, false);
    code.lines()
        .zip(source.lines())
        .enumerate()
        .filter(|(_, (code, _))| PLATFORM_CODE.is_match(code))
        .map(|(index, (_, line))| format!("line {}: {}", index + 1, line.trim()))
        .collect()
}

#[test]
fn no_provider_name_in_the_provider_free_modules() {
    let mut errors = Vec::new();
    for dir in PROVIDER_FREE {
        let files = rust_files(&src_dir().join(dir));
        assert!(!files.is_empty(), "src/{dir} has Rust files");
        for (file, source) in files {
            for line in provider_names(&source) {
                errors.push(format!("{file}: {}", line.trim()));
            }
        }
    }
    assert!(
        errors.is_empty(),
        "a provider name occurs where none may occur (docs/design.md, section 1):\n{}",
        errors.join("\n")
    );
}

#[test]
fn only_store_hub_rs_writes_the_hub_tables() {
    let files = rust_files(&src_dir());
    let writer = files
        .iter()
        .find(|(file, _)| file == HUB_WRITER_FILE)
        .expect("store/hub.rs exists");
    // The rule finds the writes of the one permitted file, so it can find
    // a write elsewhere.
    assert!(
        !hub_table_writes(&writer.1).is_empty(),
        "the check finds the SQL writes in {HUB_WRITER_FILE}"
    );
    let mut errors = Vec::new();
    for (file, source) in &files {
        if file == HUB_WRITER_FILE {
            continue;
        }
        for hit in hub_table_writes(source) {
            errors.push(format!("{file}: {hit}"));
        }
    }
    assert!(
        errors.is_empty(),
        "a write to a hub table outside {HUB_WRITER_FILE} (docs/design.md, section 3.2):\n{}",
        errors.join("\n")
    );
}

#[test]
fn only_process_platform_rs_has_unsafe_or_target_os() {
    let files = rust_files(&src_dir());
    let platform = files
        .iter()
        .find(|(file, _)| file == PLATFORM_FILE)
        .expect("process/platform.rs exists");
    assert!(
        !platform_code(&platform.1).is_empty(),
        "the check finds the platform code in {PLATFORM_FILE}"
    );
    let mut errors = Vec::new();
    for (file, source) in &files {
        if file == PLATFORM_FILE {
            continue;
        }
        for line in platform_code(source) {
            errors.push(format!("{file}: {line}"));
        }
    }
    assert!(
        errors.is_empty(),
        "platform-specific code outside {PLATFORM_FILE} (docs/design.md, section 1):\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_crate_lint_denies_unsafe_code() {
    let manifest =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    assert!(
        manifest.contains("unsafe_code = \"deny\""),
        "Cargo.toml sets the lint unsafe_code to deny"
    );
}

// The checkers themselves: each rule finds each form of a violation, and no
// false hit stops normal work.

#[test]
fn the_provider_check_finds_a_name_in_any_case() {
    assert_eq!(provider_names("let p = \"Claude\";\nok\n").len(), 1);
    assert_eq!(provider_names("// CODEX in a comment").len(), 1);
    assert!(provider_names("let provider = id;").is_empty());
}

#[test]
fn the_hub_table_check_finds_each_form_of_a_write() {
    let hits = [
        "sqlx::query(\"INSERT INTO rooms (id) VALUES (?)\")",
        "\"UPDATE\n    deliveries SET state = ?\"",
        "\"DELETE FROM messages WHERE seq = ?\"",
        "\"DELETE FROM messages\"",
        "\"INSERT OR REPLACE INTO members (id)\"",
        "\"REPLACE INTO members (id)\"",
        "\"INSERT INTO \\\"rooms\\\" (id)\"",
        "r#\"INSERT INTO \"rooms\" (id)\"#",
        "\"UPDATE OR IGNORE rooms SET name = ?\"",
        "\"INSERT OR ABORT INTO deliveries (seq)\"",
        "\"INSERT INTO main.messages (seq)\"",
        "\"insert into `members` (id)\"",
    ];
    for hit in hits {
        assert_eq!(hub_table_writes(hit).len(), 1, "{hit}");
    }
}

#[test]
fn the_hub_table_check_ignores_comments_prose_and_other_tables() {
    let misses = [
        "/// The hub must update members of the cache here.",
        "// DELETE FROM messages in a comment",
        "/* INSERT INTO rooms (id) */",
        "\"INSERT INTO turns (id)\"; \"SELECT * FROM rooms\"",
        "\"UPDATE rooms_archive SET a = 1\"",
        "\"INSERT INTO child_processes (id)\"",
        "tracing::info!(\"we update members of the room\")",
    ];
    for miss in misses {
        assert!(hub_table_writes(miss).is_empty(), "{miss}");
    }
}

#[test]
fn the_platform_check_finds_unsafe_and_each_target_os_form() {
    let hits = [
        "let x = unsafe { f() };",
        "#[cfg(target_os = \"linux\")]",
        "#[cfg( target_os = \"macos\")]",
        "#[cfg(any(target_os = \"macos\", target_os = \"linux\"))]",
        "#[cfg(not(target_os = \"windows\"))]",
        "if cfg!(target_os = \"macos\") {}",
        "unsafe fn f() {}",
    ];
    for hit in hits {
        assert_eq!(platform_code(hit).len(), 1, "{hit}");
    }
}

#[test]
fn the_platform_check_ignores_comments_strings_and_names() {
    let misses = [
        "#[allow(unsafe_code)]",
        "// no unsafe here",
        "/* unsafe */ let a = 1;",
        "let unsafe_count = 1;",
        "let text = \"the preset is unsafe\";",
        "let text = r#\"cfg(target_os)\"#;",
        "let c = '\"'; let s = \"unsafe\";",
        "fn f<'a>(x: &'a str) -> &'a str { x } // unsafe",
    ];
    for miss in misses {
        assert!(platform_code(miss).is_empty(), "{miss}");
    }
}

#[test]
fn strip_keeps_the_lines() {
    let source = "a // one\n/* two\nthree */ b \"four\nfive\" c";
    let code = strip(source, false);
    assert_eq!(code.lines().count(), source.lines().count());
    assert!(code.contains('a') && code.contains('b') && code.contains('c'));
    assert!(!code.contains("one") && !code.contains("three") && !code.contains("five"));
}
