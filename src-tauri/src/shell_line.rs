//! The split of a shell command line into its commands, for the wide
//! "Always allow" rules (#499; `docs/design-always-allow.md`, sections 3
//! to 5).
//!
//! A wide rule is the start of a command: its first word, or its first two
//! words. It allows a line only when the app knows each command of the line
//! with certainty. So this module reads a strict part of the shell grammar,
//! the part that bash and zsh read in the same way, and refuses each other
//! form. A refused line is "not certain" ([`Unsure`]): it gets no wide
//! choice, no wide rule matches it, and it asks.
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
    /// A quote that does not close.
    Unclosed,
    /// A form of the grammar that the module does not read: an operator
    /// with no command, a backslash at the end, a redirection with no
    /// target, `;;`.
    Syntax,
    /// A command substitution, a process substitution or an arithmetic
    /// expansion: `$(…)`, a backtick, `<(…)`, `>(…)`, `$((…))`, `$[…]`.
    Substitution,
    /// A parameter expansion other than `$NAME` and `${NAME}`, or the
    /// quotes `$'…'` and `$"…"`.
    Parameter,
    /// A here-document or a here-string (`<<`).
    HereDocument,
    /// A subshell, a group or a function: `(` or `)`.
    Subshell,
    /// A comment (`#` at the start of a word).
    Comment,
    /// A redirection of an output to a file other than `/dev/null`. The
    /// words of a rule do not show such a write.
    WritesFile,
    /// A variable assignment before the command (`NAME=value cmd`). It can
    /// change what the command does, and the words of a rule do not show it.
    Assignment,
    /// The first word of a command is not a literal of visible ASCII
    /// characters: a variable, a pattern, a quoted empty word, a word with
    /// another character.
    FirstWord,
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
    Parser {
        chars: line.chars().collect(),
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

/// The characters that end a word outside quotes.
fn ends_word(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
    )
}

