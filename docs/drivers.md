# Driver findings

This file records what the M0 spikes (PRD 13) prove about each agent CLI. Each spike fills its part. Issue #20 then uses this file to replace every *verify* in PRD 5 and PRD 6.2.

Rules for an entry:

- Record only what a spike tested. State the CLI version and the date.
- Quote the exact flag, method name, event name or JSON shape.
- When the vendor protocol differs from PRD 6.2, say so in the "Differences from the PRD" table of that provider.
- Every spike runs on the subscription login with no API key in the environment. Record the evidence of the route.
- `docs/reference/vibe-code/` holds earlier evidence. It is not a tested result for this app.

The spike code and its README are in `spikes/`.

## Environment

| Item | Value |
| --- | --- |
| Machine | macOS (the only M0 platform) |
| Rust | |
| Claude Code version | |
| Codex version | |
| Gemini CLI version | |

## Claude Code

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #3 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | | | |
| #4 | Bus attach, MCP isolation, protocol card | | | |
| #5 | Turn control: interrupt, steer, model and effort | | | |
| #6 | Context: compaction, context usage | | | |
| #7 | Permissions: request round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | | |
| `list_sessions` | | |
| `steer` | | |
| `compact` | | |
| `set_model_live` | | |
| `effort_levels` | | |
| `reports_context_usage` | | |
| `permission_requests` | | |

### Differences from the PRD

| PRD section | PRD text | Tested behaviour |
| --- | --- | --- |
| | | |

## Codex

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #8 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | | | |
| #9 | Bus attach, MCP isolation, protocol card | | | |
| #10 | Turn control: interrupt, steer, model and effort | | | |
| #11 | Context: compaction, context usage | | | |
| #12 | Permissions: approval round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | | |
| `list_sessions` | | |
| `steer` | | |
| `compact` | | |
| `set_model_live` | | |
| `effort_levels` | | |
| `reports_context_usage` | | |
| `permission_requests` | | |

### Differences from the PRD

| PRD section | PRD text | Tested behaviour |
| --- | --- | --- |
| | | |

## Gemini CLI (ACP)

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #13 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | | | |
| #14 | Bus attach, MCP isolation, protocol card | | | |
| #15 | Turn control: interrupt, steer, model and effort | | | |
| #16 | Context: compaction, context usage | | | |
| #17 | Permissions: request round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | | |
| `list_sessions` | | |
| `steer` | | |
| `compact` | | |
| `set_model_live` | | |
| `effort_levels` | | |
| `reports_context_usage` | | |
| `permission_requests` | | |

### Differences from the PRD

| PRD section | PRD text | Tested behaviour |
| --- | --- | --- |
| | | |

## All providers

### Subscription route (#32)

| Provider | Signal that the session is on the subscription login | Login state check with no turn | Behaviour with a stray API key | Behaviour when logged out | API-key variables to remove |
| --- | --- | --- | --- | --- | --- |
| Claude Code | The `account` object in the reply to the `initialize` control request: `subscriptionType` is present, `apiProvider` is `"firstParty"`, and `apiKeySource` and `tokenSource` are absent. Available before the first turn. `apiKeySource: "none"` in `system/init` is necessary but not sufficient. | `claude auth status --json`: exit 0 and `authMethod: "claude.ai"` with a `subscriptionType`. Exit 1 and `loggedIn: false` when there is no credential. No network call, about 0.1 s. | The CLI uses the key and not the login. No silent success: a bogus key gives a 401. The signal changes (`apiKeySource`, `tokenSource`, `authMethod`). stderr gets a warning. | One-shot and long-lived: a `result` event with `is_error: true` and `result: "Not logged in · Please run /login"`. One-shot exits with code 1. No browser, no wait. | Confirmed: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_USE_FOUNDRY`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`. More from the vendor documentation: see "Variables to remove". |
| Codex | `account/read` on `codex app-server`: `account.type` is `"chatgpt"`, with `planType`. Available before the first turn. `codex exec` has no route signal in its stream. | `account/read` (with `refreshToken: false`), or `codex login status`: exit 0 and `Logged in using ChatGPT` on stderr. Exit 1 and `Not logged in` when there is no credential. | `codex exec` uses `CODEX_API_KEY` and not the login: a bogus key gives a 401. `codex exec` ignores `OPENAI_API_KEY`. `codex app-server` ignores the two variables. | `account/read` returns `account: null`. A turn fails with a 401, `Missing bearer or basic authentication in header`, after about 15 to 25 s of retries. `codex exec` exits with code 1. No browser, no wait. | Confirmed: `CODEX_API_KEY`. Tested and ignored by 0.158.0, remove for safety: `OPENAI_API_KEY`, `OPENAI_BASE_URL`. |
| Gemini CLI | Not tested. The CLI is not installed. Issue #13. | Not tested. | Not tested. | Not tested. | Not tested. |

