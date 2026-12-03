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
| `acp` | Spike binary for Gemini CLI over ACP. Issues #13 to #17 fill it. |
| `route` | Spike binary `spike-route` for issue #32. It shows which credential a session uses, and what each CLI does with a stray key or with no login. See "Check the subscription route" below. |

## Before you start

1. Install Rust 1.88 or later. With Homebrew: `brew install rustup`, then `rustup default stable`. Homebrew does not put rustup on `PATH`. Add `/opt/homebrew/opt/rustup/bin` to `PATH`.
2. Install the CLIs that you want to drive: `claude`, `codex`, `gemini`.
3. Log in to each CLI with your subscription. The spikes must run on the subscription login, with no API key (PRD 2, D3).

Run all commands from the `spikes/` directory.

## Build and test

```sh
cargo build
cargo test
```

The tests use stand-in processes (`cat`, `sh`, `sleep`). No test starts an agent CLI or spends a turn.

## Run an empty spike binary

```sh
cargo run -p spike-claude
cargo run -p spike-codex
cargo run -p spike-acp
```

Each binary finds its CLI, prints the version, and prints the names of the API-key variables that the harness removes. It prints names only, never values. If the CLI is not on `PATH`, set `SPIKE_CLAUDE_BIN`, `SPIKE_CODEX_BIN` or `SPIKE_GEMINI_BIN` to its path.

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
| Claude Code | `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` |
| Codex | `CODEX_API_KEY`, `OPENAI_API_KEY` |
| Gemini CLI | Not known yet. Issue #13 adds them. |

The list is in `harness/src/env.rs` and nowhere else. To keep one variable, use `ChildSpec::keep_api_key_var("OPENAI_API_KEY")`. Only issue #32 does this, to test a stray key.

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

- `stdout.jsonl`: the stdout lines, unchanged.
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
