//! Architecture rules that the compiler does not check (`docs/design.md`,
//! sections 1 and 3.2). The test reads the source files as text.
//!
//! 1. The texts `claude` and `codex` (in any case) do not occur in `hub/`,
//!    `supervisor/`, `bus_mcp/`, `store/`, `model/` or `worktree/`, also not
//!    in comments. A provider is a `ProviderId` value, never a literal.
//! 2. An SQL write to a hub table (`rooms`, `members`, `messages`,
//!    `deliveries`, and the M2 tables `routing_decisions` and `room_events`
//!    of `docs/design-m2.md`, section 4.2) occurs only in `store/hub.rs`. SQL is text, so the check
//!    reads each string literal, decoded as the compiler does (a `\` at the end
//!    of a line joins the lines), with SQL comments removed. It finds a
//!    statement that starts with `INSERT [OR x] INTO`, `REPLACE INTO`,
//!    `UPDATE [OR x] <table> [[AS] alias] SET` or `DELETE FROM`, also with a
//!    quoted name or a schema prefix such as `main.`. A statement starts at
//!    the start of the string, after `;`, or after the `)` of a `WITH` clause,
//!    so prose such as "cannot insert into rooms" is not a hit.
//!    To keep prose out, it also needs the word that SQL puts after the table
//!    (`docs/design.md`, section 3.2, lists the forms and the known hits).
//! 3. Platform-specific code occurs only in `process/platform.rs` and in the
//!    system files in `process/platform/` (`unix.rs`, `windows.rs`): the keyword
//!    `unsafe`, the words `target_os`, `target_family` and `target_vendor`, a
//!    `#[cfg]`, `#![cfg]`, `#[cfg_attr]` or `cfg!` with `unix` or `windows`
//!    up to its closing bracket, a `cfg_select!` with `unix` or `windows` in
//!    the condition of an arm (not in its body), and the paths `os::unix`,
//!    `os::windows`, `os::fd`, `os::macos`, `os::linux`, `os::darwin`,
//!    `signal::unix` and `net::Unix..`. The check reads only code: no comment
//!    and no string.
//! 4. The test seams of `cli_env` (each use of the names `for_fake_providers`
//!    and `check_cli`) occur in `src/` only in `cli_env/` and in test code: a
//!    file `tests.rs` or in a directory `tests`, a file that starts with
//!    `#![cfg(test)]` or `#![cfg(all(test, ..))]`, the file of a test module
//!    (`#[cfg(test)] mod name;`, also in an inline module, a `mod name;` in an
//!    inline test module, and each module in such a file; a file is test
//!    code only when each declaration of it is), and an item or block with
//!    `#[cfg(test)]`, `#[cfg(all(test, ..))]` or the same inner attribute
//!    directly after its `{`. The check refuses a `path` attribute, because
//!    it does not follow one. The app thus always runs the CLI checks.
//! 5. The environment of the app (`std::env::vars_os` and `std::env::vars`)
//!    is read only in `process/platform.rs`, and the launcher of the login
//!    shell takes the changes of the package from there. An AppImage changes
//!    the environment of the app, and no other program may get these changes
//!    (PRD 5, "Linux").

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// The directories that must not name a provider. M4 adds `catalog`,
/// `notify` and `export` (`docs/design-m4.md`, sections 2 and 5.1). Issue
/// #665 adds `template_file` (`docs/design-template-files.md`).
const PROVIDER_FREE: &[&str] = &[
    "hub",
    "supervisor",
    "bus_mcp",
    "store",
    "model",
    "worktree",
    "catalog",
    "notify",
    "export",
    "template_file",
];

/// M4: a provider-free directory that a later issue makes. The check reads
/// it when it exists. When its issue merges, the directory moves to
/// [`PROVIDER_FREE`]. Issue 4.1 moved `export`. The phone design adds
/// `remote` and `background` (issue 0.2 of `docs/design-phone-issues.md`
/// makes them).
const PROVIDER_FREE_WHEN_PRESENT: &[&str] = &["remote", "background"];

/// The only file that writes the hub tables.
const HUB_WRITER_FILE: &str = "store/hub.rs";

/// M4 (`docs/design-m4.md`, section 4.2): the writer of the supervisor
/// tables, and the one function outside it that may `DELETE` from them.
const SUPERVISOR_WRITER_FILE: &str = "store/supervisor.rs";
const SUPERVISOR_DELETE_EXCEPTION: (&str, &str) = ("store/hub.rs", "delete_room");

/// A `DELETE` from a supervisor table (`turns`, `turn_events`, `sessions`,
/// `approvals`) in an SQL string.
static SUPERVISOR_DELETE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\bdelete\s+from\s+(?:(?:main|temp)\s*\.\s*)?["`\[]?(?:turns|turn_events|sessions|approvals)\b"#,
    )
    .unwrap()
});

/// Each line of `source` with a `DELETE` from a supervisor table that is not
/// in the body of the function `allowed` (`None`: no function may).
fn supervisor_deletes(source: &str, allowed: Option<&str>) -> Vec<usize> {
    let lexed = lex(source);
    let body = allowed.and_then(|name| {
        let definition = Regex::new(&format!(r"\bfn\s+{name}\b")).unwrap();
        let hit = definition.find(&lexed.code)?;
        let open = hit.end() + lexed.code[hit.end()..].find('{')?;
        let close = close_of(&lexed.code, open)?;
        Some(line_at(&lexed.code, open)..=line_at(&lexed.code, close))
    });
    lexed
        .strings
        .iter()
        .filter(|(line, text)| {
            SUPERVISOR_DELETE.is_match(text)
                && !body.as_ref().is_some_and(|lines| lines.contains(line))
        })
        .map(|(line, _)| *line)
        .collect()
}

/// A read of the whole environment of the app: `vars_os` in each form, and
/// `vars` of `env` as a path or in a `use` group. `lex` removed the comments
/// and the strings.
static WHOLE_ENVIRONMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bvars_os\b|\benv\s*::\s*(?:vars\b|\{[^}]*\bvars\b)").unwrap());

/// Each line of `source` that reads the whole environment of the app.
fn whole_environment_reads(source: &str) -> Vec<usize> {
    let code = lex(source).code;
    WHOLE_ENVIRONMENT
        .find_iter(&code)
        .map(|hit| line_at(&code, hit.start()))
        .collect()
}

/// The file with the shared platform types. It selects the system file.
const PLATFORM_FILE: &str = "process/platform.rs";

/// The directory of the system files (`unix.rs`, `windows.rs`). Only
/// [`PLATFORM_FILE`] and the files in this directory have platform-specific
/// code.
const PLATFORM_DIR: &str = "process/platform/";

/// Tells if `file` may have platform-specific code.
fn is_platform_file(file: &str) -> bool {
    file == PLATFORM_FILE || file.starts_with(PLATFORM_DIR)
}

/// The only directory that may use the test seams of rule 4 outside tests.
const SEAM_DIR: &str = "cli_env/";

/// An SQL write to a hub table: a statement start, the write, the table,
/// and a word that SQL puts after the table there. Prose such as "delete
/// from messages failed" or "update members set to idle" does not match.
static HUB_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    let start = r"(?:^|;|\)|\bbegin\b|\bexplain(?:\s+query\s+plan)?)\s*";
    let table = r#"(?:(?:main|temp)\s*\.\s*)?["`\[]?(?:rooms|members|messages|deliveries|routing_decisions|room_events)["`\]]?"#;
    let index = r"(?:\s+indexed\s+by\s+\w+|\s+not\s+indexed)?";
    let insert = format!(
        r"(?:insert(?:\s+or\s+\w+)?|replace)\s+into\s+{table}(?:\s+as\s+\w+)?\s*(?:\(|\{{|;|$|\b(?:values|select|default|with)\b)"
    );
    let update = format!(
        r#"update(?:\s+or\s+\w+)?\s+{table}(?:\s*\{{|(?:\s+(?:as\s+)?\w+)?{index}\s+set\b\s*(?:\w+\s*=|[("`\[{{]|$))"#
    );
    let delete = format!(
        r"delete\s+from\s+{table}(?:\s+as\s+\w+)?{index}\s*(?:;|\{{|$|\b(?:where|returning|order|limit)\b)"
    );
    Regex::new(&format!(r"(?is){start}(?:{insert}|{update}|{delete})")).unwrap()
});

/// An SQL text literal, or an SQL comment (`-- ..` to the end of the line,
/// or `/* .. */`). A literal keeps its quotes and loses its content, so that
/// a `--` in it is not a comment.
static SQL_NOISE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)'(?:[^']|'')*'|--[^\n]*|/\*.*?\*/").unwrap());

/// Platform-specific words and paths.
static PLATFORM_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:unsafe|target_os|target_family|target_vendor)\b|\b(?:os|signal)\s*::\s*(?:\{[^}]*?\b)?(?:unix|windows|fd|macos|linux|darwin)\b|\bnet\s*::\s*(?:\{[^}]*?\b)?Unix\w*",
    )
    .unwrap()
});

/// The start of a `#[cfg(..)]`, `#![cfg(..)]`, `#[cfg_attr(..)]` or
/// `cfg!(..)`. A call of a function `cfg(..)` is not one.
static CFG_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"#\s*!?\s*\[\s*cfg(?:_attr)?\s*\(|\bcfg(?:_select)?\s*!\s*[(\[{]").unwrap()
});

/// An inner `cfg` attribute and its condition, for example `#![cfg(test)]`
/// or `#![cfg(all(test, unix))]`.
static INNER_CFG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#\s*!\s*\[\s*cfg\s*\(([^\]]*)\)\s*\]").unwrap());

/// The inner attributes at the start of a file. An inner attribute can stand
/// only at the start of a file or of a block, so a later one belongs to a
/// block (see `test_regions`).
static FILE_INNER_ATTRIBUTES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A\s*(?:#\s*!\s*\[[^\]]*\]\s*)*").unwrap());

/// `mod name {`: an inline module.
static INLINE_MODULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bmod\s+(\w+)\s*\{").unwrap());

/// `mod name;` with its outer attributes: a module in a file of its own.
static MODULE_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"((?:#\s*\[[^\]]*\]\s*)*)(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;").unwrap()
});

/// A `path` attribute, also in a `cfg_attr`: `#[path = ".."]`,
/// `#![path = ".."]`, `#[cfg_attr(test, path = "..")]`. The lexer blanks the
/// string, so `path =` in code is the attribute.
static PATH_ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"#\s*!?\s*\[\s*(?:path\s*=|cfg_attr\s*\([^\]]*\bpath\s*=)").unwrap()
});

/// An outer `cfg` attribute and its condition.
static CFG_CONDITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#\s*\[\s*cfg\s*\(([^\]]*)\)\s*\]").unwrap());

/// `unix` or `windows` as a word.
static UNIX_OR_WINDOWS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:unix|windows)\b").unwrap());

/// An attribute that starts a `cfg` with `test`.
static CFG_TEST_ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#\s*\[\s*cfg\s*\(").unwrap());

/// A use of a test seam of `cli_env`: each use of the names.
static TEST_SEAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:for_fake_providers|check_cli)\b").unwrap());

