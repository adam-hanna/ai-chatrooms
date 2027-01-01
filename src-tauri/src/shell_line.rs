//! The split of a shell command line into its commands, for the wide
//! "Always allow" rules (#499; `docs/design-always-allow.md`, sections 3
//! to 5).
//!
//! A wide rule is the start of a command: its first word, or its first two
//! words. It allows a line only when the app knows each command of the line
//! with certainty. So this module accepts a small grammar that zsh, bash
//! (3.2 and 5) and dash read in the same way, and it refuses each other
//! form: it fails closed. The module does not look for bad forms. A line
//! is certain only when each character and each operator of it is in the
//! accepted grammar (`docs/design-always-allow.md`, section 3.2). Each
//! other line is "not certain" ([`Unsure`]): it gets no wide choice, no
//! wide rule matches it, and it asks.
//!
//! The module does not judge what a command does. It has no list of
//! commands. Its one list ([`KEYWORDS`]) holds the reserved words of the
//! shell grammar: they change how the shell reads the rest of the line, so
//! a command that starts with one is not certain.
//!
//! The module holds no provider name: both drivers give a line, and the
//! supervisor and the view of a request use the same code.
//!
//! No `Debug` of a type here prints a word: a line can hold secrets of the
//! agent, and tool inputs go to the log only at debug level.

use std::fmt;

use crate::model::{NewRule, RuleChoice, RuleKind};

/// The longest line that the module splits. A longer line is not certain.
pub const MAX_LINE_BYTES: usize = 16 * 1024;

/// The most commands of one line. A line with more is not certain.
pub const MAX_COMMANDS: usize = 64;

/// The longest plain word ([`is_plain`]).
pub const MAX_PLAIN_BYTES: usize = 64;

/// The longest first word of a command. A longer one is not certain, so
/// that each start of a choice shows in full in the tray.
pub const MAX_FIRST_WORD_BYTES: usize = 256;

/// The ID of the choice "only this exact input" (the rule of `v0.1.0`).
pub const CHOICE_EXACT: &str = "exact";

/// The ID of the choice "the start of each command": its first two words
/// when the second one is plain, else its first word. It is the proposal
/// when it is offered.
pub const CHOICE_FIRST_WORDS: &str = "first-words";

/// The ID of the choice "the first word of each command". The core offers
/// it only when it differs from [`CHOICE_FIRST_WORDS`].
pub const CHOICE_FIRST_WORD: &str = "first-word";

/// The reserved words of bash and zsh that change how the shell reads a
/// command. A command whose first word is one of them is not certain. This
/// is a part of the grammar, not a judgement of a command.
pub const KEYWORDS: &[&str] = &[
    "!",
    "[[",
    "]]",
    "{",
    "}",
    "case",
    "coproc",
    "do",
    "done",
    "elif",
    "else",
    "end",
    "esac",
    "fi",
    "for",
    "foreach",
    "function",
    "if",
    "in",
    "nocorrect",
    "repeat",
    "select",
    "then",
    "time",
    "until",
    "while",
];

