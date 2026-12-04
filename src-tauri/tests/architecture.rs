//! Architecture rules that the compiler does not check (`docs/design.md`,
//! sections 1 and 3.2). The test reads the source files as text.
//!
//! 1. The texts `claude` and `codex` (in any case) do not occur in `hub/`,
//!    `supervisor/`, `bus_mcp/`, `store/` or `model/`, also not in comments.
//!    A provider is a `ProviderId` value, never a literal.
//! 2. An SQL write to a hub table (`rooms`, `members`, `messages`,
//!    `deliveries`) occurs only in `store/hub.rs`. SQL is text, so the check
//!    reads each string literal, decoded as the compiler does (a `\` at the end
//!    of a line joins the lines), with SQL comments removed. It finds a
//!    statement that starts with `INSERT [OR x] INTO`, `REPLACE INTO`,
//!    `UPDATE [OR x] <table> [[AS] alias] SET` or `DELETE FROM`, also with a
//!    quoted name or a schema prefix such as `main.`. A statement starts at
//!    the start of the string, after `;`, or after the `)` of a `WITH` clause,
//!    so prose such as "cannot insert into rooms" is not a hit.
//! 3. Platform-specific code occurs only in `process/platform.rs`: the keyword
//!    `unsafe`, the words `target_os`, `target_family` and `target_vendor`, a
//!    `cfg` with `unix` or `windows`, and the paths `os::unix` and
//!    `os::windows`. The check reads only code: no comment and no string.
//! 4. The test seams of `cli_env` (`ProviderOptions::for_fake_providers` and
//!    `check_cli: false`) occur in `src/` only in `cli_env/` and in test code
//!    (a file `tests.rs`, or after `#[cfg(test)]` in the file). The app thus
//!    always runs the CLI checks.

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

/// The only directory that may use the test seams of rule 4 outside tests.
const SEAM_DIR: &str = "cli_env/";

/// An SQL write to a hub table, at the start of a statement.
static HUB_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    let table = r#"(?:(?:main|temp)\s*\.\s*)?["`\[]?(?:rooms|members|messages|deliveries)["`\]]?"#;
    let end = r"(?:[^A-Za-z0-9_]|$)";
    let alias = r"(?:\s+(?:as\s+)?\w+)?";
    Regex::new(&format!(
        r"(?is)(?:^|[;)])\s*(?:(?:insert(?:\s+or\s+\w+)?|replace)\s+into\s+{table}{end}|update(?:\s+or\s+\w+)?\s+{table}{alias}\s+set\b|delete\s+from\s+{table}{end})"
    ))
    .unwrap()
});

/// An SQL comment: `-- ..` to the end of the line, or `/* .. */`.
static SQL_COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)--[^\n]*|/\*.*?\*/").unwrap());

/// Platform-specific code.
static PLATFORM_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:unsafe|target_os|target_family|target_vendor)\b|\bcfg(?:_attr)?\s*!?\s*\([^\n]*\b(?:unix|windows)\b|\bos\s*::\s*(?:unix|windows)\b",
    )
    .unwrap()
});

/// A use of a test seam of `cli_env`.
static TEST_SEAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bfor_fake_providers\b|\bcheck_cli\s*:\s*false\b").unwrap());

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

/// A Rust source split by a small lexer.
struct Lexed {
    /// The source with each comment and each string or char literal replaced
    /// by spaces. Newlines stay, so that a line number stays correct.
    code: String,
    /// The content of each string literal, decoded: a `\` at the end of a
    /// line and the white space after it give one space, and an escape gives
    /// its character (or a space).
    strings: Vec<String>,
}

