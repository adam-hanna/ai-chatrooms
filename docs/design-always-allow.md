# "Always allow" for the start of a command (#499)

This design adds a second kind of "Always allow" rule: the start of a command. It is a part of `v0.2.0`. It adds to `docs/design-m3.md` (sections 5 and 7.2, decision 5) and changes them only where this document says so. PRD 4 (F6), 6.4, 11.7 and 12 give the result.

## 1. The owner decisions (29 December 2026)

1. A rule is the start of a command: its first word, or its first two words. "Always allow" on `git commit -m "foo commit"` must allow each `git commit` of that agent, with any message.
2. The app has no list of commands: no list of safe commands, no list of dangerous commands, no warning by the name of a command, and no heuristic that judges what a command does.
3. The one protection that stays: a rule must never allow more than its words. This is parsing, not judging. A line with two commands (`git commit -m x && rm -rf y`) needs a rule for each command.
4. The choices are data of the approval, made by the core. The UI (the tray, and later the phone of `docs/design-phone.md`, section 16.2) shows them and sends back only the ID of a choice.

## 2. The decisions of this design

Each decision has its reason in the section that it names.

| # | Decision | Section |
| --- | --- | --- |
| D1 | A strict splitter written for this purpose, in one module with no provider name (`src-tauri/src/shell_line.rs`). No shell grammar crate. | 3 |
| D2 | The splitter fails closed. It accepts only a list of characters and forms that zsh, bash (3.2 and 5) and dash read in the same way (section 3.2). Each other character or form makes the line "not certain". A line that is not certain gets only the exact rule, and no wide rule matches it. | 3, 4 |
| D3 | The separators `;`, `&&`, `\|\|`, `\|`, `&` and a line feed split a line into commands. Each command needs its own rule. | 3.2 |
| D4 | The text of a command substitution (`$(`, `$[`, a backtick) in any quoting, also in single quotes, and in the text of each word after the quotes are removed, makes the line not certain. A line continuation in another place than directly after a blank makes it not certain. Also each character that is not ASCII, each `$` outside double quotes, each `$` form in double quotes other than `$NAME` and `${NAME}`, a here-document, a subshell or group, a comment, a reserved word at the start of a command, a variable assignment before a command, and each control character. | 3.2, 4 |
| D5 | An output redirection to a file makes the line not certain. Only `/dev/null` and the copy of a file descriptor (`2>&1`, `>&-`) are certain. An input redirection from a plain word (`< file`) is certain. A redirection that touches a word, or has a descriptor of more than one digit, is not certain. | 3.2, 4 |
| D6 | No list of wrappers. `sudo git commit` is a `sudo` command with the second word `git`; `env FOO=1 git` is an `env` command; `sh -c '…'` is an `sh` command. | 5.3 |
| D7 | A plain word is an unquoted ASCII literal of letters, digits, `-` and `_` that starts with a letter, at most 64 bytes. The start of a command is its first two words when the second word is plain, else its first word. | 5.1 |
| D8 | The choices are, in this order: the first words (the proposal), the first word (only when it is different), the exact input. With no line, or a line that is not certain, the one choice is the exact input. | 6 |
| D9 | The answer carries only the ID of a choice. The supervisor computes the choices again from the stored line and accepts only an offered ID. It makes the rule from its own data. | 6, 9 |
| D10 | Claude Code: the line is the `command` of a `Bash` input, but only when the input has no member other than `command`, `description`, `timeout` and `run_in_background`. | 7.1 |
| D11 | Codex: the line is the script of the shell wrapper (`/bin/zsh -lc '<script>'`), only when the shell is one of six absolute system paths, the wrapper has exactly that form, `commandActions` has one action with the same text, and the request has no member that the driver does not know. Each Codex command request has `unsandboxed`. | 7.2 |
| D12 | Windows: a PowerShell or `cmd` line gets only the exact rule. | 7.3 |
| D13 | A file edit, a file change and each other tool keep the exact rule only. | 7.4 |
| D14 | A prefix rule matches in each folder, and does not compare the time limit, the background flag or the description of a command. | 5.2 |
| D15 | One migration adds three columns to `approvals`. A row of `v0.1.0` stays an exact rule. A chain choice is one rule row with several starts. | 8 |
| D16 | The moderator gets no rule (no change). Full auto does not change. | 9 |

