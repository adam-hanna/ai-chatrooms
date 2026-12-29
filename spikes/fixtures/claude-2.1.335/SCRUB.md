# Scrub note

This fixture is the output of one real turn of Claude Code 2.1.335 on a subscription login, recorded on 3 Dec 2026 with `spike-claude fixture --partial` (issue #3).

The files were changed by hand before the commit. The event structure is intact.

- The home directory is `/Users/USER`.
- The working directory of the turn is `/private/tmp/agentrooms-spike3`. The transcript directory name in `memory_paths` uses the same replacement.
- `credential_expires_at` on the `result` event is a fixed time.
- The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId`, `rateLimitResetCredits` and `rate_limits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, and the overage texts are `<overage>`. `status` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file.

The files contained no e-mail address, account ID, organization ID or host name. The IDs that remain (`session_id`, `uuid`, message ID, request ID) name one throwaway session.

The harness recorder parses each stdout line and writes it again. Thus the keys of each object are in alphabetical order, not in the order that the CLI wrote them.
