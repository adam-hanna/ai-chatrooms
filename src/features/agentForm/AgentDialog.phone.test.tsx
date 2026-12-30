// The agent dialog on the phone (phone issue 3.3): the back gesture follows
// the rule of a layer (docs/design-phone.md, section 14.1), and a save holds
// the dialog and its page for at most 30 s.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useRef, useState } from "react";
import { afterEach, expect, test, vi } from "vitest";
import type { NewAgent } from "../../bindings/NewAgent";
import { createBackStack } from "../../phone/nav";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BackLayersContext, type PageGuard, PageGuardContext } from "../roomSettings/Modal";
import {
  type LateFailure,
  LateFailureContext,
  PAGE_WRITE_LATE_TEXT,
  PAGE_WRITE_LIMIT_MS,
} from "../roomSettings/pageWrite";
import { AGENT_DIALOG_REASON, AgentDialog, DISCARD_QUESTION } from "./AgentDialog";
import { RULE_REMOVE_REASON, type RulesApi } from "./RulesList";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  const phone = await import("../../phone/core/platform");
  return { ...real, platform: phone.platform };
});

failOnConsoleErrors();
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const AGENT: NewAgent = {
  name: "impl",
  role: "implementer",
  about: "",
  provider: "provider-a",
  model: null,
  effort: null,
  prompt: "Fix bugs.",
  isModerator: false,
  worktree: false,
  permissionPreset: "edit_worktree",
  contextPolicy: null,
  compactThreshold: 75,
};

function Harness(props: {
  onSubmit: () => Promise<void>;
  rules?: RulesApi | undefined;
}): JSX.Element {
  const mode = props.rules === undefined ? "add" : "edit";
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState(AGENT);
  const opener = useRef<HTMLButtonElement>(null);
  return (
    <div>
      <button type="button" ref={opener} onClick={() => setOpen(true)}>
        Open
      </button>
      {open && (
        <AgentDialog
          kind="agent"
          mode={mode}
          title="Add agent"
          roomPromptBytes={0}
          onSubmit={props.onSubmit}
          onClose={() => setOpen(false)}
          returnFocus={[opener]}
          form={{
            value,
            providers: [provider("provider-a")],
            repo: null,
            roomHasModerator: true,
            listModels: () => Promise.resolve({ models: [], fromFallback: false }),
            onChange: setValue,
            mode,
            defaults: AGENT_DEFAULTS,
            rules: props.rules,
            memberId: props.rules === undefined ? undefined : "m-1",
          }}
        />
      )}
    </div>
  );
}

async function openDialog(
  onSubmit: () => Promise<void>,
  guard: PageGuard | null = null,
  rules?: RulesApi | undefined,
) {
  const stack = createBackStack(null);
  render(
    <BackLayersContext.Provider value={stack}>
      <PageGuardContext.Provider value={guard}>
        <Harness onSubmit={onSubmit} rules={rules} />
      </PageGuardContext.Provider>
    </BackLayersContext.Provider>,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open" })));
  return { stack, dialog: screen.getByRole("dialog", { name: "Add agent" }) };
}

test("Back with no change closes the dialog and its layers", async () => {
  const { stack } = await openDialog(() => Promise.resolve());
  expect(stack.depth()).toBe(2);
  await settle(() => stack.back());
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(stack.depth()).toBe(0);
});

test("Back with a change asks first and keeps a layer; a second Back discards", async () => {
  const { stack, dialog } = await openDialog(() => Promise.resolve());
  fireEvent.change(within(dialog).getByLabelText("Prompt"), { target: { value: "Other." } });
  await settle(() => stack.back());
  expect(within(dialog).getByText(DISCARD_QUESTION)).toBeTruthy();
  // The dialog shows, so it keeps its layers: Back never closes a page under it.
  expect(stack.depth()).toBe(2);
  await settle(() => stack.back());
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(stack.depth()).toBe(0);
});

test("a save keeps the dialog and its page for at most 30 s", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => holds.splice(holds.indexOf(reason), 1);
    },
  };
  const save = deferred<void>();
  const { stack, dialog } = await openDialog(() => save.promise, guard);
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Add agent" })));
  expect(holds).toEqual([AGENT_DIALOG_REASON]);
  await settle(() => stack.back());
  expect(screen.getByRole("dialog", { name: "Add agent" })).toBeTruthy();
  expect(stack.depth()).toBe(2);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(holds).toEqual([]);
  expect(within(dialog).getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  await settle(() => stack.back());
  expect(screen.queryByRole("dialog")).toBeNull();
  await settle(() => save.resolve());
});

