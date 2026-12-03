# Codex 0.158.0 fixtures for approvals

Spike #12 recorded these files on 3 December 2026 from the harness logs of real runs on the subscription login. No API-key variable was in the environment of the child process. `README.md` in this directory tells what each file in a fixture directory holds.

The files are scrubbed. The home directory is `/Users/USER`. The ID in the path of the temporary directory is `/var/folders/xx/XXXXXXXX/`. The installation ID and the host name are replaced. `planType` is set to `"plus"`. The event structure and the key order are unchanged. `stdin.txt` holds the answers of the client to the approval requests, so a parser test can replay the two directions.

| Directory | Route | Settings | Content |
| --- | --- | --- | --- |
| `approval-ask/` | `codex app-server` | `untrusted`, `read-only` | 5 turns. `item/commandExecution/requestApproval` with `accept`, then with `decline`. `item/fileChange/requestApproval` with `accept`, then with `decline` and a `turn/steer`. A request for `ls` with `decline`. Items with `status: "declined"`. |
| `approval-workspace-write/` | `codex app-server` | `on-request`, `workspace-write` | 1 turn with 5 actions. One request: the file change outside the working directory. The command that the sandbox blocked has no item. |
| `approval-untrusted-workspace-write/` | `codex app-server` | `untrusted`, `workspace-write` | 1 turn with 5 actions and 5 requests, each with `accept`. |
| `approval-escalate/` | `codex app-server` | `on-request`, `workspace-write` | 1 turn. The agent asks to run a command with no sandbox. The request has a `reason`. |
| `approval-session/` | `codex app-server` | `untrusted`, `read-only` | 2 turns. Each request of turn 1 gets `acceptForSession`. In turn 2, the same command runs with no request, and a new command and a new file change get `decline`. |
| `exec-sandbox-blocked/` | `codex exec --json` | `-s read-only` | 1 turn. Two commands fail in the sandbox. The stream has no `command_execution` item for them. |
