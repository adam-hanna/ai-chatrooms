//! Tests of the split of a shell line (#499; `docs/design-always-allow.md`,
//! section 10).

use proptest::prelude::*;

use super::*;

/// The expected result of one line.
enum Want {
    /// Certain: the start of each command, in order.
    Starts(&'static [&'static [&'static str]]),
    /// Not certain, for this reason.
    Asks(Unsure),
}

use Want::{Asks, Starts};

fn starts_of(line: &str) -> Result<Vec<Vec<String>>, Unsure> {
    split(line).map(|commands| commands.iter().map(Command::start).collect())
}

fn owned(starts: &[&[&str]]) -> Vec<Vec<String>> {
    starts
        .iter()
        .map(|start| start.iter().map(|word| (*word).to_owned()).collect())
        .collect()
}

/// Each point of "The rule must mean what it says" of #499, with many
/// forms of lines.
#[test]
fn each_line_gives_its_commands_or_asks() {
    let long_arg = "x".repeat(MAX_LINE_BYTES);
    let long_line = format!("git commit -m {long_arg}");
    let many = vec!["ls"; MAX_COMMANDS + 1].join(" ; ");
    let most = vec!["ls"; MAX_COMMANDS].join(" ; ");
    const LS: &[&str] = &["ls"];
    let most_starts: &'static [&'static [&'static str]] =
        Box::leak(vec![LS; MAX_COMMANDS].into_boxed_slice());
    let long_first = format!("/{} x", "a".repeat(MAX_FIRST_WORD_BYTES));
    let most_first = format!("/{} x", "a".repeat(MAX_FIRST_WORD_BYTES - 1));
    let most_first_word: &'static str =
        Box::leak(format!("/{}", "a".repeat(MAX_FIRST_WORD_BYTES - 1)).into_boxed_str());
    let most_first_starts: &'static [&'static [&'static str]] = Box::leak(
        vec![Box::leak(vec![most_first_word, "x"].into_boxed_slice()) as &[&str]]
            .into_boxed_slice(),
    );
    let cases: Vec<(&str, Want)> = vec![
        // One command, and the start of a command.
        (
            "git commit -m \"foo commit\"",
            Starts(&[&["git", "commit"]]),
        ),
        ("git status", Starts(&[&["git", "status"]])),
        ("ls -la", Starts(&[&["ls"]])),
        ("ls", Starts(&[&["ls"]])),
        ("   git   status   ", Starts(&[&["git", "status"]])),
        ("\n\ngit status\n\n", Starts(&[&["git", "status"]])),
        ("git cherry-pick abc", Starts(&[&["git", "cherry-pick"]])),
        ("docker compose up -d", Starts(&[&["docker", "compose"]])),
        ("npm run build", Starts(&[&["npm", "run"]])),
        ("cargo test_all", Starts(&[&["cargo", "test_all"]])),
        // The second word is not plain: an option, a path, a number, a
        // quoted string, a variable, a pattern, a non-ASCII word.
        ("git -C x commit", Starts(&[&["git"]])),
        ("python3 manage.py test", Starts(&[&["python3"]])),
        ("cat ./notes", Starts(&[&["cat"]])),
        ("sleep 10", Starts(&[&["sleep"]])),
        ("git 2fa", Starts(&[&["git"]])),
        ("git 'commit' -m x", Starts(&[&["git"]])),
        ("git \"commit\"", Starts(&[&["git"]])),
        ("git co\\mmit", Starts(&[&["git"]])),
        ("git \"$SUB\"", Starts(&[&["git"]])),
        ("git commit*", Starts(&[&["git"]])),
        ("git cömmit", Asks(Unsure::NotAscii)),
        ("git commit.x", Starts(&[&["git"]])),
        // The words are equal or not: case, a path, trailing characters.
        (
            "/usr/bin/git commit",
            Starts(&[&["/usr/bin/git", "commit"]]),
        ),
        ("Git commit", Starts(&[&["Git", "commit"]])),
        ("git commitx", Starts(&[&["git", "commitx"]])),
        ("./script.sh run", Asks(Unsure::RelativePath)),
        ("bin/tool run", Asks(Unsure::RelativePath)),
        ("ls && ../x", Asks(Unsure::RelativePath)),
        // Quotes and escapes that hide an operator: one command.
        (
            "git commit -m \"a && rm -rf x\"",
            Starts(&[&["git", "commit"]]),
        ),
        ("git commit -m 'a; rm -rf x'", Starts(&[&["git", "commit"]])),
        ("git commit -m a\\&\\&rm", Starts(&[&["git", "commit"]])),
        ("git commit -m 'a | sh'", Starts(&[&["git", "commit"]])),
        (
            "git commit -m \"line one\nline two; rm x\"",
            Starts(&[&["git", "commit"]]),
        ),
        (
            "git commit -m 'a\n rm -rf x'",
            Starts(&[&["git", "commit"]]),
        ),
        (
            "git commit -m \"say \\\"hi\\\" && go\"",
            Starts(&[&["git", "commit"]]),
        ),
        ("git commit -m \"$MSG\"", Starts(&[&["git", "commit"]])),
        ("git commit -m \"${MSG}\"", Starts(&[&["git", "commit"]])),
        (
            "git commit -m \"日本語のメッセージ\"",
            Asks(Unsure::NotAscii),
        ),
        ("git commit -m \"\u{202e}txt\"", Asks(Unsure::NotAscii)),
        ("echo a#b", Asks(Unsure::Comment)),
        ("echo 'a#b'", Starts(&[&["echo"]])),
        // Operators outside quotes: more than one command.
        (
            "git commit -m a&&rm -rf x",
            Starts(&[&["git", "commit"], &["rm"]]),
        ),
        (
            "git add . && git commit -m x",
            Starts(&[&["git", "add"], &["git", "commit"]]),
        ),
        ("a || b", Starts(&[&["a"], &["b"]])),
        ("a | b", Starts(&[&["a"], &["b"]])),
        ("a |& b", Asks(Unsure::Operator)),
        ("a;b", Starts(&[&["a"], &["b"]])),
        ("a ; b ;", Starts(&[&["a"], &["b"]])),
        ("a & b", Starts(&[&["a"], &["b"]])),
        ("sleep 5 &", Starts(&[&["sleep"]])),
        ("a\nb", Starts(&[&["a"], &["b"]])),
        (
            "git status &&\n  git diff",
            Starts(&[&["git", "status"], &["git", "diff"]]),
        ),
        (
            "ls | grep x | wc -l",
            Starts(&[&["ls"], &["grep", "x"], &["wc"]]),
        ),
        // A line continuation joins the words.
        ("git commit \\\n  -m x", Starts(&[&["git", "commit"]])),
        (
            "git status && \\\n  git diff",
            Starts(&[&["git", "status"], &["git", "diff"]]),
        ),
        ("git commit\t\\\n-m x", Starts(&[&["git", "commit"]])),
        // A line continuation in any other place asks: it could join two
        // parts that one shell keeps apart (N1 of the second review of PR
        // #514). One line for each edge of a word or an operator.
        ("git com\\\nmit -m x", Asks(Unsure::Continuation)),
        ("\\\ngit status", Asks(Unsure::Continuation)),
        ("git status \\\n", Asks(Unsure::Continuation)),
        ("git status\\\n", Asks(Unsure::Continuation)),
        ("git status \\\n\\\n -s", Asks(Unsure::Continuation)),
        ("git status \\\\\\\n -s", Asks(Unsure::Continuation)),
        ("git status\\ \\\n -s", Asks(Unsure::Continuation)),
        ("aa &\\\n& bb", Asks(Unsure::Continuation)),
        ("aa |\\\n| bb", Asks(Unsure::Continuation)),
        ("aa |\\\n bb", Asks(Unsure::Continuation)),
        ("aa\\\n; bb", Asks(Unsure::Continuation)),
        ("aa 2>\\\n&1", Asks(Unsure::Continuation)),
        ("aa 2>&\\\n1", Asks(Unsure::Continuation)),
        ("aa >/dev/\\\nnull", Asks(Unsure::Continuation)),
        ("aa >\\\n/dev/null", Asks(Unsure::Continuation)),
        ("aa 'x'\\\ny", Asks(Unsure::Continuation)),
        ("aa \"x\"\\\ny", Asks(Unsure::Continuation)),
        // The twelve lines of N1: a descriptor digit, a continuation, then
        // `<` or `>`.
        ("0\\\n<in aa bb", Asks(Unsure::Continuation)),
        ("1\\\n>&2 aa bb", Asks(Unsure::Continuation)),
        ("2\\\n>&1 aa bb", Asks(Unsure::Continuation)),
        ("2\\\n>/dev/null aa bb", Asks(Unsure::Continuation)),
        ("2\\\n>>/dev/null aa bb", Asks(Unsure::Continuation)),
        ("9\\\n>/dev/null aa bb", Asks(Unsure::Continuation)),
        ("aa 0\\\n<in bb y", Asks(Unsure::Continuation)),
        ("aa 1\\\n>&2 bb y", Asks(Unsure::Continuation)),
        ("aa 2\\\n>&1 bb y", Asks(Unsure::Continuation)),
        ("aa 2\\\n>/dev/null bb y", Asks(Unsure::Continuation)),
        ("aa 2\\\n>>/dev/null bb y", Asks(Unsure::Continuation)),
        ("aa 9\\\n>/dev/null bb y", Asks(Unsure::Continuation)),
        // After a blank, a continuation before a redirection is certain.
        ("aa \\\n2>/dev/null bb", Starts(&[&["aa", "bb"]])),
        // Redirections that write no file, and inputs.
        ("cargo test 2>&1", Starts(&[&["cargo", "test"]])),
        ("cargo test > /dev/null 2>&1", Starts(&[&["cargo", "test"]])),
        ("cargo test &>/dev/null", Asks(Unsure::Operator)),
        ("cargo test >>/dev/null", Starts(&[&["cargo", "test"]])),
        (
            "cargo test 2>/dev/null | tail -n 5",
            Starts(&[&["cargo", "test"], &["tail"]]),
        ),
        ("2>/dev/null cargo test", Starts(&[&["cargo", "test"]])),
        ("cat < input.txt", Starts(&[&["cat"]])),
        ("sort <&0 >&2", Starts(&[&["sort"]])),
        ("exec 3>&-", Starts(&[&["exec"]])),
        // Wrapper programs: the words are what they are (no list).
        ("sudo git commit -m x", Starts(&[&["sudo", "git"]])),
        ("env FOO=bar git commit", Starts(&[&["env"]])),
        ("command git commit", Starts(&[&["command", "git"]])),
        ("xargs rm", Starts(&[&["xargs", "rm"]])),
        ("sh -c \"rm -rf x\"", Starts(&[&["sh"]])),
        ("bash -c 'echo hi'", Starts(&[&["bash"]])),
        ("nohup git fetch", Starts(&[&["nohup", "git"]])),
        // The most commands.
        (most.as_str(), Starts(most_starts)),
        // Not certain: empty lines.
        ("", Asks(Unsure::Empty)),
        ("   ", Asks(Unsure::Empty)),
        ("\n\n", Asks(Unsure::Empty)),
        // Substitutions.
        ("git commit -m \"$(rm -rf x)\"", Asks(Unsure::Substitution)),
        ("git commit -m $(rm)", Asks(Unsure::Substitution)),
        ("git commit -m `rm -rf x`", Asks(Unsure::Substitution)),
        ("git commit -m \"`rm`\"", Asks(Unsure::Substitution)),
        ("diff <(ls a) <(ls b)", Asks(Unsure::Substitution)),
        ("ls | tee >(rm x)", Asks(Unsure::Substitution)),
        ("cat <(ls)", Asks(Unsure::Substitution)),
        ("echo $((1 + 2))", Asks(Unsure::Substitution)),
        ("echo $[1 + 2]", Asks(Unsure::Substitution)),
        // Parameters of other forms.
        ("echo ${x:-$(rm)}", Asks(Unsure::Substitution)),
        ("echo ${!x}", Asks(Unsure::Parameter)),
        ("echo ${(e)x}", Asks(Unsure::Parameter)),
        ("echo ${x", Asks(Unsure::Parameter)),
        ("echo $'\\x41'", Asks(Unsure::Parameter)),
        ("$'\\x67it' commit", Asks(Unsure::Parameter)),
        ("echo $\"text\"", Asks(Unsure::Parameter)),
        // A variable or a pattern in the place of the first word.
        ("$CMD commit", Asks(Unsure::Parameter)),
        ("${CMD} commit", Asks(Unsure::Parameter)),
        ("\"$CMD\" commit", Asks(Unsure::FirstWord)),
        ("* x", Asks(Unsure::FirstWord)),
        ("g?t status", Asks(Unsure::FirstWord)),
        ("~/bin/tool run", Asks(Unsure::FirstWord)),
        ("=git status", Asks(Unsure::FirstWord)),
        ("'' status", Asks(Unsure::FirstWord)),
        ("g{i,}t status", Asks(Unsure::Character)),
        ("gіt commit", Asks(Unsure::NotAscii)),
        ("git\u{a0}commit", Asks(Unsure::NotAscii)),
        ("ls && \"$X\"", Asks(Unsure::FirstWord)),
        // An assignment before the command.
        ("FOO=bar git commit", Asks(Unsure::Assignment)),
        ("GIT_EDITOR='rm -rf x' git commit", Asks(Unsure::Assignment)),
        ("A+=1 git status", Asks(Unsure::Assignment)),
        ("FOO=bar", Asks(Unsure::Assignment)),
        ("git status; PATH=. git status", Asks(Unsure::Assignment)),
        // Here-documents and here-strings.
        ("cat <<EOF\nrm -rf x\nEOF", Asks(Unsure::HereDocument)),
        ("cat <<-EOF\nx\nEOF", Asks(Unsure::HereDocument)),
        ("cat <<< \"x\"", Asks(Unsure::HereDocument)),
        // Subshells, groups, functions and reserved words.
        ("(rm -rf x)", Asks(Unsure::Subshell)),
        ("git status && (rm x)", Asks(Unsure::Subshell)),
        ("f() { rm x; }; f", Asks(Unsure::Subshell)),
        ("{ rm x; }", Asks(Unsure::Character)),
        ("if true; then rm x; fi", Asks(Unsure::Keyword)),
        ("for f in a; do rm $f; done", Asks(Unsure::Keyword)),
        ("! git status", Asks(Unsure::Character)),
        ("[[ -f x ]]", Asks(Unsure::Keyword)),
        ("time git commit", Asks(Unsure::Keyword)),
        ("function f { rm x; }", Asks(Unsure::Character)),
        ("function f", Asks(Unsure::Keyword)),
        ("ls; while true; do rm x; done", Asks(Unsure::Keyword)),
        // Comments.
        ("# a comment", Asks(Unsure::Comment)),
        ("git status # && rm -rf x", Asks(Unsure::Comment)),
        ("git status ;# x", Asks(Unsure::Comment)),
        // A redirection to a file: the words do not show the write.
        ("echo x > out.txt", Asks(Unsure::WritesFile)),
        ("echo x>out.txt", Asks(Unsure::Redirection)),
        ("echo x >> log", Asks(Unsure::WritesFile)),
        ("echo x >| log", Asks(Unsure::Redirection)),
        ("cargo test 2> err.log", Asks(Unsure::WritesFile)),
        ("cargo test &> log", Asks(Unsure::Operator)),
        ("cargo test &>> log", Asks(Unsure::Operator)),
        ("cargo test >& log", Asks(Unsure::Redirection)),
        ("cat <> file", Asks(Unsure::Redirection)),
        ("echo x > \"$F\"", Asks(Unsure::WritesFile)),
        ("echo x > /dev/null2", Asks(Unsure::WritesFile)),
        ("echo x >! log", Asks(Unsure::Redirection)),
        ("git status 2>&1x", Asks(Unsure::Redirection)),
        ("> out.txt git status", Asks(Unsure::WritesFile)),
        // Quotes that do not close, and other syntax.
        ("git commit -m \"unclosed", Asks(Unsure::Unclosed)),
        ("git commit -m 'unclosed", Asks(Unsure::Unclosed)),
        ("git commit \\", Asks(Unsure::Syntax)),
        ("&& git status", Asks(Unsure::Syntax)),
        ("git status &&", Asks(Unsure::Syntax)),
        ("git status |", Asks(Unsure::Syntax)),
        ("git status ||\n", Asks(Unsure::Syntax)),
        ("a ;; b", Asks(Unsure::Operator)),
        ("a & | b", Asks(Unsure::Syntax)),
        ("a &| b", Asks(Unsure::Operator)),
        (";", Asks(Unsure::Syntax)),
        ("> /dev/null", Asks(Unsure::Syntax)),
        ("git status >", Asks(Unsure::Syntax)),
        ("git status <&x", Asks(Unsure::Redirection)),
        ("a | | b", Asks(Unsure::Syntax)),
        // Control characters.
        ("git status\r", Asks(Unsure::Control)),
        ("git status\r\ngit diff", Asks(Unsure::Control)),
        ("git\u{0}status", Asks(Unsure::Control)),
        ("git status \u{1b}[31m", Asks(Unsure::Control)),
        ("git status \u{85}", Asks(Unsure::Control)),
        ("git commit -m 'a\u{7}b'", Asks(Unsure::Control)),
        // Operators with no spaces (P2-3 of the review of PR #514).
        ("a|b", Starts(&[&["a"], &["b"]])),
        ("a||b", Starts(&[&["a"], &["b"]])),
        ("a&&b", Starts(&[&["a"], &["b"]])),
        ("a&b", Starts(&[&["a"], &["b"]])),
        ("git commit -m x|sh", Starts(&[&["git", "commit"], &["sh"]])),
        ("a|&b", Asks(Unsure::Operator)),
        ("a;&b", Asks(Unsure::Operator)),
        ("a;|b", Asks(Unsure::Operator)),
        ("a &! b", Asks(Unsure::Operator)),
        // The lines of the review of PR #514 that a shell reads in another
        // way: each gets only the exact rule.
        ("true <0-9>&- echo x", Asks(Unsure::Redirection)),
        ("true x<->&- echo", Asks(Unsure::Redirection)),
        ("true <1-3>&- echo", Asks(Unsure::Redirection)),
        ("<1-2>/dev/null true", Asks(Unsure::Redirection)),
        ("true 10>/dev/null echo", Asks(Unsure::Redirection)),
        ("10>/dev/null true", Asks(Unsure::Redirection)),
        ("true &>/dev/null echo x", Asks(Unsure::Operator)),
        ("true &>>/dev/null echo x", Asks(Unsure::Operator)),
        ("echo x >/dev/null; echo $~_", Asks(Unsure::Parameter)),
        ("echo x; echo $HOME[_]", Asks(Unsure::Parameter)),
        ("echo x; echo \"$HOME[_]\"", Asks(Unsure::Parameter)),
        ("echo \"${HOME}[_]\"", Asks(Unsure::Parameter)),
        ("echo \"$HOME:h\"", Asks(Unsure::Parameter)),
        ("echo \"$_\"", Asks(Unsure::Parameter)),
        ("echo \"${_}\"", Asks(Unsure::Parameter)),
        ("echo \"$1\"", Asks(Unsure::Parameter)),
        ("echo \"$#HOME\"", Asks(Unsure::Parameter)),
        ("echo \"$+HOME\"", Asks(Unsure::Parameter)),
        ("echo \"$~HOME\"", Asks(Unsure::Parameter)),
        ("echo $\\\n~_", Asks(Unsure::Continuation)),
        ("echo $ \\\n~_", Asks(Unsure::Parameter)),
        ("echo $HOME", Asks(Unsure::Parameter)),
        ("echo $1", Asks(Unsure::Parameter)),
        // A `$` before the closing quote is a plain character.
        ("grep \"end$\" x", Starts(&[&["grep"]])),
        // The text of a substitution in any quoting (P1-1).
        ("printf -v 'a[$(rm x)]' y", Asks(Unsure::Substitution)),
        ("read 'a[`rm x`]'", Asks(Unsure::Substitution)),
        ("test 'a[$[1]]'", Asks(Unsure::Substitution)),
        ("echo '$\\\n(rm x)'", Asks(Unsure::Substitution)),
        // The text of a substitution made from two parts of one word (N2 of
        // the second review of PR #514): the text that the program gets.
        ("printf -v 'a['\\$\\('rm x)]' y", Asks(Unsure::Substitution)),
        ("printf -v 'a[$''(rm x)]' y", Asks(Unsure::Substitution)),
        ("printf -v 'a['\"$\"'(rm x)]' y", Asks(Unsure::Substitution)),
        (
            "printf -v 'a['\"\\$\"'(rm x)]' y",
            Asks(Unsure::Substitution),
        ),
        ("read 'a[''$'\\('rm x)]'", Asks(Unsure::Substitution)),
        ("test -v 'a[$''[1]]'", Asks(Unsure::Substitution)),
        ("echo \\$\\[1]", Asks(Unsure::Substitution)),
        ("echo a\"$\"\"((1))\"", Asks(Unsure::Substitution)),
        // An `=` outside quotes in a first word (N3).
        ("\"\"=aa bb", Asks(Unsure::FirstWord)),
        ("''=aa bb", Asks(Unsure::FirstWord)),
        ("=aa bb", Asks(Unsure::FirstWord)),
        ("0=x aa bb", Asks(Unsure::FirstWord)),
        ("12=x aa", Asks(Unsure::FirstWord)),
        ("0+=x aa", Asks(Unsure::FirstWord)),
        ("a.b=c aa", Asks(Unsure::FirstWord)),
        ("\\=aa bb", Starts(&[&["=aa", "bb"]])),
        ("\"=\"aa bb", Starts(&[&["=aa", "bb"]])),
        ("cat < =aa", Asks(Unsure::Redirection)),
        // Each shell runs these first words in the same way (checked in
        // zsh, bash 3.2 and 5.3, sh and dash): they stay certain.
        ("7z x", Starts(&[&["7z", "x"]])),
        ("2 x", Starts(&[&["2", "x"]])),
        ("\"\"aa x", Starts(&[&["aa", "x"]])),
        ("''aa x", Starts(&[&["aa", "x"]])),
        ("a\"\"a x", Starts(&[&["aa", "x"]])),
        // A non-ASCII byte in any place (P2-1).
        ("true \u{101}\\;echo x", Asks(Unsure::NotAscii)),
        ("echo '\u{101}'", Asks(Unsure::NotAscii)),
        // A line continuation in double quotes.
        ("echo \"a\\\nb\"", Asks(Unsure::Continuation)),
        // The first word: a zsh precommand or job, a long word.
        ("- git commit", Asks(Unsure::FirstWord)),
        ("-x a", Asks(Unsure::FirstWord)),
        ("%1", Asks(Unsure::FirstWord)),
        (long_first.as_str(), Asks(Unsure::FirstWord)),
        (most_first.as_str(), Starts(most_first_starts)),
        // A redirection that touches a word or has another target.
        ("cat x<y", Asks(Unsure::Redirection)),
        ("cat <\"x\"", Asks(Unsure::Redirection)),
        ("cat < x*", Asks(Unsure::Redirection)),
        ("cargo test 2>&1>/dev/null", Asks(Unsure::Redirection)),
        ("cargo test >& 2", Asks(Unsure::Redirection)),
        // Limits.
        (long_line.as_str(), Asks(Unsure::TooLong)),
        (many.as_str(), Asks(Unsure::TooManyCommands)),
    ];
    let mut wrong = Vec::new();
    for (line, want) in cases {
        let got = starts_of(line);
        let expected = match want {
            Starts(starts) => Ok(owned(starts)),
            Asks(reason) => Err(reason),
        };
        if got != expected {
            wrong.push(format!("{line:?}: got {got:?}, want {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn quotes_and_escapes_give_the_words_that_the_program_gets() {
    let commands = split("git commit -m \"a && rm -rf x\" --author='A B' x\\ y").unwrap();
    assert_eq!(commands.len(), 1);
    let texts: Vec<&str> = commands[0].words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "git",
            "commit",
            "-m",
            "a && rm -rf x",
            "--author=A B",
            "x y"
        ]
    );
    // An `=` outside quotes makes a word not literal (`--author=…`).
    let literal: Vec<bool> = commands[0].words.iter().map(|word| word.literal).collect();
    assert_eq!(literal, [true, true, true, true, false, true]);
    // A variable is not literal, also in double quotes.
    let commands = split("git commit -m \"$MSG\" *.txt").unwrap();
    assert!(!commands[0].words[3].literal);
    assert!(!commands[0].words[4].literal);
    // The redirections are counted, not words.
    let commands = split("cargo test 2>&1 >/dev/null").unwrap();
    assert_eq!(commands[0].words.len(), 2);
    assert_eq!(commands[0].redirects, 2);
}

/// Point 3 of #499: an option between the first and the second word gives
/// another start, so the rule does not match.
#[test]
fn a_rule_matches_only_its_words_at_their_place() {
    let rule = |words: &[&str]| vec![words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>()];
    let git_commit = rule(&["git", "commit"]);
    let git = rule(&["git"]);
    for (line, by_git_commit, by_git) in [
        ("git commit -m one", true, true),
        ("git commit -m 'another message'", true, true),
        ("git commit", true, true),
        ("git 'commit' -m x", true, true),
        ("git -C x commit -m y", false, true),
        ("git commitx", false, true),
        ("git status", false, true),
        ("/usr/bin/git commit", false, false),
        ("Git commit", false, false),
        ("gitx commit", false, false),
        ("git", false, true),
        ("git \"$X\" commit", false, true),
        ("git commit && rm -rf x", false, false),
        ("git commit | sh", false, false),
        ("git commit -m \"$(rm x)\"", false, false),
        ("git commit > out", false, false),
        ("FOO=1 git commit", false, false),
        ("git commit && git commit -m 2", true, true),
        ("git commit\ngit status", false, true),
    ] {
        assert_eq!(allowed_by(line, &git_commit), by_git_commit, "{line:?}");
        assert_eq!(allowed_by(line, &git), by_git, "{line:?}");
    }
    // A chain needs a rule for each command.
    let both = [rule(&["git", "add"]), rule(&["git", "commit"])].concat();
    assert!(allowed_by("git add x && git commit -m y", &both));
    assert!(!allowed_by("git add x && git push", &both));
    // An empty rule matches nothing.
    assert!(!allowed_by("git commit", &[Vec::new()]));
    assert!(!allowed_by("git commit", &[]));
}

#[test]
fn the_choices_come_in_order_with_the_proposal_first() {
    let ids = |line: Option<&str>| -> Vec<String> {
        choices(line).into_iter().map(|choice| choice.id).collect()
    };
    let choices_of = choices(Some("git commit -m \"foo commit\""));
    assert_eq!(
        ids(Some("git commit -m x")),
        [CHOICE_FIRST_WORDS, CHOICE_FIRST_WORD, CHOICE_EXACT]
    );
    assert_eq!(choices_of[0].starts, owned(&[&["git", "commit"]]));
    assert_eq!(choices_of[0].kind, RuleKind::Prefix);
    assert_eq!(choices_of[1].starts, owned(&[&["git"]]));
    assert_eq!(choices_of[2].kind, RuleKind::Exact);
    assert!(choices_of[2].starts.is_empty());
    let proposals: Vec<bool> = choices_of.iter().map(|choice| choice.proposal).collect();
    assert_eq!(proposals, [true, false, false]);
    // One word: no second wide choice.
    assert_eq!(ids(Some("ls -la")), [CHOICE_FIRST_WORDS, CHOICE_EXACT]);
    // No line, or a line that is not certain: only the exact rule, which
    // is then the proposal.
    for line in [
        None,
        Some("git commit -m \"$(x)\""),
        Some("FOO=1 ls"),
        Some(""),
    ] {
        let only = choices(line);
        assert_eq!(only.len(), 1, "{line:?}");
        assert_eq!(only[0].id, CHOICE_EXACT);
        assert!(only[0].proposal);
    }
    // A chain: a start for each command, with no repeat and no start that
    // a shorter one covers.
    let chain = choices(Some(
        "git -C x status && git commit -m y && git commit -m z",
    ));
    assert_eq!(chain[0].starts, owned(&[&["git"]]));
    assert_eq!(chain.len(), 2);
    let chain = choices(Some("git status && cargo test 2>&1 | tail -n 3"));
    assert_eq!(
        chain[0].starts,
        owned(&[&["git", "status"], &["cargo", "test"], &["tail"]])
    );
    assert_eq!(chain[1].starts, owned(&[&["git"], &["cargo"], &["tail"]]));
}

#[test]
fn only_an_offered_choice_gives_a_rule() {
    let line = Some("git commit -m x");
    assert_eq!(
        rule_of_choice(line, CHOICE_FIRST_WORDS),
        Some(NewRule::Prefix(owned(&[&["git", "commit"]])))
    );
    assert_eq!(
        rule_of_choice(line, CHOICE_FIRST_WORD),
        Some(NewRule::Prefix(owned(&[&["git"]])))
    );
    assert_eq!(rule_of_choice(line, CHOICE_EXACT), Some(NewRule::Exact));
    for id in ["", "other", "first-words ", "EXACT", "git commit"] {
        assert_eq!(rule_of_choice(line, id), None, "{id:?}");
    }
    // A choice that this line does not offer.
    assert_eq!(rule_of_choice(Some("ls -la"), CHOICE_FIRST_WORD), None);
    assert_eq!(rule_of_choice(None, CHOICE_FIRST_WORDS), None);
    assert_eq!(rule_of_choice(Some("$(x)"), CHOICE_FIRST_WORDS), None);
}

#[test]
fn each_offered_wide_rule_allows_its_own_line() {
    for line in [
        "git commit -m x",
        "git add . && git commit -m y",
        "ls -la | grep x",
        "cargo test 2>&1",
        "sudo git push",
    ] {
        for choice in choices(Some(line)) {
            if choice.kind == RuleKind::Prefix {
                assert!(allowed_by(line, &choice.starts), "{line:?} {}", choice.id);
            }
        }
    }
}

#[test]
fn debug_holds_no_word() {
    let commands = split("git commit -m secret-text").unwrap();
    let text = format!("{commands:?}");
    assert!(!text.contains("secret") && !text.contains("git"), "{text}");
}

// The property test: lines made from known commands. The oracle is the
// list of the commands that made the line, not the splitter.

/// The words of a generated command: a program, then arguments.
fn program() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "git",
        "ls",
        "cargo",
        "rm",
        "sh",
        "npm",
        "/usr/bin/git",
        "Git",
        "x-y",
    ])
    .prop_map(str::to_owned)
}

fn argument() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(vec![
            "commit",
            "status",
            "push",
            "-m",
            "-C",
            "--all",
            "x",
            "a b",
            "a && rm -rf x",
            "a;rm",
            "a | sh",
            "a\nrm x",
            "it's",
            "\"q\"",
            "back\\slash",
            "#c",
            "*",
            ">out",
            "&",
            "",
            "~",
            "=x",
            "a=b",
        ])
        .prop_map(str::to_owned),
        // The text of a substitution makes each line ask, in any quoting
        // (section 4), so the generated words do not hold one.
        "[ -~]{0,8}".prop_filter("no substitution text", |text| {
            !text.contains('`') && !text.contains("$(") && !text.contains("$[")
        }),
    ]
}