## 3. The split of a line

### 3.1 Why a strict splitter

The shell of the user reads the line, not the app. So the app can know the commands of a line only for the forms that each shell reads in the same way. A full shell grammar is large, and zsh, bash and dash differ in many small places (`=cmd`, glob qualifiers, numeric ranges `<1-9>`, `&>`, `$'…'`, `{…}`, the flags of a zsh parameter). A crate that reads "bash" can read a line in another way than zsh does. No small, maintained crate reads the common part of the three shells and refuses the rest. So the module reads a small part of the grammar and refuses each other form ("prefer asks over cleverness"). A refused line costs the user one more request. A line that the module reads wrongly could allow a command that the user did not see.

The module fails closed. It does not look for bad forms: it has a list of what it accepts (section 3.2), and each character or form that is not on that list makes the line not certain. A form that a later version of a shell reads in a new way thus asks, if it uses a character outside the list. Claude Code runs a command with the shell of the user (bash or zsh). Codex runs it through the wrapper of section 7.2, where `/bin/sh` can be dash. So the list holds only what zsh, bash 3.2, bash 5 and dash read in the same way. A test runs the accepted lines in each of these shells that the machine has (section 10).

The module (`src-tauri/src/shell_line.rs`) has no provider name. Both drivers give it a line, and the supervisor and the view of a request use the same code (`split`, `choices`, `rule_of_choice`).

### 3.2 What the module accepts

The module accepts a line only when each part of it is on this list. Each other character or form gives only the exact rule.

