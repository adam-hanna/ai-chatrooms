import { describe, expect, test } from "vitest";
import type { CredentialState } from "../../bindings/CredentialState";
import type { Effort } from "../../bindings/Effort";
import type { MemberErrorKind } from "../../bindings/MemberErrorKind";
import type { MemberState } from "../../bindings/MemberState";
import {
  ACTIVITY_LINE_LIMIT,
  activityLine,
  credentialLabel,
  effortLabel,
  errorHint,
  installFacts,
  MODEL_LIMIT,
  modelLabel,
  routeLabel,
  stateIsAnnounced,
  stateLabel,
  stateTone,
  TOOL_NAME_LIMIT,
} from "./memberText";

// Each table has one row for each value of the bindings. `satisfies Record`
// makes a new value in the bindings fail the type check of this file too.

const STATES = {
  starting: { label: "Starting", tone: "neutral", announced: false },
  idle: { label: "Ready", tone: "ready", announced: false },
  running: { label: "Working", tone: "busy", announced: false },
  needs_approval: { label: "Needs approval", tone: "attention", announced: true },
  compacting: { label: "Compacting", tone: "busy", announced: false },
  held: { label: "Held", tone: "attention", announced: false },
  error: { label: "Error", tone: "error", announced: true },
  stopped: { label: "Stopped", tone: "neutral", announced: true },
} satisfies Record<MemberState, { label: string; tone: string; announced: boolean }>;

const EFFORTS = {
  low: "Low",
  medium: "Medium",
  high: "High",
  max: "Max",
} satisfies Record<Effort, string>;

const CREDENTIALS = {
  subscription: "Subscription login",
  login_needed: "Login needed",
  api_key: "API key only",
  no_credential: "Not logged in",
  other_credential: "Other credential",
  unknown: "Unknown",
} satisfies Record<CredentialState, string>;

const ERROR_HINTS = {
  login_needed: "Log in to the CLI in a terminal, then click Retry.",
  provider_not_found:
    "The app did not find the CLI of this provider. Install the CLI, then click Retry.",
  start_check_failed: "The CLI did not pass the start check. Update the CLI, then click Retry.",
  process_exited: "The process of the agent stopped. Click Retry to start it again.",
  worktree_failed:
    "The app could not make the git worktree of the agent. Correct the repository, then click Retry.",
  rate_limited: "Wait until the limit of the provider resets, then click Retry.",
  session_not_found:
    "The CLI did not find the session. Remove the agent, or click Retry to try again.",
  session_busy:
    "The CLI still has this session open. Close it there, wait some minutes, then click Retry.",
  api_key_refused:
    "Add credit at the provider, store a valid key, or log in with your subscription. Then click Retry. To stop using the key, turn off Use my API key in Settings, Providers.",
  folder_missing:
    "The working folder of the agent does not exist. Make the folder again, then click Retry. Or remove the agent and add it again with a folder that exists.",
  other: "Click Retry to try again.",
} satisfies Record<MemberErrorKind, string>;

/**
 * A value that the type cannot hold: the core is newer than the UI. The cast
 * is the aim of the tests that use it.
 */
function fromNewerCore<T>(value: unknown): T {
  return value as T;
}

/** The rows of a table that has one row for each value of `K`. */
function rows<K extends string, V>(table: Record<K, V>): [K, V][] {
  // Safe: `Record<K, V>` has exactly the keys `K`.
  return Object.entries(table) as [K, V][];
}

describe("member states", () => {
  test.each(rows(STATES))("%s", (value, expected) => {
    expect(stateLabel(value)).toBe(expected.label);
    expect(stateTone(value)).toBe(expected.tone);
    expect(stateIsAnnounced(value)).toBe(expected.announced);
  });

  test("a state that this version does not know shows its name and is not announced", () => {
    const value = fromNewerCore<MemberState>("paused_by_guardrail");
    expect(stateLabel(value)).toBe("paused_by_guardrail");
    expect(stateTone(value)).toBe("neutral");
    expect(stateIsAnnounced(value)).toBe(false);
    expect(stateLabel(fromNewerCore<MemberState>("x".repeat(500)))).toBe(`${"x".repeat(40)}…`);
    expect(stateLabel(fromNewerCore<MemberState>(""))).toBe("Unknown");
    // A name of an Object property is not a label.
    expect(stateLabel(fromNewerCore<MemberState>("toString"))).toBe("toString");
  });
});