/// How a word is written in the line.
#[derive(Debug, Clone, Copy)]
enum Style {
    Plain,
    Single,
    Double,
    Backslash,
}

fn style() -> impl Strategy<Value = Style> {
    prop_oneof![
        Just(Style::Plain),
        Just(Style::Single),
        Just(Style::Double),
        Just(Style::Backslash)
    ]
}

/// The word `text` written in the line, so that the shell gives exactly
/// `text`. A plain style that would change the text falls back to single
/// quotes.
fn render(text: &str, style: Style) -> String {
    let safe = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./,:@%+".contains(c))
        && !text.contains('=');
    let single = || format!("'{}'", text.replace('\'', "'\\''"));
    match style {
        Style::Plain if safe => text.to_owned(),
        Style::Plain | Style::Single => single(),
        Style::Double => {
            let mut out = String::from("\"");
            for c in text.chars() {
                if matches!(c, '$' | '`' | '"' | '\\') {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
            out
        }
        Style::Backslash if text.is_empty() || text.contains('\n') => single(),
        Style::Backslash => text.chars().map(|c| format!("\\{c}")).collect(),
    }
}

fn operator() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        " ; ", " && ", " || ", " | ", " & ", "\n", ";", "&&", "|", "||",
    ])
}

fn redirect() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "",
        "",
        "",
        " 2>&1",
        " >/dev/null",
        " < in.txt",
        " 2>/dev/null",
    ])
}

