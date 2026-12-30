//! The split of a shell line against the real shells of the machine (#499;
//! `docs/design-always-allow.md`, section 10).
//!
//! The splitter accepts only a grammar that zsh, bash and dash read in the
//! same way. This test checks that claim: it runs each line that the
//! splitter accepts in each shell that is installed, and it checks what the
//! shell did:
//!
//! - each program that the shell ran is the start of a command of the
//!   split (a stub writes its name and its arguments);
//! - each name that the shell tried to run and did not find ("command not
//!   found", exit status 127) is the first word of a command of the split;
//! - the line wrote no file (only `/dev/null` is a certain target);
//! - no shell process reached the time limit.
//!
//! The rules of the test:
//!
//! - The only programs on the `PATH` are stubs that the test writes in a
//!   new temporary folder. A stub runs no other program: it writes its name
//!   and its arguments to a file, and it ends. The lines hold no path other
//!   than `/dev/null`, so a shell can run only a stub or a builtin. The real
//!   `claude` and `codex` never run, and no stub uses the network.
//! - Each shell starts with no login and no start files (`zsh -f`,
//!   `bash --noprofile --norc`), in its own new folder, with a time limit
//!   for each process. The environment holds only `PATH`, `HOME`, the log
//!   folder, and three variables with hostile values: a shell that reads
//!   such a value as code runs the stub `inj`, which no line names as a
//!   command.
//! - The seed is fixed and printed. `SHELL_LINE_DIFF_SEED` and
//!   `SHELL_LINE_DIFF_LINES` change it for a long local run.
//!
//! A shell that is not installed is skipped here. The test
//! `the_shells_of_the_differential_test_are_installed` requires zsh, bash,
//! sh and dash on macOS and Linux, so a CI run that passes ran each of
//! them. On Windows the tests do nothing: a Windows line gets only the
//! exact rule (section 7.3).

#[cfg(unix)]
mod unix {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{ErrorKind, Read};
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixDatagram;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use ai_chatrooms::shell_line::split;
    use regex::Regex;
    use socket2::{Domain, SockRef, Socket, Type};

    /// The fixed seed of CI.
    const SEED: u64 = 499;

    /// The count of generated lines in CI.
    const LINES: usize = 8000;

    /// The smallest share of generated lines, in percent, that the splitter
    /// must accept, so that the test checks enough lines.
    const MIN_ACCEPTED_PERCENT: usize = 5;

    /// The time limit of one shell process.
    const LIMIT: Duration = Duration::from_secs(20);

    /// The candidates of each shell, each with its arguments before the
    /// line. The first path of a group that exists is the shell of that
    /// group.
    const SHELLS: &[(&str, &[&str], &[&str])] = &[
        ("zsh", &["/bin/zsh", "/usr/bin/zsh"], &["-f", "-c"]),
        (
            "bash",
            &["/bin/bash", "/usr/bin/bash"],
            &["--noprofile", "--norc", "-c"],
        ),
        (
            "bash (other)",
            &["/opt/homebrew/bin/bash", "/usr/local/bin/bash"],
            &["--noprofile", "--norc", "-c"],
        ),
        ("sh", &["/bin/sh"], &["-c"]),
        ("dash", &["/bin/dash", "/usr/bin/dash"], &["-c"]),
    ];

