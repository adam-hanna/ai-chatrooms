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
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "../roomSettings/pageWrite";
import { AGENT_DIALOG_REASON, AgentDialog, DISCARD_QUESTION } from "./AgentDialog";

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

function Harness(props: { onSubmit: () => Promise<void> }): JSX.Element {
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
          mode="add"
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
            mode: "add",
            defaults: AGENT_DEFAULTS,
          }}
        />
      )}
    </div>
  );
}

async function openDialog(onSubmit: () => Promise<void>, guard: PageGuard | null = null) {
  const stack = createBackStack(null);
  render(
    <BackLayersContext.Provider value={stack}>
      <PageGuardContext.Provider value={guard}>
        <Harness onSubmit={onSubmit} />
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