#### Subscription route details (#32)

Tested on 3 December 2026. macOS 27.2.1 (build 26B131). Claude Code 2.1.335, on a Claude Max login. codex-cli 0.158.0, on a ChatGPT plan login. Rust 1.100.1. Launch environment `native`, from a terminal. The spike is `spikes/route/` (`spike-route`). `spikes/README.md`, "Check the subscription route", gives the commands.

All outputs below are scrubbed. `<email>`, `<org>` and `<id>` replace identity data. The bogus keys are `sk-ant-INVALID-spike-32` and `sk-INVALID-spike-32`. "No credential" is an empty, throwaway `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. The spike did not log out, did not log in, and did not read a credential.

The spike spent 13 successful turns on the two subscriptions (5 Claude Code, 8 Codex) and 16 turns that failed on purpose (a bogus key, no credential, or an endpoint that refuses the connection).

##### Claude Code: the signals

Arguments of each turn: `-p --output-format stream-json --verbose --strict-mcp-config --no-session-persistence --tools "" --model haiku`. The long-lived process model adds `--input-format stream-json`.

Signal 1, before a turn, long-lived process model only. Send `{"type":"control_request","request_id":"1","request":{"subtype":"initialize"}}`. The `control_response` has `response.response.account`:

| Case | `account` |
| --- | --- |
| Subscription login, no key | `{"apiProvider":"firstParty","email":"<email>","organization":"<org>","subscriptionType":"Claude Ultra"}` |
| `ANTHROPIC_API_KEY` set (environment, or `env` in a settings file) | `{"apiProvider":"firstParty","apiKeySource":"ANTHROPIC_API_KEY","tokenSource":"claude.ai"}` |
| `ANTHROPIC_AUTH_TOKEN` set | `{"apiProvider":"firstParty","tokenSource":"ANTHROPIC_AUTH_TOKEN"}` |
| `CLAUDE_CODE_OAUTH_TOKEN` set | `{"apiProvider":"firstParty","tokenSource":"CLAUDE_CODE_OAUTH_TOKEN"}` |
| `apiKeyHelper` in a settings file | `{"apiProvider":"firstParty","apiKeySource":"apiKeyHelper","tokenSource":"apiKeyHelper"}` |
| `CLAUDE_CODE_USE_BEDROCK=1` (environment, or `env` in a settings file) | `{"apiProvider":"bedrock"}` |
| `CLAUDE_CODE_USE_VERTEX=1` | `{"apiProvider":"vertex"}` |
| No credential | `{"apiProvider":"firstParty","tokenSource":"none"}` |
| No credential, `ANTHROPIC_API_KEY` set | `apiKeySource` is `"ANTHROPIC_API_KEY"` (from `system/init` and `claude auth status`) |
| `ANTHROPIC_BASE_URL` set, subscription login | The same as the subscription login. This signal does not show a changed endpoint. |

The driver rule: the session is on the subscription login only if `subscriptionType` is present, `apiProvider` is `"firstParty"`, and `apiKeySource` and `tokenSource` are absent. The `subscriptionType` value here is a display name (`"Claude Ultra"` for a login that `claude auth status` reports as `subscriptionType: "max"`). Do not compare it with a fixed list.

Signal 2, at the start of each turn, in the two process models. `system/init` has `apiKeySource` and `served_by_anthropic`:

| Case | `apiKeySource` | `served_by_anthropic` |
| --- | --- | --- |
| Subscription login | `"none"` | `true` |
| `ANTHROPIC_API_KEY` | `"ANTHROPIC_API_KEY"` | `true` |
| `apiKeyHelper` | `"apiKeyHelper"` | `true` |
| `ANTHROPIC_AUTH_TOKEN` | `"none"` | `true` |
| `CLAUDE_CODE_OAUTH_TOKEN` | `"none"` | `true` |
| No credential | `"none"` | `true` |
| `ANTHROPIC_BASE_URL=http://127.0.0.1:9` | `"none"` | `false` |

Thus `apiKeySource: "none"` does not prove the subscription route. A bearer token variable and "no credential" give the same value. This corrects the candidate in PRD 5 (d). `served_by_anthropic: false` is the only tested signal of a changed endpoint.

Signal 3, after a turn. On the subscription login, the stream has one `rate_limit_event` before the `result`:

```json
{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":1796662800,"unifiedWindows":{"seven_day":{"status":"allowed","resetsAt":1796662800,"utilization":0.22}},"overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false}}
```

