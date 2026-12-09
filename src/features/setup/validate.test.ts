// @vitest-environment node

import { describe, expect, test } from "vitest";
import modelSource from "../../../src-tauri/src/model/mod.rs?raw";
import { provider } from "../../state/testing";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import {
  type AgentDraft,
  ALL_MEMBERS,
  agentNameError,
  EFFORTS,
  HUMAN_MEMBER_NAME,
  isAbsolutePath,
  MAX_NAME_LEN,
  type RoomDraft,
  validate,
} from "./validate";

function agent(key: number, change: Partial<AgentDraft> = {}): AgentDraft {
  return {
    key,
    name: `agent-${key}`,
    role: "",
    provider: "a",
    model: "",
    effort: "",
    prompt: "",
    ...change,
  };
}

function draft(change: Partial<RoomDraft> = {}): RoomDraft {
  return {
    name: "Room",
    brief: "",
    repoPath: "/work/repo",
    agents: [agent(0), agent(1)],
    ...change,
  };
}

function rustConst(name: string): string {
  const value = new RegExp(`pub const ${name}: [^=]+= "?([^";]+)"?;`).exec(modelSource)?.[1];
  if (value === undefined) {
    throw new Error(`model/mod.rs has no constant ${name}`);
  }
  return value;
}

test("the name rules agree with the constants of model/mod.rs", () => {
  expect(String(MAX_NAME_LEN)).toBe(rustConst("MAX_NAME_LEN"));
  expect(HUMAN_MEMBER_NAME).toBe(rustConst("HUMAN_MEMBER_NAME"));
  expect(ALL_MEMBERS).toBe(rustConst("ALL_MEMBERS"));
});

test("the effort levels are in order", () => {
  expect(EFFORTS).toEqual(["low", "medium", "high", "max"]);
});

describe("agent names", () => {
  test.each(["a", "impl", "review-2", "a".repeat(MAX_NAME_LEN)])("%s is valid", (name) => {
    expect(agentNameError(name)).toBeNull();
  });

  test.each([
    "",
    "Impl",
    "has space",
    "under_score",
    "dot.name",
    "a".repeat(MAX_NAME_LEN + 1),
    "émile",
  ])("%j is not valid", (name) => {
    expect(agentNameError(name)).not.toBeNull();
  });

  test.each(["all", "human"])("%s is reserved", (name) => {
    expect(agentNameError(name)).toContain("reserved");
  });
});

test.each([
  ["/work/repo", true],
  ["C:\\work\\repo", true],
  ["\\\\server\\share", true],
  ["work/repo", false],
  ["./repo", false],
  ["~/repo", false],
])("isAbsolutePath(%j) is %s", (path, absolute) => {
  expect(isAbsolutePath(path)).toBe(absolute);
});

describe("validate", () => {
  const providers = [provider("a"), provider("b", { usable: false, credential: "login_needed" })];

  test("a valid draft gives the NewRoom, with empty model and effort as null", () => {
    const result = validate(
      draft({
        name: "  Room  ",
        brief: " Fix it. ",
        repoPath: " /work/repo ",
        agents: [
          agent(0, { name: " impl ", role: "implementer", model: " m1 ", effort: "high" }),
          agent(1, { name: "rev", prompt: " Review. " }),
        ],
      }),
      providers,
    );
    expect(result.errors).toEqual([]);
    expect(result.spec).toEqual({
      name: "Room",
      brief: "Fix it.",
      repoPath: "/work/repo",
      agents: [
        {
          name: "impl",
          role: "implementer",
          provider: "a",
          model: "m1",
          effort: "high",
          prompt: "",
          isModerator: false,
          worktree: false,
        },
        {
          name: "rev",
          role: "",
          provider: "a",
          model: null,
          effort: null,
          prompt: "Review.",
          isModerator: false,
          worktree: false,
        },
      ],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
    });
  });

  test("each error is in the order of the form, and there is no spec", () => {
    const result = validate(
      draft({
        name: " ",
        repoPath: "relative/path",
        agents: [agent(0, { name: "Bad" }), agent(1, { provider: "" })],
      }),
      providers,
    );
    expect(result.spec).toBeNull();
    expect(result.errors.map((error) => error.field)).toEqual([
      { kind: "roomName" },
      { kind: "repoPath" },
      { kind: "agentName", key: 0 },
      { kind: "agentProvider", key: 1 },
    ]);
  });

  test("a duplicate name is an error on the second agent", () => {
    const result = validate(
      draft({ agents: [agent(0, { name: "x" }), agent(1, { name: "x" })] }),
      providers,
    );
    expect(result.errors).toEqual([
      { field: { kind: "agentName", key: 1 }, text: 'Another agent has the name "x".' },
    ]);
  });

  test("a provider that is not usable or not known is an error", () => {
    const result = validate(
      draft({ agents: [agent(0, { provider: "b" }), agent(1, { provider: "gone" })] }),
      providers,
    );
    expect(result.errors.map((error) => error.field)).toEqual([
      { kind: "agentProvider", key: 0 },
      { kind: "agentProvider", key: 1 },
    ]);
  });

  test("a room with no agent is an error", () => {
    const result = validate(draft({ agents: [] }), providers);
    expect(result.errors).toEqual([{ field: { kind: "agents" }, text: "Add one agent or more." }]);
  });

  test("an empty repository path is an error", () => {
    const result = validate(draft({ repoPath: "" }), providers);
    expect(result.errors.map((error) => error.field)).toEqual([{ kind: "repoPath" }]);
  });
});
