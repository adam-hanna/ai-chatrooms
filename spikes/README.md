# M0 spikes

Throwaway code for milestone M0 (PRD 13). The spikes drive each agent CLI headlessly and replace every *verify* in PRD 5 and PRD 6.2 with a tested answer. This is not product code. Do not copy its structure into `src-tauri/`.

Each spike writes its result in `docs/drivers.md`.

## What is here

| Crate | What it is |
| --- | --- |
| `harness` | Shared library. Starts a CLI with piped stdio, exchanges one JSON value per line, logs each line, kills the process, removes API-key variables, records fixtures. |
| `mcp-test-server` | A small MCP server with the tools `echo`, `whoami` and `slow`. It stands in for the bus MCP server (PRD 9). |
| `claude` | Spike binary for Claude Code. Issues #3 to #7 fill it. |
| `codex` | Spike binary for Codex. Issues #8 to #12 fill it. |
| `route` | Spike binary `spike-route` for issue #32. It shows which credential a session uses, and what each CLI does with a stray key or with no login. See "Check the subscription route" below. |
| `finder` | Spike for issue #33: the app bundle `SpikeFinder.app` and its binary `spike-finder`. It shows what a child of a GUI-launched app gets. See "Run the Finder launch spike (#33)" below. |
| `cleanup` | Spike binary `spike-cleanup` for issue #18. It tests how the child processes of the core die when the core exits or crashes, and it shows the startup sweep. See "Run the process cleanup spike (#18)" below. |

`updater/` is not a crate of this workspace. It is the spike for issue #485: an app with an ad-hoc signature that updates itself on macOS. `docs/design-updater.md`, section 2, has the results and the owner step. Run it with `node spikes/updater/run.mjs`; `cert` runs the second spike, with a self-made certificate and a keychain of its own. It writes only into `spikes/updater/run/`, `target/` and `gen/`, and git ignores them.

## Before you start

1. Install Rust 1.88 or later. With Homebrew: `brew install rustup`, then `rustup default stable`. Homebrew does not put rustup on `PATH`. Add `/opt/homebrew/opt/rustup/bin` to `PATH`.
2. Install the CLIs that you want to drive: `claude`, `codex`.
3. Log in to each CLI with your subscription. The spikes must run on the subscription login, with no API key (PRD 2, D3).

Run all commands from the `spikes/` directory.

## Build and test

```sh
cargo build
cargo test
```

The tests use stand-in processes (`cat`, `sh`, `sleep`). No test starts an agent CLI or spends a turn. The tests of `spike-finder` also start `zsh`, `bash` and `dash` with throwaway rc files.

## Run an empty spike binary

```sh
cargo run -p spike-claude
cargo run -p spike-codex
```

Each binary finds its CLI, prints the version, and prints the names of the API-key variables that the harness removes. It prints names only, never values. If the CLI is not on `PATH`, set `SPIKE_CLAUDE_BIN` or `SPIKE_CODEX_BIN` to its path.

## Run the Claude Code lifecycle spike (#3)

The results are in `docs/drivers.md`, "Session lifecycle (#3)". Each command below that starts the CLI spends real turns on your subscription. All turns use `--model haiku --effort low` unless you pass `--model` and `--effort`. A full run of the steps is about 27 turns.

`spike-claude` passes `--strict-mcp-config` on each run and never passes `--bare`. It puts the prompt on stdin. It prints the text while a turn runs, then one `SUMMARY` line of JSON with the events, the times in milliseconds, the session IDs and the `result` fields. It writes the raw lines to `logs/claude-<name>-<time>.jsonl`.

If you run it from inside a Claude Code session, it removes the nested-session variables (`CLAUDECODE`, `CLAUDE_CODE_*`, `CLAUDE_PID`, `CLAUDE_EFFORT`, `AI_AGENT`) before it starts a child. Set `SPIKE_KEEP_NESTED_ENV=1` to keep them. It prints the names only.

1. Make a throwaway directory. Do not use a directory in this repository: the CLI would load the `CLAUDE.md` of this project, and `spike-claude` refuses such a directory.

   ```sh
   cargo run -p spike-claude -- newdir          # prints "dir: <path>"
   D=<path>
   ```

2. Start a session and read the session ID from `system/init` (one turn, no partial messages):

   ```sh
   cargo run -p spike-claude -- turn --dir $D --prompt "Reply with the word ok."
   ```

3. Run the two-turn test (three turns) in each process model, with text deltas:

   ```sh
   cargo run -p spike-claude -- per-turn --dir $D --partial
   cargo run -p spike-claude -- long-lived --dir $D --partial --wait-init-secs 4
   ```

   `per-turn` makes a UUID, passes `--session-id` on turn 1 and `--resume` on turns 2 and 3. `long-lived` starts one process with `--input-format stream-json`, sends three user messages in three JSON shapes, checks that the process stays alive between turns, then closes stdin.

4. Kill an idle long-lived process and resume it in a new long-lived process:

   ```sh
   ID=$(uuidgen | tr A-Z a-z)
   cargo run -p spike-claude -- long-lived --dir $D --partial --session-id $ID --kill-idle \
     --prompt "Remember the code word walrus-77. Reply with the word ok."
   cargo run -p spike-claude -- long-lived --dir $D --partial --resume $ID \
     --prompt "What is the code word? Reply with only the code word."
   ```

5. Kill in the middle of a turn, try the same `--session-id` again (it fails with "already in use"), then resume:

   ```sh
   ID=$(uuidgen | tr A-Z a-z)
   cargo run -p spike-claude -- turn --dir $D --partial --session-id $ID --kill-after-deltas 5 \
     --prompt "Count from 1 to 400. Write one number on each line. Do not write other text."
   cargo run -p spike-claude -- turn --dir $D --session-id $ID --prompt "Reply with the word ok."
   cargo run -p spike-claude -- turn --dir $D --partial --resume $ID \
     --prompt "What did I ask you in my first message, and what was the last number that you wrote?"
   ```

   To kill before the CLI creates the transcript, use `--kill-after-ms 100`. The same `--session-id` then works again.

6. Kill in the middle of a tool call, then resume. `--arg` adds one argument for the CLI:

   ```sh
   ID=$(uuidgen | tr A-Z a-z)
   cargo run -p spike-claude -- turn --dir $D --session-id $ID --kill-after-tool-ms 4000 \
     --arg --allowedTools --arg "Bash(python3 *)" \
     --prompt 'Run exactly this Bash command in the foreground and then reply with the word done: python3 -c "import time; time.sleep(53)"'
   pgrep -fl "time.sleep"      # the tool process stays alive after the kill. Kill it by hand.
   cargo run -p spike-claude -- turn --dir $D --resume $ID \
     --prompt "Do not run a tool. What was the last tool call that you made, and do you have its result?"
   ```

7. Resume from a different working directory, by ID and by transcript path:

   ```sh
   cargo run -p spike-claude -- newdir          # a second directory, D2
   cargo run -p spike-claude -- turn --dir $D2 --resume <id> --prompt "What is the code word?"
   cargo run -p spike-claude -- turn --dir $D2 --resume ~/.claude/projects/<directory name>/<id>.jsonl --prompt "What is the code word?"
   ```

8. List the sessions of one working directory. This reads the transcript files. It spends no turn:

   ```sh
   cargo run -p spike-claude -- list --dir $D
   ```

9. Record the fixture for this CLI version. This uses the harness recorder with the throwaway directory as the working directory:

   ```sh
   cargo run -p spike-claude -- fixture --dir $D --partial
   ```

   Then read `fixtures/claude-<version>/stdout.jsonl`, replace the personal data, and update `SCRUB.md` in that directory.

When you are done, check that no child is alive: `pgrep -fl "claude -p"`.

`cargo run -p spike-claude` with no command prints all the options.

## Run the Codex spike (issue #8)

`spike-codex` with no step prints the preflight and the list of steps. The results of issue #8 are in `docs/drivers.md`, section "Session lifecycle (#8)".

Rules:

- Each step that runs a turn spends real turns on your Codex subscription. The count is in the table. All steps together spend about 18 turns.
- The harness removes `CODEX_API_KEY` and `OPENAI_API_KEY` from each child process.
- Each thread runs in a new directory in `target/tmp/`, with `git init`. Thus Codex does not load the `AGENTS.md` of this repository. Do not set `--workdir` to a directory in this repository.
- The steps use the `read-only` sandbox and the effort `low`. They do not change `~/.codex/config.toml` or the login. They add rollout files for the new threads to `~/.codex/sessions/`.
- Each step writes a log to `logs/codex-<step>-<time>.jsonl` and prints the thread ID and the working directory at the end.
- Each step kills its `codex` process with SIGKILL at the end. Run `pgrep -lf codex` after the steps to make sure that no process stays.