/// #431, issue #563 (`docs/design-agent-identity.md`, section 7.2): a bind
/// of a bus token to a process, a seal and a new process record. Only the
/// drivers of the CLIs and the fake driver do these, in code of the app.
static PEER_BIND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.peer\(\)\s*\.bind\(|\bBusPeer::bind\(|\.seal\(\)|\bPeerProcess::new\(").unwrap()
});

/// #431, issue #563: the learn step and the mark of a refused bind slot.
/// Only the bus does these, in code of the app.
static PEER_LEARN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.learn\(|\.mark_refused\(").unwrap());

/// The files that may bind, seal and make a process record. `drivers/mod.rs`
/// defines them.
const PEER_BINDERS: &[&str] = &[
    "drivers/claude/",
    "drivers/codex/",
    "drivers/fake.rs",
    "drivers/mod.rs",
];

/// The files that may learn and mark. `drivers/mod.rs` defines them.
const PEER_LEARNERS: &[&str] = &["bus_mcp/server.rs", "drivers/mod.rs"];

/// Rule 5 (#431): each bind, seal, record, learn or mark outside the files
/// that may do it, and each record that takes another identity than the one
/// that `process/` recorded at the spawn (`ChildControl::identity`). Test
/// code is free. `file` is the path relative to `src/`.
fn peer_bind_uses(file: &str, source: &str) -> Vec<String> {
    let code = lex(source).code;
    if is_test_file(file, &code) {
        return Vec::new();
    }
    let tests = test_regions(&code);
    let in_code = |at: usize| !tests.iter().any(|region| region.contains(&at));
    let allowed = |list: &[&str]| list.iter().any(|prefix| file.starts_with(prefix));
    let mut found = Vec::new();
    for hit in PEER_BIND
        .find_iter(&code)
        .filter(|hit| in_code(hit.start()))
    {
        let line = line_at(&code, hit.start());
        if !allowed(PEER_BINDERS) {
            found.push(format!("line {line}: {}", hit.as_str()));
            continue;
        }
        // The record of a process takes only the identity of its spawn.
        if hit.as_str().starts_with("PeerProcess::new") && file != "drivers/mod.rs" {
            let open = hit.end() - 1;
            let close = close_of(&code, open).unwrap_or(code.len());
            let argument: String = code[open + 1..close.saturating_sub(1).max(open + 1)]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            if !argument.ends_with("control.identity()") {
                found.push(format!("line {line}: PeerProcess::new({argument})"));
            }
        }
    }
    if !allowed(PEER_LEARNERS) {
        for hit in PEER_LEARN
            .find_iter(&code)
            .filter(|hit| in_code(hit.start()))
        {
            found.push(format!(
                "line {}: {}",
                line_at(&code, hit.start()),
                hit.as_str()
            ));
        }
    }
    found
}

/// The line number (from 1) of a byte offset of `text`.
fn line_at(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

/// The byte offset after the bracket that closes the one at `open`, in code
/// with no string and no comment. `None` when it does not close.
fn close_of(code: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, byte) in code.bytes().enumerate().skip(open) {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Each `.rs` file under `dir`, with its path relative to `src/` (with `/`).
fn rust_files(dir: &Path) -> Vec<(String, String)> {
    rust_files_under(dir, &src_dir())
}

/// Each `.rs` file under `dir` and its subdirectories, with its path relative
/// to `base` (with `/`).
fn rust_files_under(dir: &Path, base: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path
                    .strip_prefix(base)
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
    /// The line and the content of each string literal, decoded: a `\` at
    /// the end of a line and the white space after it give one space, and an
    /// escape gives its character (or a space).
    strings: Vec<(usize, String)>,
}

fn lex(source: &str) -> Lexed {
    let chars: Vec<char> = source.chars().collect();
    let mut code = String::with_capacity(source.len());
    let mut strings = Vec::new();
    let mut line = 1;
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
                    line += usize::from(chars[i] == '\n');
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
                strings.push((line, chars[body..end.min(chars.len())].iter().collect()));
                for &ch in &chars[i..close] {
                    code.push(blank(ch));
                    line += usize::from(ch == '\n');
                }
                i = close;
                continue;
            }
        }
        // A string (also b".." and c"..": the prefix is code).
        if c == '"' {
            let start_line = line;
            let mut text = String::new();
            // Moves past `count` chars of the literal: blanks in `code`.
            let skip = |i: &mut usize, count: usize, code: &mut String, line: &mut usize| {
                for _ in 0..count {
                    if let Some(&ch) = chars.get(*i) {
                        code.push(blank(ch));
                        *line += usize::from(ch == '\n');
                    }
                    *i += 1;
                }
            };
            skip(&mut i, 1, &mut code, &mut line);
            while i < chars.len() && chars[i] != '"' {
                if chars[i] != '\\' {
                    text.push(chars[i]);
                    skip(&mut i, 1, &mut code, &mut line);
                    continue;
                }
                let escaped = chars.get(i + 1).copied();
                skip(&mut i, 2, &mut code, &mut line);
                match escaped {
                    Some('\n' | '\r') => {
                        while i < chars.len() && chars[i].is_whitespace() {
                            skip(&mut i, 1, &mut code, &mut line);
                        }
                        text.push(' ');
                    }
                    Some('x') => {
                        let hex: String = chars.iter().skip(i).take(2).collect();
                        skip(&mut i, 2, &mut code, &mut line);
                        text.push(
                            u32::from_str_radix(&hex, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .unwrap_or(' '),
                        );
                    }
                    Some('u') if chars.get(i) == Some(&'{') => {
                        let close = (i..chars.len()).find(|&j| chars[j] == '}').unwrap_or(i);
                        let hex: String =
                            chars[i + 1..close].iter().filter(|c| **c != '_').collect();
                        let count = close + 1 - i;
                        skip(&mut i, count, &mut code, &mut line);
                        text.push(
                            u32::from_str_radix(&hex, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .unwrap_or(' '),
                        );
                    }
                    Some(ch @ ('"' | '\\' | '\'')) => text.push(ch),
                    _ => text.push(' '),
                }
            }
            skip(&mut i, 1, &mut code, &mut line);
            strings.push((start_line, text));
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
        line += usize::from(c == '\n');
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
        .flat_map(|(line, text)| {
            let sql = SQL_NOISE.replace_all(text, |noise: &regex::Captures<'_>| {
                if noise[0].starts_with('\'') {
                    "''"
                } else {
                    " "
                }
                .to_owned()
            });
            HUB_WRITE
                .find_iter(&sql)
                .map(|hit| {
                    let words = hit
                        .as_str()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!("line {line}: {words}")
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Rule 3: each line with platform-specific code.
fn platform_code(source: &str) -> Vec<String> {
    let code = lex(source).code;
    let mut offsets: Vec<usize> = PLATFORM_CODE
        .find_iter(&code)
        .map(|hit| hit.start())
        .collect();
    // A `cfg` with `unix` or `windows` anywhere up to its closing bracket,
    // also over more than one line. In a `cfg_select!`, only the conditions
    // of the arms count: an arm body is normal code.
    for start in CFG_START.find_iter(&code) {
        let open = start.end() - 1;
        let close = close_of(&code, open).unwrap_or(code.len());
        let conditions = if start.as_str().contains("cfg_select") {
            cfg_select_conditions(&code[open + 1..close.saturating_sub(1).max(open + 1)])
        } else {
            code[open..close].to_owned()
        };
        if UNIX_OR_WINDOWS.is_match(&conditions) {
            offsets.push(start.start());
        }
    }
    let mut lines: Vec<usize> = offsets
        .iter()
        .map(|&offset| line_at(&code, offset))
        .collect();
    lines.sort_unstable();
    lines.dedup();
    let source_lines: Vec<&str> = source.lines().collect();
    lines
        .into_iter()
        .map(|line| {
            let text = source_lines.get(line - 1).map_or("", |text| text.trim());
            format!("line {line}: {text}")
        })
        .collect()
}

/// The conditions of the arms of a `cfg_select!` body, with no arm body:
/// the text before each `=>`. An arm body is a bracketed block, or an
/// expression up to the next `,`.
fn cfg_select_conditions(body: &str) -> String {
    let mut conditions = String::new();
    let mut rest = body;
    while let Some(arrow) = rest.find("=>") {
        conditions.push_str(&rest[..arrow]);
        conditions.push(' ');
        let after = rest[arrow + 2..].trim_start();
        let skipped = match after.chars().next() {
            Some('{' | '(' | '[') => close_of(after, 0).unwrap_or(after.len()),
            _ => {
                let mut depth = 0usize;
                after
                    .bytes()
                    .position(|byte| match byte {
                        b'(' | b'[' | b'{' => {
                            depth += 1;
                            false
                        }
                        b')' | b']' | b'}' => {
                            depth = depth.saturating_sub(1);
                            false
                        }
                        b',' => depth == 0,
                        _ => false,
                    })
                    .unwrap_or(after.len())
            }
        };
        rest = after[skipped..].trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest);
    }
    conditions
}

/// Tells if the condition of a `cfg` holds only in tests: `test`, or
/// `all(..)` with `test` as one of its arms and no `not(test)`.
fn is_test_condition(condition: &str) -> bool {
    let condition: String = condition.split_whitespace().collect();
    if condition == "test" {
        return true;
    }
    // Only `all(..)` with `test` as one of its arms holds in a test build
    // only. An `any(..)` with `test` can also hold in the app, for example
    // `any(test, debug_assertions)` (review round 2 of PR #132, P3-2).
    let Some(inner) = condition
        .strip_prefix("all(")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return false;
    };
    let mut depth = 0usize;
    let mut start = 0;
    let mut arms = Vec::new();
    for (index, byte) in inner.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                arms.push(&inner[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    arms.push(&inner[start..]);
    arms.contains(&"test") && !inner.contains("not(test")
}

/// The byte ranges of `code` that are test code: each item (a module, a
/// function, a `use`) with an attribute `cfg(test)` or `cfg(all(test, ..))`,
/// and each block with an inner `#![cfg(test)]` or `#![cfg(all(test, ..))]`.
fn test_regions(code: &str) -> Vec<std::ops::Range<usize>> {
    let mut regions = Vec::new();
    // A block with an inner `#![cfg(test)]`, for example
    // `mod tests { #![cfg(test)] .. }`: from its `{` to its `}`.
    for inner in INNER_CFG.captures_iter(code) {
        if !is_test_condition(&inner[1]) {
            continue;
        }
        let Some(inner) = inner.get(0) else {
            continue;
        };
        let mut depth = 0usize;
        let open = code[..inner.start()].bytes().rposition(|byte| match byte {
            b'}' => {
                depth += 1;
                false
            }
            b'{' if depth == 0 => true,
            b'{' => {
                depth -= 1;
                false
            }
            _ => false,
        });
        // An inner attribute stands directly after its `{`, after other inner
        // attributes only. Else it is not an attribute of the block, for
        // example text in a `stringify!` (issue #190).
        if let Some(open) = open
            && FILE_INNER_ATTRIBUTES
                .find(&code[open + 1..inner.start()])
                .is_some_and(|start| start.end() == inner.start() - open - 1)
        {
            regions.push(open..close_of(code, open).unwrap_or(code.len()));
        }
    }
    for attribute in CFG_TEST_ATTRIBUTE.find_iter(code) {
        let open = attribute.end() - 1;
        let Some(close) = close_of(code, open) else {
            continue;
        };
        if !is_test_condition(&code[open + 1..close - 1]) {
            continue;
        }
        // Only an attribute of an item makes test code. On an enum variant,
        // a struct field or a match arm it would make the next block test
        // code (review round 3 of PR #132, P3-2).
        if !item_follows(code, close) {
            continue;
        }
        // The item ends at its block, or at `;` when it has no block. Search
        // at bracket depth 0, so that `[u8; 4]` in a signature does not end
        // it.
        let mut depth = 0usize;
        let found = code[close..].bytes().position(|byte| match byte {
            b'(' | b'[' => {
                depth += 1;
                false
            }
            b')' | b']' => {
                depth = depth.saturating_sub(1);
                false
            }
            b'{' | b';' => depth == 0,
            _ => false,
        });
        let Some(end) = found else {
            continue;
        };
        let end = close + end;
        let item_end = if code.as_bytes()[end] == b'{' {
            close_of(code, end).unwrap_or(code.len())
        } else {
            end + 1
        };
        regions.push(attribute.start()..item_end);
    }
    regions
}

/// The keywords that start an item (after `pub`, `pub(..)` and other
/// attributes).
const ITEM_KEYWORDS: &[&str] = &[
    "fn",
    "mod",
    "use",
    "impl",
    "struct",
    "enum",
    "union",
    "const",
    "static",
    "type",
    "trait",
    "unsafe",
    "async",
    "extern",
    "macro_rules",
];

/// Tells if an item follows the `cfg(..)` that ends at `at`: the `]` of its
/// attribute, other attributes, then `pub` or `pub(..)`, then an item
/// keyword.
fn item_follows(code: &str, at: usize) -> bool {
    let Some(mut rest) = code[at..].trim_start().strip_prefix(']') else {
        return false;
    };
    rest = rest.trim_start();
    while rest.starts_with("#[") {
        let Some(close) = close_of(rest, 1) else {
            return false;
        };
        rest = rest[close..].trim_start();
    }
    if let Some(after) = rest.strip_prefix("pub") {
        let after = after.trim_start();
        rest = match after.strip_prefix('(') {
            Some(_) => match close_of(after, 0) {
                Some(close) => after[close..].trim_start(),
                None => return false,
            },
            None => after,
        };
    }
    let word: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    ITEM_KEYWORDS.contains(&word.as_str())
}

/// Tells if a whole file is test code: a file `tests.rs`, a file in a
/// directory `tests`, or a file whose first inner attributes have
/// `#![cfg(test)]` or `#![cfg(all(test, ..))]`.
fn is_test_file(file: &str, code: &str) -> bool {
    file.split('/')
        .any(|part| part == "tests" || part == "tests.rs")
        || FILE_INNER_ATTRIBUTES.find(code).is_some_and(|start| {
            INNER_CFG
                .captures_iter(start.as_str())
                .any(|inner| is_test_condition(&inner[1]))
        })
}

/// The path of the inline modules around a byte offset of `code`, from the
/// outside in, each with a `/` after it: `a/b/` for `mod a { mod b { .. } }`.
fn inline_module_path(code: &str, at: usize) -> String {
    let mut around: Vec<(usize, &str)> = INLINE_MODULE
        .captures_iter(code)
        .filter_map(|module| {
            let open = module.get(0)?.end() - 1;
            let name = module.get(1)?.as_str();
            let close = close_of(code, open).unwrap_or(code.len());
            (open < at && at < close).then_some((open, name))
        })
        .collect();
    around.sort_unstable();
    around.iter().map(|(_, name)| format!("{name}/")).collect()
}

/// The module directory of a file: where the files of its `mod name;` are.
fn module_dir(file: &str) -> String {
    match file.rsplit_once('/') {
        Some((parent, "mod.rs")) => format!("{parent}/"),
        None if matches!(file, "lib.rs" | "main.rs" | "mod.rs") => String::new(),
        _ => format!("{}/", file.trim_end_matches(".rs")),
    }
}

/// The files of the test modules: `name.rs` or `name/mod.rs` for each
/// `#[cfg(test)] mod name;` (also `cfg(all(test, ..))`), and for each
/// `mod name;` in test code (for example in `#[cfg(test)] mod testing { .. }`),
/// and then each module that such a file declares. A declaration in an
/// inline module `a` names the file `a/name.rs`. A file is test code only
/// when each declaration that names it is test code: a file that the app
/// also declares (for example with `#[cfg(not(test))] mod name;`) is app
/// code.
///
/// The check does not follow a `path` attribute. It returns an error that
/// names each file with one (issue #190): the module file is then unknown.
fn test_module_files(files: &[(String, String)]) -> Result<Vec<String>, String> {
    let with_path: Vec<String> = files
        .iter()
        .filter_map(|(file, source)| {
            let code = lex(source).code;
            let hit = PATH_ATTRIBUTE.find(&code)?;
            Some(format!("{file}: line {}", line_at(&code, hit.start())))
        })
        .collect();
    if !with_path.is_empty() {
        return Err(format!(
            "a `path` attribute: the check of the test seams cannot follow it. \
             Use the default module file:\n{}",
            with_path.join("\n")
        ));
    }
    let declarations: Vec<(String, Vec<(bool, String)>)> = files
        .iter()
        .map(|(file, source)| {
            let code = lex(source).code;
            let tests = test_regions(&code);
            let modules = MODULE_FILE
                .captures_iter(&code)
                .map(|module| {
                    let at = module.get(0).map_or(0, |m| m.start());
                    let is_test = CFG_CONDITION
                        .captures_iter(&module[1])
                        .any(|cfg| is_test_condition(&cfg[1]))
                        || tests.iter().any(|region| region.contains(&at));
                    (
                        is_test,
                        format!("{}{}", inline_module_path(&code, at), &module[2]),
                    )
                })
                .collect();
            (file.clone(), modules)
        })
        .collect();
    // Each module file that a declaration names, with the declaring file and
    // the test flag of the declaration.
    let mut named: Vec<(String, &str, bool)> = Vec::new();
    for (file, modules) in &declarations {
        let dir = module_dir(file);
        for (is_test, name) in modules {
            for path in [format!("{dir}{name}.rs"), format!("{dir}{name}/mod.rs")] {
                named.push((path, file.as_str(), *is_test));
            }
        }
    }
    // A file is test code when each declaration of it is a test declaration
    // or is in a file that is test code. The set only grows, so the loop
    // ends.
    let mut found: Vec<String> = Vec::new();
    loop {
        let before = found.len();
        for (path, _, _) in &named {
            if found.contains(path) {
                continue;
            }
            let all_test = named
                .iter()
                .filter(|(other, _, _)| other == path)
                .all(|(_, file, is_test)| *is_test || found.iter().any(|f| f == *file));
            if all_test {
                found.push(path.clone());
            }
        }
        if found.len() == before {
            return Ok(found);
        }
    }
}

/// Rule 4: each use of a test seam outside test code. `file` is the path
/// relative to `src/`.
fn seam_uses(file: &str, source: &str) -> Vec<String> {
    let code = lex(source).code;
    if file.starts_with(SEAM_DIR) || is_test_file(file, &code) {
        return Vec::new();
    }
    let tests = test_regions(&code);
    TEST_SEAM
        .find_iter(&code)
        .filter(|hit| !tests.iter().any(|region| region.contains(&hit.start())))
        .map(|hit| format!("line {}: {}", line_at(&code, hit.start()), hit.as_str()))
        .collect()
}

#[test]
fn no_provider_name_in_the_provider_free_modules() {
    let mut errors = Vec::new();
    let present = PROVIDER_FREE_WHEN_PRESENT
        .iter()
        .filter(|dir| src_dir().join(dir).is_dir());
    for dir in PROVIDER_FREE.iter().chain(present) {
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

/// M4 (`docs/design-m4.md`, section 4.2): only `store/supervisor.rs`
/// deletes from the supervisor tables, and `delete_room` of `store/hub.rs`,
/// which deletes each row of a closed room in one transaction.
#[test]
fn only_the_supervisor_writer_and_delete_room_delete_supervisor_rows() {
    let mut errors = Vec::new();
    for (file, source) in rust_files(&src_dir()) {
        if file == SUPERVISOR_WRITER_FILE {
            continue;
        }
        let allowed =
            (file == SUPERVISOR_DELETE_EXCEPTION.0).then_some(SUPERVISOR_DELETE_EXCEPTION.1);
        for line in supervisor_deletes(&source, allowed) {
            errors.push(format!("{file}:{line}"));
        }
    }
    assert!(
        errors.is_empty(),
        "a DELETE of a supervisor table outside store/supervisor.rs and delete_room:\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_supervisor_delete_check_permits_only_the_named_function() {
    let source = "fn delete_room() {\n    q(\"DELETE FROM turns WHERE x\");\n}\nfn other() {\n    q(\"delete from approvals\");\n    q(\"SELECT * FROM sessions\");\n}\n";
    assert_eq!(supervisor_deletes(source, Some("delete_room")), [5]);
    assert_eq!(supervisor_deletes(source, None), [2, 5]);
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
    // Each system file exists and has platform code: a system file with no
    // such code is in the wrong place.
    for system in ["unix.rs", "windows.rs"] {
        let name = format!("{PLATFORM_DIR}{system}");
        let (_, source) = files
            .iter()
            .find(|(file, _)| *file == name)
            .unwrap_or_else(|| panic!("{name} exists"));
        assert!(
            !platform_code(source).is_empty(),
            "the check finds the platform code in {name}"
        );
    }
    let mut errors = Vec::new();
    for (file, source) in &files {
        if is_platform_file(file) {
            continue;
        }
        for line in platform_code(source) {
            errors.push(format!("{file}: {line}"));
        }
    }
    assert!(
        errors.is_empty(),
        "platform-specific code outside {PLATFORM_FILE} and {PLATFORM_DIR} (docs/design.md, section 1):\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_test_seams_of_cli_env_occur_only_in_test_code() {
    let files = rust_files(&src_dir());
    let test_modules = test_module_files(&files).unwrap_or_else(|error| panic!("{error}"));
    let mut errors = Vec::new();
    for (file, source) in &files {
        if test_modules.contains(file) {
            continue;
        }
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
fn only_the_drivers_bind_and_only_the_bus_learns() {
    let files = rust_files(&src_dir());
    let test_modules = test_module_files(&files).unwrap_or_else(|error| panic!("{error}"));
    let mut errors = Vec::new();
    for (file, source) in &files {
        if test_modules.contains(file) {
            continue;
        }
        for hit in peer_bind_uses(file, source) {
            errors.push(format!("{file}: {hit}"));
        }
    }
    assert!(
        errors.is_empty(),
        "a bind, a seal or a learn of the peer check in the wrong place \
         (docs/design-agent-identity.md, section 7.2):\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_peer_bind_check_finds_each_form() {
    let bind = "fn f(url: &BusUrl, p: Arc<PeerProcess>) { url.peer().bind(p); }";
    let seal = "fn f(p: &PeerProcess) { p.seal(); }";
    let new = "fn f(c: &ChildControl) { PeerProcess::new(c.identity()); }";
    let learn = "fn f(p: &PeerProcess) { p.learn(o, &all); }";
    let mark = "fn f(s: &BusPeer) { s.mark_refused(); }";
    for code in [bind, seal, new, learn, mark] {
        assert!(!peer_bind_uses("hub/mod.rs", code).is_empty(), "{code}");
    }
    // The drivers bind, seal and make records of the spawn identity.
    for file in [
        "drivers/claude/driver.rs",
        "drivers/codex/server.rs",
        "drivers/fake.rs",
    ] {
        for code in [bind, seal] {
            assert!(peer_bind_uses(file, code).is_empty(), "{file}: {code}");
        }
        let spawn = "fn f(child: Child) { PeerProcess::new(child.control.identity()); }";
        assert!(peer_bind_uses(file, spawn).is_empty(), "{file}");
        let other = "fn f(id: ProcessIdentity) { PeerProcess::new(id); }";
        assert_eq!(peer_bind_uses(file, other).len(), 1, "{file}");
        // A driver does not learn or mark.
        for code in [learn, mark] {
            assert_eq!(peer_bind_uses(file, code).len(), 1, "{file}: {code}");
        }
    }
    // The bus learns and marks, and does not bind.
    for code in [learn, mark] {
        assert!(
            peer_bind_uses("bus_mcp/server.rs", code).is_empty(),
            "{code}"
        );
    }
    assert_eq!(peer_bind_uses("bus_mcp/server.rs", bind).len(), 1);
    // Test code is free; a comment or a string is no use.
    assert!(
        peer_bind_uses(
            "hub/mod.rs",
            &format!("#[cfg(test)]\nmod tests {{ {bind} }}")
        )
        .is_empty()
    );
    assert!(peer_bind_uses("hub/mod.rs", "// url.peer().bind(p); p.seal();").is_empty());
    assert!(peer_bind_uses("hub/mod.rs", "const T: &str = \"p.learn(o)\";").is_empty());
    // `any(test, feature = ..)` holds in a build of the app: not test code.
    assert_eq!(
        peer_bind_uses(
            "hub/mod.rs",
            &format!("#[cfg(any(test, feature = \"test-support\"))]\n{seal}")
        )
        .len(),
        1
    );
}

#[test]
fn only_process_platform_rs_reads_the_environment_for_a_program() {
    let files = rust_files(&src_dir());
    let mut errors = Vec::new();
    for (file, source) in &files {
        let lines = whole_environment_reads(source);
        if file == PLATFORM_FILE {
            assert!(!lines.is_empty(), "the check finds the reads in {file}");
            continue;
        }
        errors.extend(lines.iter().map(|line| format!("{file}: line {line}")));
    }
    assert!(
        errors.is_empty(),
        "use platform::environment_for_programs, not the environment of the app (PRD 5, \"Linux\"):\n{}",
        errors.join("\n")
    );
}

/// The launcher inherits the environment of the app, so it must apply the
/// changes itself. No unit test can see it outside an AppImage.
#[test]
fn the_launcher_removes_the_changes_of_the_package() {
    const FILE: &str = "process/launcher.rs";
    let code = lex(&fs::read_to_string(src_dir().join(FILE)).unwrap()).code;
    for call in [
        "platform::own_package_env_changes()",
        "platform::own_package_start_dir()",
    ] {
        assert!(
            code.match_indices(call)
                .any(|(at, _)| in_body_of(&code, "new", at)),
            "Launcher::new in {FILE} calls {call} (PRD 5, \"Linux\")"
        );
    }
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

// ---------------------------------------------------------------------------
// The phone design (`docs/design-phone.md`, section 4.2)
//
// 6. `hub/`, `supervisor/`, `drivers/`, `bus_mcp/`, `store/`, `worktree/`,
//    `catalog/`, `export/` and `template_file/` (#665) do not use
//    `crate::remote`, `crate::background` or the shared crate
//    `aichatrooms_remote`. So no bus tool and no agent path reaches remote
//    access (section 9.6).
// 7. `src/remote/` does not use `crate::store`, `crate::hub` or
//    `crate::supervisor`, and does not call the accessors `store()`, `hub()`
//    and `supervisors()` of `Core`: it calls the bodies of the commands
//    (`commands::<name>_with(&core, ...)`), as the window does.
// 8. The shared crate `remote/` names no provider, has no Tauri type and no
//    type of `ai_chatrooms`, and forbids `unsafe`.

/// Rule 6: the modules of the core that do not use remote access.
const NO_REMOTE_ACCESS: &[&str] = &[
    "hub",
    "supervisor",
    "drivers",
    "bus_mcp",
    "store",
    "worktree",
    "catalog",
    "export",
    "template_file",
];

/// Each path into a module of `names`, in the code (not in a comment or a
/// string), as `line N: text`. It finds each form that reaches the module:
/// - a path segment: `crate::remote`, `super::remote`, `super::super::remote`,
///   `self::remote`, `remote::X` after a renamed import (`use crate as c;`
///   then `c::remote::X`);
/// - a name in a `use` item, also in nested groups and with `as`:
///   `use crate::{model::{A, B}, remote::X};`, `use super::{remote as r};`;
/// - a name in an `extern crate` item: `extern crate aichatrooms_remote as r;`;
/// - a glob import of the root of the crate (`use crate::*;`,
///   `use crate::{*, model};`): it brings each module of the root into scope
///   under its bare name, so these modules never use it.
///
/// A module of the same name elsewhere also counts: the rule is "no such
/// segment at all" in these modules, which is simple to check and to keep.
fn module_uses(source: &str, names: &[&str]) -> Vec<String> {
    let names = names.join("|");
    let segment = Regex::new(&format!(r"\b(?:{names})\s*::|::\s*(?:{names})\b")).unwrap();
    let use_item = Regex::new(r"\b(?:use|extern\s+crate)\b[^;]*;").unwrap();
    let word = Regex::new(&format!(r"\b(?:{names})\b")).unwrap();
    let code = lex(source).code;
    let mut hits: Vec<(usize, String)> = segment
        .find_iter(&code)
        .map(|hit| (hit.start(), hit.as_str().to_owned()))
        .collect();
    hits.extend(root_globs(&code));
    for item in use_item.find_iter(&code) {
        for hit in word.find_iter(item.as_str()) {
            hits.push((item.start() + hit.start(), item.as_str().to_owned()));
        }
    }
    hits.sort();
    hits.dedup_by_key(|(start, _)| *start);
    hits.into_iter()
        .map(|(start, text)| {
            let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
            format!("line {}: {text}", line_at(&code, start))
        })
        .collect()
}

/// Rule 7: the modules that `src/remote/` does not reach.
const STORE_HUB_SUPERVISOR: &[&str] = &["store", "hub", "supervisor", "supervisors"];

/// Rule 7: the accessors of `Core` that `src/remote/` may call. Each other
/// accessor (`store`, `hub`, `supervisors`, `processes`, `bus`, `providers`,
/// `git`, `notices`, `remote_access`, and each new one) is refused. `events`
/// gives the event sink (design section 6.2), and `data_dir` only a path
/// (`remote.json`, section 9.2). `fanout` gives the fan-out point of the
/// events: the bridge of issue 2.1 in `src/remote/` adds the lanes of each
/// phone to it as a target (section 6.2), and it reads nothing of the store,
/// the hub or the supervisor (phone issue 0.2, review of PR #559, P2-4).
/// `notices` stays refused: `state.rs` calls
/// `core.notices().set_phone_notices(..)` with the hook of the bridge
/// (section 17).
const REMOTE_MAY_CALL: &[&str] = &["events", "data_dir", "fanout"];

/// Rule 7: the accessors of `Core` in `src/state.rs`: each `pub fn` of
/// `impl Core` that takes only `&self` and gives a reference
/// (`-> &T` or `-> Option<&T>`).
fn core_accessors() -> Vec<String> {
    let source = fs::read_to_string(src_dir().join("state.rs")).unwrap();
    let code = lex(&source).code;
    let start = code
        .find("\nimpl Core {")
        .expect("state.rs has `impl Core {`");
    let end = code[start + 1..]
        .find("\n}")
        .map_or(code.len(), |end| start + 1 + end);
    let accessor =
        Regex::new(r"\bpub\s+fn\s+(\w+)\s*\(\s*&\s*self\s*\)\s*->\s*(?:Option\s*<\s*)?&").unwrap();
    accessor
        .captures_iter(&code[start..end])
        .map(|captures| captures[1].to_owned())
        .collect()
}

/// Rule 7: each call of a refused accessor of `Core`, and each field of such
/// a name: `core.store()`, `core.hub.send(x)`, `self.core.r#bus()`, and the
/// path form `Core::processes(core)`. A field or a method of another type
/// with such a name also counts: no such name in `src/remote/`. A macro that
/// builds the call from its parts (`$c.$m()`) is not found.
fn core_accessor_uses(source: &str, refused: &[String]) -> Vec<String> {
    if refused.is_empty() {
        return Vec::new();
    }
    let names = refused.join("|");
    let accessor = Regex::new(&format!(r"(?:\.|\bCore\s*::)\s*(?:r#)?(?:{names})\b")).unwrap();
    let code = lex(source).code;
    accessor
        .find_iter(&code)
        .map(|hit| format!("line {}: {}", line_at(&code, hit.start()), hit.as_str()))
        .collect()
}

/// Rule 7: the refused accessors of `Core`.
fn refused_accessors() -> Vec<String> {
    core_accessors()
        .into_iter()
        .filter(|name| !REMOTE_MAY_CALL.contains(&name.as_str()))
        .collect()
}

/// Each glob import of the root of the crate: `use crate::*;`, or a `*` at
/// the top level of the group of `use crate::{...};`. A glob in a deeper
/// group (`use crate::{model::*, x};`) is a glob of that module. `super` is
/// not resolved: what it names depends on the file and on each inline
/// `mod`, so `use super::super::*;` is not found.
fn root_globs(code: &str) -> Vec<(usize, String)> {
    static ROOT_USE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\buse\s+(?:::\s*)?crate\s*::\s*([^;]*);").unwrap());
    let mut out = Vec::new();
    for captures in ROOT_USE.captures_iter(code) {
        let (Some(item), Some(rest)) = (captures.get(0), captures.get(1)) else {
            continue;
        };
        let rest = rest.as_str().trim();
        let glob = if rest == "*" {
            true
        } else if let Some(group) = rest.strip_prefix('{').and_then(|g| g.strip_suffix('}')) {
            // The items at depth 0 of the group.
            let mut depth = 0usize;
            let mut items = vec![String::new()];
            for c in group.chars() {
                match c {
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        items.push(String::new());
                        continue;
                    }
                    _ => {}
                }
                if let Some(last) = items.last_mut() {
                    last.push(c);
                }
            }
            items.iter().any(|item| item.trim() == "*")
        } else {
            false
        };
        if glob {
            out.push((item.start(), item.as_str().to_owned()));
        }
    }
    out
}

/// Rule 6: each use of remote access in one file.
fn remote_access_uses(source: &str) -> Vec<String> {
    module_uses(source, &["remote", "background", "aichatrooms_remote"])
}

/// Rule 8: each name of Tauri or of the core in the code of the shared crate.
fn core_or_tauri_names(source: &str) -> Vec<String> {
    static NAMES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:tauri\w*|ai_chatrooms)\b").unwrap());
    let code = lex(source).code;
    NAMES
        .find_iter(&code)
        .map(|hit| format!("line {}: {}", line_at(&code, hit.start()), hit.as_str()))
        .collect()
}

/// The tables of a manifest, read with the `toml` crate: each form of a key
/// (a dotted key, a quoted or a literal string) reads the same.
fn manifest_table(manifest: &str) -> toml::Table {
    manifest
        .parse::<toml::Table>()
        .unwrap_or_else(|error| panic!("the manifest does not read: {error}"))
}

/// Rule 8: the package name of each dependency of a manifest, in each table:
/// `dependencies`, `dev-dependencies`, `build-dependencies` and the same
/// tables under `target.<cfg>`. A renamed package (`x = { package = "tauri" }`)
/// gives the key and the package. Returns `(table, package)`.
fn manifest_packages(manifest: &str) -> Vec<(String, String)> {
    const TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let root = manifest_table(manifest);
    let mut tables: Vec<(String, &toml::Table)> = Vec::new();
    for name in TABLES {
        if let Some(table) = root.get(name).and_then(toml::Value::as_table) {
            tables.push((name.to_owned(), table));
        }
    }
    if let Some(targets) = root.get("target").and_then(toml::Value::as_table) {
        for (target, value) in targets {
            for name in TABLES {
                if let Some(table) = value.get(name).and_then(toml::Value::as_table) {
                    tables.push((format!("target.{target}.{name}"), table));
                }
            }
        }
    }
    let mut out = Vec::new();
    for (name, table) in tables {
        for (key, value) in table {
            out.push((name.clone(), key.clone()));
            if let Some(package) = value.get("package").and_then(toml::Value::as_str) {
                out.push((name.clone(), package.to_owned()));
            }
        }
    }
    out
}

/// Rule 8: `true` when the manifest forbids `unsafe` in its table
/// `lints.rust`, as `unsafe_code = "forbid"` or with `level = "forbid"`.
fn manifest_forbids_unsafe(manifest: &str) -> bool {
    let root = manifest_table(manifest);
    let level = root
        .get("lints")
        .and_then(|lints| lints.get("rust"))
        .and_then(|rust| rust.get("unsafe_code"));
    let level = match level {
        Some(toml::Value::Table(table)) => table.get("level"),
        other => other,
    };
    level.and_then(toml::Value::as_str) == Some("forbid")
}

/// The folder of the shared crate.
fn shared_crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("remote")
}

#[test]
fn the_core_modules_do_not_use_remote_access() {
    let mut errors = Vec::new();
    for dir in NO_REMOTE_ACCESS {
        let files = rust_files(&src_dir().join(dir));
        assert!(!files.is_empty(), "src/{dir} has Rust files");
        for (file, source) in files {
            for hit in remote_access_uses(&source) {
                errors.push(format!("{file}: {hit}"));
            }
        }
    }
    assert!(
        errors.is_empty(),
        "a core module uses remote access (docs/design-phone.md, section 4.2):\n{}",
        errors.join("\n")
    );
}

#[test]
fn remote_access_does_not_write_the_store_or_call_the_hub() {
    let dir = src_dir().join("remote");
    if !dir.is_dir() {
        // Issue 0.2 of the phone design makes the module.
        return;
    }
    let refused = refused_accessors();
    let mut errors = Vec::new();
    for (file, source) in rust_files(&dir) {
        for hit in module_uses(&source, STORE_HUB_SUPERVISOR)
            .into_iter()
            .chain(core_accessor_uses(&source, &refused))
        {
            errors.push(format!("{file}: {hit}"));
        }
    }
    assert!(
        errors.is_empty(),
        "src/remote/ calls the store, the hub, the supervisor or an accessor of Core that is \
         not in REMOTE_MAY_CALL; call commands::<name>_with (docs/design-phone.md, section \
         4.2). No module, field or method of src/remote/ has one of these names either:\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_shared_crate_names_no_provider_and_no_core_type() {
    let dir = shared_crate_dir();
    let files = rust_files_under(&dir.join("src"), &dir);
    assert!(!files.is_empty(), "remote/src has Rust files");
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    let mut errors = Vec::new();
    for (file, source) in files
        .iter()
        .chain([&("Cargo.toml".to_owned(), manifest.clone())])
    {
        for line in provider_names(source) {
            errors.push(format!("{file}: a provider name: {}", line.trim()));
        }
    }
    for (file, source) in &files {
        for hit in core_or_tauri_names(source) {
            errors.push(format!("{file}: {hit}"));
        }
    }
    for (table, package) in manifest_packages(&manifest) {
        let package = package.replace('_', "-");
        if package.starts_with("tauri") || package == "ai-chatrooms" {
            errors.push(format!("Cargo.toml: [{table}] has {package}"));
        }
    }
    if !manifest_forbids_unsafe(&manifest) {
        errors.push("Cargo.toml: set unsafe_code = \"forbid\" in [lints.rust]".to_owned());
    }
    assert!(
        errors.is_empty(),
        "the shared crate remote/ must stay free of providers, Tauri and the core \
         (docs/design-phone.md, section 4.1):\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_remote_checks_find_each_form() {
    // Rule 6: each form of a path into remote access is found.
    for found in [
        "use crate::remote::RemoteService;",
        "use crate::{model, background::Tray};",
        "use crate::{model::{A, B}, remote::X};",
        "use crate::{commands::{a}, remote};",
        "use super::remote::RemoteService;",
        "use super::super::background::Tray;",
        "use super::{remote as r};",
        "use crate::remote as r;",
        "use crate as c;\nfn f() { c::remote::start(); }",
        "fn f() { crate :: remote::start(); }",
        "fn f() { super::super::background::start(); }",
        "fn f() { aichatrooms_remote::wire::PROTOCOL; }",
        "use aichatrooms_remote as shared;",
        "use ::aichatrooms_remote::wire;",
        "extern crate aichatrooms_remote as ar;\nfn f() { ar::wire::PROTOCOL; }",
        "use crate::*;\nfn f() { let _ = RemoteService::new(); }",
        "use crate::{model, *};",
    ] {
        assert!(!remote_access_uses(found).is_empty(), "not found: {found}");
    }
    // And no other text.
    for quiet in [
        "// crate::remote and aichatrooms_remote in a comment",
        "const TEXT: &str = \"crate::remote\";",
        "use crate::remotes;",
        "use crate::{model};",
        "fn remote_id() {}",
        "let background_color = 1;",
        "use super::*;",
        "use crate::model::*;",
        "use crate::{model::*, commands};",
        "use crate::{model::{A, *}};",
        "extern crate std;",
    ] {
        assert!(remote_access_uses(quiet).is_empty(), "found: {quiet}");
    }
    // Rule 7, in both directions.
    // The accessors come from `impl Core` in `src/state.rs`.
    let refused = refused_accessors();
    for name in [
        "store",
        "hub",
        "supervisors",
        "processes",
        "bus",
        "providers",
        "git",
        "notices",
    ] {
        assert!(refused.iter().any(|refused| refused == name), "{name}");
    }
    assert!(
        !refused
            .iter()
            .any(|name| name == "events" || name == "data_dir")
    );
    let rule_7 = |source: &str| -> Vec<String> {
        let mut hits = module_uses(source, STORE_HUB_SUPERVISOR);
        hits.extend(core_accessor_uses(source, &refused));
        hits
    };
    for found in [
        "use crate::{store::Store, model};",
        "use crate::{model::{A}, hub::Hub};",
        "use super::super::store::Store;",
        "use super::{supervisor as s};",
        "fn f() { crate::hub::Hub::new(); }",
        // The accessors of `Core`, as a method, a field and a path.
        "fn f(core: &Core) { core.store().write(x); }",
        "fn f(core: &Core) { core.hub().send(x); }",
        "fn f(core: &Core) { core.supervisors().stop(x); }",
        "fn f(core: &Core) { core.hub.send(x); }",
        "fn f(core: &Core) { core . store . write(x); }",
        "fn f(&self) { self.core.supervisors.stop(x); }",
        "fn f(core: &Core) { let s = Core::store(core); }",
        "fn f(core: &Core) { let s = Core::supervisors(core); }",
        "fn f(core: &Core) { core.processes(); }",
        "fn f(core: &Core) { core.bus(); }",
        "fn f(core: &Core) { core.providers(); }",
        "fn f(core: &Core) { core.git(); }",
        "fn f(core: &Core) { core.r#store(); }",
        "fn f(core: &Core) { Core::r#processes(core); }",
    ] {
        assert!(!rule_7(found).is_empty(), "not found: {found}");
    }
    for quiet in [
        "use crate::commands::post_message_with;",
        "fn f(core: &Core) { commands::post_message_with(core, args); }",
        "fn f(core: &Core) { core.events().emit(x); }",
        "fn f(core: &Core) { core.data_dir(); }",
        "fn f(x: &Thing) { x.gitignore(); x.business(); }",
        "use aichatrooms_remote::identity::KeyStore;",
        "// crate::store and core.hub()",
        "fn f(x: &Ledger) { x.stored(); x.hub_id; }",
        "const TEXT: &str = \"core.store()\";",
    ] {
        assert!(rule_7(quiet).is_empty(), "found: {quiet}");
    }
    // Rule 8: the names of the core and of Tauri in code.
    assert_eq!(
        core_or_tauri_names("use tauri::AppHandle;\nfn f(_: ai_chatrooms::Core) {}").len(),
        2
    );
    assert_eq!(core_or_tauri_names("use tauri_plugin_store::X;").len(), 1);
    assert!(core_or_tauri_names("/// Not tauri.\nconst A: &str = \"ai_chatrooms\";").is_empty());
    // Rule 8: each manifest form of a dependency.
    let packages = |manifest: &str| -> Vec<String> {
        manifest_packages(manifest)
            .into_iter()
            .map(|(_, package)| package)
            .collect()
    };
    assert_eq!(packages("[dependencies]\ntauri = \"2\"\n"), ["tauri"]);
    assert_eq!(
        packages("[dependencies.tauri]\nversion = \"2\"\n"),
        ["tauri"]
    );
    assert_eq!(
        packages("[dependencies]\nx = { package = \"tauri\", version = \"2\" }\n"),
        ["x", "tauri"]
    );
    assert_eq!(
        packages("[dependencies.x]\npackage = \"ai-chatrooms\"\npath = \"..\"\n"),
        ["x", "ai-chatrooms"]
    );
    assert_eq!(
        packages("[build-dependencies]\ntauri-build = \"2\"\n"),
        ["tauri-build"]
    );
    assert_eq!(
        packages("[target.'cfg(unix)'.dependencies]\n\"tauri\" = \"2\"\n"),
        ["tauri"]
    );
    assert_eq!(
        packages("[package]\nname = \"tauri\"\n# tauri = \"2\"\n"),
        Vec::<String>::new()
    );
    // Dotted keys and literal strings.
    assert_eq!(
        packages("[dependencies]\ntauri.version = \"2\"\n"),
        ["tauri"]
    );
    assert_eq!(packages("[dependencies]\n'tauri' = \"2\"\n"), ["tauri"]);
    assert_eq!(
        packages("[dependencies]\nx = { package = 'tauri' }\n"),
        ["x", "tauri"]
    );
    assert_eq!(packages("dependencies.tauri = \"2\"\n"), ["tauri"]);
    assert_eq!(
        packages("[dependencies]\nx = { package = \"a#b\" }\n"),
        ["x", "a#b"]
    );
    assert!(manifest_forbids_unsafe(
        "[lints.rust]\nunsafe_code = \"forbid\"\n"
    ));
    assert!(!manifest_forbids_unsafe(
        "[lints.rust]\n# unsafe_code = \"forbid\"\n"
    ));
    assert!(!manifest_forbids_unsafe(
        "[package]\nunsafe_code = \"forbid\"\n"
    ));
    assert!(!manifest_forbids_unsafe(
        "[lints.rust]\nunsafe_code = \"deny\"\n"
    ));
    assert!(manifest_forbids_unsafe(
        "lints.rust.unsafe_code = 'forbid'\n"
    ));
    assert!(manifest_forbids_unsafe(
        "[lints.rust]\nunsafe_code = { level = \"forbid\", priority = 1 }\n"
    ));
}

// The checkers themselves: each rule finds each form of a violation, and no
// false hit stops normal work.

#[test]
fn the_environment_check_finds_each_form_of_a_read() {
    for source in [
        "let a = std::env::vars_os();",
        "use std::env::vars_os;",
        "use std::env::{self, vars_os as all};",
        "for (name, value) in env::vars() {}",
        "use std::env::{var,\n    vars};",
    ] {
        assert_eq!(whole_environment_reads(source).len(), 1, "{source}");
    }
    for source in [
        "let home = std::env::var_os(\"HOME\");",
        "use std::env::{var, var_os};",
        "let vars = map.vars();",
        "// std::env::vars_os()",
        "let text = \"vars_os\";",
    ] {
        assert!(whole_environment_reads(source).is_empty(), "{source}");
    }
}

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
        // Review of PR #83, P3-3.
        "\"CREATE TRIGGER t AFTER INSERT ON x BEGIN UPDATE rooms SET a = 1; END\"",
        "\"EXPLAIN UPDATE rooms SET a = 1\"",
        "\"EXPLAIN QUERY PLAN DELETE FROM messages WHERE seq = 1\"",
        "\"UPDATE rooms INDEXED BY i SET a = 1\"",
        "\"DELETE FROM messages NOT INDEXED WHERE seq = 1\"",
        "\"SELECT '--'; DELETE FROM rooms\"",
        "\"\\x55PDATE rooms SET a = 1\"",
        "\"\\u{55}PDATE rooms SET a = 1\"",
        "\"INSERT INTO messages SELECT * FROM x\"",
        "\"INSERT INTO rooms DEFAULT VALUES\"",
        "\"UPDATE members SET (state, status_json) = (?, ?)\"",
        "\"DELETE FROM deliveries RETURNING seq\"",
        "\"INSERT INTO rooms AS r (id) VALUES (?)\"",
        // Review of PR #96, P2-4: forms that `develop` found.
        "QueryBuilder::new(\"UPDATE members SET \")",
        "format!(\"UPDATE rooms SET {column} = ?\")",
        "format!(\"DELETE FROM deliveries {filter}\")",
        "format!(\"UPDATE members {set_clause} WHERE id = ?\")",
        "format!(\"INSERT INTO messages {columns} VALUES (?)\")",
        "\"UPDATE rooms SET \\\"name\\\" = ?\"",
        "\"UPDATE rooms SET [name] = ?\"",
        "\"UPDATE rooms SET `name` = ?\"",
        "\"INSERT INTO rooms WITH x AS (SELECT 1) SELECT * FROM x\"",
        // The hub tables of M2 (docs/design-m2.md, section 4.2).
        "\"INSERT INTO routing_decisions (room_id) VALUES (?)\"",
        "\"UPDATE routing_decisions SET note = ?\"",
        "\"DELETE FROM routing_decisions WHERE seq = ?\"",
        "\"INSERT INTO room_events (room_id) VALUES (?)\"",
        "\"DELETE FROM room_events\"",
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
        "\"INSERT INTO templates (id)\"",
        "\"UPDATE room_events_archive SET a = 1\"",
        "tracing::info!(\"we update members of the room\")",
        "format!(\"cannot insert into rooms: {e}\")",
        "\"did not delete from messages\"",
        "let insert_into_rooms = 1; delete_from(messages);",
        "\"SELECT * FROM rooms -- UPDATE rooms SET a = 1\"",
        // Review of PR #83, P2-5: prose at the start of a string, or after
        // `;` or `)`.
        "tracing::warn!(\"delete from deliveries failed: {error}\")",
        "\"delete from messages failed: {e}\"",
        "\"insert into rooms failed\"",
        "\"update members set to idle\"",
        "\"store error; insert into rooms failed\"",
        "\"the hub (old) delete from rooms is slow\"",
        "\"SELECT 'x; DELETE FROM rooms' FROM y\"",
    ];
    for miss in misses {
        assert!(hub_table_writes(miss).is_empty(), "{miss}");
    }
}

#[test]
fn a_hub_table_hit_names_its_line() {
    let source = "fn a() {}\n\nfn b() {\n    query(\"DELETE FROM rooms\");\n}\n";
    assert_eq!(hub_table_writes(source), ["line 4: DELETE FROM rooms"]);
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
        "#[cfg(unix)]",
        "#[cfg(windows)]",
        "#[cfg(all(test, unix))]",
        "#[cfg_attr(unix, allow(dead_code))]",
        "if cfg!(windows) {}",
        "#[cfg(target_family = \"unix\")]",
        "#[cfg(target_vendor = \"apple\")]",
        "use std::os::unix::fs::PermissionsExt;",
        "use std::os::windows::process::CommandExt;",
        // Review of PR #83, P2-4.
        "#[cfg(any(\n    unix,\n    test\n))]\nfn f() {}",
        "#[cfg(not(\n    windows\n))]",
        "use std::os::{fd::OwnedFd, unix::fs::PermissionsExt};",
        "use std::os::fd::AsRawFd;",
        "use std::os::macos::fs::MetadataExt;",
        "use std::os::linux::fs::MetadataExt;",
        "use std::os::darwin::fs::MetadataExt;",
        "use tokio::signal::unix::{signal, SignalKind};",
        "let s = tokio::net::UnixStream::connect(p);",
        "use std::{fs, os::unix::ffi::OsStrExt};",
        // Review round 2 of PR #96, P3-5.
        "if cfg![unix] {}",
        "if cfg!{windows} {}",
        "cfg_select! { unix => { a() } _ => { b() } }",
        // Issue #119: the condition of a later arm, and an expression arm.
        "cfg_select! { feature = \"x\" => { a() } windows => { b() } _ => {} }",
        "let x = cfg_select! { test => 1, all(unix, test) => 2, _ => 3 };",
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
        "#[cfg(feature = \"unix\")]",
        // Review of PR #83, P3-4.
        "#[cfg(test)] mod windows;",
        "if cfg!(debug_assertions) { for w in v.windows(2) {} }",
        "use tokio::signal::ctrl_c;",
        // Review of PR #96, P3-9: a function with the name `cfg`.
        "let config = self.cfg(windows);",
        "let x = cfg(unix);",
        // Issue #119 (review of PR #114, P3-5): an arm body of a
        // `cfg_select!` is normal code.
        "cfg_select! { feature = \"x\" => { let w = v.windows(2); } _ => {} }",
        "let n = cfg_select! { test => v.windows(2).count(), _ => 0 };",
    ];
    for miss in misses {
        assert!(platform_code(miss).is_empty(), "{miss}");
    }
}

#[test]
fn the_seam_check_permits_cli_env_and_test_code_only() {
    let app = "let options = ProviderOptions::for_fake_providers(env, &ids);";
    let hits = [
        app.to_owned(),
        "ProviderOptions { check_cli: false, .. }".to_owned(),
        // Review of PR #83, P2-6.
        "let mut o = ProviderOptions::default(); o.check_cli = false;".to_owned(),
        "let check_cli = false; ProviderOptions { check_cli, ..d }".to_owned(),
        format!("#[cfg(test)]\nuse x::Y;\nfn run() {{ {app} }}"),
        format!("#[cfg(not(test))]\nmod real {{ {app} }}"),
        // Review round 2 of PR #132, P3-2: an `any(..)` can hold in the app.
        format!("#[cfg(any(test, debug_assertions))]\nfn run() {{ {app} }}"),
        format!("#[cfg(any(test, panic = \"unwind\"))]\nfn run() {{ {app} }}"),
        format!("#[cfg(any(not(feature = \"nope\"), test))]\nfn run() {{ {app} }}"),
        format!("#[cfg(all(any(test, unix), feature = \"x\"))]\nfn run() {{ {app} }}"),
        // Review round 3 of PR #132, P3-2: an attribute of a variant, a field
        // or a match arm does not make the next block test code.
        format!("enum E {{ #[cfg(test)] A, B }}\nfn run() {{ {app} }}"),
        format!("struct S {{ #[cfg(test)] pub a: u8, b: u8 }}\nfn run() {{ {app} }}"),
        format!(
            "fn f(x: u8) {{ match x {{ #[cfg(test)] 0 => {{}} _ => {{}} }} }}\nfn run() {{ {app} }}"
        ),
        // Review round 2 of PR #96, P2-1: an inner `#![cfg(test)]` in a
        // module does not make the rest of the file test code.
        format!("fn run() {{ {app} }}\nmod tests {{ #![cfg(test)] fn t() {{}} }}"),
        // Issue #119: an inner `any(test, ..)` can hold in the app.
        format!("#![cfg(any(test, debug_assertions))]\nfn run() {{ {app} }}"),
        format!("fn run() {{}}\nmod tests {{ #![cfg(any(test, unix))] fn t() {{ {app} }} }}"),
        // Issue #190 (review of PR #186, P3-2): an inner attribute that is
        // not directly after its `{` is not an attribute of the block.
        format!("mod app {{ fn run() {{ {app} }} const S: &str = stringify!(#![cfg(test)]); }}"),
        format!("fn run() {{ {app} let _ = stringify!(#![cfg(test)]); }}"),
    ];
    for hit in &hits {
        assert!(!seam_uses("state.rs", hit).is_empty(), "{hit}");
    }
    let misses = [
        format!("fn run() {{}}\n#[cfg(test)]\nmod tests {{ {app} }}"),
        format!("#[cfg(all(test, feature = \"x\"))]\nmod tests {{ {app} }}"),
        format!("#[cfg(test)]\n#[allow(dead_code)]\nfn helper() {{ {app} }}\nfn run() {{}}"),
        // Review of PR #96, P3-6: a `;` in the signature.
        format!("#[cfg(test)]\nfn helper(x: [u8; 4]) {{ {app} }}"),
        // Review of PR #96, P3-7: an inner attribute.
        format!("#![cfg(test)]\nfn helper() {{ {app} }}"),
        format!("//! A test file.\n#![allow(dead_code)]\n#![cfg(test)]\nfn helper() {{ {app} }}"),
        format!("fn run() {{}}\nmod tests {{ #![cfg(test)] fn t() {{ {app} }} }}"),
        // Issue #119 (review of PR #114, P3-3): an inner `all(test, ..)`.
        format!(
            "fn run() {{}}\nmod tests {{ #![cfg(all(test, feature = \"x\"))] fn t() {{ {app} }} }}"
        ),
        format!("#![cfg(all(test, unix))]\nfn helper() {{ {app} }}"),
        format!("#![allow(dead_code)]\n#![cfg(all(unix, test))]\nfn helper() {{ {app} }}"),
        // Issue #190: other inner attributes and a comment can come first.
        format!(
            "fn run() {{}}\nmod tests {{\n    //! Tests.\n    #![allow(dead_code)]\n    #![cfg(test)]\n    fn t() {{ {app} }}\n}}"
        ),
        "// for_fake_providers".to_owned(),
        "\"check_cli: false\"".to_owned(),
    ];
    for miss in &misses {
        assert!(seam_uses("state.rs", miss).is_empty(), "{miss}");
    }
    assert!(seam_uses("cli_env/service.rs", app).is_empty());
    assert!(seam_uses("drivers/fake/tests.rs", app).is_empty());
    // Review of PR #96, P3-7: a file in a directory `tests`.
    assert!(seam_uses("supervisor/tests/actor.rs", app).is_empty());
    // Code after a test module is app code again.
    let after = format!("#[cfg(test)]\nmod tests {{}}\nfn run() {{ {app} }}");
    assert_eq!(
        seam_uses("state.rs", &after),
        ["line 3: for_fake_providers"]
    );
}

#[test]
fn the_lexer_keeps_the_lines_and_decodes_the_strings() {
    let source = "a // one\n/* two\nthree */ b \"four\\\n   five\" c\n\"\\x41\\u{42}\"";
    let lexed = lex(source);
    assert_eq!(lexed.code.lines().count(), source.lines().count());
    assert!(lexed.code.contains('a') && lexed.code.contains('b') && lexed.code.contains('c'));
    for gone in ["one", "three", "four", "five"] {
        assert!(!lexed.code.contains(gone), "{gone}");
    }
    assert_eq!(
        lexed.strings,
        [(3, "four five".to_owned()), (5, "AB".to_owned())]
    );
}

#[test]
fn a_test_module_in_a_file_of_its_own_is_test_code() {
    // Review of PR #96, P3-7.
    let files = vec![
        (
            "supervisor/mod.rs".to_owned(),
            "pub mod actor;\n#[cfg(test)]\nmod actor_tests;\n".to_owned(),
        ),
        (
            "supervisor/actor.rs".to_owned(),
            "#[cfg(test)]\n#[allow(dead_code)]\nmod helpers;\nmod real;\n".to_owned(),
        ),
        (
            "lib.rs".to_owned(),
            "#[cfg(test)]\nmod test_support;\n".to_owned(),
        ),
        // Review round 2 of PR #96, P3-2.
        (
            "hub/mod.rs".to_owned(),
            "mod inner { #[cfg(test)] mod nested; }\n#[cfg(all(test, feature = \"x\"))]\nmod gated;\n#[cfg(test)]\n#[allow(dead_code)]\nmod support;\n".to_owned(),
        ),
        ("hub/support.rs".to_owned(), "mod deeper;\n".to_owned()),
        // Issue #119 (review of PR #114, P3-6): a module file of an inline
        // test module, also in a nested inline module.
        (
            "store/mod.rs".to_owned(),
            "#[cfg(test)]\nmod testing {\n    mod helpers;\n    mod more { mod deep; }\n}\nmod tests { #![cfg(test)] mod inner_file; }\nmod app { mod real_file; }\n".to_owned(),
        ),
    ];
    let found = test_module_files(&files).unwrap();
    for expected in [
        "supervisor/actor_tests.rs",
        "supervisor/actor/helpers.rs",
        "test_support.rs",
        "hub/gated.rs",
        "hub/support.rs",
        "hub/support/deeper.rs",
        "hub/inner/nested.rs",
        "store/testing/helpers.rs",
        "store/testing/more/deep.rs",
        "store/tests/inner_file.rs",
    ] {
        assert!(
            found.iter().any(|file| file == expected),
            "{expected}: {found:?}"
        );
    }
    assert!(!found.iter().any(|file| file.contains("real")), "{found:?}");
    assert!(
        !found.iter().any(|file| file.ends_with("/actor.rs")),
        "{found:?}"
    );
}

/// Issue #190 (review of PR #186, P3-1): a module file is test code only
/// when each declaration of it is. A file that the app also declares is app
/// code, and so is each module that it declares.
#[test]
fn a_module_file_that_the_app_also_declares_is_app_code() {
    let files = vec![
        (
            "lib.rs".to_owned(),
            "#[cfg(test)]\nmod imp;\n#[cfg(not(test))]\nmod imp;\n#[cfg(test)]\nmod only_test;\n"
                .to_owned(),
        ),
        ("imp.rs".to_owned(), "mod below;\n".to_owned()),
        // A test module file and an app module file declare the same file.
        (
            "hub/mod.rs".to_owned(),
            "#[cfg(test)]\nmod support;\nmod shared;\n".to_owned(),
        ),
        ("hub/support.rs".to_owned(), "mod deep;\n".to_owned()),
        ("hub/shared.rs".to_owned(), "mod deep;\n".to_owned()),
    ];
    let found = test_module_files(&files).unwrap();
    for app in ["imp.rs", "imp/below.rs", "hub/shared.rs"] {
        assert!(!found.iter().any(|file| file == app), "{app}: {found:?}");
    }
    assert!(found.iter().any(|file| file == "only_test.rs"), "{found:?}");
    assert!(
        found.iter().any(|file| file == "hub/support.rs"),
        "{found:?}"
    );
    // `hub/support/deep.rs` and `hub/shared/deep.rs` are two files.
    assert!(
        found.iter().any(|file| file == "hub/support/deep.rs"),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|file| file == "hub/shared/deep.rs"),
        "{found:?}"
    );
}

/// Issue #190 (review of PR #186, P3-1): the check does not follow a `path`
/// attribute, so it refuses each one, also in a `cfg_attr`. A `path` in a
/// string or a comment is not an attribute.
#[test]
fn a_path_attribute_on_a_module_is_refused() {
    let hits = [
        "#[cfg(test)]\n#[path = \"x.rs\"]\nmod helpers;\n",
        "#[path=\"x\"] mod a { mod b; }\n",
        "#[cfg_attr(test, path = \"x.rs\")]\nmod helpers;\n",
        "#![path = \"x\"]\n",
    ];
    for hit in hits {
        let files = vec![("lib.rs".to_owned(), hit.to_owned())];
        let error = test_module_files(&files).unwrap_err();
        assert!(error.contains("lib.rs: line "), "{hit}: {error}");
    }
    let misses = [
        "// #[path = \"x\"]\nmod a;\n",
        "const P: &str = \"#[path = x]\";\nmod a;\n",
        "fn f(path: &str) { let path = path; }\n",
    ];
    for miss in misses {
        let files = vec![("lib.rs".to_owned(), miss.to_owned())];
        assert!(test_module_files(&files).is_ok(), "{miss}");
    }
}

// ---------------------------------------------------------------------------
// Rule 5 (issue #58, review round 2 of PR #85): only the entry point of the
// app runs the login shell of the user.
//
// The login-shell probe runs the rc files of the user. A test must never do
// that by default. Thus:
//
// - The words `login_shell` (`ProviderOptions::login_shell`), `from_app_env`
//   and `probe_login_shell` occur only in code that is not test code, and
//   only here: `lib.rs` calls `login_shell` (the entry point); `cli_env/mod.rs`
//   defines `login_shell` and `from_app_env`, calls `from_app_env` in the body
//   of `login_shell`, and re-exports `probe_login_shell` in a `use`;
//   `cli_env/probe.rs` defines `probe_login_shell` and calls `from_app_env` in
//   its body. A new constructor that calls one of them is a hit.
//   `ProviderOptions::default` and `impl Default for ProviderOptions` occur
//   nowhere: a forgotten option must not compile into a run of the user's
//   shell.
// - The words `LoginShell`, `ProbeOptions` and `probe_login_shell_with` occur
//   only in `cli_env/`. An alias, a glob of the variants or a macro must
//   name them one time, so each such form is a hit. The tests of `cli_env/`
//   give the probe shell a throwaway `HOME` and `ZDOTDIR`; the probe refuses
//   other probes in a test build and with `AICHATROOMS_NO_LOGIN_SHELL=1`,
//   which the test scripts and CI set.
// - `tests/no_login_shell.rs`, the test of the guard (issue #139), is the one
//   place outside `cli_env/` that may call `probe_login_shell`, also in test
//   code. Its one probe runs only as a child of its parent test, with a
//   stand-in `SHELL` and a throwaway `HOME` and `ZDOTDIR`.
// - In `src/` outside `cli_env/`, each word also counts in a comment, a doc
//   comment or a string, and a `doc` attribute that a macro makes is a hit.
//   In `cli_env/`, a code block of a doc comment is checked (best effort).
//
// Rule 5 is a second line. The guard is the probe itself: in each test build
// (`cfg(test)` or the feature `no-login-shell`, which the self dev-dependency
// turns on) and with `AICHATROOMS_NO_LOGIN_SHELL=1`, it refuses a probe that
// lacks a `HOME` or a `ZDOTDIR` of its own. The check reads `src/` and
// `tests/` with their subdirectories: the code, and in `src/` also the
// comments and the strings.

/// The words of the login shell of the app.
static LOGIN_SHELL_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:login_shell|from_app_env|probe_login_shell)\b|\bProviderOptions\s*::\s*default\b|\bimpl\s+Default\s+for\s+ProviderOptions\b",
    )
    .unwrap()
});

/// The words of a login-shell probe with options of its own.
static LOGIN_SHELL_PROBE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:LoginShell|ProbeOptions|probe_login_shell_with)\b").unwrap()
});

/// Tells if the word at `at` directly follows the keyword `fn`.
fn defined_at(code: &str, at: usize) -> bool {
    let before = code[..at].trim_end();
    before.ends_with("fn")
        && !before[..before.len() - 2]
            .chars()
            .next_back()
            .is_some_and(is_ident)
}

/// Tells if `at` is in the block of the function `name` of `code`.
fn in_body_of(code: &str, name: &str, at: usize) -> bool {
    in_block_of(code, "fn", name, at)
}

/// Tells if `at` is in the block of the item `<keyword> <name>` of `code`,
/// for example `enum Probe`.
fn in_block_of(code: &str, keyword: &str, name: &str, at: usize) -> bool {
    let definition = Regex::new(&format!(r"\b{keyword}\s+{name}\b")).unwrap();
    definition.find_iter(code).any(|hit| {
        code[hit.end()..].find('{').is_some_and(|open| {
            let open = hit.end() + open;
            close_of(code, open).is_some_and(|close| (open..close).contains(&at))
        })
    })
}

/// A `use` statement, also over more than one line.
static USE_STATEMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:pub(?:\([^)]*\))?\s+)?use\s[^;]*;").unwrap());

/// Tells if `at` is in a `use` statement.
fn in_use_line(code: &str, at: usize) -> bool {
    USE_STATEMENT
        .find_iter(code)
        .any(|statement| statement.range().contains(&at))
}

/// Tells if the word at `at` may occur in the code (not the test code) of
/// `file`.
fn login_shell_word_permitted(file: &str, word: &str, code: &str, at: usize) -> bool {
    match (file, word) {
        // Only one `fn setup`: a second one (for example in a module) could
        // give the options to a test.
        ("lib.rs", "login_shell") => {
            in_body_of(code, "setup", at) && FN_SETUP.find_iter(code).count() == 1
        }
        // The test of the guard (issue #139). Each probe there runs with a
        // recording stand-in `SHELL`.
        ("tests/no_login_shell.rs", "probe_login_shell") => true,
        ("cli_env/mod.rs", "login_shell") => defined_at(code, at),
        ("cli_env/mod.rs", "from_app_env") => {
            defined_at(code, at) || in_body_of(code, "login_shell", at)
        }
        ("cli_env/mod.rs", "probe_login_shell") => {
            in_use_line(code, at) && !RENAMED.is_match(&code[at..])
        }
        ("cli_env/probe.rs", "probe_login_shell") => defined_at(code, at),
        ("cli_env/probe.rs", "from_app_env") => in_body_of(code, "probe_login_shell", at),
        _ => false,
    }
}

/// Rule 5: each use of the login shell outside the permitted places. `file`
/// is the path relative to `src/`, or `tests/<name>` for an integration test.
fn login_shell_uses(file: &str, source: &str) -> Vec<String> {
    let code = lex(source).code;
    let whole_test = file.starts_with("tests/") || is_test_file(file, &code);
    let tests = test_regions(&code);
    let in_test = |at: usize| whole_test || tests.iter().any(|region| region.contains(&at));
    let mut hits = Vec::new();
    for hit in LOGIN_SHELL_ENTRY.find_iter(&code) {
        let word = hit.as_str();
        let permitted = login_shell_word_permitted(file, word, &code, hit.start());
        let exempt_test = file == GUARD_TEST_FILE;
        if (in_test(hit.start()) && !exempt_test) || !permitted {
            hits.push(format!("line {}: {word}", line_at(&code, hit.start())));
        }
    }
    for hit in LOGIN_SHELL_PROBE.find_iter(&code) {
        let permitted = file.starts_with(SEAM_DIR)
            && (in_test(hit.start())
                || probe_word_permitted(file, hit.as_str(), &code, hit.start()));
        if !permitted {
            hits.push(format!(
                "line {}: {}",
                line_at(&code, hit.start()),
                hit.as_str()
            ));
        }
    }
    // Only the library has doctests.
    if !file.starts_with("tests/") {
        hits.extend(doc_test_uses(source));
        if !file.starts_with(SEAM_DIR) {
            hits.extend(text_uses(source, &code));
        }
    }
    hits
}

/// A `doc` attribute whose text a macro makes: `include_str!`, `concat!`
/// (which can split a word) or any other macro, also with a path
/// (`core::concat!`, `::std::include_str!`). The text is not in the source,
/// so the check cannot read it. Only the text of an attribute is checked
/// ([`attributes`]), so a variable `doc` in code is not a hit.
static DOC_MACRO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\bdoc\s*=\s*((?:::\s*)?(?:[A-Za-z_][A-Za-z0-9_]*\s*::\s*)*[A-Za-z_][A-Za-z0-9_]*)\s*!",
    )
    .unwrap()
});

/// Each attribute (`#[..]` or `#![..]`) of the lexed `code`, with the
/// position of its `[`. The lexer made each string white space, so each
/// bracket in the attribute is code.
fn attributes(code: &str) -> Vec<(usize, &str)> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = code[at..].find('#') {
        let hash = at + offset;
        at = hash + 1;
        let rest = code[at..].trim_start();
        let rest = rest.strip_prefix('!').unwrap_or(rest).trim_start();
        if !rest.starts_with('[') {
            continue;
        }
        let open = code.len() - rest.len();
        let mut depth = 0usize;
        let mut close = None;
        for (index, byte) in bytes.iter().enumerate().skip(open) {
            match byte {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = close.unwrap_or(code.len());
        found.push((open, &code[open..end]));
        at = end;
    }
    found
}

/// Rule 5 in the text of `src/` outside `cli_env/`: each word of the login
/// shell in a comment, a doc comment of any form or a string literal is a
/// hit, and so is a `doc` attribute whose text a macro makes. Two forms stay
/// unchecked: an escape in a string (`login_\u{73}hell`) and a doc text
/// that a `macro_rules!` gives (`#[doc = $d]`). In `cli_env/` the doctest
/// part of rule 5 is best effort. Rule 5 is a second line: the feature
/// `no-login-shell` is the guard of each doctest.
fn text_uses(source: &str, code: &str) -> Vec<String> {
    // The lexer keeps each character position: a comment or a literal is
    // white space in `code`.
    let text: String = source
        .chars()
        .zip(code.chars().chain(std::iter::repeat(' ')))
        .map(|(original, lexed)| {
            if lexed == ' ' && !original.is_whitespace() {
                original
            } else if original == '\n' {
                '\n'
            } else {
                ' '
            }
        })
        .collect();
    let mut hits: Vec<String> = LOGIN_SHELL_ENTRY
        .find_iter(&text)
        .chain(LOGIN_SHELL_PROBE.find_iter(&text))
        .map(|hit| {
            format!(
                "line {} (text): {}",
                line_at(&text, hit.start()),
                hit.as_str()
            )
        })
        .collect();
    for (open, attribute) in attributes(code) {
        for hit in DOC_MACRO.captures_iter(attribute) {
            let whole = open + hit.get(0).map_or(0, |m| m.start());
            let name: String = hit[1].split_whitespace().collect();
            hits.push(format!(
                "line {} (text): doc = {name}!",
                line_at(code, whole)
            ));
        }
    }
    hits
}

/// Tells if a word of a probe with options of its own may occur in the code
/// (not the test code) of `file` in `cli_env/`: the variant in `enum Probe`
/// and in the body of `login_shell`, the match of `base_environment`, the
/// probe function at its definition and in the body of `probe_login_shell`,
/// each word in a `use`, and `ProbeOptions` as a type (not a literal).
fn probe_word_permitted(file: &str, word: &str, code: &str, at: usize) -> bool {
    // A `use` runs nothing: each call is checked where it is. A rename
    // (`as`) would hide the calls, so it is a hit.
    if in_use_line(code, at) {
        return !RENAMED.is_match(&code[at..]);
    }
    match (file, word) {
        ("cli_env/mod.rs", "LoginShell") => {
            in_block_of(code, "enum", "Probe", at) || in_body_of(code, "login_shell", at)
        }
        ("cli_env/service.rs", "LoginShell" | "probe_login_shell_with") => {
            in_body_of(code, "base_environment", at)
        }
        ("cli_env/probe.rs", "probe_login_shell_with") => {
            defined_at(code, at) || in_body_of(code, "probe_login_shell", at)
        }
        (_, "ProbeOptions") => !is_literal(code, at),
        _ => false,
    }
}

/// Tells if the type name at `at` starts a struct literal: `{` follows, and
/// the name is not the head of a `struct`, `impl` or `for` item.
fn is_literal(code: &str, at: usize) -> bool {
    let after = code[at..]
        .trim_start_matches(|c: char| is_ident(c))
        .trim_start();
    let before = code[..at].trim_end();
    after.starts_with('{')
        && !["struct", "impl", "for"]
            .iter()
            .any(|keyword| before.ends_with(keyword))
}

/// The one `fn setup` of `lib.rs`.
static FN_SETUP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bfn\s+setup\b").unwrap());

/// A word that a `use` renames: `<word> as <name>`.
static RENAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\w+\s+as\b").unwrap());

/// The file of the test of the guard (issue #139).
const GUARD_TEST_FILE: &str = "tests/no_login_shell.rs";

/// A `#[doc = "..."]` or `#![doc = "..."]` attribute with its text.
static DOC_ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"#!?\[\s*doc\s*=\s*"((?:[^"\\]|\\.)*)"\s*\]"#).unwrap());

/// A `/** .. */` or `/*! .. */` doc comment.
static DOC_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*[*!](?:[^*/].*?)?\*/").unwrap());

/// Rule 5 in documentation: rustdoc runs a code block of a doc comment as a
/// doctest, which builds the library with no `cfg(test)`. A word of the
/// login shell is a hit in each code block of a `///` or `//!` comment (a
/// fence of three backticks or three tildes, or a block indented by four
/// spaces after an empty line), and in each `/** */` or `/*! */` comment and
/// each `doc` attribute, where no code block is parsed.
fn doc_test_uses(source: &str) -> Vec<String> {
    let mut hits = Vec::new();
    let mut add = |line: usize, text: &str| {
        for hit in LOGIN_SHELL_ENTRY
            .find_iter(text)
            .chain(LOGIN_SHELL_PROBE.find_iter(text))
        {
            hits.push(format!("line {line} (doctest): {}", hit.as_str()));
        }
    };
    let mut fence: Option<&str> = None;
    let mut previous_blank = true;
    let mut in_indented = false;
    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        let Some(doc) = trimmed
            .strip_prefix("///")
            .filter(|rest| !rest.starts_with('/'))
            .or_else(|| trimmed.strip_prefix("//!"))
        else {
            fence = None;
            previous_blank = true;
            in_indented = false;
            continue;
        };
        let text = doc.strip_prefix(' ').unwrap_or(doc);
        let start = text.trim_start();
        if let Some(open) = fence {
            if start.starts_with(open) {
                fence = None;
            } else {
                add(index + 1, text);
            }
            previous_blank = false;
            continue;
        }
        if start.starts_with("```") || start.starts_with("~~~") {
            fence = Some(if start.starts_with("```") {
                "```"
            } else {
                "~~~"
            });
            in_indented = false;
            continue;
        }
        let indented = text.starts_with("    ") && !start.is_empty();
        if indented && (previous_blank || in_indented) {
            in_indented = true;
            add(index + 1, text);
        } else if !start.is_empty() {
            in_indented = false;
        }
        previous_blank = start.is_empty();
    }
    for block in DOC_BLOCK.find_iter(source) {
        add(line_at(source, block.start()), block.as_str());
    }
    for attribute in DOC_ATTRIBUTE.captures_iter(source) {
        let whole = attribute.get(0).map_or(0, |m| m.start());
        add(line_at(source, whole), &attribute[1]);
    }
    hits
}

/// Each `.rs` file of `tests/` and of its subdirectories (for example a
/// helper module in `tests/common/`), as `tests/<path>`.
fn integration_test_files() -> Vec<(String, String)> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    rust_files_under(&manifest.join("tests"), manifest)
}

#[test]
fn only_the_entry_point_of_the_app_runs_the_login_shell() {
    let files = rust_files(&src_dir());
    // The check finds the one permitted use, so it can find another one.
    let lib = files.iter().find(|(file, _)| file == "lib.rs").unwrap();
    assert!(
        LOGIN_SHELL_ENTRY.is_match(&lex(&lib.1).code),
        "lib.rs builds the login-shell options"
    );
    let mut errors = Vec::new();
    for (file, source) in files.iter().chain(&integration_test_files()) {
        for hit in login_shell_uses(file, source) {
            errors.push(format!("{file}: {hit}"));
        }
    }
    assert!(
        errors.is_empty(),
        "the login shell of the user outside the entry point of the app (docs/design.md, section 6):\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_login_shell_check_finds_the_default_of_before_review_round_2() {
    // The code that ran the login shell in the IPC tests.
    let old_contract = "impl Default for ProviderOptions {\n    fn default() -> Self {\n        Self { probe: Probe::LoginShell(ProbeOptions::from_app_env(PROBE_LIMIT)), cli_paths: BTreeMap::new(), check_cli: true }\n    }\n}\n";
    assert_eq!(
        login_shell_uses("cli_env/mod.rs", old_contract),
        [
            "line 1: impl Default for ProviderOptions",
            "line 3: from_app_env",
            "line 3: LoginShell"
        ]
    );
    let old_service =
        "Self::start_with(factories, store, events, ProviderOptions::default()).await";
    assert_eq!(
        login_shell_uses("cli_env/service.rs", old_service),
        ["line 1: ProviderOptions::default"]
    );
}

#[test]
fn the_login_shell_check_permits_the_entry_point_and_the_definitions_only() {
    let entry = "state::start(&handle, cli_env::ProviderOptions::login_shell()).await;";
    let setup = format!("fn setup(app: &App) {{\n    {entry}\n}}\n");
    assert!(login_shell_uses("lib.rs", &setup).is_empty());
    assert_eq!(login_shell_uses("state.rs", entry), ["line 1: login_shell"]);
    assert_eq!(
        login_shell_uses("tests/ipc.rs", entry),
        ["line 1: login_shell"]
    );
    // In test code of a permitted file: not permitted.
    let test = "#[cfg(test)]\nmod tests {\n    fn t() { ProviderOptions::login_shell(); probe_login_shell(LIMIT); }\n}\n";
    assert_eq!(
        login_shell_uses("lib.rs", test),
        ["line 3: login_shell", "line 3: probe_login_shell"]
    );
    let definition = "pub async fn probe_login_shell(limit: Duration) { probe_login_shell_with(&ProbeOptions::from_app_env(limit)).await }";
    assert!(login_shell_uses("cli_env/probe.rs", definition).is_empty());
    assert_eq!(
        login_shell_uses("hub/mod.rs", definition),
        [
            "line 1: probe_login_shell",
            "line 1: from_app_env",
            "line 1: probe_login_shell_with",
            "line 1: ProbeOptions"
        ]
    );
    // A probe with options of its own: only in `cli_env/`.
    let probe =
        "let p = Probe::LoginShell(ProbeOptions { limit, shell_var: None, shell_env: vec![] });";
    let in_test = format!("#[cfg(test)]\nmod tests {{\n    {probe}\n}}\n");
    assert!(login_shell_uses("cli_env/service.rs", &in_test).is_empty());
    assert_eq!(
        login_shell_uses("tests/ipc.rs", probe),
        ["line 1: LoginShell", "line 1: ProbeOptions"]
    );
    // In `cli_env/`, comments, strings and longer names are not hits in
    // code (outside `cli_env/` the text of `src/` is checked too).
    let quiet =
        "// ProviderOptions::login_shell()\nlet s = \"from_app_env\";\nlet a_login_shell_x = 1;\n";
    assert!(login_shell_uses("cli_env/service.rs", quiet).is_empty());
    assert!(login_shell_uses("tests/x.rs", quiet).is_empty());
}

#[test]
fn the_login_shell_check_finds_the_evasion_forms_of_review_round_3() {
    // An imported variant and aliases.
    let alias = "use ai_chatrooms::cli_env::Probe::{self as Source, LoginShell};\nuse ai_chatrooms::cli_env::{ProbeOptions as Options, probe_login_shell_with};\nlet p = LoginShell(Options { limit, shell_var: None, shell_env: vec![] });\n";
    assert_eq!(
        login_shell_uses("tests/evade.rs", alias),
        [
            "line 1: LoginShell",
            "line 2: ProbeOptions",
            "line 2: probe_login_shell_with",
            "line 3: LoginShell"
        ]
    );
    // A macro still names the variant at its call.
    let macro_form = "macro_rules! probe_of { ($v:ident, $o:expr) => { Source::$v($o) } }\nlet p = probe_of!(LoginShell, options);\n";
    assert_eq!(
        login_shell_uses("tests/evade.rs", macro_form),
        ["line 2: LoginShell"]
    );
    // A new constructor in `cli_env/` that calls the one of the app.
    let helper =
        "impl ProviderOptions {\n    pub fn app_default() -> Self { Self::login_shell() }\n}\n";
    assert_eq!(
        login_shell_uses("cli_env/mod.rs", helper),
        ["line 2: login_shell"]
    );
    assert_eq!(
        login_shell_uses("cli_env/service.rs", helper),
        ["line 2: login_shell"]
    );
    let builder =
        "pub fn other() -> Probe { Probe::LoginShell(ProbeOptions::from_app_env(PROBE_LIMIT)) }\n";
    assert_eq!(
        login_shell_uses("cli_env/mod.rs", builder),
        ["line 1: from_app_env", "line 1: LoginShell"]
    );
    // The definitions of today pass.
    let contract = "pub use probe::{probe_login_shell, probe_login_shell_with};\nimpl ProbeOptions {\n    pub fn from_app_env(limit: Duration) -> Self { todo() }\n}\nimpl ProviderOptions {\n    pub fn login_shell() -> Self {\n        Self { probe: Probe::LoginShell(ProbeOptions::from_app_env(PROBE_LIMIT)) }\n    }\n}\n";
    assert!(login_shell_uses("cli_env/mod.rs", contract).is_empty());
}

#[test]
fn the_login_shell_check_closes_the_gaps_of_review_round_4() {
    // (a) `lib.rs` may call `login_shell` only in `setup`.
    let entry = "fn setup(app: &App) {\n    start(ProviderOptions::login_shell());\n}\npub fn app_options() -> ProviderOptions {\n    ProviderOptions::login_shell()\n}\n";
    assert_eq!(login_shell_uses("lib.rs", entry), ["line 5: login_shell"]);
    // (b) A new constructor in `cli_env/` with a literal, or a direct probe.
    let literal = "pub fn other() -> Probe {\n    Probe::LoginShell(ProbeOptions { limit, shell_var: None, shell_env: Vec::new() })\n}\n";
    assert_eq!(
        login_shell_uses("cli_env/service.rs", literal),
        ["line 2: LoginShell", "line 2: ProbeOptions"]
    );
    assert_eq!(
        login_shell_uses("cli_env/mod.rs", literal),
        ["line 2: LoginShell", "line 2: ProbeOptions"]
    );
    let direct =
        "pub async fn run(options: &ProbeOptions) { probe_login_shell_with(options).await; }\n";
    assert_eq!(
        login_shell_uses("cli_env/build.rs", direct),
        ["line 1: probe_login_shell_with"]
    );
    // In a test of `cli_env/`, a probe with options of its own is permitted:
    // the guard of a test build refuses one that lacks a HOME or a ZDOTDIR.
    let test = format!(
        "#[cfg(test)]\nmod tests {{\n    fn t() {{ {} }}\n}}\n",
        literal.replace('\n', " ")
    );
    assert!(login_shell_uses("cli_env/service.rs", &test).is_empty());
    // The places of today pass.
    let contract = "pub struct ProbeOptions {\n    pub limit: Duration,\n}\nimpl ProbeOptions {\n    pub fn from_app_env(limit: Duration) -> Self { Self { limit } }\n}\npub enum Probe {\n    LoginShell(ProbeOptions),\n}\nimpl ProviderOptions {\n    pub fn login_shell() -> Self {\n        Self { probe: Probe::LoginShell(ProbeOptions::from_app_env(PROBE_LIMIT)) }\n    }\n}\n";
    assert!(login_shell_uses("cli_env/mod.rs", contract).is_empty());
    let service = "async fn base_environment(probe: Probe) {\n    match probe {\n        Probe::LoginShell(options) => probe_login_shell_with(&options).await,\n    }\n}\n";
    assert!(login_shell_uses("cli_env/service.rs", service).is_empty());
    // (c) A doctest.
    let doc = "/// Example:\n///\n/// ```\n/// let o = ProviderOptions::login_shell();\n/// ```\n///\n/// The text `login_shell` out of a block is prose.\npub fn f() {}\n";
    assert_eq!(
        login_shell_uses("cli_env/mod.rs", doc),
        ["line 4 (doctest): login_shell"]
    );
}

#[test]
fn the_login_shell_check_closes_the_gaps_of_review_round_5() {
    // (a) A helper module in a subdirectory of `tests/` is scanned.
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("tests/common")).unwrap();
    std::fs::write(root.path().join("tests/top.rs"), "").unwrap();
    std::fs::write(root.path().join("tests/common/mod.rs"), "x").unwrap();
    let found = rust_files_under(&root.path().join("tests"), root.path());
    let names: Vec<&str> = found.iter().map(|(file, _)| file.as_str()).collect();
    assert_eq!(names, ["tests/common/mod.rs", "tests/top.rs"]);
    assert!(
        integration_test_files()
            .iter()
            .any(|(file, _)| file == GUARD_TEST_FILE),
        "the scan reads tests/"
    );
    let helper = "pub fn app() -> ProviderOptions { ProviderOptions::login_shell() }\n";
    assert_eq!(
        login_shell_uses("tests/common/mod.rs", helper),
        ["line 1: login_shell"]
    );
    // (b) A rename in a `use` of `cli_env/` is a hit.
    let renamed = "use super::Probe::LoginShell as AppShell;\nuse super::ProbeOptions as AppProbe;\nuse super::probe_login_shell_with as probe_with;\nuse super::{ProbeOptions, probe_login_shell_with};\n";
    assert_eq!(
        login_shell_uses("cli_env/service.rs", renamed),
        [
            "line 1: LoginShell",
            "line 2: ProbeOptions",
            "line 3: probe_login_shell_with"
        ]
    );
    // (c) A second `fn setup` in `lib.rs`.
    let second = "fn setup(app: &App) {\n    start(ProviderOptions::login_shell());\n}\npub mod entry {\n    pub fn setup() -> ProviderOptions { ProviderOptions::login_shell() }\n}\n";
    assert_eq!(
        login_shell_uses("lib.rs", second),
        ["line 2: login_shell", "line 5: login_shell"]
    );
    // (d) Each form of a doctest.
    let forms = [
        (
            "tilde fence",
            "/// ~~~\n/// let o = ProviderOptions::login_shell();\n/// ~~~\npub fn f() {}\n",
            2,
        ),
        (
            "indented",
            "/// Example:\n///\n///     let o = ProviderOptions::login_shell();\npub fn f() {}\n",
            3,
        ),
        (
            "block comment",
            "/**\n * ```\n * let o = ProviderOptions::login_shell();\n * ```\n */\npub fn f() {}\n",
            1,
        ),
        (
            "inner block comment",
            "/*!\n```\nlet o = ProviderOptions::login_shell();\n```\n*/\n",
            1,
        ),
        (
            "doc attribute",
            "#[doc = \"```\\nlet o = ProviderOptions::login_shell();\\n```\"]\npub fn f() {}\n",
            1,
        ),
    ];
    // In `cli_env/`, the best-effort scan of code blocks finds each form.
    for (form, source, line) in forms {
        assert_eq!(
            login_shell_uses("cli_env/build.rs", source),
            [format!("line {line} (doctest): login_shell")],
            "{form}"
        );
    }
    // Prose and an indented line in a list are not code of a doctest.
    let prose = "/// The app gives `ProviderOptions::login_shell()`.\n/// - a list item\n///   that goes on\npub fn f() {}\n";
    assert!(doc_test_uses(prose).is_empty());
    // An integration test is not scanned for doctests.
    let in_test = "/// ~~~\n/// login_shell\n/// ~~~\n";
    assert!(doc_test_uses(in_test).len() == 1);
    assert_eq!(
        login_shell_uses("tests/x.rs", in_test),
        Vec::<String>::new()
    );
    // The test of the guard may call `probe_login_shell`, also in a test.
    let guard = "#[tokio::test]\nasync fn t() { let r = ai_chatrooms::cli_env::probe_login_shell(LIMIT).await; }\n";
    assert!(login_shell_uses(GUARD_TEST_FILE, guard).is_empty());
    assert_eq!(
        login_shell_uses("tests/other.rs", guard),
        ["line 2: probe_login_shell"]
    );
}

#[test]
fn the_login_shell_check_closes_the_gaps_of_review_round_1_of_pr_142() {
    // The exception of the guard test is only `probe_login_shell`.
    let wide = "fn t() {\n    let o = ProviderOptions::login_shell();\n    let p = ProbeOptions::from_app_env(LIMIT);\n}\n";
    assert_eq!(
        login_shell_uses(GUARD_TEST_FILE, wide),
        [
            "line 2: login_shell",
            "line 3: from_app_env",
            "line 3: ProbeOptions"
        ]
    );
    // A rename of an entry word in the re-export of `cli_env/mod.rs`.
    let renamed = "pub use probe::{probe_login_shell as quiet_probe, probe_login_shell_with};\n";
    assert_eq!(
        login_shell_uses("cli_env/mod.rs", renamed),
        ["line 1: probe_login_shell"]
    );
    // Outside `cli_env/`, each word in any comment or string of `src/` is a
    // hit, whatever the doctest form (the forms of review round 1).
    let forms = [
        "#[doc = r\"```\nlet o = ProviderOptions::login_shell();\n```\"]\npub fn f() {}\n",
        "#[cfg_attr(all(), doc = \"```\\nProviderOptions::login_shell();\\n```\")]\npub fn f() {}\n",
        "# [doc = \"login_shell\"]\npub fn f() {}\n",
        "/** a /* nested */ login_shell */\npub fn f() {}\n",
        "/// # Examples\n///     let o = ProviderOptions::login_shell();\npub fn f() {}\n",
        "// login_shell in a plain comment\n",
    ];
    for form in forms {
        let hits = login_shell_uses("hub/mod.rs", form);
        assert!(
            hits.iter().any(|hit| hit.contains("(text): login_shell")),
            "{form}: {hits:?}"
        );
    }
    let include = "#[doc = include_str!(\"x.md\")]\npub fn f() {}\n";
    assert_eq!(
        login_shell_uses("hub/mod.rs", include),
        ["line 1 (text): doc = include_str!"]
    );
    // A `concat!` can split a word, so each macro is a hit (issue #141).
    let split = "#[doc = concat!(\"login_\", \"shell\")]\npub fn f() {}\n";
    assert_eq!(
        login_shell_uses("hub/mod.rs", split),
        ["line 1 (text): doc = concat!"]
    );
    // A macro with a path, also in `cfg_attr` and in an inner attribute.
    let paths = [
        (
            "#[doc = core::concat!(\"login_\", \"shell\")]\npub fn f() {}\n",
            "core::concat!",
        ),
        (
            "#[doc = ::std::concat!(\"login_\", \"shell\")]\npub fn f() {}\n",
            "::std::concat!",
        ),
        (
            "#[cfg_attr(all(), doc = std :: include_str!(\"x.md\"))]\npub fn f() {}\n",
            "std::include_str!",
        ),
        ("#![doc = include_str!(\"x.md\")]\n", "include_str!"),
    ];
    for (form, name) in paths {
        assert_eq!(
            login_shell_uses("hub/mod.rs", form),
            [format!("line 1 (text): doc = {name}")],
            "{form}"
        );
    }
    // A variable `doc` in code is not an attribute.
    assert!(
        login_shell_uses(
            "hub/mod.rs",
            "pub fn f() -> String { let doc = format!(\"x{}\", 1); doc }\n"
        )
        .is_empty()
    );
    // Code outside `cli_env/` that names no word, and prose in `cli_env/`,
    // are not hits.
    assert!(
        login_shell_uses("hub/mod.rs", "/// The probe of the shell.\npub fn f() {}\n").is_empty()
    );
    assert!(
        login_shell_uses(
            "cli_env/service.rs",
            "/// See `ProbeOptions`.\npub fn f() {}\n"
        )
        .is_empty()
    );
}

// ---------------------------------------------------------------------------
// M5, issue 4.1 (`docs/design-m5.md`, section 9.5): no switch of the gate

/// The option types that had the field `gate` while M5 was built.
const GATE_OPTION_TYPES: &[&str] = &["HubOptions", "SupervisorOptions", "CoreConfig"];

/// The M2 methods of `HubWriter` that issue 4.1 removed with the switch.
const M2_WRITER_METHODS: &[&str] = &["decide", "append_reply", "reflag"];

/// Each hit of the switch of the gate in the code (not in comments or
/// strings) of one file of `src/`: the names `set_gate` and `with_gate`, a
/// field `gate` in the body of one of [`GATE_OPTION_TYPES`], and a method of
/// [`M2_WRITER_METHODS`] in an `impl HubWriter` block.
fn gate_switch_hits(source: &str) -> Vec<String> {
    let code = lex(source).code;
    let mut hits = Vec::new();
    let word = |name: &str| Regex::new(&format!(r"\b{name}\b")).unwrap();
    for name in ["set_gate", "with_gate"] {
        for found in word(name).find_iter(&code) {
            hits.push(format!("line {}: {name}", line_at(&code, found.start())));
        }
    }
    let field = Regex::new(r"[{,\]]\s*(?:pub(?:\([^)]*\))?\s+)?(gate)\s*:").unwrap();
    for ty in GATE_OPTION_TYPES {
        let start = Regex::new(&format!(r"\bstruct\s+{ty}\b[^{{;]*\{{")).unwrap();
        for found in start.find_iter(&code) {
            let open = found.end() - 1;
            let close = close_of(&code, open).unwrap_or(code.len());
            if let Some(field) = field.captures(&code[open..close]).and_then(|c| c.get(1)) {
                let line = line_at(&code, open + field.start());
                hits.push(format!("line {line}: the field gate of {ty}"));
            }
        }
    }
    let writer = Regex::new(r"\bimpl\s+HubWriter\s*\{").unwrap();
    for found in writer.find_iter(&code) {
        let open = found.end() - 1;
        let close = close_of(&code, open).unwrap_or(code.len());
        for method in M2_WRITER_METHODS {
            let def = Regex::new(&format!(r"\bfn\s+{method}\s*[<(]")).unwrap();
            if let Some(def) = def.find(&code[open..close]) {
                let line = line_at(&code, open + def.start());
                hits.push(format!("line {line}: HubWriter::{method}"));
            }
        }
    }
    hits
}

#[test]
fn no_gate_switch_is_left() {
    let mut hits = Vec::new();
    for (file, source) in rust_files(&src_dir()) {
        for hit in gate_switch_hits(&source) {
            hits.push(format!("{file}: {hit}"));
        }
    }
    assert!(
        hits.is_empty(),
        "the switch of the gate is left:\n{hits:#?}"
    );
}

#[test]
fn the_gate_switch_check_finds_each_form() {
    let source = "\
pub struct HubOptions {
    pub clock: Clock,
    pub gate: bool,
}
pub struct SupervisorOptions { gate: bool }
pub struct Other { pub gate: bool }
impl Store { pub fn with_gate(self) -> Self { self } }
fn f(w: &mut HubWriter) { w.set_gate(true); }
impl HubWriter {
    pub async fn decide(&mut self) {}
    pub async fn append_reply(&mut self) {}
    pub async fn reflag(&mut self) {}
    pub async fn decide_gate(&mut self) {}
}
";
    assert_eq!(
        gate_switch_hits(source),
        [
            "line 8: set_gate",
            "line 7: with_gate",
            "line 3: the field gate of HubOptions",
            "line 5: the field gate of SupervisorOptions",
            "line 10: HubWriter::decide",
            "line 11: HubWriter::append_reply",
            "line 12: HubWriter::reflag",
        ]
    );
    // Comments, strings, other types and other names are not hits.
    let quiet = "\
/// Issue 4.1 removed `set_gate` and `with_gate`.
pub struct CoreConfig { pub gates: u8 }
const TEXT: &str = \"set_gate\";
impl Hub { fn decide(&self) {} }
impl HubWriter { pub async fn decide_gate(&mut self) {} }
";
    assert!(
        gate_switch_hits(quiet).is_empty(),
        "{:?}",
        gate_switch_hits(quiet)
    );
}

/// The updater (`docs/design-updater.md`, sections 4 and 12.1): only
/// `update/source.rs` names the crate of the updater plugin, so only that
/// file can send an update request. The check reads the whole text of each
/// file of `src/`, also comments and strings.
#[test]
fn only_the_source_names_the_updater_plugin() {
    let crate_name = ["tauri", "plugin", "updater"].join("_");
    let source = "update/source.rs";
    let mut hits = Vec::new();
    let mut source_names_it = false;
    for (file, text) in rust_files(&src_dir()) {
        if !text.contains(&crate_name) {
            continue;
        }
        if file == source {
            source_names_it = true;
        } else {
            hits.push(file);
        }
    }
    assert!(
        hits.is_empty(),
        "only {source} may name the updater plugin: {hits:?}"
    );
    assert!(source_names_it, "{source} gives the plugin");
}

/// Updater (`docs/design-updater.md`, section 4; review of PR #542, P3):
/// `reqwest` is a direct dependency of the app only for the redirect rule
/// of the source. Only `update/source.rs` names it in app code; test code
/// may name it (the bus tests use it as a client).
#[test]
fn only_the_source_names_reqwest_in_app_code() {
    let word = Regex::new(r"\breqwest\b").unwrap();
    let source = "update/source.rs";
    let files = rust_files(&src_dir());
    let test_modules = test_module_files(&files).unwrap_or_else(|error| panic!("{error}"));
    let mut hits = Vec::new();
    for (file, text) in &files {
        if file == source || test_modules.contains(file) {
            continue;
        }
        let code = lex(text).code;
        if is_test_file(file, &code) {
            continue;
        }
        let tests = test_regions(&code);
        for hit in word.find_iter(&code) {
            if !tests.iter().any(|region| region.contains(&hit.start())) {
                hits.push(format!("{file}: line {}", line_at(&code, hit.start())));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "only {source} may name reqwest in app code: {hits:?}"
    );
}