- On this login the only window is `seven_day`. The vibe-code record has `five_hour` and `seven_day`. A driver must accept any set of windows.
- `resetsAt` is in unix seconds. `utilization` is a fraction from 0 to 1.
- `isUsingOverage` and `overageStatus` show extra-usage billing on the subscription. The app must show `isUsingOverage: true` to the user, because it is billed.
- No turn with a bogus key or with no credential gave a `rate_limit_event`. Its presence on a real API-key turn is not tested, because that needs a real key.
- The `result` event of a subscription turn has `credential_expires_at` (the end of the login, ISO 8601), `modelUsage.<model>.provider: "firstParty"` and `costBasis: "list"`. `total_cost_usd` is not zero on the subscription (0.00067 for one turn). It is not a route signal and it is not a bill.

Recommendation: use signal 1 before the first turn, and check signal 2 (`apiKeySource` is `"none"` and `served_by_anthropic` is `true`) on each turn. The one-process-per-turn model has no `initialize` reply unless it also uses `--input-format stream-json`. In that model, run `claude auth status --json` with the same environment and the same settings before the turn.

##### Claude Code: login state with no turn

`claude auth status --json` prints one JSON object on stdout. It makes no model request. It takes about 0.1 s.

| Case | Exit code | Fields |
| --- | --- | --- |
| Subscription login | 0 | `loggedIn: true`, `authMethod: "claude.ai"`, `apiProvider: "firstParty"`, `subscriptionType: "max"`, `planTier`, `storedClaudeAiLogin: true`, `loginExpiresAt: "<ISO time>"`, `email`, `orgId`, `orgName` |
| `ANTHROPIC_API_KEY` set | 0 | `loggedIn: true`, `authMethod: "api_key"`, `apiKeySource: "ANTHROPIC_API_KEY"`, `loginExpiresAt: null` |
| `ANTHROPIC_AUTH_TOKEN` or `CLAUDE_CODE_OAUTH_TOKEN` set | 0 | `loggedIn: true`, `authMethod: "oauth_token"` |
| `apiKeyHelper` in the user settings | 0 | `loggedIn: true`, `authMethod: "api_key_helper"`, `apiKeySource: "apiKeyHelper"` |
| `CLAUDE_CODE_USE_BEDROCK`, `_VERTEX` or `_FOUNDRY` set | 0 | `loggedIn: true`, `authMethod: "third_party"`, `apiProvider: "bedrock"`, `"vertex"` or `"foundry"` |
| No credential | 1 | `loggedIn: false`, `authMethod: "none"`, `loginExpiresAt: null` |

- `loggedIn: true` does not mean "subscription". A bogus key gives `loggedIn: true`. The driver must read `authMethod`.
- `claude auth status --text` prints `Sign-in ends: between <date> and <date> (<ISO time>)` for a subscription login. With a key set it prints `Auth token: claude.ai · not in use` and `API key: ANTHROPIC_API_KEY`.
- The command accepts no `--settings` flag. It reads the user settings of the configuration directory.
- The status does not check the login with the server. It cannot show a login that the server revoked.

##### Claude Code: a stray key and other route changes

Each row is one turn with the subscription login present.

| Change | Route that the turn took | What the driver sees |
| --- | --- | --- |
| None (harness default: variables removed) | Subscription | `result` with `is_error: false`, exit 0 |
| `ANTHROPIC_API_KEY` (bogus) | API key | `assistant` event with `error: "authentication_failed"`. `result` with `is_error: true`, `api_error_status: 401`, `result: "Invalid API key · Fix external API key"`. Exit 1. |
| `ANTHROPIC_AUTH_TOKEN` (bogus) | Bearer token | `result` with `is_error: true`, `api_error_status: 401`, `result: "Not logged in · Please run /login"`. Exit 1. |
| `CLAUDE_CODE_OAUTH_TOKEN` (bogus) | That token, not the stored login | Two `system/api_retry` events (`error_status: 401`), then `result: "Failed to authenticate. API Error: 401 OAuth access token is invalid."`. Exit 1. |
| `--settings` file with `env.ANTHROPIC_API_KEY` (bogus) | API key | The same as the variable. |
| `--settings` file with `apiKeyHelper` that prints a bogus key | Helper key | `system/api_retry` events with `error_status: 401`, `max_retries: 10`. No `result` in 90 s. The spike killed the process. |
| `ANTHROPIC_BASE_URL=http://127.0.0.1:9` | Subscription login, sent to the other endpoint | `served_by_anthropic: false`. `system/api_retry` events with `error: "unknown"`. No `result` in 25 s. Killed. |
| `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST=1` | No credential | `account` is `{"apiProvider":"firstParty","tokenSource":"none"}`. `result: "Not logged in · Please run /login"`. The variable stops the subscription login. The app must not set it. |
| `--bare`, no key | No credential | `result: "Not logged in · Please run /login"`, exit 1. Bare mode does not read the login. This confirms PRD 6.2. |