fn lex(source: &str) -> Lexed {
    let chars: Vec<char> = source.chars().collect();
    let mut code = String::with_capacity(source.len());
    let mut strings = Vec::new();
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };
        // A line comment.
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                code.push(' ');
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
                    code.push_str("  ");
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    code.push_str("  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    code.push(blank(chars[i]));
                    i += 1;
                }
            }
            continue;
        }
        // A raw string: r"..", r#".."#, br#".."#, cr#".."#.
        let raw_prefix = match (c, next) {
            ('r', _) => Some(1),
            ('b' | 'c', Some('r')) => Some(2),
            _ => None,
        };
        if let Some(prefix) = raw_prefix
            && !prev.is_some_and(is_ident)
        {
            let start = i + prefix;
            let mut hashes = 0;
            while chars.get(start + hashes) == Some(&'#') {
                hashes += 1;
            }
            if chars.get(start + hashes) == Some(&'"') {
                let body = start + hashes + 1;
                let mut end = body;
                while end < chars.len()
                    && !(chars[end] == '"'
                        && (0..hashes).all(|h| chars.get(end + 1 + h) == Some(&'#')))
                {
                    end += 1;
                }
                let close = (end + 1 + hashes).min(chars.len());
                strings.push(chars[body..end.min(chars.len())].iter().collect());
                for &ch in &chars[i..close] {
                    code.push(blank(ch));
                }
                i = close;
                continue;
            }
        }
        // A string (also b".." and c"..": the prefix is code).
        if c == '"' {
            let mut text = String::new();
            code.push(' ');
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    let escaped = chars.get(i + 1).copied();
                    code.push(' ');
                    code.push(escaped.map_or(' ', blank));
                    i += 2;
                    match escaped {
                        Some('\n') => {
                            while i < chars.len() && chars[i].is_whitespace() {
                                code.push(blank(chars[i]));
                                i += 1;
                            }
                            text.push(' ');
                        }
                        Some(ch @ ('"' | '\\' | '\'')) => text.push(ch),
                        _ => text.push(' '),
                    }
                } else {
                    text.push(chars[i]);
                    code.push(blank(chars[i]));
                    i += 1;
                }
            }
            if i < chars.len() {
                code.push(' ');
                i += 1;
            }
            strings.push(text);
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
                for &ch in &chars[i..=close] {
                    code.push(blank(ch));
                }
                i = close + 1;
                continue;
            }
        }
        code.push(c);
        i += 1;
    }
    Lexed { code, strings }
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