/// Why a line is not certain. Each value makes the line ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsure {
    /// The line holds no command.
    Empty,
    /// The line is longer than [`MAX_LINE_BYTES`].
    TooLong,
    /// The line holds more than [`MAX_COMMANDS`] commands.
    TooManyCommands,
    /// A control character other than tab and line feed.
    Control,
    /// A character that is not ASCII, in any place of the line. A shell in
    /// a locale with another multibyte code can read such a byte and the
    /// next one as one character.
    NotAscii,
    /// A quote that does not close.
    Unclosed,
    /// A line continuation (`\` and a line feed) in double quotes, or
    /// outside quotes in a place other than directly after a blank, or at
    /// the end of the line.
    Continuation,
    /// A form of the grammar that the module does not read: an operator
    /// with no command, a backslash at the end, a redirection with no
    /// target.
    Syntax,
    /// An operator that the shells read in different ways: `;;`, `;&`,
    /// `;|`, `&>`, `&|`, `&!`, `|&`.
    Operator,
    /// The text of a command substitution in any place, also in single
    /// quotes, and in the text of a word after the quotes are removed: `$(`,
    /// `$[` or a backtick. A command such as a builtin that reads its
    /// argument as code could run it. Also `<(` and `>(`. This closes only
    /// the forms that the line holds (`docs/design-always-allow.md`,
    /// section 12).
    Substitution,
    /// A `$` outside double quotes, or a `$` form in double quotes other
    /// than `$NAME` and `${NAME}`.
    Parameter,
    /// A here-document or a here-string (`<<`).
    HereDocument,
    /// A subshell, a group or a function: `(` or `)`.
    Subshell,
    /// A `#` outside quotes (a comment, or a zsh pattern).
    Comment,
    /// A character outside quotes that the grammar does not accept: `!`,
    /// `{`, `}`.
    Character,
    /// A redirection form that the shells read in different ways: a `<` or
    /// `>` that touches a word, a file descriptor of more than one digit,
    /// `<>`, `>|`, `>!`, a copy of a descriptor to a word, a target that is
    /// not a plain word.
    Redirection,
    /// A redirection of an output to a file other than `/dev/null`. The
    /// words of a rule do not show such a write.
    WritesFile,
    /// A variable assignment before the command (`NAME=value cmd`). It can
    /// change what the command does, and the words of a rule do not show it.
    Assignment,
    /// The first word of a command is not a literal: a pattern, a word with
    /// an `=` outside quotes, a quoted empty word, a word that starts with
    /// `-` or `%`, or a word longer than [`MAX_FIRST_WORD_BYTES`].
    FirstWord,
    /// The first word of a command is a relative path (`./run.sh`,
    /// `bin/tool`): it names another file in each folder.
    RelativePath,
    /// The first word of a command is a reserved word of the shell
    /// ([`KEYWORDS`]).
    Keyword,
}

/// One word of a command, after the shell removed its quotes.
#[derive(Clone, PartialEq, Eq)]
pub struct Word {
    /// The text of the word with the quotes and escapes removed. For a word
    /// that is not [`literal`](Word::literal), the text of the source.
    pub text: String,
    /// The shell gives this text to the program as it is: no part of the
    /// word is an expansion or a pattern outside quotes.
    pub literal: bool,
    /// A part of the word is in quotes or escaped.
    pub quoted: bool,
    /// The word has the form `NAME=…` or `NAME+=…`, with the name and the
    /// `=` outside quotes.
    assignment: bool,
}

impl fmt::Debug for Word {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Word")
            .field("bytes", &self.text.len())
            .field("literal", &self.literal)
            .field("quoted", &self.quoted)
            .finish()
    }
}

/// One command of a line: its words, with the redirections removed.
#[derive(Clone, PartialEq, Eq)]
pub struct Command {
    pub words: Vec<Word>,
    /// The count of redirections of the command (each one is certain).
    pub redirects: usize,
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Command")
            .field("words", &self.words.len())
            .field("redirects", &self.redirects)
            .finish()
    }
}

impl Command {
    /// The start of the command: its first two words when the second word
    /// is plain ([`is_plain`]), else its first word.
    pub fn start(&self) -> Vec<String> {
        let mut start: Vec<String> = self.words.iter().take(1).map(|w| w.text.clone()).collect();
        if let Some(second) = self.words.get(1).filter(|word| is_plain(word)) {
            start.push(second.text.clone());
        }
        start
    }

    /// The first word of the command.
    pub fn first_word(&self) -> Vec<String> {
        self.words.iter().take(1).map(|w| w.text.clone()).collect()
    }

    /// The command starts with the words of `prefix`: each word of `prefix`
    /// is equal to the literal word at its place. An empty prefix matches
    /// nothing.
    pub fn starts_with(&self, prefix: &[String]) -> bool {
        !prefix.is_empty()
            && prefix.len() <= self.words.len()
            && prefix
                .iter()
                .zip(&self.words)
                .all(|(want, word)| word.literal && word.text == *want)
    }
}

