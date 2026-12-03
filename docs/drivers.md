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
| Claude Code | | | | | `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` (from vibe-code, to confirm) |
| Codex | | | | | `CODEX_API_KEY`, `OPENAI_API_KEY` (from vibe-code, to confirm) |
| Gemini CLI | | | | | |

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