/// The characters that make a word not literal outside quotes: patterns,
/// brace and tilde expansion, history and the zsh pattern characters.
fn pattern_char(c: char) -> bool {
    matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '~' | '!' | '^' | '#')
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

    /// Skips spaces, tabs and line continuations (`\` and a line feed).
    fn blanks(&mut self) {
        loop {
            match (self.peek(0), self.peek(1)) {
                (Some(' ' | '\t'), _) => self.at += 1,
                (Some('\\'), Some('\n')) => self.at += 2,
                _ => return,
            }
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
                    self.at += 1;
                    if !current.words.is_empty() {
                        end(&mut current, &mut commands)?;
                    } else if current.redirects > 0 {
                        return Err(Unsure::Syntax);
                    }
                }
                ';' => {
                    if self.peek(1) == Some(';') {
                        return Err(Unsure::Syntax);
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
                    Some('>') => {
                        // `&>` and `&>>`: the output and the errors.
                        self.at += 2;
                        if self.peek(0) == Some('>') {
                            self.at += 1;
                        }
                        self.write_target()?;
                        current.redirects += 1;
                    }
                    _ => {
                        self.at += 1;
                        end(&mut current, &mut commands)?;
                        need = false;
                    }
                },
                '|' => {
                    self.at += if matches!(self.peek(1), Some('|' | '&')) {
                        2
                    } else {
                        1
                    };
                    end(&mut current, &mut commands)?;
                    need = true;
                }
                '(' | ')' => return Err(Unsure::Subshell),
                '`' => return Err(Unsure::Substitution),
                '#' => return Err(Unsure::Comment),
                '<' | '>' => {
                    self.redirect()?;
                    current.redirects += 1;
                }
                _ => {
                    let digits = self.chars[self.at..]
                        .iter()
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    if digits > 0 && matches!(self.peek(digits), Some('<' | '>')) {
                        // `2>…`: a redirection of a file descriptor.
                        self.at += digits;
                        self.redirect()?;
                        current.redirects += 1;
                    } else {
                        let word = self.word()?;
                        current.words.push(word);
                        need = false;
                    }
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

    /// A redirection at `<` or `>` (after the digits of a file descriptor).
    fn redirect(&mut self) -> Result<(), Unsure> {
        match (self.peek(0), self.peek(1)) {
            (Some('<'), Some('<')) => Err(Unsure::HereDocument),
            (Some('<' | '>'), Some('(')) => Err(Unsure::Substitution),
            (Some('<'), Some('>')) => {
                // `<>`: opens the file to read and to write.
                self.at += 2;
                self.write_target()
            }
            (Some('<'), Some('&')) => {
                self.at += 2;
                let word = self.target()?;
                if is_descriptor(&word) {
                    Ok(())
                } else {
                    Err(Unsure::Syntax)
                }
            }
            (Some('<'), _) => {
                // An input: it reads a file and writes nothing.
                self.at += 1;
                self.target().map(|_| ())
            }
            (Some('>'), Some('>' | '|')) => {
                self.at += 2;
                self.write_target()
            }
            (Some('>'), Some('&')) => {
                self.at += 2;
                let word = self.target()?;
                if is_descriptor(&word) || is_null_device(&word) {
                    Ok(())
                } else {
                    // `>&file`: the output and the errors to a file.
                    Err(Unsure::WritesFile)
                }
            }
            (Some('>'), _) => {
                self.at += 1;
                self.write_target()
            }
            _ => Err(Unsure::Syntax),
        }
    }

    /// The target of an output: only `/dev/null` is certain.
    fn write_target(&mut self) -> Result<(), Unsure> {
        let word = self.target()?;
        if is_null_device(&word) {
            Ok(())
        } else {
            Err(Unsure::WritesFile)
        }
    }

    /// The word after a redirection operator.
    fn target(&mut self) -> Result<Word, Unsure> {
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.at += 1;
        }
        match self.peek(0) {
            None => Err(Unsure::Syntax),
            Some('#') => Err(Unsure::Comment),
            Some('`') => Err(Unsure::Substitution),
            Some(c) if ends_word(c) => Err(Unsure::Syntax),
            Some(_) => self.word(),
        }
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
            if ends_word(c) {
                break;
            }
            match c {
                '\\' => match self.peek(1) {
                    None => return Err(Unsure::Syntax),
                    Some('\n') => self.at += 2,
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
                '$' => {
                    self.dollar(&mut word)?;
                    name = false;
                }
                '`' => return Err(Unsure::Substitution),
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
                '=' if word.text.is_empty() && !word.quoted => {
                    // zsh: `=cmd` is the path of `cmd`.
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
                c => {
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
            }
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
                    Some('\n') => self.at += 2,
                    Some(next @ ('$' | '`' | '"' | '\\')) => {
                        word.text.push(next);
                        self.at += 2;
                    }
                    Some(_) => {
                        word.text.push('\\');
                        self.at += 1;
                    }
                },
                Some('$') => self.dollar(word)?,
                Some('`') => return Err(Unsure::Substitution),
                Some(c) => {
                    word.text.push(c);
                    self.at += 1;
                }
            }
        }
    }

    /// A `$`: a parameter of a plain form, or a form that is not certain.
    fn dollar(&mut self, word: &mut Word) -> Result<(), Unsure> {
        word.literal = false;
        match self.peek(1) {
            Some('(' | '[') => Err(Unsure::Substitution),
            Some('\'' | '"') => Err(Unsure::Parameter),
            Some('{') => {
                let start = self.at + 2;
                let close = self.chars[start..]
                    .iter()
                    .position(|c| *c == '}')
                    .ok_or(Unsure::Parameter)?;
                let inside: String = self.chars[start..start + close].iter().collect();
                let plain = is_name(&inside)
                    || (!inside.is_empty() && inside.chars().all(|c| c.is_ascii_digit()));
                if !plain {
                    return Err(Unsure::Parameter);
                }
                word.text.push_str("${");
                word.text.push_str(&inside);
                word.text.push('}');
                self.at = start + close + 1;
                Ok(())
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                word.text.push('$');
                self.at += 1;
                while let Some(c) = self
                    .peek(0)
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    word.text.push(c);
                    self.at += 1;
                }
                Ok(())
            }
            Some(c) if c.is_ascii_digit() || "@*#?$!-".contains(c) => {
                word.text.push('$');
                word.text.push(c);
                self.at += 2;
                Ok(())
            }
            _ => {
                word.text.push('$');
                self.at += 1;
                Ok(())
            }
        }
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
/// word is a literal of visible ASCII characters that is not a reserved
/// word.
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
    if !first.literal || first.text.is_empty() || !first.text.chars().all(|c| c.is_ascii_graphic())
    {
        return Err(Unsure::FirstWord);
    }
    Ok(())
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A file descriptor (`2`) or the close of one (`-`).
fn is_descriptor(word: &Word) -> bool {
    word.literal
        && !word.quoted
        && (word.text == "-"
            || (!word.text.is_empty() && word.text.chars().all(|c| c.is_ascii_digit())))
}

fn is_null_device(word: &Word) -> bool {
    word.literal && word.text == "/dev/null"
}

#[cfg(test)]
mod tests;