/// Rule 2: each SQL write to a hub table, in the string literals.
fn hub_table_writes(source: &str) -> Vec<String> {
    lex(source)
        .strings
        .iter()
        .flat_map(|text| {
            let sql = SQL_COMMENT.replace_all(text, " ");
            HUB_WRITE
                .find_iter(&sql)
                .map(|hit| {
                    hit.as_str()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Rule 3: each line with platform-specific code.
fn platform_code(source: &str) -> Vec<String> {
    let code = lex(source).code;
    code.lines()
        .zip(source.lines())
        .enumerate()
        .filter(|(_, (code, _))| PLATFORM_CODE.is_match(code))
        .map(|(index, (_, line))| format!("line {}: {}", index + 1, line.trim()))
        .collect()
}

/// Rule 4: each use of a test seam outside test code. `file` is the path
/// relative to `src/`.
fn seam_uses(file: &str, source: &str) -> Vec<String> {
    if file.starts_with(SEAM_DIR) || file == "tests.rs" || file.ends_with("/tests.rs") {
        return Vec::new();
    }
    let code = lex(source).code;
    // Test modules come at the end of a file, after `#[cfg(test)]`.
    let test_start = code.find("#[cfg(test)]").unwrap_or(code.len());
    TEST_SEAM
        .find_iter(&code)
        .filter(|hit| hit.start() < test_start)
        .map(|hit| {
            let line = code[..hit.start()].matches('\n').count() + 1;
            format!("line {line}: {}", hit.as_str())
        })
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
fn only_process_platform_rs_has_platform_code() {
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
fn the_test_seams_of_cli_env_occur_only_in_test_code() {
    let files = rust_files(&src_dir());
    let mut errors = Vec::new();
    for (file, source) in &files {
        for hit in seam_uses(file, source) {
            errors.push(format!("{file}: {hit}"));
        }
    }
    assert!(
        errors.is_empty(),
        "a test seam of cli_env outside test code (docs/design.md, section 6):\n{}",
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
        // Round 2 review of PR #80, P2-2.
        "\"UPDATE deliveries \\\n         SET state = ?\"",
        "\"INSERT INTO \\\n     messages (seq)\"",
        "\"DELETE FROM \\\n rooms\"",
        "\"UPDATE members AS m SET state = ?\"",
        "\"UPDATE members m SET state = ?\"",
        "\"UPDATE members -- the table\n SET state = ?\"",
        "\"UPDATE members /* x */ SET state = ?\"",
        "\"WITH x AS (SELECT 1) UPDATE rooms SET name = ?\"",
        "\"SELECT 1; DELETE FROM rooms\"",
        "cr#\"DELETE FROM rooms\"#",
        "br\"DELETE FROM rooms\"",
        "\"\n    INSERT INTO rooms (id) VALUES (?)\n\"",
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
        // Round 2 review of PR #80, P2-2.
        "format!(\"cannot insert into rooms: {e}\")",
        "\"did not delete from messages\"",
        "let insert_into_rooms = 1; delete_from(messages);",
        "\"SELECT * FROM rooms -- UPDATE rooms SET a = 1\"",
    ];
    for miss in misses {
        assert!(hub_table_writes(miss).is_empty(), "{miss}");
    }
}

#[test]
fn the_platform_check_finds_each_form_of_platform_code() {
    let hits = [
        "let x = unsafe { f() };",
        "#[cfg(target_os = \"linux\")]",
        "#[cfg( target_os = \"macos\")]",
        "#[cfg(any(target_os = \"macos\", target_os = \"linux\"))]",
        "#[cfg(not(target_os = \"windows\"))]",
        "if cfg!(target_os = \"macos\") {}",
        "unsafe fn f() {}",
        // Round 2 review of PR #80, P2-2.
        "#[cfg(unix)]",
        "#[cfg(windows)]",
        "#[cfg(all(test, unix))]",
        "#[cfg_attr(unix, allow(dead_code))]",
        "if cfg!(windows) {}",
        "#[cfg(target_family = \"unix\")]",
        "#[cfg(target_vendor = \"apple\")]",
        "use std::os::unix::fs::PermissionsExt;",
        "use std::os::windows::process::CommandExt;",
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
        "let text = cr#\"cfg(unix)\"#;",
        "let c = '\"'; let s = \"unsafe\";",
        "fn f<'a>(x: &'a str) -> &'a str { x } // unsafe",
        "#[cfg(test)]",
        "let unix_time = 1; let os = 2;",
    ];
    for miss in misses {
        assert!(platform_code(miss).is_empty(), "{miss}");
    }
}

#[test]
fn the_seam_check_permits_cli_env_and_test_code_only() {
    let app = "let options = ProviderOptions::for_fake_providers(env, &ids);";
    assert_eq!(seam_uses("state.rs", app).len(), 1);
    assert_eq!(
        seam_uses("state.rs", "ProviderOptions { check_cli: false, .. }").len(),
        1
    );
    assert!(seam_uses("cli_env/service.rs", app).is_empty());
    assert!(seam_uses("drivers/fake/tests.rs", app).is_empty());
    let test_module = format!("fn run() {{}}\n#[cfg(test)]\nmod tests {{ {app} }}");
    assert!(seam_uses("state.rs", &test_module).is_empty());
    // A comment or a string is not a use.
    assert!(seam_uses("state.rs", "// for_fake_providers").is_empty());
    assert!(seam_uses("state.rs", "\"check_cli: false\"").is_empty());
    assert!(seam_uses("state.rs", "check_cli: true").is_empty());
}

#[test]
fn the_lexer_keeps_the_lines_and_decodes_the_strings() {
    let source = "a // one\n/* two\nthree */ b \"four\\\n   five\" c";
    let lexed = lex(source);
    assert_eq!(lexed.code.lines().count(), source.lines().count());
    assert!(lexed.code.contains('a') && lexed.code.contains('b') && lexed.code.contains('c'));
    for gone in ["one", "three", "four", "five"] {
        assert!(!lexed.code.contains(gone), "{gone}");
    }
    assert_eq!(lexed.strings, ["four five"]);
}