/// A plain word: a literal with no quotes, of at most [`MAX_PLAIN_BYTES`]
/// ASCII letters, digits, `-` and `_`, that starts with a letter. An option
/// (`-m`), a path, a number, a quoted string and a word with another
/// character is not plain.
pub fn is_plain(word: &Word) -> bool {
    let text = &word.text;
    word.literal
        && !word.quoted
        && !text.is_empty()
        && text.len() <= MAX_PLAIN_BYTES
        && text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Splits `line` into its commands, or tells why the line is not certain.
///
/// The checks of the whole line come first: its length, its characters, and
/// the text of a command substitution. Then the line continuations outside
/// quotes are removed, and the parser reads the joined text.
///
/// # Errors
///
/// Returns the [`Unsure`] of the first form that the module does not read.
pub fn split(line: &str) -> Result<Vec<Command>, Unsure> {
    if line.len() > MAX_LINE_BYTES {
        return Err(Unsure::TooLong);
    }
    if line
        .chars()
        .any(|c| c.is_control() && c != '\t' && c != '\n')
    {
        return Err(Unsure::Control);
    }
    if !line.is_ascii() {
        return Err(Unsure::NotAscii);
    }
    if has_substitution_text(line) {
        return Err(Unsure::Substitution);
    }
    let joined = join_lines(line)?;
    Parser {
        chars: joined.chars().collect(),
        at: 0,
    }
    .line()
}

/// `line` is certain, and each of its commands starts with one of `starts`.
pub fn allowed_by(line: &str, starts: &[Vec<String>]) -> bool {
    match split(line) {
        Ok(commands) => commands
            .iter()
            .all(|command| starts.iter().any(|prefix| command.starts_with(prefix))),
        Err(_) => false,
    }
}

/// The choices of "Always allow" for a request (`docs/design-always-allow.md`,
/// section 6), in their order: the proposal first, then the wider choice,
/// then the exact rule. `line` is the shell line of a command request that
/// the driver read with certainty, else `None`. With no line, or a line
/// that is not certain, the one choice is the exact rule.
pub fn choices(line: Option<&str>) -> Vec<RuleChoice> {
    let mut out = Vec::new();
    if let Some(commands) = line.and_then(|line| split(line).ok()) {
        let words = minimal(commands.iter().map(Command::start));
        let first = minimal(commands.iter().map(Command::first_word));
        let same = words == first;
        out.push(RuleChoice {
            id: CHOICE_FIRST_WORDS.to_owned(),
            kind: RuleKind::Prefix,
            starts: words,
            proposal: false,
        });
        if !same {
            out.push(RuleChoice {
                id: CHOICE_FIRST_WORD.to_owned(),
                kind: RuleKind::Prefix,
                starts: first,
                proposal: false,
            });
        }
    }
    out.push(RuleChoice {
        id: CHOICE_EXACT.to_owned(),
        kind: RuleKind::Exact,
        starts: Vec::new(),
        proposal: false,
    });
    if let Some(first) = out.first_mut() {
        first.proposal = true;
    }
    out
}

/// The rule of the choice `id` for a request with the shell line `line`, or
/// `None` when [`choices`] does not offer `id`. The core makes the rule from
/// its own data: the UI gives only the ID.
pub fn rule_of_choice(line: Option<&str>, id: &str) -> Option<NewRule> {
    choices(line)
        .into_iter()
        .find(|choice| choice.id == id)
        .map(|choice| match choice.kind {
            RuleKind::Exact => NewRule::Exact,
            RuleKind::Prefix => NewRule::Prefix(choice.starts),
        })
}

/// The starts with no repeat, and with no start that a shorter start of the
/// list already covers, in the order of their first place.
fn minimal(starts: impl Iterator<Item = Vec<String>>) -> Vec<Vec<String>> {
    let all: Vec<Vec<String>> = starts.collect();
    let mut out: Vec<Vec<String>> = Vec::new();
    for start in &all {
        let covered = all
            .iter()
            .any(|other| other.len() < start.len() && start.starts_with(other));
        if !covered && !out.contains(start) {
            out.push(start.clone());
        }
    }
    out
}

/// The text of a command substitution in any quoting: `$(` (also `$((`),
/// `$[` or a backtick. Each line continuation is removed first, also in
/// quotes, so that `$`, `\`, a line feed and `(` count as `$(`.
fn has_substitution_text(line: &str) -> bool {
    let bare = line.replace("\\\n", "");
    bare.contains('`') || bare.contains("$(") || bare.contains("$[")
}

/// The line with each line continuation outside quotes removed (`\` and a
/// line feed: each shell joins the two lines).
///
/// A continuation outside quotes is certain only directly after a blank
/// (a space or a tab that is not escaped), with more text after it, and not
/// directly after another continuation. There it cannot join two parts of
/// one word or of one operator: zsh, for example, ends a word at a
/// continuation between a descriptor digit and `>`, where bash and dash
/// join them. Each other place is not certain. A continuation in double
/// quotes is not certain. In single quotes it stays as text.
fn join_lines(line: &str) -> Result<String, Unsure> {
    #[derive(PartialEq)]
    enum Quote {
        Outside,
        Single,
        Double,
    }
    let mut out = String::with_capacity(line.len());
    let mut quote = Quote::Outside;
    let mut chars = line.chars().peekable();
    // The last character out is a blank outside quotes, not escaped.
    let mut after_blank = false;
    while let Some(c) = chars.next() {
        let blank = quote == Quote::Outside && matches!(c, ' ' | '\t');
        match quote {
            Quote::Outside => match c {
                '\\' => match chars.next() {
                    None => return Err(Unsure::Syntax),
                    Some('\n') => {
                        if !after_blank || chars.peek().is_none() {
                            return Err(Unsure::Continuation);
                        }
                        after_blank = false;
                        continue;
                    }
                    Some(next) => {
                        out.push('\\');
                        out.push(next);
                    }
                },
                '\'' => {
                    quote = Quote::Single;
                    out.push(c);
                }
                '"' => {
                    quote = Quote::Double;
                    out.push(c);
                }
                _ => out.push(c),
            },
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::Outside;
                }
                out.push(c);
            }
            Quote::Double => match c {
                '\\' => match chars.next() {
                    None => return Err(Unsure::Unclosed),
                    Some('\n') => return Err(Unsure::Continuation),
                    Some(next) => {
                        out.push('\\');
                        out.push(next);
                    }
                },
                '"' => {
                    quote = Quote::Outside;
                    out.push(c);
                }
                _ => out.push(c),
            },
        }
        after_blank = blank;
    }
    if quote == Quote::Outside {
        Ok(out)
    } else {
        Err(Unsure::Unclosed)
    }
}