- With a key or a helper set, stderr has this line: `⚠ claude.ai connectors are disabled because ANTHROPIC_API_KEY or another auth source is set and takes precedence over your claude.ai login · Unset it to load your organization's connectors`. It is not present for `CLAUDE_CODE_OAUTH_TOKEN`.
- An auth failure has `subtype: "success"` in the `result` event. The driver must read `is_error`, not `subtype`.
- A key in a settings file is not removed when the app removes variables. The app can detect it: the `account` object and `claude auth status` show it. The app can override it with no change to the user's files. Tested in a throwaway configuration directory: `--settings '{"apiKeyHelper":""}'` cancels a user `apiKeyHelper`, and `--setting-sources project,local` ignores the user settings file and keeps the login. The second option also drops all other user settings.
- The variables of a parent Claude Code session (`CLAUDECODE`, `CLAUDE_CODE_CHILD_SESSION`, `CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_CODE_EXECPATH`, `CLAUDE_CODE_MESSAGING_SOCKET`, `CLAUDE_CODE_MESSAGING_TOKEN`, `CLAUDE_CODE_SESSION_ATTENDED`, `CLAUDE_CODE_SESSION_ID`, `CLAUDE_EFFORT`, `CLAUDE_PID`) do not change the route. A turn with them and a turn without them give the same signals.

##### Claude Code: no credential

- One-shot turn: stdout has `system/init` (`apiKeySource: "none"`), an `assistant` event with `error: "authentication_failed"`, and a `result` event with `is_error: true`, `api_error_status: null`, `total_cost_usd: 0`, `result: "Not logged in · Please run /login"`. stderr is empty. Exit code 1. The CLI does not retry. It opens no browser and waits for no input.
- Long-lived process: the reply to `initialize` has `account.tokenSource: "none"`. A turn gives the same `result` event. The process then exits with code 1 when stdin closes.
- The driver maps `is_error: true` with `api_error_status: null` and the text `Not logged in` to "login needed". It maps `api_error_status: 401` with a key source to "the key is not valid".
- The CLI does not tell "never logged in" apart from "logged out". Not tested: a claude.ai account with no paid plan.

##### Claude Code: how a user logs in

From the help text and the vendor documentation. The spike did not run a login.

- The command is `claude auth login` (`--claudeai` is the default, `--console` selects API billing, `--sso`, `--email <email>`). In an interactive session the command is `/login`.
- The flow opens a browser. If the browser does not return to the CLI, the user pastes a code at a prompt in the terminal. Thus the flow needs a browser and can need a TTY.
- The app can start `claude auth login --claudeai` as a child process. It is not tested if the flow completes with no TTY. Until that is tested, the app shows the instruction "Run `claude auth login` in a terminal" and a retry button.
- `claude setup-token` makes a one-year token for `CLAUDE_CODE_OAUTH_TOKEN`. The app must not use it: the app stores no credentials (PRD 2, D3).

##### Claude Code: expired login and rate limits

Not tested. A safe test of an expired login is not possible, because it needs a change to the stored token.

- Advance notice, tested: `loginExpiresAt` in `claude auth status --json` and `credential_expires_at` in each `result` event give the end of the login. The vendor documentation says: "Using Claude Code doesn't extend the login." The user must log in again before that time.
- From the vendor documentation (`code.claude.com/docs/en/authentication`, "After the login expires"): model requests fail with `Login reached its time limit` or `Login expired`, or use another saved credential if one exists. A session that runs unattended "stops making progress". A `claude -p` run with text output prints `Warning: this sign-in` on stderr when the end is less than 10 days away.
- Thus a long-lived session with an expired login gives an error `result` on its next turn. The driver must check the route signal again after a login error, because the CLI can fall back to another saved credential.
- Rate limit at the limit: not tested. The spike did not reach a limit. Below the limit, `rate_limit_event` gives `status`, `rateLimitType`, `resetsAt` and the `utilization` of each window.

##### Codex: the signals

`codex app-server` (JSON-RPC on stdio). After `initialize` and the `initialized` notification:

`account/read` with `{"refreshToken": false}`:

| Case | Result |
| --- | --- |
| ChatGPT login | `{"account":{"type":"chatgpt","email":"<email>","planType":"prolite"},"requiresOpenaiAuth":true,"workspaceRouting":{"accountRoutingOverride":"NO_CONSTRAINT","backendOrigin":"https://chatgpt.com","chatgptAccountId":"<id>"}}` |
| ChatGPT login, `CODEX_API_KEY` or `OPENAI_API_KEY` or `OPENAI_BASE_URL` in the environment | The same as the ChatGPT login |
| API key stored by `codex login --with-api-key` (a bogus key in `auth.json` of a throwaway `CODEX_HOME`) | `{"account":{"type":"apiKey"},"requiresOpenaiAuth":true,"workspaceRouting":null}` |
| No credential | `{"account":null,"requiresOpenaiAuth":true,"workspaceRouting":null}` |
| No credential, `CODEX_API_KEY` or `OPENAI_API_KEY` in the environment | The same as no credential |
| A custom `model_provider` in the configuration | `{"account":null,"requiresOpenaiAuth":false,"workspaceRouting":null}` |

- The server also sends the notification `account/updated` with `{"authMode":"chatgpt","planType":"prolite"}` after `initialize` when a ChatGPT login is present. It does not send it when there is no credential.
- The schema of 0.158.0 lists the account types `chatgpt`, `apiKey` and `amazonBedrock`.
- The driver rule: the session is on the subscription login only if `account.type` is `"chatgpt"`. `thread/start` also returns `modelProvider`. The driver must check that it is `"openai"`.

`account/rateLimits/read`:

| Case | Result |
| --- | --- |
| ChatGPT login | `rateLimits.planType: "prolite"`, `rateLimits.limitId: "codex"`, `primary: {"usedPercent":0,"windowDurationMins":10080,"resetsAt":1796930675}`, `secondary: null`, `rateLimitReachedType: null`, `credits: {"balance":"0","hasCredits":false,"unlimited":false}`. Also `rateLimitsByLimitId`, `rateLimitResetCredits`, `ordinaryUsageAllowed`, `accountId`. |
| Stored API key | Error `-32600`, `chatgpt authentication required to read rate limits` |
| No credential | Error `-32600`, `codex account authentication required to read rate limits` |

- `planType` is confirmed as a signal of the ChatGPT login, because the call fails on the two other routes. `account/read` is the better signal: it gives the account type directly and it needs no network request for the rate limits.
- On this login `primary` is a 7-day window and `secondary` is `null`. The vibe-code record has two windows. A driver must accept one or two windows.
- The server sends `account/rateLimits/updated` with the same shape after each turn.
- `codex exec --json` has no account, plan or route field. A subscription turn gives `thread.started`, `turn.started`, `item.completed` and `turn.completed` with `usage`. stderr is empty. On that route, run `codex login status` before the turn.

##### Codex: login state with no turn

`codex login status` prints one line on stderr and nothing on stdout. It takes about 0.02 s.

| Case | Exit code | stderr |
| --- | --- | --- |
| ChatGPT login (also with `CODEX_API_KEY` or `OPENAI_API_KEY` in the environment) | 0 | `Logged in using ChatGPT` |
| Stored API key | 0 | `Logged in using an API key - sk-INVAL***ke-32` |
| No credential (also with a key variable in the environment) | 1 | `Not logged in` |

`codex login status` does not show that `codex exec` will use `CODEX_API_KEY`. Thus the app must always remove that variable.

##### Codex: a stray key and other route changes

Each row is one turn with the ChatGPT login present.

| Change | `codex exec` | `codex app-server` |
| --- | --- | --- |
| None (harness default: variables removed) | Subscription. `turn.completed`, exit 0. | Subscription. `turn/completed` with `status: "completed"`. |
| `CODEX_API_KEY` (bogus) | API key. About ten `error` events `Reconnecting... n/5 (unexpected status 401 Unauthorized: Incorrect API key provided: sk-INVAL*******e-32. ... auth error code: invalid_api_key)`, then `turn.failed` with the same message. Exit 1 after about 25 s. | Ignored. The turn runs on the subscription. |
| `OPENAI_API_KEY` (bogus) | Ignored. The turn runs on the subscription. | Ignored. The turn runs on the subscription. |
| `OPENAI_BASE_URL=http://127.0.0.1:9/v1` | Ignored. The turn runs on the subscription. | `account/read` is not changed. No turn tested. |
| `-c model_provider="spike"` with a provider that has `env_key` | Not the subscription. `error` and `turn.failed` with `Missing environment variable: \`SPIKE_KEY_INVALID\`.`. Exit 1. | `account/read` returns `account: null`, `requiresOpenaiAuth: false`. No turn tested. |

- This corrects vibe-code and PRD 5 (c): Codex 0.158.0 does not read `OPENAI_API_KEY` from the environment for a turn. Only `codex exec` reads `CODEX_API_KEY`.
- No silent switch to a working key was seen, but the test used a bogus key. With a real `CODEX_API_KEY`, a `codex exec` turn bills the key and the stream shows no difference. That is the reason to remove the variable.
- A model provider in the user's `config.toml` changes the route. The app can detect it with `account/read` (`requiresOpenaiAuth: false`) and with `modelProvider` in the `thread/start` result. The app can override it with `-c model_provider="openai"` and no change to the user's files. The override is not tested against a user file that sets another provider.
- A stored API key (`auth.json` from `codex login --with-api-key`) is a login state, not a stray key. `account/read` shows it as `type: "apiKey"`.