type Generated = (Vec<Vec<String>>, String);

/// A line and the commands that made it.
fn generated() -> impl Strategy<Value = Generated> {
    let command = (
        program(),
        prop::collection::vec(argument(), 0..4),
        prop::collection::vec(style(), 5),
        redirect(),
    );
    prop::collection::vec((command, operator()), 1..5).prop_map(|parts| {
        let mut commands = Vec::new();
        let mut line = String::new();
        let count = parts.len();
        for (index, ((program, arguments, styles, redirect), op)) in parts.into_iter().enumerate() {
            let mut words = vec![program];
            words.extend(arguments);
            let rendered: Vec<String> = words
                .iter()
                .enumerate()
                .map(|(place, word)| render(word, styles[place % styles.len()]))
                .collect();
            line.push_str(&rendered.join(" "));
            line.push_str(redirect);
            if index + 1 < count {
                line.push_str(op);
            }
            commands.push(words);
        }
        (commands, line)
    })
}

/// The rules of a property case: starts made from the words of the
/// vocabulary, with no relation to the splitter.
fn rules() -> impl Strategy<Value = Vec<Vec<String>>> {
    prop::collection::vec(
        prop::collection::vec(
            prop::sample::select(vec![
                "git", "ls", "cargo", "rm", "sh", "commit", "status", "-m", "x", "Git",
            ])
            .prop_map(str::to_owned),
            1..3,
        ),
        0..4,
    )
}