/// A character of a word outside quotes that the shells give to the
/// program as it is, and the characters of a redirection target. `=` is
/// not one: a word reads it in its own branch, and zsh expands a target
/// that starts with it.
fn plain_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ',' | ':' | '@' | '%' | '+')
}

/// A character of a word outside quotes that makes the word not literal:
/// a pattern, a tilde. The word is then certain as an argument, but not as
/// a word of a start.
fn pattern_char(c: char) -> bool {
    matches!(c, '*' | '?' | '[' | ']' | '~' | '^')
}

/// The characters that can come directly after a redirection target or a
/// descriptor: the end of the word.
fn ends_target(c: Option<char>) -> bool {
    matches!(c, None | Some(' ' | '\t' | '\n' | ';' | '&' | '|'))
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

/// The words and the redirections of the command that the parser reads.
#[derive(Default)]
struct Current {
    words: Vec<Word>,
    redirects: usize,
}

impl Parser {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    /// Skips spaces and tabs.
    fn blanks(&mut self) {
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.at += 1;
        }
    }

    fn line(mut self) -> Result<Vec<Command>, Unsure> {
        let mut commands = Vec::new();
        let mut current = Current::default();
        // An operator came that needs a next command (`&&`, `||`, `|`).
        let mut need = false;
        loop {
            self.blanks();
            let Some(c) = self.peek(0) else { break };
            match c {
                '\n' => {
                    // A line feed after `&&`, `||` or `|` continues the list.
                    self.at += 1;
                    if !current.words.is_empty() {
                        end(&mut current, &mut commands)?;
                    } else if current.redirects > 0 {
                        return Err(Unsure::Syntax);
                    }
                }
                ';' => {
                    if matches!(self.peek(1), Some(';' | '&' | '|')) {
                        return Err(Unsure::Operator);
                    }
                    self.at += 1;
                    end(&mut current, &mut commands)?;
                    need = false;
                }
                '&' => match self.peek(1) {
                    Some('&') => {
                        self.at += 2;
                        end(&mut current, &mut commands)?;
                        need = true;
                    }
                    Some('>' | '|' | '!') => return Err(Unsure::Operator),
                    _ => {
                        self.at += 1;
                        end(&mut current, &mut commands)?;
                        need = false;
                    }
                },
                '|' => match self.peek(1) {
                    Some('|') => {
                        self.at += 2;
                        end(&mut current, &mut commands)?;
                        need = true;
                    }
                    Some('&') => return Err(Unsure::Operator),
                    _ => {
                        self.at += 1;
                        end(&mut current, &mut commands)?;
                        need = true;
                    }
                },
                '(' | ')' => return Err(Unsure::Subshell),
                '<' | '>' => {
                    self.redirect()?;
                    current.redirects += 1;
                }
                // One digit before `<` or `>` is a file descriptor (zsh and
                // dash read only one digit).
                c if c.is_ascii_digit() && matches!(self.peek(1), Some('<' | '>')) => {
                    self.at += 1;
                    self.redirect()?;
                    current.redirects += 1;
                }
                _ => {
                    let word = self.word()?;
                    current.words.push(word);
                    need = false;
                }
            }
            if commands.len() > MAX_COMMANDS {
                return Err(Unsure::TooManyCommands);
            }
        }
        if need || (current.words.is_empty() && current.redirects > 0) {
            return Err(Unsure::Syntax);
        }
        if !current.words.is_empty() {
            end(&mut current, &mut commands)?;
        }
        if commands.is_empty() {
            return Err(Unsure::Empty);
        }
        if commands.len() > MAX_COMMANDS {
            return Err(Unsure::TooManyCommands);
        }
        Ok(commands)
    }

    /// A redirection at `<` or `>` (after the one digit of a descriptor).
    /// It must not touch a word before it: the caller comes here only at the
    /// start of a word.
    fn redirect(&mut self) -> Result<(), Unsure> {
        match (self.peek(0), self.peek(1)) {
            (Some('<'), Some('<')) => Err(Unsure::HereDocument),
            (Some('<' | '>'), Some('(')) => Err(Unsure::Substitution),
            (Some('<'), Some('>')) | (Some('>'), Some('|' | '!')) => Err(Unsure::Redirection),
            (Some('<' | '>'), Some('&')) => {
                // A copy or a close of a descriptor: one digit or `-`, and
                // then the end of the word.
                self.at += 2;
                match self.peek(0) {
                    Some(c) if c.is_ascii_digit() || c == '-' => self.at += 1,
                    _ => return Err(Unsure::Redirection),
                }
                if ends_target(self.peek(0)) {
                    Ok(())
                } else {
                    Err(Unsure::Redirection)
                }
            }
            (Some('>'), Some('>')) => {
                self.at += 2;
                self.null_target()
            }
            (Some('>'), _) => {
                self.at += 1;
                self.null_target()
            }
            (Some('<'), _) => {
                self.at += 1;
                self.input_target()
            }
            _ => Err(Unsure::Syntax),
        }
    }

    /// The plain characters of a redirection target, from the first
    /// character after the blanks. The target must end the word.
    fn bare_target(&mut self) -> Result<String, Unsure> {
        self.blanks();
        let mut text = String::new();
        while let Some(c) = self.peek(0).filter(|c| plain_word_char(*c)) {
            text.push(c);
            self.at += 1;
        }
        if text.is_empty() && ends_target(self.peek(0)) {
            return Err(Unsure::Syntax);
        }
        if !ends_target(self.peek(0)) {
            return Err(Unsure::Redirection);
        }
        Ok(text)
    }

    /// The target of an output: only `/dev/null` is certain.
    fn null_target(&mut self) -> Result<(), Unsure> {
        match self.bare_target() {
            Ok(text) if text == "/dev/null" => Ok(()),
            Err(Unsure::Syntax) => Err(Unsure::Syntax),
            _ => Err(Unsure::WritesFile),
        }
    }

    /// The target of an input: a word of plain characters.
    fn input_target(&mut self) -> Result<(), Unsure> {
        self.bare_target().map(|_| ())
    }

    /// One word, from a character that does not end a word.
    fn word(&mut self) -> Result<Word, Unsure> {
        let mut word = Word {
            text: String::new(),
            literal: true,
            quoted: false,
            assignment: false,
        };
        // Each character so far is a character of a name, with no quotes.
        let mut name = true;
        while let Some(c) = self.peek(0) {
            match c {
                ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' => break,
                // A `<` or `>` that touches a word: zsh reads some of these
                // forms as a pattern.
                '<' | '>' => return Err(Unsure::Redirection),
                '\\' => match self.peek(1) {
                    None => return Err(Unsure::Syntax),
                    Some(next) => {
                        word.text.push(next);
                        word.quoted = true;
                        name = false;
                        self.at += 2;
                    }
                },
                '\'' => {
                    self.at += 1;
                    loop {
                        match self.peek(0) {
                            None => return Err(Unsure::Unclosed),
                            Some('\'') => {
                                self.at += 1;
                                break;
                            }
                            Some(inner) => {
                                word.text.push(inner);
                                self.at += 1;
                            }
                        }
                    }
                    word.quoted = true;
                    name = false;
                }
                '"' => {
                    self.double(&mut word)?;
                    name = false;
                }
                '$' => return Err(Unsure::Parameter),
                '`' => return Err(Unsure::Substitution),
                '#' => return Err(Unsure::Comment),
                '=' if name && !word.text.is_empty() => {
                    word.assignment = true;
                    word.text.push('=');
                    self.at += 1;
                    name = false;
                }
                '+' if name && !word.text.is_empty() && self.peek(1) == Some('=') => {
                    word.assignment = true;
                    word.text.push_str("+=");
                    self.at += 2;
                    name = false;
                }
                '=' => {
                    // An `=` outside quotes that is not the `=` of an
                    // assignment makes the word not literal: zsh reads
                    // `=cmd` (also `""=cmd`) as the path of `cmd`, and
                    // `0=x` as an assignment to a positional parameter.
                    word.literal = false;
                    word.text.push('=');
                    self.at += 1;
                    name = false;
                }
                c if pattern_char(c) => {
                    word.literal = false;
                    word.text.push(c);
                    self.at += 1;
                    name = false;
                }
                c if plain_word_char(c) => {
                    let name_char = if word.text.is_empty() {
                        c.is_ascii_alphabetic() || c == '_'
                    } else {
                        c.is_ascii_alphanumeric() || c == '_'
                    };
                    if !name_char {
                        name = false;
                    }
                    word.text.push(c);
                    self.at += 1;
                }
                _ => return Err(Unsure::Character),
            }
        }
        // The text that the program gets can hold the text of a
        // substitution that no part of the line holds alone: `'$''('`,
        // `\$\(`. A builtin that reads its argument as code would run it.
        if has_substitution_text(&word.text) {
            return Err(Unsure::Substitution);
        }
        Ok(word)
    }

    /// A text in double quotes, from the opening quote.
    fn double(&mut self, word: &mut Word) -> Result<(), Unsure> {
        self.at += 1;
        word.quoted = true;
        loop {
            match self.peek(0) {
                None => return Err(Unsure::Unclosed),
                Some('"') => {
                    self.at += 1;
                    return Ok(());
                }
                Some('\\') => match self.peek(1) {
                    None => return Err(Unsure::Unclosed),
                    Some(next @ ('$' | '`' | '"' | '\\')) => {
                        word.text.push(next);
                        self.at += 2;
                    }
                    Some(_) => {
                        word.text.push('\\');
                        self.at += 1;
                    }
                },
                Some('$') => self.quoted_parameter(word)?,
                Some('`') => return Err(Unsure::Substitution),
                Some(c) => {
                    word.text.push(c);
                    self.at += 1;
                }
            }
        }
    }

    /// A `$` in double quotes. Only these forms are certain: `$NAME` and
    /// `${NAME}` with a name that is not `_`, with no `[` or `:` directly
    /// after it (zsh reads a subscript or a modifier there), and a `$`
    /// directly before the closing quote. Each other form is not certain.
    fn quoted_parameter(&mut self, word: &mut Word) -> Result<(), Unsure> {
        match self.peek(1) {
            Some('"') => {
                word.text.push('$');
                self.at += 1;
                return Ok(());
            }
            Some('{') => {
                let start = self.at + 2;
                let close = self.chars[start..]
                    .iter()
                    .position(|c| *c == '}')
                    .ok_or(Unsure::Parameter)?;
                let inside: String = self.chars[start..start + close].iter().collect();
                if !is_name(&inside) || inside == "_" {
                    return Err(Unsure::Parameter);
                }
                self.at = start + close + 1;
                if self.peek(0) == Some('[') {
                    return Err(Unsure::Parameter);
                }
                word.text.push_str("${");
                word.text.push_str(&inside);
                word.text.push('}');
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let mut name = String::new();
                self.at += 1;
                while let Some(c) = self
                    .peek(0)
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    name.push(c);
                    self.at += 1;
                }
                if name == "_" || matches!(self.peek(0), Some('[' | ':')) {
                    return Err(Unsure::Parameter);
                }
                word.text.push('$');
                word.text.push_str(&name);
            }
            _ => return Err(Unsure::Parameter),
        }
        word.literal = false;
        Ok(())
    }
}