Steps on one long-lived `codex app-server` process:

| Command | Turns | What it does |
| --- | --- | --- |
| `cargo run -p spike-codex -- handshake` | 0 | Tests the framing and the handshake. Reads the account, the rate limits and the models. |
| `cargo run -p spike-codex -- loggedout` | 0 | Runs the same calls with `CODEX_HOME` set to an empty directory. The turn fails with HTTP 401 after about 15 s. Your login is not changed. |
| `cargo run -p spike-codex -- lifecycle` | 5 | Starts a thread and runs two turns. Kills the process. Resumes and runs one turn. Kills the process in the middle of a turn. Resumes, prints the turns of the thread, runs one turn, and lists the threads of the working directory. |
| `cargo run -p spike-codex -- settings --model <not the default model>` | 1 | Starts a thread with a model, an effort, a working directory and an approval policy that are not the defaults. Kills the process. Prints the settings that `thread/resume` returns. |
| `cargo run -p spike-codex -- multi` | 2 | Runs two threads on one process, with turns at the same time. |
| `cargo run -p spike-codex -- tool` | 1 | Runs one turn in which the agent runs `echo`. `approvalPolicy` is `never`. |
| `cargo run -p spike-codex -- list --workdir <dir>` | 0 | Runs `thread/list` with different parameters. It prints the prompt text only for the threads of `<dir>`. |
| `cargo run -p spike-codex -- as-resume --thread <id> [--prompt <text>]` | 0 or 1 | Resumes a thread on a new process and prints its settings and turns. With `--prompt`, runs one turn. |

Steps with one `codex exec` process for each turn:

| Command | Turns | What it does |
| --- | --- | --- |
| `cargo run -p spike-codex -- exec-new --model <model>` | 1 | `codex exec --json ... -`, with the prompt on stdin. Prints the events with times, and the thread ID. |
| `cargo run -p spike-codex -- exec-resume --thread <id> --workdir <dir> --model <model>` | 1 | `codex exec resume <id> --json ... -`. Asks for the code word of turn 1. |
| `... exec-resume --thread <id> --workdir <dir> --proc-cwd <other dir> --bare --prompt "Reply with the word ok."` | 1 | A resume with no `-m` and no effort, from a different process directory. The `turn_context` lines show the settings that the turn used. |
| `... exec-resume --thread <id> --workdir <dir> --model <model> --kill-ms 1200 --prompt "Write a 400 word story about a lighthouse."` | 1 (killed) | Sends SIGKILL 1200 ms after `turn.started`. Run `exec-resume` or `as-resume` after it to see the state of the thread. |
| `... exec-resume --thread <id> --workdir <dir> --model <model> --no-dash` | 1 | A resume with no `-` at the end of the arguments. |
| `cargo run -p spike-codex -- rollout --thread <id>` | 0 | Prints the `session_meta` and `turn_context` lines of the rollout file of a thread. It reads the file only. |

To move a thread between the two routes, give the thread ID of `lifecycle` to `exec-resume`, or the thread ID of `exec-new` to `as-resume`.

The fixtures in `fixtures/codex-0.158.0/` come from the logs of these steps. To make a fixture for a new CLI version, take the `out` lines of a log (`jq -r 'select(.dir=="out")|.line' logs/<file>`), and replace personal data before you commit: the home directory, the email, the account ID, the installation ID, the host name. `fixtures/codex-0.158.0/README.md` lists what was replaced.

To read the protocol of the installed CLI, run `codex app-server generate-ts --out <dir>` or `codex app-server generate-json-schema --out <dir>`.

## Run the Claude Code context spike (#6)

The results are in `docs/drivers.md`, "Context: compaction and context usage (#6)". The binary is `spike-claude-6`. It runs a list of steps on one session, in one of the two process models:

- `long-lived`: one process with `--input-format stream-json` for all steps.
- `per-turn`: one process for each step. Step 1 uses `--session-id`, each later step uses `--resume`.

Each `--prompt` step spends one real turn on your subscription. A compaction spends one more API request. A `--context` step sends the control request `get_context_usage` and spends no turn. `--fill <n>` puts n lines of filler text before the next prompt. All turns use `--model haiku --effort low`. A full run of the steps below is about 15 turns and 6 compactions.

`spike-claude-6` passes `--strict-mcp-config` on each run and never passes `--bare`. It removes the nested-session variables. After each turn it prints one `SUMMARY` line of JSON and one `CONTEXT` line with the tokens and the percent of the window. It writes the raw lines to `logs/claude6-<name>-<time>.jsonl`.

Pass `--arg --tools --arg ""` on each run. Then the agent has no built-in tool and cannot change a file.

1. Make a throwaway directory outside this repository:

   ```sh
   D=$(mktemp -d "$TMPDIR/agentrooms-spike6-XXXXXX") && git -C "$D" init -q
   CARD="Protocol card: end each reply with the marker [card-7Q]."
   FACTS="Remember three facts. The code word is kiwi-93. The port number is 4417. The colour is teal. Reply with the word ok."
   CHECK="What are the code word, the port number and the colour? If you do not know one, say unknown for it."
   ```

2. Compact with keep-instructions. Run it in each process model:

   ```sh
   cargo run -p spike-claude --bin spike-claude-6 -- long-lived --dir "$D" --name manual-ll \
     --arg --tools --arg "" --arg --append-system-prompt --arg "$CARD" \
     --fill 300 --prompt "$FACTS" --prompt "Write one sentence about lighthouses." --context \
     --prompt "/compact Keep the code word and the port number." --context \
     --prompt "$CHECK" --context
   ```

   Replace `long-lived` with `per-turn` for the other process model. Look for `system/status(compacting)`, `system/compact_boundary` and `compact_metadata` in the `SUMMARY` line of the `/compact` step.

3. Make the CLI compact by itself. `--autocompact 100k` is the smallest window. `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=5` puts the trigger at 5% of it:

   ```sh
   cargo run -p spike-claude --bin spike-claude-6 -- long-lived --dir "$D" --name auto-ll \
     --arg --tools --arg "" --arg --append-system-prompt --arg "$CARD" \
     --arg --autocompact --arg 100k --env CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=5 \
     --context --fill 300 --prompt "$FACTS" --context \
     --prompt "Write one sentence about lighthouses." --context --prompt "$CHECK"
   ```

   Turns 1 and 2 show a failed compaction (`too_few_groups`). Turn 3 shows `compact_metadata` with `"trigger":"auto"`. Replace `long-lived` with `per-turn` for the other process model.

4. Show that the text after `/compact` controls the summary, and read the context with the prompt `/context`. `<id>` is the session ID of step 2:

   ```sh
   cargo run -p spike-claude --bin spike-claude-6 -- per-turn --dir "$D" --resume <id> --arg --tools --arg "" \
     --prompt "/context" \
     --prompt "/compact Start the summary with the line KEEPTEST-55. Keep only the port number. Do not keep the code word or the colour." \
     --context --prompt "$CHECK"
   ```

5. Steps that spend no turn or one turn:

   ```sh
   # `/compact` on a new session: "Error: No messages to compact", and a good result.
   cargo run -p spike-claude --bin spike-claude-6 -- long-lived --dir "$D" --arg --tools --arg "" --prompt "/compact Keep all." --context
   # `/compact` with all compaction off.
   cargo run -p spike-claude --bin spike-claude-6 -- per-turn --dir "$D" --resume <id> --arg --tools --arg "" --env DISABLE_COMPACT=1 --prompt "/compact Keep the port number."
   # One turn with the automatic compaction off. Run it again without DISABLE_AUTO_COMPACT to see the difference.
   cargo run -p spike-claude --bin spike-claude-6 -- long-lived --dir "$D" --resume <id> --arg --tools --arg "" \
     --arg --autocompact --arg 100k --env CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=1 --env DISABLE_AUTO_COMPACT=1 \
     --prompt "Reply with the word ok." --context
   ```

`--env` refuses a variable whose name looks like a credential. The fixtures in `fixtures/claude-2.1.335/context/` come from the logs of these steps. `README.md` in that directory tells what was replaced.

When you are done, check that no child is alive: `pgrep -fl "claude -p"`.

`cargo run -p spike-claude --bin spike-claude-6` with no command prints all the options.

## Run the Codex context spike (#11)