##### Codex: no credential

- `codex exec --json`: `thread.started` and `turn.started`, then about ten `error` events `Reconnecting... n/5 (unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: ...)`, then `{"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses, ..."}}`. stderr has `ERROR codex_api::endpoint::responses_websocket: failed to connect to websocket: HTTP error: 401 Unauthorized` lines. Exit code 1 after about 25 s. It opens no browser and waits for no input.
- `codex app-server`: `account/read` returns `account: null`. `thread/start` and `turn/start` succeed. Then `error` notifications arrive with `willRetry: true` and `codexErrorInfo: {"responseStreamDisconnected":{"httpStatusCode":401}}`. The last one has `willRetry: false` and `codexErrorInfo: {"httpConnectionFailed":{"httpStatusCode":401}}`. `turn/completed` has `turn.status: "failed"` and the same error. It takes about 15 s. The process stays alive.
- The reply `-32000 'not logged in'` in the vibe-code test stub is not a real reply. The real replies are above.
- The driver must not start a turn in this state. It reads `account: null` first and reports "login needed". A turn costs 15 to 25 s of retries.
- The CLI does not tell "never logged in" apart from "logged out". A ChatGPT account with no paid plan is a login with `planType: "free"` (from the schema, not tested).

##### Codex: how a user logs in

From the help text, the schema and the vendor documentation (`developers.openai.com/codex/auth`). The spike did not run a login.

- The command is `codex login`. It opens a browser and listens on localhost for the return. `codex login --device-auth` prints a code and a URL, for a machine with no browser.
- `codex app-server` has the method `account/login/start`. With `{"type":"chatgpt"}` it returns `authUrl` and `loginId`. With `{"type":"chatgptDeviceCode"}` it returns `verificationUrl` and `userCode`. The notification `account/login/completed` gives `success` and `error`. `account/login/cancel` stops the flow.
- Thus the app can start the Codex login for the user: it calls `account/login/start`, opens `authUrl` in the browser, and waits for `account/login/completed`. Codex stores the credential. The app stores nothing. This is from the schema and is not tested.

##### Codex: expired login and rate limits

Not tested, for the same reason as Claude Code.

- From the vendor documentation: "Codex refreshes tokens automatically during use before they expire", and active sessions "usually continue without requiring another browser login".
- From the schema of 0.158.0: the `error` notification has `codexErrorInfo` with the value `unauthorized`, and with `usageLimitExceeded` and `rateLimitExceeded` for the limits. `account/updated` reports a change of `authMode`. A notification type `AuthRecovery` exists with `message`, `provider`, `threadId` and `turnId`. None of these was seen in a test.
- `account/read` with `refreshToken: true` asks for a token refresh. The spike did not use it.
- Rate limit at the limit: not tested. Below the limit, `account/rateLimits/read` and `account/rateLimits/updated` give `usedPercent`, `windowDurationMins` and `resetsAt` (unix seconds) for each window, and `rateLimitReachedType` is `null`. `codex exec` has no rate-limit field.

##### Credential states (owner requirement)

Claude Code:

| State | How the driver detects it | What the app tells the user |
| --- | --- | --- |
| Logged in to a subscription | `claude auth status --json`: exit 0, `authMethod: "claude.ai"`, `subscriptionType` present. Then `initialize`: `account.subscriptionType` present, no `apiKeySource`, no `tokenSource`. | The route is the subscription. Show the plan and `loginExpiresAt`. |
| Login needed | `claude auth status --json`: exit 1, `loggedIn: false`, with the key variables removed. Or a `result` with `is_error: true` and `Not logged in`, `Login expired` or `Login reached its time limit`. | "Claude Code needs a login. Run `claude auth login` in a terminal, then retry." Do not start a turn. |
| No subscription login, API key present | Status with the variables removed: `loggedIn: false`. Status with the user's environment: `authMethod: "api_key"`, `"api_key_helper"`, `"oauth_token"` or `"third_party"`. | "No subscription login. An API key is available." The agent runs on the key only after the user selects that route. Show the route as API key. |
| No subscription login, no API key | The two status calls give `loggedIn: false`. | An error: "Claude Code has no login and no API key. Run `claude auth login`." |

Codex:

| State | How the driver detects it | What the app tells the user |
| --- | --- | --- |
| Logged in to a subscription | `account/read`: `account.type: "chatgpt"`. Or `codex login status`: exit 0, `Logged in using ChatGPT`. | The route is the subscription. Show `planType`. |
| Login needed | `account/read`: `account: null` with `requiresOpenaiAuth: true`. Or `codex login status`: exit 1. Or a turn error with `httpStatusCode: 401`. | "Codex needs a login. Run `codex login` in a terminal, then retry." Or the app starts `account/login/start`. Do not start a turn. |
| No subscription login, API key present | `account/read`: `account.type: "apiKey"` (a stored key). Or `account: null` and `CODEX_API_KEY` is in the user's environment (`codex exec` only). | "No subscription login. An API key is available." The agent runs on the key only after the user selects that route. Show the route as API key. |
| No subscription login, no API key | `account: null` and no `CODEX_API_KEY` in the user's environment. | An error: "Codex has no login and no API key. Run `codex login`." |

Neither CLI tells "never logged in" apart from "logged out", and no test covers "login expired" or "no subscription". The app treats all of them as "login needed".

For a login that expires while a room runs: the driver maps the login errors above to "login needed", stops the turn queue of that member, and shows the instruction. It checks the state again with the no-turn check when the user retries.

##### Variables to remove

The app removes these variables from each agent process, unless the user selects the API-key route for that provider.

| Variable | Provider | Status | Reason |
| --- | --- | --- | --- |
| `ANTHROPIC_API_KEY` | Claude Code | Confirmed | Replaces the login. |
| `ANTHROPIC_AUTH_TOKEN` | Claude Code | Confirmed | Replaces the login. `apiKeySource` stays `"none"`. |
| `CLAUDE_CODE_OAUTH_TOKEN` | Claude Code | Confirmed | Replaces the stored login with another token. |
| `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_USE_FOUNDRY` | Claude Code | Confirmed with no turn (`apiProvider` changes) | Selects a cloud provider. |
| `ANTHROPIC_BASE_URL` | Claude Code | Confirmed (`served_by_anthropic: false`) | Sends the requests, with the login, to another endpoint. |
| `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST` | Claude Code | Confirmed | Stops the subscription login. |
| `CLAUDE_CODE_USE_MANTLE`, `CLAUDE_CODE_USE_ANTHROPIC_AWS`, `CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD` | Claude Code | From the vendor documentation, not tested | Selects a cloud provider. |
| `ANTHROPIC_PROFILE`, `ANTHROPIC_FEDERATION_RULE_ID`, `ANTHROPIC_ORGANIZATION_ID` | Claude Code | From the vendor documentation, not tested | A profile or federation credential ranks above the subscription login. |
| `ANTHROPIC_CUSTOM_HEADERS` | Claude Code | From the vendor documentation, not tested | Can set an `Authorization` header. |
| `CLAUDE_CODE_OAUTH_REFRESH_TOKEN`, `CLAUDE_CODE_OAUTH_SCOPES` | Claude Code | From the vendor documentation, not tested | Used by `claude auth login`. |
| `CLAUDE_CODE_SIMPLE` | Claude Code | From the vendor documentation, not tested | Equal to `--bare`: the login is not read. |
| `ANTHROPIC_BEDROCK_BASE_URL`, `ANTHROPIC_VERTEX_BASE_URL`, `ANTHROPIC_FOUNDRY_BASE_URL`, `ANTHROPIC_FOUNDRY_API_KEY`, `ANTHROPIC_FOUNDRY_AUTH_TOKEN`, `ANTHROPIC_AWS_API_KEY`, `AWS_BEARER_TOKEN_BEDROCK` | Claude Code | From the vendor documentation, not tested | Have an effect only after a provider selector. Removal is optional when the selectors are removed. |
| `CODEX_API_KEY` | Codex | Confirmed for `codex exec`. Ignored by `codex app-server`. | Replaces the login on `codex exec`. |
| `OPENAI_API_KEY` | Codex | Tested: ignored by 0.158.0 on the two routes | Remove for safety. Another version can read it. |
| `OPENAI_BASE_URL` | Codex | Tested: ignored by `codex exec` 0.158.0 | Remove for safety. |
| `CODEX_HOME`, `CLAUDE_CONFIG_DIR` | Both | Do not remove | They select the user's login. The app passes them on and shows the login state of that directory. |

Variable removal is not sufficient. A settings file can also change the route: `apiKeyHelper` or `env` in a Claude Code settings file, and `model_provider`, `model_providers` or a profile in the Codex `config.toml`. The positive route check finds these. This is the reason that each driver does the check before the first turn.