/// The oracle: each generated command starts with the words of a rule.
fn oracle(commands: &[Vec<String>], rules: &[Vec<String>]) -> bool {
    commands.iter().all(|words| {
        rules
            .iter()
            .any(|rule| rule.len() <= words.len() && rule.iter().zip(words).all(|(a, b)| a == b))
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]

    /// The split of a generated line gives the words that made it.
    #[test]
    fn a_generated_line_splits_into_its_commands((commands, line) in generated()) {
        let split = split(&line).map_err(|reason| format!("{reason:?}"));
        prop_assert!(split.is_ok(), "{line:?}: {split:?}");
        let split = split.unwrap_or_default();
        let words: Vec<Vec<String>> = split
            .iter()
            .map(|command| command.words.iter().map(|word| word.text.clone()).collect())
            .collect();
        prop_assert_eq!(&words, &commands, "{:?}", line);
    }

    /// A prefix rule never allows a line in which a command does not start
    /// with the words of a rule; and it allows each line in which each
    /// command does.
    #[test]
    fn a_rule_allows_a_line_only_when_each_command_has_a_rule(
        (commands, line) in generated(),
        rules in rules(),
    ) {
        let allowed = allowed_by(&line, &rules);
        prop_assert_eq!(allowed, oracle(&commands, &rules), "{:?} {:?}", line, rules);
    }

    /// A hostile command after the generated line, after each operator,
    /// never passes the rules of the generated commands.
    #[test]
    fn an_added_command_needs_its_own_rule(
        (commands, line) in generated(),
        op in operator(),
        hostile in prop::sample::select(vec![
            "evil -rf x", "$(rm x)", "`rm x`", "(rm x)", "evil", "FOO=1 git status",
        ]),
    ) {
        let starts: Vec<Vec<String>> = commands.clone();
        prop_assert!(allowed_by(&line, &starts), "{:?}", line);
        let joined = format!("{line}{op}{hostile}");
        prop_assert!(!allowed_by(&joined, &starts), "{:?}", joined);
    }

    /// No line, also random text, makes the split fail in another way than
    /// an `Unsure`, and an allowed random line is one that each start allows.
    #[test]
    fn random_text_is_split_or_asks(line in "[ -~\n\t]{0,40}") {
        if let Ok(commands) = split(&line) {
            for command in &commands {
                prop_assert!(!command.words.is_empty());
                prop_assert!(command.words[0].literal);
                prop_assert!(command.starts_with(&command.start()));
            }
        }
    }
}