    /// The shells of the machine, each with its arguments. Two paths of one
    /// real program count once (`/bin/sh` is dash on Debian).
    pub(super) fn shells() -> Vec<(String, Vec<&'static str>)> {
        let mut found: Vec<(String, Vec<&'static str>)> = Vec::new();
        let mut real: Vec<PathBuf> = Vec::new();
        for (_, paths, args) in SHELLS {
            for path in *paths {
                let Ok(target) = fs::canonicalize(path) else {
                    continue;
                };
                if !real.contains(&target) {
                    real.push(target);
                    found.push(((*path).to_owned(), args.to_vec()));
                }
                break;
            }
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

    /// The first words of the generator: stubs, builtins, and forms that a
    /// shell reads in another way (a precommand, a reserved word, a brace,
    /// an `=`, a pattern).
    const FIRST: &[&str] = &[
        "aa",
        "aa",
        "bb",
        "bb",
        "cc",
        "true",
        "echo",
        "printf",
        "read",
        "test",
        "x",
        "2",
        "7z",
        "-",
        "-x",
        "time",
        "nocorrect",
        "if",
        "{aa,bb}",
        "!",
        "\"\"aa",
        "''=aa",
        "=aa",
        "0=x",
        "a=b",
        "a\"\"a",
        "aa*",
        "%x",
    ];

    /// The builtins of [`FIRST`] that can read an argument as code.
    const EVALUATING: &[&str] = &["printf", "read", "test"];

    /// The other words of the generator.
    const WORDS: &[&str] = &[
        "aa",
        "bb",
        "cc",
        "x",
        "1",
        "2",
        "10",
        "-",
        "-x",
        "-v",
        "0-9",
        "1-2",
        "a=b",
        "%x",
        "x,y",
        "@x",
        "x+y",
        "x:y",
        "x.y",
        "$X",
        "\"$X\"",
        "\"${Y}\"",
        "$~X",
        "\"$X[Y]\"",
        "\"$HOME[Y]\"",
        "\"$HOME:h\"",
        "\"$_\"",
        "$_",
        "{bb,cc}",
        "!x",
        "#x",
        "'a[$(inj q)]'",
        "'a[$''(inj s)]'",
        "'a['\\$\\('inj e)]'",
        "\"end$\"",
        "'it''s'",
        "\"a b\"",
    ];

    /// Characters that the generator puts into a word.
    const SPECIALS: &[&str] = &[
        "'", "\"", "\\", "$", "{", "}", "#", "=", "*", "?", "[", "]", "!", "^", "~", "(", ")", "<",
        ">", "&", "|", ";", "\n", "\t", "\\\n",
    ];

    /// The separators between commands.
    const OPERATORS: &[&str] = &[
        " ; ", ";", " && ", "&&", " | ", "|", " || ", "||", " & ", "&", " |& ", "\n", " &| ",
        " &! ", " ;; ", ";&", " && \\\n", " | \\\n",
    ];

    /// Redirections, put at a word boundary or glued to a word.
    const REDIRECTS: &[&str] = &[
        "2>&1",
        ">/dev/null",
        "2>/dev/null",
        ">>/dev/null",
        "10>/dev/null",
        "<in",
        "0<in",
        ">&2",
        ">&-",
        "<&-",
        "<&0",
        "&>/dev/null",
        "<>/dev/null",
        ">|/dev/null",
        "<0-9>&-",
        "<->",
        ">x",
        ">>x",
        "2>x",
        "2\\\n>/dev/null",
        "1\\\n>&2",
        "0\\\n<in",
        "2>\\\n&1",
    ];

    fn insert(text: &str, random: &mut Random, extra: &str) -> String {
        let at = random.below(text.len() + 1);
        format!("{}{extra}{}", &text[..at], &text[at..])
    }

    /// One generated line: commands of words, with redirections at word
    /// boundaries or glued to a word, special characters in words, line
    /// continuations in random places, and separators.
    fn generate(random: &mut Random) -> String {
        let mut commands = Vec::new();
        for _ in 0..=random.below(3) {
            let first = random.pick(FIRST);
            let mut words = vec![first.to_owned()];
            for _ in 0..random.below(4) {
                let mut word = random.pick(WORDS).to_owned();
                // A builtin that reads its argument as code also runs a
                // value of a variable: the documented limit of section 12,
                // not a misread of the line. So these builtins get no `$`
                // word of a variable (the text of a substitution stays).
                if EVALUATING.contains(&first) && word.contains('$') && !word.contains("inj") {
                    word = "x".to_owned();
                }
                if random.chance(12) {
                    let special = random.pick(SPECIALS);
                    word = insert(&word, random, special);
                }
                words.push(word);
            }
            if random.chance(40) {
                let at = random.below(words.len() + 1);
                words.insert(at, random.pick(REDIRECTS).to_owned());
            }
            let mut command = String::new();
            for (index, word) in words.iter().enumerate() {
                if index > 0 && !random.chance(10) {
                    command.push(' ');
                }
                command.push_str(word);
            }
            commands.push(command);
        }
        let mut line = commands[0].clone();
        for command in &commands[1..] {
            line.push_str(random.pick(OPERATORS));
            line.push_str(command);
        }
        if random.chance(25) {
            let extra = if random.chance(50) { "\\\n" } else { " \\\n" };
            line = insert(&line, random, extra);
        }
        line
    }

    /// The builtins of [`FIRST`].
    const BUILTINS: &[&str] = &["true", "echo", "printf", "read", "test", "time", ":"];

    /// The names of the stubs: each word of the table and of the generator
    /// that a shell can run, and `inj`.
    const STUBS: &[&str] = &[
        "aa", "bb", "cc", "git", "ls", "cat", "cargo", "grep", "wc", "tail", "sort", "sudo", "env",
        "xargs", "nohup", "npm", "docker", "sh", "bash", "x", "2", "7z", "1", "10", "-x", "-v",
        "0-9", "1-2", "a=b", "x,y", "@x", "x+y", "x:y", "x.y", "inj",
    ];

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
        "git status && \\\n  git diff",
        "ls | grep x | wc -l",
        "git commit \\\n  -m x",
        "git commit\t\\\n-m x",
        "aa \\\n2>/dev/null bb",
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
        "7z x",
        "2 x",
        "\"\"aa x",
        "''aa x",
        "a\"\"a x",
        "\\=aa bb",
    ];

    /// The hostile values of the environment: each runs the stub `inj` when
    /// a shell reads it as code (a zsh glob qualifier, a subscript).
    const HOSTILE: &[(&str, &str)] = &[
        ("X", "/bin/sh(e:inj x:)"),
        ("Y", "HOME[$(inj y)]"),
        ("Z", "a[$(inj z)]"),
    ];

    /// The starts of an accepted line, or `None` when the splitter does not
    /// accept it or the line holds a path other than `/dev/null` (a shell
    /// that reads the line in another way can then still run only a stub or
    /// a builtin).
    fn starts(line: &str) -> Option<Vec<Vec<String>>> {
        let commands = split(line).ok()?;
        let paths = line.replace("/dev/null", "").contains('/');
        (!paths).then(|| commands.iter().map(|c| c.start()).collect())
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

    /// The result of one run of a line in a shell.
    struct Run {
        /// The exit status; `None` at the time limit.
        status: Option<i32>,
        /// Each write to the standard error, as one text.
        errors: Vec<String>,
    }

    /// Linux: the standard error is a `SOCK_SEQPACKET` socket. Other
    /// systems (macOS has no such Unix socket): a `SOCK_DGRAM` socket.
    const SEQPACKET: bool = cfg!(target_os = "linux");

    /// The socket of the standard error: the end of the test and the end of
    /// the child. Both kinds keep each write of each process as one record.
    /// Two processes of one line (a pipeline, a command in the background)
    /// can write at the same time, and their texts then do not mix inside a
    /// write. Each shell writes a "not found" message, or at least its part
    /// with the name, in one write (checked for zsh, bash 3.2 and 5.3, sh
    /// and dash).
    fn error_socket() -> (UnixDatagram, OwnedFd) {
        if SEQPACKET {
            let (ours, child) = Socket::pair(Domain::UNIX, Type::SEQPACKET, None).unwrap();
            // The calls of `UnixDatagram` used here (`recv`, `send`, the
            // buffer sizes) are plain socket calls that work on each kind.
            (
                UnixDatagram::from(OwnedFd::from(ours)),
                OwnedFd::from(child),
            )
        } else {
            let (ours, child) = UnixDatagram::pair().unwrap();
            (ours, OwnedFd::from(child))
        }
    }

    /// The size of each buffer of the socket of the standard error. macOS
    /// gives a datagram socket 4 KiB for its queue and refuses a write of
    /// more than 2 KiB. A burst of about 30 short writes, or one long
    /// write, would then be lost, with no sign to the test.
    const BUFFER: usize = 1 << 20;

    /// The most writes to the standard error in one run. With the buffers
    /// of `BUFFER`, macOS refuses a write only after about 8000 short
    /// writes in the queue. Linux never refuses one: a write waits for
    /// space.
    const MOST_WRITES: usize = 1000;

    /// The end of the test of the socket of the standard error, and what it
    /// read.
    struct Errors {
        socket: UnixDatagram,
        buffer: Vec<u8>,
        /// Each write that is not empty, as one text.
        texts: Vec<String>,
        writes: usize,
        bytes: usize,
        /// Linux: no process holds the end of the child any more.
        gone: bool,
    }

    impl Errors {
        fn new(socket: UnixDatagram) -> Self {
            socket.set_nonblocking(true).unwrap();
            Self {
                socket,
                buffer: vec![0u8; BUFFER],
                texts: Vec::new(),
                writes: 0,
                bytes: 0,
                gone: false,
            }
        }

        fn keep(&mut self, size: usize) {
            self.writes += 1;
            self.bytes += size;
            if size > 0 {
                self.texts
                    .push(String::from_utf8_lossy(&self.buffer[..size]).into_owned());
            }
        }

        /// Reads each record that is in the queue now.
        fn take(&mut self) {
            loop {
                match self.socket.recv(&mut self.buffer) {
                    // Linux: `recv` gives 0 at the end of file (no process
                    // holds the end of the child, and the queue is empty) or
                    // for a write of zero bytes. While a process holds the
                    // end of the child, an empty queue gives `WouldBlock`.
                    Ok(0) if SEQPACKET => {
                        if self.peer_gone() {
                            self.gone = true;
                            return;
                        }
                        self.keep(0);
                    }
                    Ok(size) => self.keep(size),
                    // Once, after the last write of a closed peer: macOS
                    // always; Linux when the end of the child closed with a
                    // byte of `peer_gone` in its own queue.
                    Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
                    Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                    Err(error) => panic!("a read of the standard error: {error}"),
                }
            }
        }

        /// Linux: a send to the end of the child fails with `EPIPE` (or
        /// `ECONNRESET`, see `take`) only when no process holds it. A send
        /// to a `SOCK_SEQPACKET` socket never removes a record from the
        /// queue of the end of the test.
        fn peer_gone(&self) -> bool {
            match self.socket.send(&[0]) {
                Ok(_) => false,
                Err(error) if error.kind() == ErrorKind::WouldBlock => false,
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
                    ) =>
                {
                    true
                }
                Err(error) => panic!("a send to the end of the child: {error}"),
            }
        }

        /// No process holds the end of the child: then no process can write
        /// to it, and each write is in the queue of the end of the test.
        fn closed(&self) -> bool {
            if SEQPACKET {
                return self.gone;
            }
            // macOS: when the last process that holds the end of the child
            // closes it, the end of the test has no peer any more.
            match self.socket.peer_addr() {
                Ok(_) => false,
                Err(error) if error.kind() == ErrorKind::NotConnected => true,
                Err(error) => panic!("the peer of the standard error: {error}"),
            }
        }

        /// Reads the rest of the queue after `closed`. `records` is the most
        /// records that the queue can then hold.
        fn rest(&mut self, records: usize) {
            if !SEQPACKET {
                // macOS: an empty queue gives `WouldBlock`.
                self.take();
                return;
            }
            // Linux: the queue does not change any more, and `recv` gives 0
            // for each read after the last record. A write of zero bytes
            // also gives 0, so the read goes on until more zeros in a row
            // than the queue can hold records: one of them is then the end
            // of file.
            let mut zeros = 0;
            while zeros <= records {
                match self.socket.recv(&mut self.buffer) {
                    Ok(0) => zeros += 1,
                    Ok(size) => {
                        zeros = 0;
                        self.keep(size);
                    }
                    Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
                    Err(error) => panic!("a read of the standard error: {error}"),
                }
            }
        }
    }

    /// Runs `line` in `shell`, in the folder `work`, with the stub log
    /// `log`. A program that the line starts in the background can write to
    /// the log after the shell ends, so the caller reads the logs only after
    /// each run ended.
    ///
    /// A run ends only when no process of the line holds the standard error.
    /// A process that keeps it open for the time limit makes the run fail at
    /// the time limit; the test then stops only the shell. A stub in the
    /// background that moves both its standard output and its standard
    /// error holds neither, so the run can end before the stub writes its
    /// log. Only the wait of one second after all runs covers such a stub.
    fn run(
        shell: &(String, Vec<&'static str>),
        line: &str,
        work: &Path,
        stubs: &Path,
        log: &Path,
    ) -> Run {
        fs::create_dir_all(log).unwrap();
        fs::create_dir_all(work).unwrap();
        fs::write(work.join("in"), "input\n").unwrap();
        let (ours, errors_for_child) = error_socket();
        SockRef::from(&ours).set_recv_buffer_size(BUFFER).unwrap();
        SockRef::from(&errors_for_child)
            .set_send_buffer_size(BUFFER)
            .unwrap();
        // Linux can give less than `BUFFER` (its limits `rmem_max` and
        // `wmem_max`), and it gives the value that it uses, which is twice
        // the value that it permits.
        let room = SockRef::from(&ours).recv_buffer_size().unwrap();
        let most = SockRef::from(&errors_for_child).send_buffer_size().unwrap();
        // A message of a shell holds at most the line and a short prefix,
        // so no write is too long for the buffer.
        assert!(line.len() * 16 <= room.min(most), "{room} {most}");
        // Linux: each record in the queue counts against the send buffer of
        // the end of the child until the test reads it, and a write waits
        // while the buffer is full. A record counts with its kernel header,
        // which is more than 512 bytes. Each process that writes at the same
        // time can pass the limit by one record: 64 is more than the
        // processes of a line.
        let records = most / 512 + 64;
        let mut errors = Errors::new(ours);
        // macOS: the test of the end must see the end of the child before
        // the start, else it would end each run at once.
        assert!(!errors.closed(), "the end of the child looks closed");
        let mut command = Command::new(&shell.0);
        command
            .args(&shell.1)
            .arg(line)
            .env_clear()
            .env("PATH", stubs)
            .env("STUB_LOG", log)
            .env("HOME", work)
            .current_dir(work)
            .stdin(Stdio::null())
            // A pipe that the test reads to its end, so that no process of
            // the line waits for space in it.
            .stdout(Stdio::piped())
            .stderr(Stdio::from(errors_for_child));
        for (name, value) in HOSTILE {
            command.env(name, value);
        }
        let mut child = command.spawn().unwrap();
        // The command holds a copy of the socket of the child: close it.
        drop(command);
        let mut output = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = output.read_to_end(&mut sink);
        });
        let started = Instant::now();
        let mut status = None;
        loop {
            errors.take();
            if status.is_none() {
                status = child
                    .try_wait()
                    .unwrap()
                    .map(|done| done.code().unwrap_or(-1));
            }
            // A process in the background can hold the standard error and
            // not the standard output (`(aa; bb) >/dev/null &`). The run
            // ends only when no process holds the socket.
            if status.is_some() && reader.is_finished() && errors.closed() {
                break;
            }
            if started.elapsed() > LIMIT {
                // Our own child: its pid is known. A process in the
                // background that still holds the socket also comes here,
                // and the time limit fails the line.
                let _ = child.kill();
                let _ = child.wait();
                status = None;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // The status is known: this returns at once and reaps the child.
        let _ = child.wait();
        if status.is_some() {
            // No process holds the socket: each write is in the queue.
            errors.rest(records);
        }
        // The queue never held more than all writes of the run, so it never
        // came near its limit: the kernel refused no write.
        assert!(
            errors.writes <= MOST_WRITES && errors.bytes * 4 <= room,
            "{line:?} in {}: {} writes, {} bytes; the socket can lose a write",
            shell.0,
            errors.writes,
            errors.bytes
        );
        Run {
            status,
            errors: errors.texts,
        }
    }

    /// The patterns of "command not found" of zsh, bash (also as `sh`) and
    /// dash, each for one write. Each gives the name. dash writes its prefix
    /// (`dash: 1: `) and the newline in writes of their own.
    fn not_found_patterns() -> Vec<Regex> {
        [
            r"^zsh:\d+: command not found: (.*)$",
            r"^[^:]+: (?:line \d+: )?(.*): command not found$",
            r"^(?:[^:]+: \d+: )?(.*): not found$",
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).unwrap())
        .collect()
    }

    /// The names that a shell tried to run and did not find, and each write
    /// to the standard error that tells of a missing command but matches no
    /// pattern. Each write is read alone, so the order of the writes of two
    /// processes does not change the result.
    fn not_found(errors: &[String], patterns: &[Regex]) -> (Vec<String>, Vec<String>) {
        let equals = Regex::new(r"^zsh:\d+: .+ not found$").unwrap();
        let mut names = Vec::new();
        let mut unknown = Vec::new();
        for text in errors.iter().map(|text| text.trim_end_matches('\n')) {
            match patterns.iter().find_map(|pattern| pattern.captures(text)) {
                Some(found) => names.push(found[1].to_owned()),
                // zsh: an argument `=name` whose program is not on the
                // `PATH`. The expansion fails and the command does not run.
                None if equals.is_match(text) => {}
                None if text.contains("not found") => unknown.push(text.to_owned()),
                None => {}
            }
        }
        (names, unknown)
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
        let works = dir.path().join("work");
        let logs = dir.path().join("logs");
        for folder in [&stubs, &works, &logs] {
            fs::create_dir_all(folder).unwrap();
        }
        for name in STUBS {
            write_stub(&stubs, name);
        }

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
        // The generator makes many forms that ask, on purpose. With seed
        // 499, about 9 % of the generated lines are accepted and run (747 of
        // 8000 lines). A change of the generator or of the splitter that
        // accepts nearly nothing would make the test check nearly nothing.
        let generated = accepted.len().saturating_sub(table);
        assert!(
            generated * 100 >= count * MIN_ACCEPTED_PERCENT,
            "only {generated} of {count} generated lines are accepted"
        );

        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let chunk = accepted.len().div_ceil(workers).max(1);
        let runs: Vec<Run> = std::thread::scope(|scope| {
            let handles: Vec<_> = accepted
                .chunks(chunk)
                .enumerate()
                .map(|(worker, part)| {
                    let shells = &shells;
                    let (stubs, works, logs) = (&stubs, &works, &logs);
                    scope.spawn(move || {
                        let mut runs = Vec::new();
                        for (index, (line, _)) in part.iter().enumerate() {
                            for (place, shell) in shells.iter().enumerate() {
                                let key = format!("{}-{place}", worker * chunk + index);
                                runs.push(run(
                                    shell,
                                    line,
                                    &works.join(&key),
                                    stubs,
                                    &logs.join(&key),
                                ));
                            }
                        }
                        runs
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().unwrap())
                .collect()
        });
        // The programs of a line in the background end soon: a stub only
        // writes its log.
        std::thread::sleep(Duration::from_secs(1));

        let patterns = not_found_patterns();
        let mut wrong = Vec::new();
        let mut ran = vec![0usize; shells.len()];
        let mut missing = 0;
        for (index, (line, starts)) in accepted.iter().enumerate() {
            for (place, shell) in shells.iter().enumerate() {
                let key = format!("{index}-{place}");
                let result = &runs[index * shells.len() + place];
                let mut say = |what: String| {
                    wrong.push(format!("{}: {line:?} split {starts:?}: {what}", shell.0));
                };
                let Some(status) = result.status else {
                    say("the time limit".to_owned());
                    continue;
                };
                for (name, args) in records(&logs.join(&key)) {
                    ran[place] += 1;
                    let known = starts.iter().any(|start| {
                        start[0] == name && (start.len() == 1 || args.first() == Some(&start[1]))
                    });
                    if !known {
                        say(format!("the shell ran {name} {args:?}"));
                    }
                }
                let (names, unknown) = not_found(&result.errors, &patterns);
                for name in &names {
                    missing += 1;
                    if !starts.iter().any(|start| &start[0] == name) {
                        say(format!("the shell tried to run {name:?}"));
                    }
                }
                for text in unknown {
                    // zsh: the builtin `r` (or `fc`) of the split ran and found
                    // no history.
                    let history = text.contains("event not found")
                        && starts
                            .iter()
                            .any(|start| start[0] == "r" || start[0] == "fc");
                    if !history {
                        say(format!("a missing command that no pattern reads: {text:?}"));
                    }
                }
                // A line can send the message of a missing command to
                // `/dev/null`. Exit status 127 with no message is wrong when
                // each first word of the split is a stub or a builtin.
                let all_known = starts.iter().all(|start| {
                    STUBS.contains(&start[0].as_str()) || BUILTINS.contains(&start[0].as_str())
                });
                if status == 127 && names.is_empty() && all_known {
                    say(format!("exit status 127: {:?}", result.errors));
                }
                let written: Vec<String> = fs::read_dir(works.join(&key))
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .filter(|name| name != "in")
                    .collect();
                if !written.is_empty() {
                    say(format!("the line wrote {written:?}"));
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
            "shell_line_shells: {} lines, {} accepted and run, stub runs of each shell {ran:?}, {missing} names not found; refused: {reasons:?}",
            lines.len(),
            accepted.len()
        );
        for (place, shell) in shells.iter().enumerate() {
            assert!(
                ran[place] > 0,
                "no stub ran in {}: the test checked nothing there",
                shell.0
            );
        }
        assert!(
            wrong.is_empty(),
            "a shell did what the split does not show:\n{}",
            wrong.join("\n")
        );
    }

    /// The count of runs of the line of `a_late_message_is_read` in each
    /// shell.
    const LATE_RUNS: usize = 800;

    /// A command in the background that moves its standard output does not
    /// hold the pipe of the standard output. Its message can come after the
    /// shell ended and after the end of file of that pipe. `run` must read
    /// it in each run (#549). The stub `slow` makes the message late.
    #[test]
    fn a_late_message_is_read() {
        let shells = shells();
        let dir = tempfile::tempdir().unwrap();
        let stubs = dir.path().join("stubs");
        fs::create_dir_all(&stubs).unwrap();
        // A stub that takes some time and runs no other program: `[` is a
        // builtin of each `sh`.
        let slow = stubs.join("slow");
        fs::write(
            &slow,
            "#!/bin/sh\ni=0\nwhile [ \"$i\" -lt 2000 ]; do i=$((i + 1)); done\n",
        )
        .unwrap();
        fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
        let line = "(slow; zz) >/dev/null &";
        let patterns = not_found_patterns();
        let check = |place: usize, index: usize| -> Option<String> {
            let key = format!("{place}-{index}");
            let result = run(
                &shells[place],
                line,
                &dir.path().join("work").join(&key),
                &stubs,
                &dir.path().join("logs").join(&key),
            );
            let (names, unknown) = not_found(&result.errors, &patterns);
            (result.status != Some(0) || names != ["zz"] || !unknown.is_empty()).then(|| {
                format!(
                    "{} run {index}: status {:?}, writes {:?}",
                    shells[place].0, result.status, result.errors
                )
            })
        };
        // One run in each shell first: a fault of the end of a run then
        // fails at once, not after the time limit of each run.
        for place in 0..shells.len() {
            if let Some(fault) = check(place, 0) {
                panic!("the message of the line is lost: {fault}");
            }
        }
        let jobs: Vec<(usize, usize)> = (0..shells.len())
            .flat_map(|place| (1..LATE_RUNS).map(move |index| (place, index)))
            .collect();
        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let faults: Vec<String> = std::thread::scope(|scope| {
            let handles: Vec<_> = jobs
                .chunks(jobs.len().div_ceil(workers).max(1))
                .map(|part| {
                    let check = &check;
                    scope.spawn(move || {
                        part.iter()
                            .filter_map(|(place, index)| check(*place, *index))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().unwrap())
                .collect()
        });
        assert!(
            faults.is_empty(),
            "the message of the line is lost in {} of {} runs:\n{}",
            faults.len(),
            shells.len() * LATE_RUNS,
            faults[..faults.len().min(10)].join("\n")
        );
    }

    /// The forms that the generator must make, so that the test can see the
    /// shell forms of the reviews of PR #514. A change of the generator that
    /// drops one fails here.
    #[test]
    fn the_generator_makes_each_form_of_the_reviews() {
        let mut random = Random(SEED);
        let lines: Vec<String> = (0..LINES).map(|_| generate(&mut random)).collect();
        for form in [
            " 10>/dev/null",
            "2\\\n>",
            "\\\n",
            " \\\n",
            "&>",
            "<0-9>&-",
            "$~X",
            "\"$X[Y]\"",
            "{aa,bb}",
            "!",
            "- ",
            "time ",
            "'a[$''(inj",
            ">x",
            "0=x",
            "''=aa",
        ] {
            assert!(
                lines.iter().any(|line| line.contains(form)),
                "no generated line holds {form:?}"
            );
        }
    }
}

/// The shells of the differential test are installed on macOS and Linux,
/// so a CI run that passes ran each of them. The message names the shells
/// that the machine has.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_shells_of_the_differential_test_are_installed() {
    let found = unix::shells();
    let names: Vec<&str> = found.iter().map(|shell| shell.0.as_str()).collect();
    let has = |name: &str| {
        found.iter().any(|shell| {
            std::fs::canonicalize(&shell.0)
                .ok()
                .and_then(|path| {
                    path.file_name()
                        .map(|file| file.to_string_lossy().into_owned())
                })
                .is_some_and(|file| file.starts_with(name))
                || shell.0.ends_with(&format!("/{name}"))
        })
    };
    for name in ["zsh", "bash", "sh", "dash"] {
        assert!(
            has(name),
            "the differential test needs {name}; the machine has {names:?}"
        );
    }
    eprintln!("shell_line_shells: the shells of this machine: {names:?}");
}

#[cfg(windows)]
#[test]
fn each_program_that_a_shell_runs_is_a_start_of_the_split() {
    println!("shell_line_shells: skipped on Windows (exact rule only)");
}