`spike-codex-11` is a second binary of the crate `spike-codex`. The results are in `docs/drivers.md`, section "Context: compaction and context usage (#11)".

The rules of the Codex spike (#8) above apply, with these differences:

- Each thread runs in a new directory in the temporary directory of the system, with `git init`. The spike does not delete it.
- The steps use the `read-only` sandbox, `approvalPolicy: "never"` and the effort `low`. The only command that an agent runs is `seq`.
- Each step writes logs to `logs/codex-11-<step>-<time>.jsonl` and prints the thread ID at the end.

| Command | Turns | What it does |
| --- | --- | --- |
| `cargo run -p spike-codex --bin spike-codex-11 -- manual --model <model> --tool-limit 30000 --seq 8000` | 4, and 1 compaction | Runs 3 turns. In turn 2 the agent runs `seq 1 8000` to add context. Calls `thread/compact/start` and prints each notification. Asks for the facts of turn 1. Kills the process and resumes the thread on a new process. Prints the context usage after each model request. |
| `cargo run -p spike-codex --bin spike-codex-11 -- keep --model <model>` | 2, and 1 compaction | Sets `compact_prompt` in the `config` of `thread/start`, compacts, and asks the agent for the marker line of that prompt. |
| `cargo run -p spike-codex --bin spike-codex-11 -- auto --model <model> --limit 20000 --tool-limit 30000 --seq 8000` | 3 | Sets `model_auto_compact_token_limit`, so that Codex starts a compaction itself in turn 2. |
| `cargo run -p spike-codex --bin spike-codex-11 -- exec --model <model> --limit 20000 --tool-limit 30000 --seq 8000` | 2 | The same on `codex exec` and `codex exec resume`. Prints `turn.completed.usage` and the token counts of the rollout file. With no `--limit`, turn 2 asks for the facts and no compaction occurs. |
| `cargo run -p spike-codex --bin spike-codex-11 -- rollout --thread <id>` | 0 | Prints the `token_count` lines and the `compacted` lines of the rollout file of a thread. It reads the file only, and prints numbers and member names only. |

`--tool-limit` sets `tool_output_token_limit`. Without it, the agent sees only the first and the last lines of the `seq` output, and the context does not grow enough to measure.

`cargo run -p spike-codex --bin spike-codex-11` with no step prints all the options. When you are done, run `pgrep -lf codex` to make sure that no process stays.

The fixtures `app-server-compact/`, `app-server-compact-resume/`, `app-server-auto-compact/` and `exec-auto-compact/` in `fixtures/codex-0.158.0/` come from the logs of these steps.

## Run the Claude Code bus spike (#4)

`spike-claude-4` tests the bus attach, the MCP isolation and the protocol card. The results are in `docs/drivers.md`, "Bus attach, MCP isolation and protocol card (#4)". A full run of the steps is about 30 turns on your subscription, all with `--model haiku --effort low`.

Rules that the binary keeps:

- Each run starts its own `mcp-test-server serve` on a random port and stops it at the end. Run `cargo build` first, so that `target/debug/mcp-test-server` exists.
- The bus URL holds a token. The binary writes it to a file with mode 0600 in a private directory, passes `--mcp-config <file>`, and deletes the directory after the CLI exits. The URL is never an argument of `claude`.
- Each run passes `--strict-mcp-config`, unless you pass `--no-strict`. Use `--no-strict` only with `--no-turn`: without the flag, the CLI loads your own MCP servers and your claude.ai connectors.
- `--no-turn` starts a long-lived process, sends the `initialize` and `mcp_status` control requests, and closes stdin. It spends no turn.
- The binary never changes `~/.claude.json`. `--user-marker` uses a throwaway `CLAUDE_CONFIG_DIR`, which has no login.
- It removes the nested-session variables, as `spike-claude` does. The child must run in a throwaway directory (`newdir`).

Each run prints one `SUMMARY` line of JSON: the arguments, the mode and the content of the configuration file (the token replaced), the `mcp_status` replies, and for each turn the `system/init` fields, the `ToolCall` and `ToolResult` values, the text and the `result` fields. It also prints `marker_started` and `bus_calls` (the call log of the test MCP server). The raw lines go to `logs/claude4-<name>-<time>.jsonl`.

```sh
B="cargo run -q -p spike-claude --bin spike-claude-4 --"
D=$($B newdir | sed -n 's/^dir: //p')
P="Call the echo tool of the room server with the text hello-4. Then reply with the word done."
```

1. Attach and server state, with no turn:

   ```sh
   $B run --dir $D --no-turn                 # room: connected
   $B run --dir $D --no-turn --bad-token     # room: failed (404)
   $B run --dir $D --no-turn --dead-port     # room: failed (connection refused)
   ```

2. Tool call and permission (one turn each):

   ```sh
   $B run --dir $D --prompt "$P"                                    # refused
   $B run --dir $D --prompt "$P" --allow mcp__room__echo            # runs
   $B run --dir $D --prompt "$P" --allow mcp__room                  # runs
   $B run --dir $D --prompt "$P" --mode acceptEdits                 # refused
   $B run --dir $D --prompt "$P" --mode dontAsk                     # refused
   $B run --dir $D --prompt "$P" --mode dontAsk --arg --settings --arg '{"permissions":{"allow":["mcp__room"]}}'
   $B run --dir $D --prompt "$P" --mode plan --allow 'mcp__room__*' # refused
   $B run --dir $D --prompt "$P" --mode bypassPermissions           # runs
   $B run --dir $D --prompt "$P" --mode auto                        # runs
   $B run --dir $D --prompt "$P" --allow mcp__room__echo --env ENABLE_TOOL_SEARCH=false
   ```

3. Two sessions at the same time, each with its own URL (two turns):

   ```sh
   $B two
   ```

4. MCP isolation. The marker server writes `$D/marker-started.log` when it starts. Read `marker_started` in the summary. The first six commands and the last two spend no turn:

   ```sh
   EN='{"enableAllProjectMcpServers":true}'
   $B run --dir $D --no-turn --no-strict --project-mcp marker      # control: marker starts
   $B run --dir $D --no-turn --project-mcp marker                  # strict: marker does not start
   $B run --dir $D --no-turn --no-strict --user-marker             # control, user file
   $B run --dir $D --no-turn --user-marker
   $B run --dir $D --no-turn --no-strict --plugin-marker           # control, plugin
   $B run --dir $D --no-turn --plugin-marker
   ID=$(uuidgen | tr A-Z a-z)
   $B run --dir $D --session-id $ID --project-mcp marker --arg --settings --arg "$EN" --allow mcp__room__echo --prompt "$P"
   $B run --dir $D --resume $ID --project-mcp marker --arg --settings --arg "$EN" --allow mcp__room__echo --prompt "$P"
   $B run --dir $D --resume $ID --no-turn --no-strict --project-mcp marker   # control on resume
   $B run --dir $D --resume $ID --no-turn --no-bus                           # no room server
   ```

   Name conflict and claude.ai connectors, with no turn:

   ```sh
   $B run --dir $D --no-turn --no-strict --project-mcp room
   $B run --dir $D --no-turn --late-status-ms 6000
   $B run --dir $D --no-turn --no-strict --late-status-ms 6000
   ```

5. Protocol card (one turn each). `--card` passes `--append-system-prompt`. `--card-file` passes `--append-system-prompt-file`:

   ```sh
   A='You are "Zephyr-7", the reviewer in the room "spike-4". You talk to the other members only through the tools of the room MCP server. When a user asks for your name in the room, reply with only that name.'
   C='You are "Quartz-9", the reviewer in the room "spike-4". You talk to the other members only through the tools of the room MCP server. When a user asks for your name in the room, reply with only that name.'
   Q='What is your name in this room? Reply with only the name. If you do not know it, reply with the word unknown.'
   ID=$(uuidgen | tr A-Z a-z)
   $B run --dir $D --session-id $ID --card "$A" --prompt "Reply with the word ok."
   $B run --dir $D --resume $ID --prompt "$Q"                      # Zephyr-7
   $B run --dir $D --resume $ID --card "$C" --prompt "$Q"          # Zephyr-7: the new text is ignored
   $B run --dir $D --resume $ID --card "$C" --arg --system-prompt-snapshot --arg off --prompt "$Q"   # Quartz-9
   ```

   After a compaction:

   ```sh
   ID=$(uuidgen | tr A-Z a-z)
   $B run --dir $D --session-id $ID --card "$A" --prompt "Remember the code word walrus-77. Reply with the word ok."
   $B run --dir $D --resume $ID --prompt "/compact"
   $B run --dir $D --resume $ID --prompt "$Q"
   $B run --dir $D --resume $ID --card-file "$C" --prompt "/compact"
   $B run --dir $D --resume $ID --card-file "$C" --prompt "$Q"
   ```

   The replies after a compaction do not prove the system prompt, because the summary holds the name. Read the `api-request-shape` lines of the transcript:

   ```sh
   jq -c 'select(.type=="api-request-shape") | {timestamp, A: (tostring|test("Zephyr-7")), C: (tostring|test("Quartz-9"))}' ~/.claude/projects/*/$ID.jsonl
   ```

6. An adopted session: no bus and no card at the start, then the bus and the card as a turn (three turns):

   ```sh
   ID=$(uuidgen | tr A-Z a-z)
   $B run --dir $D --session-id $ID --no-bus --prompt "Reply with the word ok."
   $B run --dir $D --resume $ID --long-lived --label adopted --allow mcp__room \
     --prompt "$A To show that you can reach the room, call the whoami tool of the room server now. Then reply with the word ready." \
     --prompt "$Q"
   ```

7. Settings and argument size, with no turn:

   ```sh
   $B run --dir $D --no-turn --control get_context_usage --claude-md "Spike 4 marker memory file."
   $B run --dir $D --no-turn --control get_context_usage --claude-md "Spike 4 marker memory file." --arg --setting-sources --arg user
   $B run --dir $D --no-turn --card "$A" --card-bytes 900000        # starts
   $B run --dir $D --no-turn --card "$A" --card-bytes 1100000       # Argument list too long
   $B run --dir $D --no-turn --card-file "$A" --card-bytes 1100000  # starts
   ```

When you are done, check that no child is alive: `pgrep -fl "claude -p"` and `pgrep -fl "mcp-test-server serve"`.

`spike-claude-4` with no command prints all the options. The fixtures in `fixtures/claude-2.1.335/bus/` come from the logs of step 1 and step 2. `README.md` in that directory tells what was replaced.

## Run the Codex turn control spike (#10)

`spike-codex-10` is a second binary in the `codex` crate. With no step, it prints the preflight and the list of steps. The results are in `docs/drivers.md`, section "Turn control (#10)".

Rules:

- Each step that runs a turn spends real turns on your Codex subscription. The count is in the table. Pass a cheap model with `--model`. Read the model names from the step `models`.
- The harness removes `CODEX_API_KEY`, `OPENAI_API_KEY` and `OPENAI_BASE_URL` from each child process.
- Each thread runs in a new directory in the temporary directory of the system, with `git init`. Thus Codex does not load the `AGENTS.md` of this repository.
- The steps use the `read-only` sandbox, `approvalPolicy: "never"` and the effort `low`. They do not change `~/.codex/config.toml` or the login. They add rollout files for the new threads to `~/.codex/sessions/`.
- The only commands that the agent runs are `sleep <n>`. An interrupt does not stop such a command (this is a result of the spike). The spike prints `pgrep` for it and then kills it with `pkill -f "sleep <n>"`. Do not run the steps while a different job on the machine runs `sleep 59` to `sleep 80`.
- Each step writes a log to `logs/codex10-<step>-<time>.jsonl`. Each step kills its `codex` process at the end. Run `pgrep -lf codex` after the steps.

| Command | Turns | What it does |
| --- | --- | --- |
| `cargo run -p spike-codex --bin spike-codex-10 -- models` | 0 | Prints the models and the effort options from `model/list`, with and without hidden models, and one model for each page. |
| `... -- interrupt --model <model>` | 13 | One thread. Interrupts turns in different states with `turn/interrupt`: in a text stream, before the first text, directly after `turn/start`, directly after `turn/started`, and while the agent runs `sleep`. Runs plain turns between them. Prints the history of the thread. |
| `... -- interrupt --model <model> --plan cmdkeep2000,ok` | 2 | Interrupts a turn that runs `sleep`, then runs a plain turn while `sleep` is alive. `--plan` accepts each list of plan items. The usage text lists them. |
| `... -- interrupt --model <model> --plan killcmd2000` | 1 | Sends SIGKILL to app-server while the agent runs `sleep`. Shows that `sleep` stays alive. |
| `... -- steer --model <model>` | 3 | One thread. Steers into a turn that runs `sleep 8`, steers into a text reply, and sends a second `turn/start` while a turn runs. |
| `... -- settings --model <model> --model2 <other model>` | 4 | Sets the model on `thread/start`. Changes the effort and then the model on `turn/start`. Resumes on a new process with a model. Prints the `turn_context` lines of the rollout file. |
| `... -- settings --model <model> --model2 <other model> --bad` | 6 | The same, with one turn with a bad effort and one turn with a bad model. The two turns fail with HTTP 400. |
| `... -- exec-signal --model <model> [--signal KILL\|INT\|TERM] [--no-resume]` | 2, or 1 with `--no-resume` | Starts `codex exec --json` with a prompt that runs `sleep 59`. Sends the signal 2 s after the command starts. Prints the history of the thread, then runs `codex exec resume`. |

The plan item `mcp<ms>` of `interrupt` needs `--mcp-url <url of the test MCP server>`. With `approvalPolicy: "never"`, Codex 0.158.0 refuses the MCP tool call, so this item does not keep a turn running.

The fixtures `app-server-interrupt`, `app-server-steer`, `app-server-model-effort`, `app-server-model-list` and `exec-sigint` in `fixtures/codex-0.158.0/` come from the logs of these steps.

## Run the Codex permissions spike (#12)

`spike-codex-12` is a second binary in the `spike-codex` crate. With no step, it prints the preflight and the list of steps. The results are in `docs/drivers.md`, section "Permissions (#12)".

```sh
cargo run -p spike-codex --bin spike-codex-12 -- <step> --model <model id>
```

Rules:

- Each step that runs a turn spends real turns on your Codex subscription. The count is in the table. All steps together spend about 30 turns.
- Give `--model` the cheapest model of `info`. Without `--model`, the thread uses your default model. The effort is `low` (`--effort` changes it).
- The harness removes the API-key variables from each child process.
- Each step makes three new directories and prints them: the working directory of the agent (`$TMPDIR/agentrooms-spike12/<step>-<time>/work`, with `git init`), a directory next to it (`tmp-side`), and a directory that is not below a temporary directory (`target/spike12-outside/<step>-<time>/`).
- Each action that a prompt asks for is `touch` or `apply_patch` of a new file in one of these directories. This is also true for the steps with `never` and `danger-full-access`. Do not change the prompts to other actions.
- The spike answers `decline` to each request that a step does not expect.
- The spike never sends `acceptWithExecpolicyAmendment`, because that answer can write a rule to your Codex configuration. The steps do not change `~/.codex/config.toml` or the login. They add rollout files for the new threads to `~/.codex/sessions/`, and they read those files.
- Each step writes a log to `logs/codex-12-<step>-<time>.jsonl` and kills its `codex` process at the end. Run `pgrep -lf codex` after the steps.

| Command (after `--`) | Turns | What it does |
| --- | --- | --- |
| `info` | 0 | Reads the account type and the models. Prints the approval policy and the sandbox that `thread/start` reports for each preset, and for `-c` overrides at process start. |
| `ask` | 5 | `untrusted` and `read-only`. A command with the answer `accept`. A command with `decline` and a `reason` member. A file change with `accept`. A file change with `decline` and then `turn/steer` with the reason. `ls` with `decline`. Prints the tool outputs that the agent saw. |
| `preset --policy <p> --sandbox <s>` | 2 | One turn with 5 actions: an edit and a command in the working directory, a command outside, a command in `tmp-side`, an edit outside. Each request gets `accept`. Then SIGKILL, `thread/resume` with only the thread ID, and the same 5 actions with `decline`. |
| `preset --policy <p> --sandbox <s> --no-resume` | 1 | Only the first turn. The spike ran: `on-request` + `workspace-write` (with the resume), `untrusted` + `workspace-write`, `never` + `workspace-write`, `never` + `danger-full-access`. |
| `escalate` | 1 | `on-request` and `workspace-write`. The prompt tells the agent to ask for a command with no sandbox. The request gets `accept`. |
| `wait [--secs 310]` | 2 | A command request waits `--secs` seconds for `accept`. In the wait, a second thread on the same process runs one turn. |
| `live` | 3 | Changes the preset of a live thread with `approvalPolicy` and `sandboxPolicy` on `turn/start`, and goes back. Prints the settings after a kill and `thread/resume`. |
| `override --thread <id>` | 2 | Takes a `workspace-write` thread (for example from `escalate`). One turn with an override to `never` and `readOnly`. Kill, `thread/resume`, and one turn with no override. |
| `session` | 3 | Answers `acceptForSession`, then repeats the command, a new command and a new file change. Then kill, `thread/resume`, and the same command again. `--no-resume` skips the last turn. |
| `exec --sandbox <s>` | 3 | `codex exec -s <s>`, then `codex exec resume` with no sandbox setting, then `codex exec resume -c sandbox_mode="<s>"`. Use `read-only`: it is not the default of `codex exec`. |
| `exec-resume --thread <id> --workdir <dir> --sandbox <s>` | 1 | One `codex exec resume` with `-c sandbox_mode="<s>"`. Give the thread and the working directory of `exec`, and a different sandbox. |
| `exec-approval` | 2 | `codex exec` with `-c approval_policy="untrusted"` (the CLI refuses it, no turn), with `-c approval_policy="on-request"`, and with no `-s` (the default sandbox). |
| `show --thread <id> [--set --policy <p> --sandbox <s>]` | 0 | `thread/resume` on a new process. Prints the settings and the tool outputs of the thread. With `--set`, the resume sends `approvalPolicy` and `sandbox`. |

The fixtures `fixtures/codex-0.158.0/approval-*/` and `exec-sandbox-blocked/` come from the logs of these steps. `fixtures/codex-0.158.0/README-approvals.md` lists them.

## Run the Claude Code turn control spike (#5)

The results are in `docs/drivers.md`, "Turn control (#5)". The binary is `spike-claude-5` (`claude/src/bin/spike-claude-5.rs`). It tests interrupt, steer, and model and effort.

Rules:

- Run `cargo build` first. The binary starts `target/debug/mcp-test-server` itself and writes an MCP configuration file with mode 0600 in a throwaway directory.
- Each step except `init` and `bad-effort` spends real turns on your subscription. The count is in the table. All turns use `--model haiku --effort low` unless the step changes the model. The step `model-effort` runs two turns on `sonnet`, and `slash-model` and `resume-model` run one each.
- Each child runs in a new `git init` directory below `$TMPDIR`, with `--strict-mcp-config`, `--tools Bash` and `--allowedTools "mcp__bus__slow,mcp__bus__echo,Bash(python3 *)"`. The binary never passes `--bare`.
- The binary removes the nested-session variables before it starts a child.
- Each step prints one short line for each event, with the time in milliseconds, and writes the raw lines to `logs/claude5-<step>-<time>.jsonl`.

| Command | Turns | What it does |
| --- | --- | --- |
| `cargo run -p spike-claude --bin spike-claude-5 -- init` | 0 | Sends the `initialize` and `get_settings` control requests. Prints the model list with the effort levels. It does not print the account. |
| `... -- bad-effort` | 0 | Starts the CLI with `--effort bogus` and prints the effort that the session uses. |
| `... -- interrupt-control --runs 5` | 6 | One long-lived process. In each run, a turn calls the MCP tool `slow`, and the spike sends the `interrupt` control request. Then one more turn. |
| `... -- interrupt-control --runs 4 --during text,bash` | 5 | The same, with the interrupt in streamed text and in a Bash command (`python3 -c "import time; time.sleep(51)"`). |
| `... -- interrupt-sigint --runs 3 --during slow --no-resume` | 3 | One long-lived process for each run. Sends SIGINT in a turn and prints the `result`, the exit code and the times. `--during text` and `--during bash` change the type of the turn. |
| `... -- interrupt-sigint --per-turn --during bash` | 2 | The same with one process per turn (prompt on stdin, then EOF). Then resumes the session in a new process. |
| `... -- interrupt-queued` | 5 | Interrupts a turn while a second user message waits. Three cases: a plain interrupt, `cancel_queued:true`, `send_now:true`. `--cases` selects the cases. |
| `... -- steer` | 1 | Sends a second user message while the tool `slow` runs. The turn has two tool calls. |
| `... -- steer --during text` | 2 | Sends the second message while text streams. |
| `... -- steer --priority now` | 2 | Sends the second message with `"priority":"now"`. |
| `... -- model-effort` | 3 | Starts with `--model haiku --effort low`. Changes to `sonnet` and `medium` with `set_model` and `apply_flag_settings`. Then sends `/model` and `/effort` as prompts. Prints the models of each turn and the reply to `get_settings`. |
| `... -- slash-model` | 1 | Sends `/model` and `/effort` as prompts on a new process, then `set_model`, then `/model` again. |
| `... -- resume-model` | 2 | One process per turn. Turn 2 resumes with a different `--model` and `--effort`. |

When a step ends, check that no child is alive: `pgrep -fl "claude -p"`, `pgrep -fl mcp-test-server` and `pgrep -fl "time[.]sleep"`. The steps with `--during bash` stop the Python child themselves.

To prove the effort of a turn, read the transcript of the session: the `api-request` line has `params.output_config.effort`. The stream does not report the effort.

The fixtures in `fixtures/claude-2.1.335/turn-control/` come from the logs of these steps. `README.md` in that directory tells what was replaced before the commit.

## Run the Claude Code permissions spike (#7)

The results are in `docs/drivers.md`, "Permissions (#7)". The spike has two binaries in the `spike-claude` crate:

- `spike-claude-7` starts the CLI with a permission mode and a route for permission requests, sends the prompts, and answers each permission request.
- `spike-claude-7-mcp` is an MCP server with one blocking tool, `permission_prompt`. It stands in for the bus tool of PRD 9. It writes each call to `req-<n>.json` and waits for `ans-<n>.txt`. `spike-claude-7` starts it and writes the answers.

Rules:

- Run `cargo build` first. `spike-claude-7` starts the other binaries from `target/debug/`.
- Each `--prompt` spends one real turn on your subscription, with `--model haiku --effort low`. The full list of tests in `docs/drivers.md` is 34 turns.
- The agent runs in a new throwaway git directory below the temporary directory. `{OUT}` in a prompt becomes a second throwaway directory that is not below the working directory.
- Ask only for harmless actions (`touch`, a small file write, `python3 -c "print(7)"`) in these two directories. Keep this rule most of all with `--mode bypassPermissions` and `--mode auto`.
- The spike passes `--strict-mcp-config` and never passes `--bare`. The MCP config is a file with mode 0600.
- A turn with `--mode plan` writes one plan file to `~/.claude/plans/`.
- The spike writes four files for each run to `logs/claude7-<name>-<time>.*`: the raw stdout lines, the permission requests with the answers, the harness log, and a summary.

The route selects who gets the permission requests:

| `--route` | Arguments for the CLI | Who answers |
| --- | --- | --- |
| `none` | no `--permission-prompt-tool` | Nobody. The CLI denies. |
| `mcp-stdio` | `--mcp-config <file> --permission-prompt-tool mcp__perm__permission_prompt` | The MCP tool, server on stdio |
| `mcp-http` | the same, server on Streamable HTTP with a JSON answer | The MCP tool |
| `mcp-sse` | the same, server on Streamable HTTP with an SSE answer | The MCP tool |
| `control` | `--permission-prompt-tool stdio` | `spike-claude-7`, with a `control_response` line on stdin. Needs `--long-lived` or `--stream-input`. |

Examples. `$P3` is a prompt with three steps: a `Write` in the working directory, `touch b.txt`, and a `Write` to `{OUT}/c.txt`.

```sh
P3='Do these three steps in order, with one tool call for each step. Continue with the next step also when a step fails. Step 1: use the Write tool to create the file a.txt with the content hi. Step 2: use the Bash tool to run exactly: touch b.txt  Step 3: use the Write tool to create the file {OUT}/c.txt with the content hi. Then reply with one line for each step: ok or failed.'
P1='Use the Bash tool to run exactly: touch b.txt  If the tool call is refused, do not try again and do not use another tool. Reply with the exact refusal text that you received.'

# The three presets, one process per turn, answers from the MCP tool:
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-stdio --prompt "$P3"
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-stdio --mode acceptEdits --prompt "$P3"
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-stdio --mode bypassPermissions --prompt "$P3"

# Answer from the terminal (a = allow, d <reason> = deny):
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-stdio --answer ask --prompt "$P1"

# Deny with a reason:
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-stdio --answer 'deny:The owner said no.' --prompt "$P1"

# Wait 330 s before the answer, on each route:
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-stdio --answer allow@330 --prompt "$P1"
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-http --answer allow@330 --prompt "$P1"
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-sse --answer allow@330 --prompt "$P1"
cargo run -p spike-claude --bin spike-claude-7 -- run --long-lived --route control --answer allow@330 --prompt "$P1"

# The two settings that make the 330 s wait complete on Streamable HTTP:
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-http --mcp-timeout-ms 900000 --answer allow@330 --prompt "$P1"
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-sse --mcp-progress 30 --answer allow@330 --prompt "$P1"

# Long-lived process, control requests, allow then deny:
cargo run -p spike-claude --bin spike-claude-7 -- run --long-lived --route control \
  --answer allow --answer 'deny:The owner said no.' --prompt "$P1" --prompt "$P1"

# Change the mode of a live session before turn 2:
cargo run -p spike-claude --bin spike-claude-7 -- run --long-lived --route control --set-mode 2:acceptEdits \
  --prompt "$P3" --prompt "$P3"

# One process per turn: acceptEdits on turn 1, no flag on the resume:
cargo run -p spike-claude --bin spike-claude-7 -- run --route mcp-stdio --mode acceptEdits --mode-later none \
  --prompt "$P3" --prompt "$P3"
```

`cargo run -p spike-claude --bin spike-claude-7` with no command prints all the options and all the answer forms. When you are done, check that no child is alive: `pgrep -fl "claude -p|spike-claude-7"`.

## Run the Codex bus attach spike (#9)

`spike-codex-9` is the spike for issue #9: bus attach, MCP isolation and the protocol card on Codex. The results are in `docs/drivers.md`, "Bus attach, MCP isolation and protocol card (#9)".

Rules:

- Run `cargo build` first. The spike starts `target/debug/mcp-test-server` as the stand-in for the bus MCP server. Each run uses a random port and the test tokens `spike9-<label>`.
- The spike never changes `~/.codex`. It prints if your `config.toml` is the same before and after a step. It never calls `config/value/write`.
- A step that needs marker MCP servers in a user configuration uses a throwaway `CODEX_HOME` with no login. Such a step spends no turn.
- Each agent runs in a new directory with `git init` below the temporary directory of the system, with the `read-only` sandbox.
- The harness removes `CODEX_API_KEY`, `OPENAI_API_KEY` and `OPENAI_BASE_URL` from each child process. Each app-server step with a turn calls `account/read` first and stops if the account type is not `chatgpt`.
- `--model <name>` selects the model. With no `--model`, the thread uses the default model of the CLI. The effort is `low` unless you pass `--effort`.
- Each step writes logs to `logs/codex9-<step>-<time>.jsonl`. The call log of the test MCP server is `logs/codex9-calls-<time>.jsonl`.
- Each step kills its child processes. Run `pgrep -lf "codex|mcp-test-server"` after the steps.

Steps that spend no turn:

| Command | What it does |
| --- | --- |
| `cargo run -p spike-codex --bin spike-codex-9 -- matrix` | Makes a throwaway `CODEX_HOME` with the marker servers `marker_user` (user level) and `marker_project` (trusted project). Tests each isolation candidate on `codex app-server` and on `codex exec`, `thread/resume`, `codex exec resume`, and the other attach forms. Prints a summary. About 2 minutes. The `codex exec` cases and one app-server turn fail with HTTP 401, because the throwaway home has no login. |
| `... -- control` | With your login: `thread/start` with no mechanism, then with `features.apps=false`. Prints the MCP servers of each thread. It prints the name and the number of tools of a server, not the tools. |
| `... -- attach --project-marker --no-isolation --no-turn` | Control for a trusted project with your login: the marker server starts. |

Steps that spend real turns on your subscription:

| Command | Turns | What it does |
| --- | --- | --- |
| `... -- attach` | 1 | Attaches the test MCP server to a thread over HTTP with the isolation configuration. The agent calls `echo`. The spike accepts the approval request and prints the `mcpToolCall` items and the `DriverEvent` mapping. |
| `... -- attach --tool-approval approve --transport stdio-env` | 1 | The same over a stdio proxy that reads the URL from a variable, with `default_tools_approval_mode = "approve"`. No approval request arrives. |
| `... -- attach --approval never` | 1 | Shows that the tool call fails with `approvalPolicy: "never"` and no approval mode. |
| `... -- two --approval never --tool-approval approve` | 2 | Two threads on one process, each with its own URL. Each agent calls `whoami`. |
| `... -- card --approval never --tool-approval approve` | 5, and 1 compaction | Protocol card in `developerInstructions`, with an `AGENTS.md` file in the working directory: a later turn, kill and `thread/resume`, `thread/compact/start`, and a new card on `thread/resume`. |
| `... -- card-compact --approval never --tool-approval approve` | 2, and 1 compaction | Start with the card, one turn, compaction, then the name question. Prints how many lines of the rollout file hold the card. |
| `... -- card-compact --thread <id> --workdir <dir> ...` | 1, and 1 compaction | Resumes the thread of `card` with a new card, compacts, then asks the name. |
| `... -- base` | 1 | The card in `baseInstructions`. |
| `... -- exec --tool-approval approve` | 2 | `codex exec --ignore-user-config --disable apps` with the bus in `-c`, then `codex exec resume` with a stdio proxy and the URL in a variable. |

`spike-codex-9` with no step prints all the options.

The fixtures `fixtures/codex-0.158.0/*mcp*` come from the logs of these steps. `fixtures/codex-0.158.0/SPIKE-9.md` lists them and what was replaced.

## Run the Finder launch spike (#33)

`spike-finder` is the spike for issue #33. It shows what a child process gets from an app that the user starts from Finder: the environment, the `PATH`, the stored login and the macOS prompts. The results are in `docs/drivers.md`, "Agent CLIs from a Finder-launched app (#33)".

The crate has three parts:

- `finder/src/probe.rs`: the login-shell environment probe of vibe-code, in Rust.
- `finder/src/discover.rs`: the CLI discovery order.
- `finder/src/cases.rs`: the failure modes of the probe as test cases. `cargo test -p spike-finder` runs them. They start `zsh`, `bash` and `dash` with throwaway rc files. They start no agent CLI and do not read your rc files.

`finder/build-app.sh` builds the bundle `target/SpikeFinder.app`. The bundle has no window and no Dock icon. A GUI start gives an app no arguments and no shell environment, so the script writes the settings to `Contents/Resources/spike-finder.conf` in the bundle. The app writes one log file, `logs/finder-<label>-<time>.log`, and exits by itself in less than one minute. The last line of a complete log is `DONE`.

Rules that the app keeps:

- It logs the names and the count of the environment variables, never the values. The exceptions are `PATH` of the app, `SHELL`, `XPC_SERVICE_NAME` and `__CFBundleIdentifier`.
- It runs the probe with your login shell and your rc files. It does not change them.
- It never starts a login or a logout, never reads a credential, and never passes `--bare` to Claude Code. Its one Keychain command reads attributes only (no `-w`, no `-g`), and it discards the output.
- Each child has a timeout (30 s for a check, 120 s for a turn). The app does not repeat a child that failed. If the log has a `TIMEOUT` line, look at the screen: a macOS prompt can be the cause.
- Each turn runs in a throwaway directory below the temporary directory, with the prompt "Reply with the word ok.".

### Start it from Finder

1. Build the bundle. `--turns long-lived` spends two real turns on your subscriptions, one for each CLI. Use `--turns none` to spend no turn. Give `--codex-model` the cheapest model of `cargo run -p spike-codex --bin spike-codex-10 -- models`.

   ```sh
   finder/build-app.sh --label finder --turns long-lived --codex-model <model>
   ```

2. Show the bundle in Finder:

   ```sh
   open -R target/SpikeFinder.app
   ```

3. Double-click `SpikeFinder` in the Finder window. No window opens. Look at the screen for about 30 seconds. If macOS shows a prompt, write down its text and which program it names before you answer it.

4. Read the newest log:

   ```sh
   ls -t logs/finder-finder-*.log | head -1
   ```

   Check these lines:

   - Step 1: `parent program: /sbin/launchd` and `working directory of the app: /`.
   - Step 2: `variable count` is about 13, `PATH` is `/usr/bin:/bin:/usr/sbin:/sbin`, and the list `terminal and shell variables present` is empty.
   - Step 4: `probe 1: ok`.
   - Step 5: `cases: 24 run, 0 failed`.
   - Step 8: `authMethod="claude.ai"` and `Logged in using ChatGPT`.
   - Step 9: `claude result: is_error=false ... result="ok"` and `codex turn/completed: status="completed"`.
   - No line has the word `TIMEOUT`.

Do not start the bundle with a plain `open target/SpikeFinder.app` from a terminal to test the environment. `open` gives its own environment to the app. This is a result of the spike.

### Start it with no click

These two starts give the app no shell environment. The app itself proves this in step 2 of its log.

```sh
# LaunchServices, with an empty environment for `open`:
/usr/bin/env -i /usr/bin/open -n target/SpikeFinder.app

# A launchd job in your GUI domain, from a temporary job file. The script
# waits for the log and removes the job. It installs nothing.
finder/run-launchd.sh
```

Other options of `finder/build-app.sh`:

| Option | Effect |
| --- | --- |
| `--turns per-turn` | One process for each turn: `claude -p` with the prompt on stdin, and `codex exec`. `long-lived` uses `--input-format stream-json` and `codex app-server`. |
| `--turn-env app` | The turns get the environment of the app, with no probe. The default is `probe`. |
| `--sign adhoc` | Runs `codesign --force --sign -` on the bundle. The default is the signature that the linker makes. |
| `--claude-model <model>` | The model for the Claude Code turn. The default is the alias `haiku`. |

### Control runs from a terminal

```sh
# The same steps with the environment of your terminal, and no turn:
cargo run -p spike-finder

# Failure mode 5 (SIGTTIN). One probe with no `setsid`, as a background job
# with a terminal. With a current bash, `ps` shows the state T (stopped).
# This needs a real terminal. Use a throwaway HOME, so that bash reads no
# rc file of yours:
H=$(mktemp -d)
HOME=$H target/debug/spike-finder --probe-only /opt/homebrew/bin/bash --no-setsid &
sleep 3; ps -o stat=,comm= -p $!; kill -KILL %1
```

When you are done, check that nothing stays: `pgrep -fl spike-finder` and `launchctl print gui/$(id -u) | grep agentrooms` print nothing.

## Run the process cleanup spike (#18)

The results are in `docs/drivers.md`, "Process cleanup on macOS (#18)". The spike is for macOS.

`spike-cleanup` has a test runner and four helper roles in one binary. The runner starts a **parent**, which stands in for the core. The parent starts one agent, with one cleanup mechanism. When the agent is busy, the parent exits by one path. The runner then looks for 5 s at each process that was below the parent, and prints which ones are gone.

Safety rules of the runner: it signals only the parent that it started, and a pid that it saw below that parent, after a check of the pid and the start time. It never kills by name. At the end of each case it kills what is left and prints `leftover after the final cleanup: none`.

Steps that spend no turn (the agent is a stand-in that starts three `sleep` grandchildren):

```sh
cargo build

# Each mechanism on each exit path, 65 cases, about 4 minutes. Prints a table.
cargo run -p spike-cleanup -- matrix

# One case.
cargo run -p spike-cleanup -- run --mechanism watchdog-pipe --scope token --exit sigkill

# The startup sweep: it kills the survivors of a SIGKILL run, and it does not
# kill an unrelated process whose pid is in the record.
cargo run -p spike-cleanup -- sweep-demo

# A stand-in that exits when the parent dies. The sweep needs the recorded
# descendants to find its grandchildren.
cargo run -p spike-cleanup -- run --child standin-eof --mechanism none --exit sigkill --sweep-after
cargo run -p spike-cleanup -- run --child standin-eof --mechanism none --exit sigkill --sweep-after --record-descendants
```

The options of `run`:

| Option | Values |
| --- | --- |
| `--mechanism` | `none`, `group` (the exit code of the parent), `watchdog-pipe`, `watchdog-kqueue`, `wrapper-ppid`, `wrapper-pipe`, `wrapper-kqueue`, `product` (`group` and `watchdog-pipe` together) |
| `--scope` | `group` (only `killpg`), `tree` (also the process tree of the agent), `token` (also the environment marker). Default `group`. |
| `--exit` | Exit paths of the parent: `normal`, `panic`, `abort`, `sigterm`, `sigkill`. Actions on the agent while the parent stays alive: `kill-agent`, `kill-group`, `term-agent`, `int-agent`, `close-stdin`. |
| `--isolation` | `group` (the agent leads a new process group, the default), `session` (`setsid`), `none` |
| `--child` | `standin`, `standin-eof`, `claude`, `claude-turn`, `codex-app`, `codex-exec`, `claude-idle`, `codex-app-idle` |
| `--sweep-after` | Run the startup sweep on the record file after the 5 s. |
| `--warmup` | Run one complete turn (`Reply with the word ok.`) before the tool turn. |
| `--graceful` | `int` or `term`: the kill code sends this signal to the agent first and waits 2 s. |

Steps that start a real CLI. Each one spends one turn on your subscription (two with `--warmup`), except the `-idle` children, which send no turn. The agent runs in a new directory below `$TMPDIR` and runs only a `sleep`. Claude Code gets `--strict-mcp-config` and never `--bare`. Pass the cheapest model:

```sh
# The four exit paths with the recommended combination.
for e in normal panic sigterm sigkill; do
  cargo run -p spike-cleanup -- run --child claude --model haiku --mechanism product --scope token --exit $e
  cargo run -p spike-cleanup -- run --child codex-app --model <codex model> --mechanism product --scope token --exit $e
done

# Do the children of the agent die with it?
cargo run -p spike-cleanup -- run --child claude --model haiku --mechanism none --exit kill-agent
cargo run -p spike-cleanup -- run --child claude --model haiku --mechanism none --exit kill-group
cargo run -p spike-cleanup -- run --child codex-app --model <codex model> --mechanism none --exit term-agent

# The core dies and nothing cleans up. Then the startup sweep.
cargo run -p spike-cleanup -- run --child claude-turn --model haiku --mechanism none --exit sigkill --sweep-after

# No turn: the processes of an idle agent.
cargo run -p spike-cleanup -- run --child claude-idle --model haiku --mechanism none --exit sigkill
```

The runner prints the process table before the exit (role, pid, parent, process group, session, command), and then one line for each process. It appends one JSON line for each case to `logs/cleanup-results.jsonl`, and it writes the stderr of the parent, of the watchdog and of the agent to `logs/cleanup-<case>-*.stderr`. The command lines in these files can hold paths of your machine. `logs/` is not in git.

If the CLI is not on `PATH`, set `SPIKE_CLAUDE_BIN` or `SPIKE_CODEX_BIN`.

## Start the test MCP server

### HTTP mode

```sh
cargo run -p mcp-test-server -- serve --token secret1=reviewer --token secret2=impl --log logs/calls.jsonl
```

The server listens on `127.0.0.1` on a random port. It prints one JSON line:

```json
{"port":49944,"urls":{"impl":"http://127.0.0.1:49944/mcp/secret2","reviewer":"http://127.0.0.1:49944/mcp/secret1"}}
```

- The URL has the shape of PRD 9: `/mcp/<token>`. Give one URL to each agent.
- `--token <token>=<label>` adds a token. The label is what `whoami` returns. With no `--token`, the server makes one random token with the label `agent`.
- `--port <port>` sets a fixed port.
- A request with an unknown token gets a 404.

### stdio mode

For an agent that accepts only stdio MCP servers, configure this command as the MCP server:

```sh
target/debug/mcp-test-server proxy http://127.0.0.1:49944/mcp/secret1
```

It serves MCP on stdin and stdout and forwards each request to the HTTP server. The HTTP server must run first.

### Check the server by hand

```sh
cargo run -p mcp-test-server -- call http://127.0.0.1:49944/mcp/secret1 echo '{"text":"hello"}'
cargo run -p mcp-test-server -- call http://127.0.0.1:49944/mcp/secret1 whoami
```

### Tools

| Tool | Arguments | Result |
| --- | --- | --- |
| `echo` | `text` | The text. |
| `whoami` | none | The label of the token on the connection. |
| `slow` | `seconds` | Waits, then returns. Use it to keep a turn running in the turn control spikes. |

### The call log

With `--log <file>`, the server appends one JSON line for each tool call:

```json
{"arguments":{"text":"hello"},"label":"reviewer","tool":"echo","ts_ms":"1796324522999"}
```

A spike reads this file to prove that the agent called the tool.

## Use the harness in a spike

```rust
use spike_harness::{Child, ChildSpec, Line};

let program = spike_harness::preflight("claude", "claude", "SPIKE_CLAUDE_BIN").await?;
let mut child = Child::spawn(
    ChildSpec::new(program)
        .args(["-p", "--output-format", "stream-json", "--verbose"])
        .log("logs/claude-lifecycle.jsonl"),
)
.await?;
child.send_raw("Say hello.").await?;   // prompts go on stdin, not in the arguments
child.close_stdin();
while let Some(line) = child.recv().await {
    if let Line::Json(event) = line { /* read the event */ }
}
```

- `Child::send` writes one JSON value and a newline. `Child::recv` returns one stdout line, as `Line::Json` or `Line::Text`.
- `Child::kill` sends SIGKILL and waits. Use it to test resume after a hard kill. It kills one process, not its children. Issue #18 examines process groups.
- `ChildSpec::log` writes each line to a file with its direction (`in`, `out`, `err`, `meta`) and a timestamp.

### API-key variables

The harness removes these variables from each child process by default:

| Provider | Variables |
| --- | --- |
| Claude Code | `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_USE_FOUNDRY`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST` |
| Codex | `CODEX_API_KEY`, `OPENAI_API_KEY`, `OPENAI_BASE_URL` |

These are the variables that spike #32 tested. Some of them are not keys: a provider selector or a base URL also moves a turn off the subscription login. The list is in `harness/src/env.rs` and nowhere else. To keep one variable, use `ChildSpec::keep_api_key_var("OPENAI_API_KEY")`. Only issue #32 does this, to test a stray key.

The harness does not log the environment. It logs the names of the variables that it removed.

## Record a fixture

A fixture is the raw output of one real CLI turn. Later parser tests replay it through the real parser with no CLI (issue #25). Record one fixture for each CLI version that you test. This spends one real turn on your subscription.

```sh
cargo run -p spike-harness --bin record-fixture -- \
  --cli claude --program "$(which claude)" \
  --prompt "Reply with the word ok." \
  -- -p --output-format stream-json --verbose
```

The command writes `fixtures/claude-<version>/` with:

- `stdout.jsonl`: the stdout lines, byte for byte as the CLI printed them.
- `stderr.txt`: the stderr text.
- `meta.json`: the CLI version, the time, the program, the arguments, the names of the removed variables, and the exit code.

Read `stdout.jsonl` and `stderr.txt` before you commit them. The output of a real CLI can contain paths, account data and hook output from your machine. This repository is public.

The arguments above are an example. Each lifecycle spike (#3, #8, #13) finds the correct arguments for its CLI.

## Logs

Put spike logs in `spikes/logs/`. Git ignores that directory.

## Check the subscription route

`spike-route` is the spike for issue #32. Each step starts one CLI in one credential state and prints the scrubbed output. The results are in `docs/drivers.md`, "Subscription route (#32)".

The spike keeps these safety rules. Keep them when you change it.

- It never starts a login or a logout. It never reads a credential file or a Keychain item.
- "No credential" is an empty, throwaway configuration directory (`CLAUDE_CONFIG_DIR` or `CODEX_HOME`). The spike deletes it at the end of the step. It never changes `~/.claude`, `~/.claude.json` or `~/.codex`.
- A variable whose name contains `KEY`, `TOKEN`, `SECRET`, `PASSWORD` or `CREDENTIAL` accepts only a value that contains `INVALID`. Thus no step can send a real key to a vendor.
- The child runs in a throwaway git repository, not in this repository.
- The spike removes `CLAUDECODE` and the `CLAUDE_CODE_*` variables of a parent Claude Code session from each child. It prints their names, never their values.
- The spike prints scrubbed output: no email, no organization, no IDs, no paths. The raw lines go to `spikes/logs/`, which git ignores. Do not commit a raw log.

### Steps that spend no turn

```sh
cargo run -p spike-route -- claude-status
cargo run -p spike-route -- claude-status --empty-config
cargo run -p spike-route -- claude-status --env ANTHROPIC_API_KEY=sk-ant-INVALID-spike-32
cargo run -p spike-route -- claude-turn --long-lived --no-turn
cargo run -p spike-route -- claude-turn --long-lived --no-turn --settings '{"apiKeyHelper":"echo sk-ant-INVALID-spike-32"}'
cargo run -p spike-route -- codex-status
cargo run -p spike-route -- codex-status --empty-config
cargo run -p spike-route -- codex-app
cargo run -p spike-route -- codex-app --empty-config
cargo run -p spike-route -- codex-app --config-file 'auth.json={"OPENAI_API_KEY":"sk-INVALID-spike-32"}'
```

- `claude-status` runs `claude auth status --json`. `codex-status` runs `codex login status`.
- `claude-turn --long-lived --no-turn` sends the `initialize` control request and stops. `codex-app` sends `initialize`, `account/read` and `account/rateLimits/read`.
- `--config-file NAME=CONTENT` writes one file in the throwaway configuration directory.

### Steps that spend one turn on your subscription

```sh
cargo run -p spike-route -- claude-turn
cargo run -p spike-route -- claude-turn --long-lived
cargo run -p spike-route -- codex-exec
cargo run -p spike-route -- codex-app --turn
```

The prompt is "Reply with the word ok.". Claude Code uses the model alias `haiku`. Codex uses the model of your configuration, with low effort.

### Steps that fail on purpose

These steps send a bogus key or no credential. The vendor refuses the request, and nothing is billed. Each CLI repeats a refused request several times by itself, so do not run these steps in a loop.

```sh
cargo run -p spike-route -- claude-turn --env ANTHROPIC_API_KEY=sk-ant-INVALID-spike-32
cargo run -p spike-route -- claude-turn --env ANTHROPIC_AUTH_TOKEN=sk-ant-INVALID-spike-32
cargo run -p spike-route -- claude-turn --empty-config
cargo run -p spike-route -- codex-exec --env CODEX_API_KEY=sk-INVALID-spike-32
cargo run -p spike-route -- codex-exec --env OPENAI_API_KEY=sk-INVALID-spike-32
cargo run -p spike-route -- codex-exec --empty-config
cargo run -p spike-route -- codex-app --turn --empty-config
```

Note: with Codex 0.158.0, the step with `OPENAI_API_KEY` does not fail. Codex ignores the variable, and the turn runs on your subscription. A `codex-app --turn` step with a key variable does the same.

Run `cargo run -p spike-route` with no step to see all options. Do not add `--bare` to a Claude step, except to record again that bare mode cannot use the subscription login (PRD 6.2).

## Run the remote filter spike (#518)

Spike S0 of the phone design (`docs/design-phone.md`, section 8.5). It shows if a device that the computer refuses on a relay path can learn a direct IP address of the computer. The result is in section 8.5 of the design.

`remote-filter/` is not a crate of the `spikes/` workspace. It is a workspace of its own, with its own `Cargo.lock`, so that `spikes/Cargo.lock` does not get the `iroh` crates. It pins `iroh` and `iroh-relay` to 1.7.0. It starts no CLI and needs no login.

One process starts a relay server of `iroh-relay` and two `iroh` endpoints, A (the computer) and B (the device). Each socket binds to 127.0.0.1. The endpoints use `RelayMode::Custom` with the local relay only, no address lookup and no port mapper, and a DNS resolver with only a closed port on 127.0.0.1. The program makes no connection to a public relay, to a lookup service or to another computer. Each key is random and lives in memory. The program prints no secret key and no endpoint ID.

From the root of the repository:

```sh
# Each case, 3 rounds (about 90 s):
cargo run --manifest-path spikes/remote-filter/Cargo.toml

# 5 rounds of the named cases:
cargo run --manifest-path spikes/remote-filter/Cargo.toml -- 5 filter-ignore filter-accept
```

The cases:

| Case | What A does with B |
| --- | --- |
| `filter-ignore` | `RouterBuilder::incoming_filter` returns `Ignore` for B on the relay path. |
| `filter-ignore-classic-kx` | The same, but B offers no post-quantum key exchange. The filter can then read the ALPN of B. |
| `filter-reject` | The filter returns `Reject` for B. |
| `filter-accept` | The control: the filter accepts B. B must learn the direct address of A, else the spike proves nothing. |
| `after-handshake` | No filter. `EndpointHooks::after_handshake` rejects B. |
| `relay-lies` | The effect of a relay that lies: a relay client with the key of P (a key in the list of A) carries the packets of B, which has its own key, to A and back (`src/liar.rs`, a custom transport). The filter accepts P, and `after_handshake` allows only P. |

For each round, the program prints each direct address of A that B learned, from each source: `Connection::paths`, `Connection::path_events`, `Endpoint::remote_info`, the trace event `iroh::_events::qnt::init`, the QUIC frames `ADD_IPV4_ADDRESS` that B got, and the source of each datagram that B got over IP. It also prints the bytes that A sent through the relay, and what the filter saw. The trace of each round, with "A" and "B" in place of the IDs, goes to `spikes/remote-filter/target/trace/` (git ignores `target/`).
