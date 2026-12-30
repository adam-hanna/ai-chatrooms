//! The split of a shell line against the real shells of the machine (#499;
//! `docs/design-always-allow.md`, section 10).
//!
//! The splitter accepts only a grammar that zsh, bash and dash read in the
//! same way. This test checks that claim: it runs each line that the
//! splitter accepts in each shell that is installed, and it checks that each
//! program that the shell ran is the start of a command of the split.
//!
//! The rules of the test:
//!
//! - The only programs on the `PATH` are stubs that the test writes in a
//!   new temporary folder. A stub runs no other program: it writes its name
//!   and its arguments to a log, and it ends. The words of the lines are a
//!   fixed set with no path other than `/dev/null`, so a shell can run only
//!   a stub or a builtin. The real `claude` and `codex` never run.
//! - Each shell starts with an empty environment, with no login and no
//!   start files (`zsh -f`, `bash --noprofile --norc`), in the temporary
//!   folder, with a time limit for each process.
//! - The seed is fixed and printed. `SHELL_LINE_DIFF_SEED` and
//!   `SHELL_LINE_DIFF_LINES` change it for a long local run.
//!
//! A shell that is not installed is skipped, and the test prints which
//! shells ran. On Windows the test does nothing: a Windows line gets only
//! the exact rule (section 7.3).

#[cfg(unix)]
mod unix {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use ai_chatrooms::shell_line::{self, split};

    /// The fixed seed of CI.
    const SEED: u64 = 499;

    /// The count of generated lines in CI.
    const LINES: usize = 3000;

    /// The time limit of one shell process.
    const LIMIT: Duration = Duration::from_secs(10);

    /// The names of the stubs. A line runs in the shells only when the first
    /// word of each of its commands is a stub or one of [`BUILTINS`].
    const STUBS: &[&str] = &[
        "aa", "bb", "cc", "git", "ls", "cat", "cargo", "grep", "wc", "tail", "sort", "sudo", "env",
        "xargs", "nohup", "npm", "docker", "sh", "bash",
    ];

    /// The builtins that a line can start with.
    const BUILTINS: &[&str] = &["true", "echo", "printf", ":"];

    /// The shells to check, each with its arguments before the line.
    fn shells() -> Vec<(String, Vec<&'static str>)> {
        let candidates: &[(&str, &[&str])] = &[
            ("/bin/zsh", &["-f", "-c"]),
            ("/usr/bin/zsh", &["-f", "-c"]),
            ("/bin/bash", &["--noprofile", "--norc", "-c"]),
            ("/opt/homebrew/bin/bash", &["--noprofile", "--norc", "-c"]),
            ("/usr/local/bin/bash", &["--noprofile", "--norc", "-c"]),
            ("/bin/sh", &["-c"]),
            ("/bin/dash", &["-c"]),
            ("/usr/bin/dash", &["-c"]),
        ];
        let mut found: Vec<(String, Vec<&'static str>)> = Vec::new();
        let mut real: Vec<PathBuf> = Vec::new();
        for (path, args) in candidates {
            let Ok(target) = fs::canonicalize(path) else {
                continue;
            };
            if real.contains(&target) {
                continue;
            }
            real.push(target);
            found.push(((*path).to_owned(), args.to_vec()));
        }
        found
    }

    /// A small random source with a seed (xorshift64*).
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, count: usize) -> usize {
            (self.next() % count as u64) as usize
        }

        fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[self.below(items.len())]
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.next() % 100 < percent
        }
    }

    const FIRST: &[&str] = &["aa", "bb", "cc", "true", "echo"];
    const WORDS: &[&str] = &[
        "aa",
        "bb",
        "cc",
        "x",
        "1",
        "10",
        "-",
        "-x",
        "0-9",
        "1-2",
        "/dev/null",
        "a=b",
        "%x",
        "x,y",
        "@x",
        "x+y",
        "x:y",
        "x.y",
    ];
    const SPECIALS: &[&str] = &[
        "'", "\"", "\\", "$", "$x", "$_", "${x}", "\"$x\"", "\"${x}\"", "{", "}", "#", "=", "*",
        "?", "[", "]", "!", "^", "%", ",", ":", "@", "+", "-", "<", ">", "&", "|", ";", "\n", "\t",
        "~", "(", ")", "\\\n",
    ];
    const OPERATORS: &[&str] = &[
        " ; ", ";", " && ", "&&", " | ", "|", " || ", "||", " & ", "&", " |& ", "\n", " &| ",
        " &! ", " ;; ", ";&",
    ];
    const REDIRECTS: &[&str] = &[
        " 2>&1",
        ">/dev/null",
        " >/dev/null",
        "&>/dev/null",
        " &>/dev/null ",
        " <in",
        "<in",
        " 2>/dev/null",
        ">&2",
        " >&- ",
        " <&- ",
        "<&0",
        " <>/dev/null",
        ">|/dev/null",
        " 10>/dev/null",
        " <0-9>&- ",
        " <->",
    ];

    fn insert(text: &str, random: &mut Random, extra: &str) -> String {
        let at = random.below(text.len() + 1);
        format!("{}{extra}{}", &text[..at], &text[at..])
    }

    /// One generated line: commands from the word sets, with special
    /// characters, operators and redirections in random places.
    fn generate(random: &mut Random) -> String {
        let mut commands = Vec::new();
        for _ in 0..=random.below(3) {
            let mut words = vec![random.pick(FIRST).to_owned()];
            for _ in 0..random.below(4) {
                let mut word = random.pick(WORDS).to_owned();
                if random.chance(40) {
                    let special = random.pick(SPECIALS);
                    word = insert(&word, random, special);
                }
                words.push(word);
            }
            let mut command = words.join(" ");
            if random.chance(40) {
                let extra = if random.chance(50) {
                    random.pick(REDIRECTS)
                } else {
                    random.pick(SPECIALS)
                };
                command = insert(&command, random, extra);
            }
            commands.push(command);
        }
        let mut line = commands[0].clone();
        for command in &commands[1..] {
            line.push_str(random.pick(OPERATORS));
            line.push_str(command);
        }
        line
    }

    /// Accepted lines of the table of the unit tests, written with the
    /// names of the stubs.
    const TABLE: &[&str] = &[
        "git commit -m \"foo commit\"",
        "git status",
        "ls -la",
        "   git   status   ",
        "git -C x commit",
        "git 'commit' -m x",
        "git co\\mmit",
        "git \"$SUB\"",
        "git commit*",
        "git commit -m \"a && rm -rf x\"",
        "git commit -m 'a; rm -rf x'",
        "git commit -m a\\&\\&rm",
        "git commit -m \"line one\nline two; rm x\"",
        "git commit -m \"say \\\"hi\\\" && go\"",
        "git commit -m \"$MSG\"",
        "git commit -m \"${MSG}\"",
        "echo 'a#b'",
        "git commit -m a&&cat -rf x",
        "git add . && git commit -m x",
        "aa || bb",
        "aa | bb",
        "aa|bb",
        "aa||bb",
        "aa&&bb",
        "aa&bb",
        "git commit -m x|sh",
        "aa;bb",
        "aa ; bb ;",
        "aa & bb",
        "aa\nbb",
        "git status &&\n  git diff",
        "ls | grep x | wc -l",
        "git commit \\\n  -m x",
        "git com\\\nmit -m x",
        "\\\ngit status",
        "cargo test 2>&1",
        "cargo test > /dev/null 2>&1",
        "cargo test >>/dev/null",
        "cargo test 2>/dev/null | tail -n 5",
        "2>/dev/null cargo test",
        "cat < in",
        "sort <&0 >&2",
        "sudo git commit -m x",
        "env FOO=bar git commit",
        "xargs cat",
        "sh -c \"cat x\"",
        "bash -c 'echo hi'",
        "nohup git fetch",
        "grep \"end$\" x",
        "npm run build",
        "docker compose up -d",
    ];

    /// The starts of a split line, or `None` when the splitter does not
    /// accept it or a command does not start with a stub or a builtin.
    fn starts(line: &str) -> Option<Vec<Vec<String>>> {
        let commands = split(line).ok()?;
        let starts: Vec<Vec<String>> = commands.iter().map(|c| c.start()).collect();
        let safe = starts.iter().all(|start| {
            let first = start[0].as_str();
            STUBS.contains(&first) || BUILTINS.contains(&first)
        });
        // No path other than `/dev/null` in the text: a shell that reads the
        // line in another way can still run only a stub or a builtin.
        let paths = line.replace("/dev/null", "").contains('/');
        (safe && !paths).then_some(starts)
    }

    fn write_stub(dir: &Path, name: &str) {
        let path = dir.join(name);
        // The record of one run of a stub, in its own file of the folder
        // `STUB_LOG` (two stubs of one line can run at the same time): the
        // name, then each argument, each with a unit separator after it.
        fs::write(
            &path,
            "#!/bin/sh\nprintf '%s\\037' \"${0##*/}\" \"$@\" > \"$STUB_LOG/$$\"\n",
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The programs that ran: the name and the arguments of each one.
    fn records(log: &Path) -> Vec<(String, Vec<String>)> {
        let Ok(entries) = fs::read_dir(log) else {
            return Vec::new();
        };
        entries
            .map(|entry| {
                let text = fs::read_to_string(entry.unwrap().path()).unwrap();
                let mut fields: Vec<String> = text.split('\u{1f}').map(str::to_owned).collect();
                fields.pop();
                let name = fields.remove(0);
                (name, fields)
            })
            .collect()
    }

    /// Runs `line` in `shell`, with its own log. Returns `false` at the time
    /// limit. A program that the line starts in the background can write to
    /// the log after the shell ends, so the caller reads the logs only after
    /// each run ended.
    fn run(
        shell: &(String, Vec<&'static str>),
        line: &str,
        work: &Path,
        stubs: &Path,
        log: &Path,
    ) -> bool {
        fs::create_dir_all(log).unwrap();
        let mut child = Command::new(&shell.0)
            .args(&shell.1)
            .arg(line)
            .env_clear()
            .env("PATH", stubs)
            .env("STUB_LOG", log)
            .env("HOME", work)
            .current_dir(work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if started.elapsed() > LIMIT {
                // Our own child: its pid is known.
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    #[test]
    fn each_program_that_a_shell_runs_is_a_start_of_the_split() {
        let seed = std::env::var("SHELL_LINE_DIFF_SEED")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(SEED);
        let count = std::env::var("SHELL_LINE_DIFF_LINES")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(LINES);
        let shells = shells();
        println!(
            "shell_line_shells: seed {seed}, {count} generated lines, shells {:?}",
            shells
                .iter()
                .map(|shell| shell.0.as_str())
                .collect::<Vec<_>>()
        );
        assert!(!shells.is_empty(), "no shell to check");

        let dir = tempfile::tempdir().unwrap();
        let stubs = dir.path().join("stubs");
        let work = dir.path().join("work");
        let logs = dir.path().join("logs");
        for folder in [&stubs, &work, &logs] {
            fs::create_dir_all(folder).unwrap();
        }
        for name in STUBS {
            write_stub(&stubs, name);
        }
        fs::write(work.join("in"), "input\n").unwrap();

        let mut random = Random(seed.max(1));
        let mut lines: Vec<String> = TABLE.iter().map(|line| (*line).to_owned()).collect();
        let table = lines.len();
        for _ in 0..count {
            lines.push(generate(&mut random));
        }
        let mut accepted: Vec<(String, Vec<Vec<String>>)> = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            match starts(line) {
                Some(starts) => accepted.push((line.clone(), starts)),
                None => assert!(index >= table, "a table line is not accepted: {line:?}"),
            }
        }

        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let chunk = accepted.len().div_ceil(workers).max(1);
        let timeouts: usize = std::thread::scope(|scope| {
            let handles: Vec<_> = accepted
                .chunks(chunk)
                .enumerate()
                .map(|(worker, part)| {
                    let shells = &shells;
                    let (stubs, work, logs) = (&stubs, &work, &logs);
                    scope.spawn(move || {
                        let mut timeouts = 0;
                        for (index, (line, _)) in part.iter().enumerate() {
                            for (place, shell) in shells.iter().enumerate() {
                                let log = logs.join(format!("{}-{place}", worker * chunk + index));
                                if !run(shell, line, work, stubs, &log) {
                                    timeouts += 1;
                                }
                            }
                        }
                        timeouts
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .sum()
        });
        // The programs of a line in the background end soon: a stub only
        // writes its log.
        std::thread::sleep(Duration::from_secs(1));
        let mut wrong = Vec::new();
        let mut ran = 0;
        for (index, (line, starts)) in accepted.iter().enumerate() {
            for (place, shell) in shells.iter().enumerate() {
                for (name, args) in records(&logs.join(format!("{index}-{place}"))) {
                    ran += 1;
                    let known = starts.iter().any(|start| {
                        start[0] == name && (start.len() == 1 || args.first() == Some(&start[1]))
                    });
                    if !known {
                        wrong.push(format!(
                            "{}: {line:?} split {starts:?}, the shell ran {name} {args:?}",
                            shell.0
                        ));
                    }
                }
            }
        }
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        for line in &lines {
            if let Err(reason) = split(line) {
                *reasons.entry(format!("{reason:?}")).or_default() += 1;
            }
        }
        println!(
            "shell_line_shells: {} lines, {} accepted and run, {ran} stub runs, {timeouts} time limits; refused: {reasons:?}",
            lines.len(),
            accepted.len()
        );
        assert!(ran > 0, "no stub ran: the test checked nothing");
        assert!(
            wrong.is_empty(),
            "a shell ran a program that is not a start of the split:\n{}",
            wrong.join("\n")
        );
        // The module is used through its public names.
        let _ = shell_line::MAX_LINE_BYTES;
    }
}

#[cfg(windows)]
#[test]
fn each_program_that_a_shell_runs_is_a_start_of_the_split() {
    println!("shell_line_shells: skipped on Windows (exact rule only)");
}
