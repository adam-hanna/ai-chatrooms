# Codex 0.158.0 fixtures

Spike #8 recorded these files on 3 December 2026 from the harness logs of real runs on the subscription login. No API-key variable was in the environment of the child process.

The files are scrubbed. The home directory is `/Users/USER`. The email, the account ID, the installation ID, the host name, the rate-limit credit IDs, and the `cf-ray` and request IDs are replaced. `planType` is set to `"plus"`. The event structure is unchanged.

Each directory holds:

- `stdout.jsonl`: the stdout lines of the CLI, in order.
- `stdin.txt`: the lines that the spike wrote to stdin. For `app-server`, each line is one JSON-RPC message. For `exec`, it is the prompt.
- `stderr.txt`: the stderr lines.
- `meta.json`: the arguments, the names of the removed variables, and the kill and exit events.

| Directory | Route | Content |
| --- | --- | --- |
| `app-server/` | `codex app-server` | Handshake, `account/rateLimits/read`, `account/read`, `thread/start`, two turns with text deltas. The spike then killed the process. |
| `app-server-resume/` | `codex app-server` | `thread/resume` of a thread whose last turn was killed (`status: "interrupted"`), then one turn. |
| `app-server-tool/` | `codex app-server` | One turn with a `commandExecution` item. `approvalPolicy` is `never`. |
| `app-server-logged-out/` | `codex app-server` | An empty `CODEX_HOME` (no login). `account/read` returns `account: null`. The turn fails with HTTP 401. |
| `exec/` | `codex exec --json` | A new thread, one turn. |
| `exec-resume/` | `codex exec resume <id> --json` | One more turn on the thread of `exec/`. |
| `exec-resume-other-model/` | `codex exec resume <id> --json` | A resume with no `-m`. The stream has an item of type `error` that warns about the model change. The turn completes. |
| `exec-tool/` | `codex exec --json` | One turn with a `command_execution` item. |