The harness default (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CODEX_API_KEY` and `OPENAI_API_KEY` removed) gives the subscription route for the two CLIs on this machine. The harness list in `spikes/harness/src/env.rs` does not yet have the other confirmed variables. This spike did not change the harness.

##### macOS: where the login is

- Claude Code keeps the login in the macOS Keychain. A generic password item with the service `Claude Code-credentials` exists. `~/.claude/.credentials.json` does not exist. The vendor documentation says that the file is the fallback when the Keychain refuses the write.
- `CLAUDE_CONFIG_DIR` isolates the login on macOS. With an empty directory, `claude auth status` reports `loggedIn: false`, although the Keychain item of the default directory exists. The vendor documentation says that Claude Code "keys the macOS Keychain entry to that directory". Thus the spike could test "no credential" with no change to the real login. Thus also, the vibe-code method (copy `.credentials.json` into a throwaway directory) does not work on macOS.
- Codex keeps the login in the file `~/.codex/auth.json`. No Keychain item with the service `Codex Auth` exists. The vendor documentation says that `cli_auth_credentials_store` can move it to the OS credential store (`file`, `keyring`, `auto`, `ephemeral`).
- `CODEX_HOME` isolates the login. With an empty directory, `codex login status` reports `Not logged in`.
- All tests ran from a terminal. A child of a Finder-launched app is issue #33.

##### Several agents on one login

Two `claude -p` turns and two `codex exec` turns ran at the same time on the two logins. All four ended with success. The spike itself ran inside a Claude Code session on the same login. Thus several processes can share one login, for each CLI. All processes share the rate-limit windows of the account (PRD 14).

##### Differences from the PRD and from vibe-code

| Source | Text | Tested behaviour |
| --- | --- | --- |
| PRD 5 (d) | `apiKeySource` in the init event is the candidate signal for Claude Code. | `apiKeySource` is `"none"` also for `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN` and no credential. Use the `account` object of `initialize`, or `claude auth status --json`. |
| PRD 5 (d) | The windows of `rate_limit_event` are `five_hour` and `seven_day`. | This login has only `seven_day`. |
| PRD 5 (c), PRD 2 (D3) | "The CLIs prefer a key to a login when one is set." | True for Claude Code. For Codex 0.158.0, true only for `CODEX_API_KEY` on `codex exec`. `OPENAI_API_KEY` is ignored. `codex app-server` ignores the two variables. |
| PRD 5, rules | The list of variables to remove has four names. | Claude Code needs more names. See "Variables to remove". |
| vibe-code, Claude Code | "No login probe exists." | `claude auth status --json` exists in 2.1.335. |
| vibe-code, Claude Code | A throwaway `CLAUDE_CONFIG_DIR` keeps the login if `.credentials.json` is copied. | Not on macOS. The login is in the Keychain, keyed to the directory. |
| vibe-code, Codex | The code "calls no account or auth-status method". | `account/read` exists and is the route signal. `account/login/start` can start a login. |
| vibe-code, Codex | A test stub replies `-32000 'not logged in'`. | The real replies are `account: null` and error `-32600`. |

##### Not tested

- Gemini CLI: all items. The CLI is not installed. Issue #13.
- Expired login, for the two CLIs. A safe test is not possible. The documented behaviour is above.
- A long-lived session whose login expires in the middle.
- A rate limit at the limit, for the two CLIs.
- A turn with a real API key. Thus the value of `rate_limit_event`, `modelUsage` and `total_cost_usd` on a working API-key route is not known.
- A login flow. No `login`, `logout` or `setup-token` command was run. It is not tested if `claude auth login` completes with no TTY, or if `account/login/start` works.
- A claude.ai account or a ChatGPT account with no paid plan ("no subscription").
- A turn with `CLAUDE_CODE_USE_BEDROCK`, `_VERTEX` or `_FOUNDRY`. A turn could use real cloud credentials of the user. Only the no-turn checks ran.
- The variables marked "from the vendor documentation" in "Variables to remove".
- A Codex `config.toml` file with another model provider. Only the `-c` override ran.
- A Codex login in the OS credential store (`cli_auth_credentials_store = "keyring"`).
- Extra-usage (overage) billing on the Claude subscription. `isUsingOverage` was always `false`.
- A child of a Finder-launched app (issue #33).

### Process cleanup on macOS (#18)

| Question | Result |
| --- | --- |
| Mechanism that kills each agent when the core exits or crashes | |
| Do the children of an agent (tool processes, MCP servers) die with it | |
| Startup sweep and process identity check | |

### Agent CLIs from a Finder-launched app (#33)

| Question | Result |
| --- | --- |
| Does the child get the user's `PATH` | |
| Does the login-shell environment probe work | |
| Can the child read a login in the macOS Keychain | |
| macOS permission prompts | |

### Driver process model (#19)

| Provider | Decision | Reason |
| --- | --- | --- |
| Claude Code | | |
| Codex | | |