describe("effort and model", () => {
  test.each(rows(EFFORTS))("%s", (effort, label) => {
    expect(effortLabel(effort)).toBe(label);
  });

  test("null is the CLI default", () => {
    expect(effortLabel(null)).toBe("CLI default");
    expect(modelLabel(null)).toBe("CLI default");
    expect(modelLabel("  ")).toBe("CLI default");
    expect(modelLabel("model-x")).toBe("model-x");
    expect(modelLabel("m".repeat(500))).toBe(`${"m".repeat(MODEL_LIMIT - 1)}…`);
  });

  test("an effort that this version does not know shows its name", () => {
    expect(effortLabel(fromNewerCore<Effort>("xhigh"))).toBe("xhigh");
  });
});

describe("route", () => {
  test("subscription, API key, and no route before the session is ready", () => {
    expect(routeLabel("subscription")).toEqual({ text: "Subscription login", warning: false });
    expect(routeLabel("api_key")).toEqual({ text: "API key", warning: true });
    expect(routeLabel(null)).toBeNull();
  });

  test("a route that this version does not know has the warning style", () => {
    expect(routeLabel(fromNewerCore("bedrock"))).toEqual({ text: "bedrock", warning: true });
  });
});

describe("error hints", () => {
  test.each(rows(ERROR_HINTS))("%s", (kind, hint) => {
    expect(errorHint(kind)).toBe(hint);
  });

  test("a kind that this version does not know gets the general hint", () => {
    expect(errorHint(fromNewerCore<MemberErrorKind>("quota"))).toBe("Click Retry to try again.");
  });
});

describe("providers", () => {
  test.each(rows(CREDENTIALS))("credential %s", (state, label) => {
    expect(credentialLabel(state)).toBe(label);
  });

  test("a credential state that this version does not know shows its name", () => {
    expect(credentialLabel(fromNewerCore<CredentialState>("sso"))).toBe("sso");
  });

  test("the facts of each install state", () => {
    expect(
      installFacts({ state: "installed", path: "/opt/homebrew/bin/cli", version: "2.1.0" }),
    ).toEqual({ path: "/opt/homebrew/bin/cli", version: "2.1.0" });
    expect(installFacts({ state: "installed", path: "/usr/bin/cli", version: "" })).toEqual({
      path: "/usr/bin/cli",
      version: "Unknown",
    });
    expect(installFacts({ state: "not_found" })).toEqual({ path: "Not found", version: null });
    expect(installFacts({ state: "configured_path_missing", path: "/home/someone/cli" })).toEqual({
      path: "~/cli (not found)",
      version: null,
    });
    expect(installFacts(fromNewerCore({ state: "remote" }))).toEqual({
      path: "Unknown",
      version: null,
    });
  });
});

describe("activity line", () => {
  test("the tool name during a tool call", () => {
    expect(activityLine({ turnId: "t", text: "some text", tool: "Bash" })).toEqual({
      kind: "tool",
      text: "Bash",
    });
  });

  test("else the last line of the text that is not empty", () => {
    expect(activityLine({ turnId: "t", text: "first\nsecond line  \n\n", tool: null })).toEqual({
      kind: "text",
      text: "second line",
    });
    expect(activityLine({ turnId: "t", text: "a\r\nb\rc", tool: "  " })).toEqual({
      kind: "text",
      text: "c",
    });
  });

  test("nothing with no activity or no text", () => {
    expect(activityLine(undefined)).toBeNull();
    expect(activityLine({ turnId: null, text: " \n ", tool: null })).toBeNull();
  });

  test("a long line keeps its end, and a long tool name its start", () => {
    const line = activityLine({ turnId: "t", text: `${"a".repeat(5000)}END`, tool: null });
    expect(line?.text.length).toBe(ACTIVITY_LINE_LIMIT);
    expect(line?.text.endsWith("aEND")).toBe(true);
    expect(line?.text.startsWith("…")).toBe(true);
    const tool = activityLine({ turnId: "t", text: "", tool: `START${"b".repeat(500)}` });
    expect(tool?.text.length).toBe(TOOL_NAME_LIMIT);
    expect(tool?.text.startsWith("START")).toBe(true);
  });
});
