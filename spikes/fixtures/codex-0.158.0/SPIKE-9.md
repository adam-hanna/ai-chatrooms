# Codex 0.158.0 fixtures of spike #9

Spike #9 recorded these files on 3 December 2026 from the harness logs of real runs on the subscription login. No API-key variable was in the environment of the child process. Each file has the same layout as the fixtures of spike #8 (see `README.md` in this directory).

The files are scrubbed. The home directory is `/Users/USER`. The temporary directory is `/tmp/TMPDIR`. The email, the account ID, the installation ID, the host name and the rate-limit credit IDs are replaced. `planType` is set to `"plus"`. The event structure is unchanged, with one exception: the result of `config/read` is replaced by the stub `{"config":{"mcp_servers":{}},"origins":{},"layers":null}`. The real result holds the full configuration of the user, with the paths of the user's projects. On this machine its `mcp_servers` table was empty.

The URLs `http://127.0.0.1:<port>/mcp/spike9-<label>` are URLs of the test MCP server. The tokens are test tokens. The server lived for one step.

| Directory | Route | Content |
| --- | --- | --- |
| `app-server-mcp-approval/` | `codex app-server` | `config/read`, `thread/start` with the bus in `config` (HTTP) and `approvalPolicy: "on-request"`, `mcpServer/startupStatus/updated`, `mcpServerStatus/list`. One turn with an `mcpToolCall` item, the request `mcpServer/elicitation/request` from the server, the answer of the client in `stdin.txt`, and `serverRequest/resolved`. |
| `app-server-mcp-stdio/` | `codex app-server` | The bus as a stdio server with `env_vars` and `default_tools_approval_mode: "approve"`. One turn with an `mcpToolCall` item and no request from the server. |
| `app-server-mcp-denied/` | `codex app-server` | `approvalPolicy: "never"` and no approval mode. The `mcpToolCall` item ends with `status: "failed"` and an `error`. The turn completes. |
| `exec-mcp-tool/` | `codex exec --json` | A new thread with `--ignore-user-config --disable apps` and the bus in `-c`. One turn with an `mcp_tool_call` item. |
| `exec-resume-mcp-tool/` | `codex exec resume <id> --json` | One more turn on the thread of `exec-mcp-tool/`, with the bus as a stdio server. |

The unit tests in `spikes/codex/src/bin/spike9/map.rs` read `app-server-mcp-approval/`, `app-server-mcp-denied/` and `exec-mcp-tool/`.