test("the Remove of a rule keeps the dialog and its page while it runs", async () => {
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => holds.splice(holds.indexOf(reason), 1);
    },
  };
  const revoke = deferred<void>();
  const rule = {
    id: "r-1",
    memberId: "m-1",
    tool: "Shell",
    input: '{"command":"make test"}',
    createdAt: 1,
    kind: "exact" as const,
    starts: [],
    unsandboxed: false,
  };
  const { stack, dialog } = await openDialog(() => Promise.resolve(), guard, {
    listRules: () => Promise.resolve([rule]),
    revokeRule: () => revoke.promise,
  });
  await settle();
  const remove = within(dialog).getByRole("button", { name: /^Remove the rule for Shell/ });
  await settle(() => fireEvent.click(remove));
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Remove rule" })));
  expect(holds).toEqual([RULE_REMOVE_REASON]);
  await settle(() => stack.back());
  expect(screen.getByRole("dialog", { name: "Add agent" })).toBeTruthy();
  await settle(() => revoke.resolve());
  expect(holds).toEqual([]);
  await settle(() => stack.back());
  expect(screen.queryByRole("dialog")).toBeNull();
});

// Review of PR #608, P1-B: iOS has no back gesture, so the Cancel of the
// sheet must close it after the limit. The fields stay locked.
test.each(["Cancel", "Escape"])(
  "after the limit, %s closes the dialog; before it, Cancel waits",
  async (how) => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const save = deferred<void>();
    const { dialog } = await openDialog(() => save.promise);
    // A changed field: after the limit, Cancel closes with no question.
    fireEvent.change(within(dialog).getByLabelText("Prompt"), { target: { value: "Other." } });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Add agent" })));
    const cancel = within(dialog).getByRole("button", { name: "Cancel" });
    expect(cancel.getAttribute("aria-disabled")).toBe("true");
    await settle(() => fireEvent.click(cancel));
    expect(screen.getByRole("dialog", { name: "Add agent" })).toBeTruthy();
    act(() => {
      vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
    });
    expect(cancel.getAttribute("aria-disabled")).toBe("false");
    // The fields stay locked: no second send.
    expect(within(dialog).getByLabelText("Prompt").matches(":disabled")).toBe(true);
    if (how === "Cancel") await settle(() => fireEvent.click(cancel));
    else await settle(() => fireEvent.keyDown(dialog, { key: "Escape" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByText(DISCARD_QUESTION)).toBeNull();
    await settle(() => save.resolve());
  },
);

test("a save that fails after the dialog went gives a notice that names the agent", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const reports: LateFailure[] = [];
  const cleared: string[] = [];
  const save = deferred<void>();
  const stack = createBackStack(null);
  render(
    <BackLayersContext.Provider value={stack}>
      <LateFailureContext.Provider
        value={{
          report: (failure) => reports.push(failure),
          clear: (key) => cleared.push(key),
          succeeded: () => undefined,
        }}
      >
        <Harness onSubmit={() => save.promise} />
      </LateFailureContext.Provider>
    </BackLayersContext.Provider>,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open" })));
  const dialog = screen.getByRole("dialog", { name: "Add agent" });
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Add agent" })));
  // A new write of the item clears its old notice.
  expect(cleared).toHaveLength(1);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
  expect(screen.queryByRole("dialog")).toBeNull();
  await settle(() => save.reject({ kind: "io", message: "the disk is full" }));
  expect(reports).toHaveLength(1);
  expect(reports[0]?.text).toContain("(impl)");
  expect(reports[0]?.text).toContain("the disk is full");
  expect(reports[0]?.key).toBe(cleared[0]);
});

test("a save that fails while the dialog shows gives no notice", async () => {
  const reports: LateFailure[] = [];
  const save = deferred<void>();
  render(
    <LateFailureContext.Provider
      value={{
        report: (failure) => reports.push(failure),
        clear: () => undefined,
        succeeded: () => undefined,
      }}
    >
      <Harness onSubmit={() => save.promise} />
    </LateFailureContext.Provider>,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open" })));
  const dialog = screen.getByRole("dialog", { name: "Add agent" });
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Add agent" })));
  await settle(() => save.reject({ kind: "io", message: "the disk is full" }));
  expect(within(dialog).getByRole("alert").textContent).toContain("the disk is full");
  expect(reports).toEqual([]);
});