/// Ends the command of `current`: it must have a word, and it must be
/// certain ([`check`]).
fn end(current: &mut Current, commands: &mut Vec<Command>) -> Result<(), Unsure> {
    let taken = std::mem::take(current);
    if taken.words.is_empty() {
        return Err(Unsure::Syntax);
    }
    let command = Command {
        words: taken.words,
        redirects: taken.redirects,
    };
    check(&command)?;
    commands.push(command);
    Ok(())
}

/// A command is certain when it has no assignment before it, and its first
/// word is a literal that is not a reserved word, does not start with `-`
/// (a zsh precommand) or `%` (a zsh job), is not a relative path, and is not
/// longer than [`MAX_FIRST_WORD_BYTES`].
fn check(command: &Command) -> Result<(), Unsure> {
    let Some(first) = command.words.first() else {
        return Err(Unsure::Syntax);
    };
    if first.assignment {
        return Err(Unsure::Assignment);
    }
    if KEYWORDS.contains(&first.text.as_str()) {
        return Err(Unsure::Keyword);
    }
    let text = &first.text;
    if !first.literal
        || text.is_empty()
        || text.len() > MAX_FIRST_WORD_BYTES
        || text.starts_with(['-', '%'])
        || !text.chars().all(|c| c.is_ascii_graphic())
    {
        return Err(Unsure::FirstWord);
    }
    if text.contains('/') && !text.starts_with('/') {
        return Err(Unsure::RelativePath);
    }
    Ok(())
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests;
