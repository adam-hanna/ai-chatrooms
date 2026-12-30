// Phone issue 1.3 (docs/design-phone.md, sections 11.1 and 11.2): the
// components that read a part themselves read it again at the signal of
// their part, and only while they show.

import { cleanup, render, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { RepoTrustInfo } from "../bindings/RepoTrustInfo";
import type { WorktreeStatus } from "../bindings/WorktreeStatus";
import { RulesList } from "../features/agentForm/RulesList";
import { useWorktreeStatus } from "../features/members/useWorktreeStatus";
import { RepoTrustPanel } from "../features/trust/RepoTrust";
import { DATA_PARTS, dataRevision, signalData } from "./dataSignals";
import { member } from "./testing";
import { failOnConsoleErrors, settle } from "./testingDom";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const PATH = "/work/repo";
const TRUST: RepoTrustInfo = {
  path: PATH,
  root: PATH,
  trusted: false,
  settings: [],
  instructions: [],
};

describe("the signal", () => {
  test("it holds each part of DataPart, and a signal adds 1 to the parts that it names", () => {
    expect([...DATA_PARTS].sort()).toEqual(
      [
        "agent_defaults",
        "approval_rules",
        "notifications",
        "providers",
        "repo_trust",
        "room_defaults",
        "templates",
        "worktrees",
      ].sort(),
    );
    const before = dataRevision("templates");
    const other = dataRevision("worktrees");
    signalData(["templates"]);
    expect(dataRevision("templates")).toBe(before + 1);
    expect(dataRevision("worktrees")).toBe(other);
  });
});

describe("the components that read a part themselves", () => {
  test("repo_trust: the trust panel reads again, and not at another part", async () => {
    const getRepoTrust = vi.fn(() => Promise.resolve(TRUST));
    const api = { getRepoTrust, setRepoTrust: vi.fn(() => Promise.resolve(TRUST)) };
    const view = await settleRender(() =>
      render(<RepoTrustPanel path={PATH} api={api} existing={true} />),
    );
    expect(getRepoTrust).toHaveBeenCalledTimes(1);
    await settle(() => signalData(["approval_rules"]));
    expect(getRepoTrust).toHaveBeenCalledTimes(1);
    await settle(() => signalData(["repo_trust"]));
    expect(getRepoTrust).toHaveBeenCalledTimes(2);
    view.unmount();
    // A panel that does not show reads nothing.
    await settle(() => signalData(["repo_trust"]));
    expect(getRepoTrust).toHaveBeenCalledTimes(2);
  });

  test("approval_rules: the rules list reads again", async () => {
    const listRules = vi.fn(() => Promise.resolve([]));
    const rules = { listRules, revokeRule: vi.fn(() => Promise.resolve()) };
    await settleRender(() => render(<RulesList memberId="impl" rules={rules} />));
    expect(listRules).toHaveBeenCalledTimes(1);
    await settle(() => signalData(["repo_trust"]));
    expect(listRules).toHaveBeenCalledTimes(1);
    await settle(() => signalData(["approval_rules"]));
    expect(listRules).toHaveBeenCalledTimes(2);
  });

  test("worktrees: each worktree of the panel is read again", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const read = vi.fn(
      (memberId: string): Promise<WorktreeStatus> =>
        Promise.resolve({
          memberId,
          path: "/w/impl",
          branch: "b",
          exists: true,
          base: null,
          ahead: 0,
          dirty: false,
          unconvertedFilters: [],
        }),
    );
    const members = [
      member("impl", { worktreePath: "/w/impl" }),
      member("rev", { worktreePath: null }),
    ];
    renderHook(() => useWorktreeStatus(members, read));
    await settle();
    expect(read.mock.calls).toEqual([["impl"]]);
    // After the shortest time between two reads of one worktree.
    await settle(() => vi.advanceTimersByTimeAsync(60_000));
    await settle(() => signalData(["worktrees"]));
    await settle(() => vi.advanceTimersByTimeAsync(60_000));
    expect(read.mock.calls).toEqual([["impl"], ["impl"]]);
  });
});

async function settleRender<T>(make: () => T): Promise<T> {
  let made: T | undefined;
  await settle(() => {
    made = make();
  });
  return made as T;
}