1. **The whole line.** At most 16 KiB and 64 commands. Only ASCII: a character that is not ASCII, in any place, also in quotes, is not certain (a shell in a locale with another multibyte code can read a byte after it as a part of the same character). No control character other than tab and line feed. The text `$(` (also `$((`), `$[` and the backtick in no place, in any quoting, also in single quotes, after each `\` and line feed is removed (D4, section 12). The same check runs on the text of each word after the quotes are removed (the text that the program gets), so a word made from two parts (`'$''('`, `\$\(`) also asks. This closes the forms in the line only (section 12).
2. **Line continuations.** Outside quotes, a continuation (`\` and a line feed) is certain only directly after a blank (a space or a tab that is not escaped), with more text after it, and not directly after another continuation. It is removed before each other check. There it cannot join two parts of one word or of one operator, so `cmd \` and a line feed and `--flag` works. Each other place is not certain: in a word, between a descriptor digit and `<` or `>` (zsh ends the word there, bash and dash join the two parts), in an operator (`&` and `&`, `2>` and `&1`), directly after a quote, at the start or the end of the line, two in a row, or after an escaped blank. In double quotes a continuation is not certain. In single quotes it is text.
3. **Characters of a word outside quotes.** The letters, the digits and `_ - . / , : @ % +`. Also `* ? [ ] ~ ^`, which make the word not literal (a pattern or a tilde). `=` is permitted, but an `=` outside quotes that is not the `=` of an assignment (`NAME=` with a name that starts with a letter or `_`) makes the word not literal: zsh reads `=cmd` (also `""=cmd`) as the path of `cmd`, and `0=x` as an assignment to a positional parameter. `\` and another character give that character. Each other character outside quotes is not certain: `$` (each form), `!`, `{`, `}`, `#`, `(`, `)`, a backtick.
4. **Single quotes.** `'…'` gives its text as it is. The text holds only visible ASCII, space, tab and line feed (item 1).
5. **Double quotes.** `"…"` gives its text. `\` before `$`, `` ` ``, `"` or `\` gives that character, and `\` before each other character stays. A `$` is certain only in these forms: `$NAME` and `${NAME}`, where `NAME` is a letter or `_` and then letters, digits and `_`, `NAME` is not `_`, and no `[` (zsh subscript) and, after `$NAME`, no `:` (zsh modifier) comes directly after it; and a `$` directly before the closing quote (a plain character). Each other `$` form is not certain. A word with a `$` is not literal.
6. **Separators.** `;`, `&&`, `||`, `|`, `&` and a line feed, also with no space around them. A line feed after `&&`, `||` or `|` continues the list. A `;` or `&` at the end of the line is permitted. These are not certain: `;;`, `;&`, `;|`, `&>`, `&|`, `&!`, `|&`, and an operator with no command before or after it.
7. **Redirections.** Only at the start of a word. An optional descriptor of exactly one digit directly before the `<` or `>`. Then one of: `>` or `>>` with the target `/dev/null`; `<&` or `>&` with one digit or `-` directly after it; `<` with a target of letters, digits and `_ - . / , : @ % +` (no `=`: zsh expands a target that starts with it). The target ends the word. Each other form is not certain: `<<`, `<(`, `>(`, `<>`, `>|`, `>!`, `>& word`, a descriptor of more than one digit, a `<` or `>` that touches a word before or after it, a target in quotes or with a pattern.
8. **The first word of a command.** Literal (so with no `=` outside quotes), of visible ASCII, at most 256 bytes, not a reserved word of `KEYWORDS`, not starting with `-` (a zsh precommand) or `%` (a zsh job), not an assignment, and not a relative path (a word with a `/` that does not start with `/`, for example `./run.sh` or `bin/tool`: it names another file in each folder). An absolute path is permitted.

An argument that is not literal is certain: the module still knows which command it belongs to. The start of a command must be literal (section 5.1).

A first word that starts with a digit (`7z`), and a first word with an empty quoted part (`""aa`, `a""a`), are certain: zsh, bash 3.2 and 5.3, sh and dash run them in the same way (checked with stubs).

Known lines that ask because of this list, though each shell reads them in the same way: `[ -f x ]` (`[` is a pattern character, so the first word is not literal), and `find … -exec … {} \;` and `xargs -I{} …` (`{` and `}` are not on the list). The design keeps them: the list fails closed.

## 4. What makes a line not certain

Each row is a value of `Unsure`. The list of section 3.2 decides; this table names the reason that the module gives. A line with one such form gets only the exact rule, and no prefix rule matches it.

| Form | Example | `Unsure` |
| --- | --- | --- |
| The text of a substitution, in any quoting, also in the text of a word after the quotes are removed; a process substitution | `` `x` ``, `$(x)`, `$((1))`, `$[1]`, `'a[$(x)]'`, `'$''('`, `\$\(`, `<(x)` | `Substitution` |
| A `$` outside double quotes; a `$` form in double quotes other than `$NAME` and `${NAME}` | `$HOME`, `$~X`, `"$X[1]"`, `"$X:h"`, `"$_"`, `"$1"`, `"${X:-y}"`, `$'\n'` | `Parameter` |
| A character that is not ASCII, in any place | `git cömmit`, `echo 'é'` | `NotAscii` |
| A control character | a carriage return, NUL, ESC, U+0085 | `Control` |
| A character outside quotes that is not on the list | `!`, `{`, `}` | `Character` |
| An operator that the shells read in different ways | `&>`, `&>>`, `\|&`, `&\|`, `&!`, `;;`, `;&` | `Operator` |
| A redirection of another form | `x<y`, `10>/dev/null`, `<0-9>`, `<>`, `>\|`, `>& f`, `2>&1x` | `Redirection` |
| An output redirection to a file | `> f`, `>> f`, `2> f` | `WritesFile` |
| Here-document, here-string | `cat <<EOF`, `cat <<< x` | `HereDocument` |
| Subshell, group, function | `(cd x && rm y)`, `f()` | `Subshell` |
| A comment, or a zsh pattern with `#` | `ls # x`, `a#b` | `Comment` |
| Reserved word at the start of a command | `if`, `for`, `while`, `case`, `time`, `[[`, `function`, `coproc`, `foreach`, `repeat`, `nocorrect` | `Keyword` |
| Variable assignment before a command | `FOO=1 git commit` | `Assignment` |
| First word that is not a literal of visible ASCII, or longer than 256 bytes, or that starts with `-` or `%` | `~/bin/x`, `"" x`, `*`, `=aa`, `""=aa`, `0=x`, `- git`, `%1` | `FirstWord` |
| First word that is a relative path | `./run.sh`, `bin/tool` | `RelativePath` |
| A line continuation in double quotes, or outside quotes in another place than directly after a blank | `"a\` and a line feed; `2\`, a line feed and `>/dev/null`; `com\`, a line feed and `mit` | `Continuation` |
| A quote that does not close | `echo 'a` | `Unclosed` |
| Syntax that the module does not read | `ls &&`, `\` at the end, `ls >` | `Syntax` |
| Empty line, too long, too many commands | | `Empty`, `TooLong`, `TooManyCommands` |

An input redirection (`< file`, `0< file`) is not a part of the words of a command. It reads a file and writes nothing to a file. But in bash, `< /dev/tcp/host/port` opens a network connection (section 12).

## 5. The start of a command and the match

### 5.1 The start

A plain word (D7) is a literal with no quotes, of at most 64 ASCII letters, digits, `-` and `_`, that starts with a letter. `commit`, `status` and `run-tests` are plain. `-m`, `./x`, `1`, `"commit"` and `HEAD~1` are not plain.

The start of a command is its first two words when the second word is plain, else its first word. So `git commit -m "foo"` gives `git commit`, `git -C x status` gives `git`, `cargo test --all` gives `cargo test`, and `ls -la` gives `ls`. The first word can be an absolute path (`/usr/bin/git`): the rule then names that path only. A relative path (`./run.sh`) gives only the exact rule (section 3.2, item 8): the same words run another file in another folder.

Why the second word must be plain: an option or a path as the second word does not name a subcommand. A rule for `git -C` would allow `git -C /other/repo push`. The first-word choice is then the only wide choice.

### 5.2 The match

A prefix rule has one or more starts. A request matches the prefix rules of its agent when:

1. the request has a line, and the line is certain, and
2. for each command of the line, some prefix rule of the same tool has a start, and each word of the start is equal to the literal word at its place in the command.

A command with a word that is not literal at the place of a word of the start does not match. One command with no rule makes the whole line ask. The supervisor then opens a tray row as before.

An exact rule still matches by its key (decision 5 of `docs/design-m3.md`). A request matches when either kind matches.

A prefix rule does not compare the folder, the time limit, the background flag or the description (D14). The rule is about the command. The user sees "each `git commit` command" in the tray and in the Edit dialog, with no folder. A command in another folder is still the same command. The exact rule keeps its folder rule of #361.

### 5.3 No list of wrappers (D6)

Owner decision 2: no list. So `sudo`, `env`, `xargs`, `nohup`, `command`, `exec`, `sh -c` and `eval` are commands as each other command. `sudo git commit` gives the start `sudo git` (the second word is plain); `sh -c 'rm x'` gives `sh` (the second word is not plain); `env FOO=1 git` gives `env`. The rule names exactly the words that the user sees. A rule for `sudo git` allows each `sudo git …` command, and a rule for `sh` allows each `sh …` command, with any script. The tray shows these words before the click. The app does not warn by name.

## 6. The choices

`shell_line::choices(line)` gives the choices of a request. Each choice has an ID, a kind, its starts and the flag `proposal`:

| ID | Kind | Starts | When |
| --- | --- | --- | --- |
| `first-words` | `prefix` | the start of each command (section 5.1) | the line is certain. The proposal. |
| `first-word` | `prefix` | the first word of each command | the line is certain and the starts differ from `first-words` |
| `exact` | `exact` | none | always. The proposal when it is the only choice. |

The starts of a choice have no repeat, and a start that a shorter start of the same choice covers is left out. So `git status && git commit -m x` gives the proposal `git status`, `git commit`, the choice `git`, and the exact input. `git -C x status && git commit -m y` gives `git` once: `git commit` is covered by `git`.

The choices are a part of the view of the request (`ApprovalView.choices`). The view computes them from the stored line of the row (`approvals.shell_line`), so the tray and the supervisor see the same choices. The answer is `always_allow` with the ID of a choice (`ApprovalAnswer::AlwaysAllow { choice }`). The supervisor calls `rule_of_choice(line, id)` with the line that it holds for the open request. An ID that `choices` does not give returns `NotOffered`, which the command gives as `invalid`, and the request stays open (D9). The rule is the starts of the choice of the core, never a text of the UI.

## 7. The drivers

Each driver gives the supervisor `PermissionRequest.shell`: `None` for a request that is not a shell command, else `ShellRequest { line, unsandboxed }`. `line` is `None` when the driver cannot read the true command with certainty. Then only the exact rule is offered.

### 7.1 Claude Code

The `Bash` tool input is `{command, description, timeout, run_in_background}`. Claude Code runs `command` with the shell of the user (a login shell snapshot of bash or zsh). The line is `command` when each member of the input is one of these four with its type (a string, a string, a number, a boolean). A member with another name, for example a member that turns off the sandbox of Claude Code, gives no line: such a request asks for more than the command, and only the exact rule can name it. `unsandboxed` is `false`: the preset of the agent decides the sandbox, not the rule.

Claude Code on Windows runs `Bash` in Git Bash (`docs/windows.md`), so the same rules apply. A PowerShell tool of Claude Code is not `Bash` and gets only the exact rule.

### 7.2 Codex

The recordings of codex-cli 0.158.0 and 0.177.4 (`src-tauri/tests/fixtures/codex/`) show the request `item/commandExecution/requestApproval` with:

- `command`: the argument list of Codex joined with shell quotes, for example `/bin/zsh -lc 'touch c7-c.txt'` and `/bin/zsh -lc "git add build.txt && git commit -m 'live m3 build'"`;
- `commandActions`: a list. For a wrapper with a script of several commands, one action `{"type": "unknown", "command": "<the script>"}`. For a known command, one action of its own type, for example `{"type": "listFiles", "command": "ls", "path": null}`.

The driver (`shell_script` in `drivers/codex/protocol.rs`) takes the script as the line only when each of these is true:

1. The request asks for nothing more than the command (no `additionalPermissions`, no `networkApprovalContext`).
2. The request has no member that the driver does not know (`COMMAND_REQUEST_MEMBERS`: the members of the recorded requests). A later version of Codex can add a member that changes how the command runs. The pruned parse does not keep an unknown member, but it marks the params when it skipped one, so that the driver fails closed in both parses.
3. `command` splits (with the same module) into exactly one command of three literal words with no redirection: a shell path of `WRAPPER_SHELLS` (`/bin/bash`, `/bin/sh`, `/bin/zsh`, `/usr/bin/bash`, `/usr/bin/sh`, `/usr/bin/zsh`), `-lc` or `-c`, and the script. A bare name (`zsh`, found on the `PATH` of the command) and each other path (for example a file in the working directory or in `/opt/homebrew/bin`) give no line: an agent can write such a file.
4. `commandActions` has exactly one action, and its `command` is equal to the script.

The true command is the script, not the wrapper: a rule for `/bin/zsh` would allow each command. `/bin/sh` can be dash; the list of section 3.2 holds for dash. Item 4 makes two fields of Codex agree on the script. A command with no wrapper, another shell, a PowerShell wrapper and a changed form in a later version of Codex all give no line, so they ask with the exact rule only. The driver keeps `commandActions` in the pruned parse (only the `command` of each action), and of the other known members only their type.

The login shell of Codex on a machine with a shell in another folder (for example a zsh of Homebrew as the login shell) thus gives only the exact rule. This design does not read the login shell of `cli_env` for this: the six system paths are enough for the recorded form, and a shorter list is safer.

`unsandboxed` is `true` for each Codex command request: after Allow, Codex runs the command with no sandbox (#12, design-m3 section 5.3). The tray shows a warning for each prefix choice of such a request: each command that the rule allows runs with no sandbox. The Edit dialog shows it on the rule.

What the recordings do not prove: that Codex always joins the argument list with shell quotes in this way, and that the action has the same text in each case. The driver does not depend on it: a different form gives no line.

The driver never sends `acceptWithExecpolicyAmendment` (design-m3 section 5.3). The app keeps the rule itself.

### 7.3 Windows (D12)

A Codex command on Windows has a PowerShell or `cmd` wrapper. These have another grammar, and the module reads only the common part of zsh, bash and dash. A Windows path is not in `WRAPPER_SHELLS`. So each such request gets only the exact rule. No test ran on Windows (`docs/windows.md`, "Not verified on Windows").

### 7.4 Other tools (D13)

A file edit (`Write`, `Edit` of Claude Code), a file change of Codex and each other tool have no line. They keep the exact rule.

## 8. The data model (D15)

The migration `always_allow_prefix` adds three columns to `approvals`:

| Column | Type | Meaning |
| --- | --- | --- |
| `shell_line` | `TEXT` | The line of the driver, or `NULL`. The view computes the choices from it. |
| `unsandboxed` | `INTEGER NOT NULL DEFAULT 0` | The command runs with no sandbox after Allow. |
| `rule_starts` | `TEXT` | `NULL`: an exact rule. Else a JSON list of starts, each a list of words: a prefix rule. |

Each row of `v0.1.0` has `NULL` in `rule_starts`, so it stays an exact rule with no change. The migration changes no row. A chain choice is one rule row with several starts: Remove in the Edit dialog removes all of them, because the user chose them with one click.

The types (`model/approvals.rs`): `RuleKind` (`exact`, `prefix`), `RuleChoice {id, kind, starts, proposal}`, `NewRule` (`Exact`, `Prefix(starts)`), `ApprovalAnswer::AlwaysAllow { choice }`, `ApprovalView.choices` and `.unsandboxed`, `ApprovalRuleView.kind`, `.starts` and `.unsandboxed`, `ApprovalRule.starts`. The store writes the rule with `answer_approval(id, state, Option<&NewRule>, reason)`. A prefix rule with no start, or with an empty start, is refused.

## 9. The supervisor (D9, D16)

- A request of the moderator gets `Deny` at once, before each rule (no change, `docs/design-m5.md`, section 10.1). No prefix rule applies to it.
- Else the machine looks for an exact rule with the key of the request, then for prefix rules that allow each command of the line (section 5.2). A match answers `Allow` with no tray row and logs the rule, as before.
- Else it opens a tray row with `shell_line` and `unsandboxed`.
- An answer `always_allow` with an ID that the core did not offer returns `NotOffered`. The request stays open. Else the rule goes to the store with the answer, and the actor reads the rules again (no change of design-m3 section 7.2).
- Full auto has no requests, so it does not change.

## 10. Tests

- `shell_line/tests.rs`: a table of lines and their commands or their `Unsure`, the words after the quotes, the match of a rule only at its places, the choices and their order, a refused ID, and a property test with its own model of the generated lines (an independent oracle): a generated line splits into its commands, a rule allows a line only when each command has a rule, and an added command (also `$(…)`, a backtick, a subshell, an assignment) needs its own rule.
- `drivers/claude/permissions.rs`: the line only with the known members.
- `drivers/codex/protocol.rs`: the script of each recorded command request, and no script for each other form: a bare shell name, a shell of another folder, and a request with a member that the driver does not know (in the full value and in the pruned parse).
- `tests/shell_line_shells.rs`: the differential test. It runs each line that the splitter accepts in each shell that the machine has (`/bin/zsh -f`, `/bin/bash --noprofile --norc`, a second bash, `/bin/sh`, dash), in a new temporary folder for each run, with a time limit for each process. The `PATH` holds only stubs that write their name and arguments to a log. The environment holds only `PATH`, `HOME`, the log folder and three variables with hostile values, which run the stub `inj` when a shell reads them as code. For each run: each program that the shell ran must be the start of a command of the split; each name that the shell did not find ("command not found", exit status 127) must be a first word of the split (the standard error is a socket that keeps each write as one record, `SOCK_SEQPACKET` on Linux and `SOCK_DGRAM` on macOS, so that the message of one process does not mix with the text of another process of the same line; a run ends only when no process holds that socket, so the late message of a process in the background is not lost, and the socket has buffers large enough for each write of a run, which the test checks; issue #549); the line must write no file; and the shell, and each process of the line that holds the standard error, must end before the time limit: a process that keeps the standard error open makes the line fail at the time limit. A stub in the background that moves both its standard output and its standard error holds neither, so the run can end before the stub writes its log: only the wait of one second after all runs covers such a stub. A stub must run in each shell, and at least 5 % of the generated lines must be accepted (about 9 % with the fixed seed). The lines are the accepted lines of the table, and 8000 lines from a fixed seed (printed; `SHELL_LINE_DIFF_SEED` and `SHELL_LINE_DIFF_LINES` change it). The generator makes the forms of the reviews: digits next to redirections, continuations at each place, `$` forms, `!`, `{}`, a first word with `-`, reserved words, `=` forms, file writes; a second test fails when it no longer makes one of them. A shell that is not installed is skipped. A third test requires zsh, bash, sh and dash on macOS and Linux, so a CI run that passes ran each of them; CI installs zsh on Linux. A fourth test runs a line whose message comes after the end of the shell (`(slow; zz) >/dev/null &`) 800 times in each shell, and each run must read the message. On Windows the tests do nothing.
- `supervisor/machine/approval.rs`: a prefix rule allows each command with its start; a chain needs a rule for each command; the tool and the line must match; each offered choice gives its rule; a choice that was not offered is refused and the request stays open; the moderator gets no rule.
- `tests/supervisor_approvals.rs` (the real core with a `FakeDriver`): Always allow on one `git commit` allows the next `git commit` with another message with no request, in the shape of each driver, and a chain with `git push` then asks; a choice that was not offered gets `invalid`.
- `store/hub.rs`: a rule row of the earlier shape stays exact after the migration. `store/approvals.rs`: a prefix rule keeps its starts.
- The tray and the Edit dialog: the choices in their order with their words, the ID in the answer, the warning of a command with no sandbox, the kind and the words of each rule.

No test runs a real CLI. No live test is added.

## 11. The UI

- **The tray** (`ApprovalsTray.tsx`) shows one button for each choice, in the order of the core, under the legend "Always allow for <agent>". The proposal comes first and has a strong border; when there are several choices, its accessible name ends with "(proposed)". A long start wraps in its button at any place, so that each word shows. Each button shows the exact words before the click: "Always allow each `git commit` command", "Always allow each `git` command", "Always allow this exact input". The hint under them says what a prefix rule allows, and that a rule for a command allows everything that this command can do. For a command with only the exact rule, it says that the app cannot read the command with certainty. A prefix choice of a request with `unsandboxed` shows the warning. Always allow keeps no key; the keys A, D and the arrows do not change. No inline style (strict content security policy); the colours come from the variables of light and dark mode.
- **The Edit dialog** (`RulesList.tsx`) shows the kind and the words of each rule ("Exact input only", "Each command that starts with: git commit"), the warning of a rule with no sandbox, and Remove.
- **The phone** (`docs/design-phone.md`, section 16.2) uses the same data.

## 12. Limits

- **A rule allows the whole command.** A rule for a command allows everything that this command can do, also when the command runs other programs or reads its arguments as code. Examples: a rule for `sh`, `bash`, `eval`, `env`, `sudo`, `xargs` or `find` allows each script or program that the command runs. In bash and zsh, builtins such as `printf -v`, `printf %d`, `read`, `declare`, `typeset`, `local`, `export` and `test` read the subscript of an array name as arithmetic, and arithmetic can run a command substitution. The module refuses the text of a substitution in the line and in the text of each word (D4), so such a line asks. That closes only the forms that the line holds. A command can still make such a text itself when it runs, or get it from the value of a variable (`"$NAME"`), and a rule for such a builtin allows that too. A pattern in an argument (`a*`) also expands to the names of files, and a file name can hold such a text. The app does not judge the words (owner decision 2: "leave it up to the user to use their best judgement"). The tray says this in one sentence, with no examples.
- **The shell of the user.** An alias, a function, a global alias of zsh (`alias -g`, which can change a word in each place of the line), a shell option (for example `GLOB_SUBST`) or a `PATH` in the files of the shell of the user can change what a word runs. Claude Code takes a snapshot of the shell of the user, and Codex runs a login shell (`-lc`). A rule for `git` allows the `git` of that shell. The app cannot see this, and it is the same for the exact rule of `v0.1.0`.
- **The arguments.** A prefix rule allows each argument after its words, by owner decision 1: `git commit --amend`, `git commit -a`, and a hook of the repository that `git commit` runs. The tray says that the rule does not check the files that a command runs (#361).
- **A command can change a later command of the same line.** A command such as `alias`, `hash` or `export PATH=…` can change what a later command of the same line runs. A rule for that command allows this.
- **An input redirection.** `< file` reads a file. In bash, `< /dev/tcp/host/port` opens a network connection, and an agent with a rule for the command can do this.
- **A running command of Codex.** Codex can send input to a command that runs (`write_stdin`). The rule decides the start of the command, not the input that it reads later.
- **Characters that are not ASCII.** Each line with such a character asks, also a commit message in another language. A shell in a locale with a multibyte code other than UTF-8 can read a byte after such a character as a part of it, so the module cannot know the words.
- **The form of Codex.** The script comes from one form of the Codex protocol, with one of six shell paths (section 7.2). Another form asks.
- **The shells of the test.** The differential test runs the shells of the CI machines and of the machine of the developer. A shell version that no machine has is not tested.

## 13. PRD and design changes

- PRD 4, F6: the choices, the match of a prefix rule, and the cases that ask. The sentence "A wider match … is after v1" is replaced.
- PRD 6.4: a prefix rule does not change a preset, and does not apply to the moderator.
- PRD 11.7: the actions name the choices of the core.
- PRD 12: a rule never allows more than its words.
- PRD, the notes of the data model: a rule row can have `rule_starts`, `shell_line` and `unsandboxed`.
- `docs/design-m3.md`, decision 5: (a) stays for each tool; #499 adds (b) for shell lines with this design.
- `docs/design-m4.md`, section 1: the wider rule is in `v0.2.0` (#499).
- `docs/design-phone.md`, section 16.2: the types are the types of section 8.

## 14. Open points for the owner

1. **The folder.** A prefix rule matches in each folder of the agent (D14). The alternative is a rule for one folder; it would ask again in each worktree of a new room. This design proposes each folder.
2. **One row for a chain.** A chain choice is one rule with several starts (D15). The alternative is one rule for each start, so that the user can remove one start. This design proposes one row: the user chose it with one click.
3. **An assignment before a command** (`FOO=1 make`) asks (D4 and section 3.2). A common case is `RUST_LOG=debug cargo test`. This design keeps it: the assignment can change what the command does, and owner decision 3 asks for the words of the rule to mean all of it.
4. **Characters that are not ASCII** ask in each place (section 3.2, item 1), also in a quoted commit message. The alternative is to accept them in single quotes only. This design proposes to ask: a shell in a locale with another multibyte code can read a quote byte as a part of a character.
