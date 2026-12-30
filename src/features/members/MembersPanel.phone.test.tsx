// The phone form of the members panel (docs/design-phone.md, section 14.2,
// "Members panel"; phone issue 3.3): a list of rows, and the card of one
// member as a sub page with its actions and the full text of its safety
// badge (no hover).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { deferred, HUMAN, member, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AGENT_DIALOG_REASON } from "../agentForm/AgentDialog";
import type { PageGuard } from "../roomSettings/Modal";
import { SubPageHarness } from "../roomSettings/subPage.testing";
import { REMOVE_REASON } from "./MemberActions";
import { MembersPanel } from "./MembersPanel";
import { FULL_AUTO_WARNING } from "./PresetWarningBadge";
import { type PanelProps, ROOM_PROPS } from "./testing";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  const phone = await import("../../phone/core/platform");
  return { ...real, platform: phone.platform };
});

failOnConsoleErrors();
afterEach(() => cleanup());

const PROVIDER = provider("provider-a", { displayName: "Alpha CLI" });

function renderPanel(change: Partial<PanelProps> = {}, guard?: PageGuard) {
  const props: PanelProps = {
    members: [HUMAN, member("lead", { isModerator: true }), member("impl")],
    providers: [PROVIDER],
    activity: {},
    onRetry: vi.fn(() => Promise.resolve()),
    ...ROOM_PROPS,
    ...change,
  };
  const view = render(
    <SubPageHarness guard={guard}>
      <MembersPanel {...props} />
    </SubPageHarness>,
  );
  return {
    props,
    update(next: Partial<PanelProps>) {
      Object.assign(props, next);
      view.rerender(
        <SubPageHarness guard={guard}>
          <MembersPanel {...props} />
        </SubPageHarness>,
      );
    },
  };
}

function subPage() {
  return within(screen.getByTestId("sub-page"));
}

test("each agent is a row with its name, its role or kind and its state; no card in the list", async () => {
  renderPanel();
  await settle();
  const rows = screen
    .getAllByRole("button")
    .filter((button) => button.classList.contains("members-phone-row"));
  expect(rows.map((row) => row.textContent)).toEqual([
    expect.stringMatching(/^lead Moderator · /),
    expect.stringMatching(/^impl /),
  ]);
  expect(screen.getByTestId("sub-page").querySelector("article")).toBeNull();
});

test("a tap opens the card as a page, with its actions and the full Full auto text", async () => {
  renderPanel({
    members: [
      HUMAN,
      member("lead", { isModerator: true }),
      member("impl", { permissionPreset: "full_auto" }),
    ],
  });
  await settle();
  const row = screen.getByRole("button", { name: /^impl / });
  expect(row.textContent).toContain("Full auto");
  await settle(() => fireEvent.click(row));
  expect(screen.getByTestId("sub-page").getAttribute("aria-label")).toBe("impl");
  expect(subPage().getByRole("article", { name: "impl" })).toBeTruthy();
  expect(subPage().getByText(FULL_AUTO_WARNING, { exact: false })).toBeTruthy();
  expect(subPage().getByRole("button", { name: "Remove impl" })).toBeTruthy();
});

test("the page of a card goes when its member is removed", async () => {
  const panel = renderPanel();
  await settle();
  await settle(() => fireEvent.click(screen.getByRole("button", { name: /^impl / })));
  expect(subPage().getByRole("article", { name: "impl" })).toBeTruthy();
  await settle(() =>
    panel.update({
      members: [HUMAN, member("lead", { isModerator: true }), member("impl", { removed: true })],
    }),
  );
  expect(screen.getByTestId("sub-page").getAttribute("aria-label")).toBe("No sub page");
});

test("Remove holds the page of the card with its reason while it runs", async () => {
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => holds.splice(holds.indexOf(reason), 1);
    },
  };
  const removal = deferred<void>();
  renderPanel({ onRemove: () => removal.promise }, guard);
  await settle();
  await settle(() => fireEvent.click(screen.getByRole("button", { name: /^impl / })));
  await settle(() => fireEvent.click(subPage().getByRole("button", { name: "Remove impl" })));
  const question = subPage().getByRole("group", { name: "Remove impl" });
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Remove" })));
  expect(holds).toEqual([REMOVE_REASON]);
  await settle(() => removal.resolve());
  expect(holds).toEqual([]);
});

test("the Edit dialog of a card holds the page of the card (review of PR #608, decision 4)", async () => {
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => holds.splice(holds.indexOf(reason), 1);
    },
  };
  const edit = deferred<void>();
  renderPanel(
    {
      onEdit: () => edit.promise,
      readSettings: () =>
        Promise.resolve({
          role: "implementer",
          about: "",
          prompt: "Write code.",
          model: null,
          effort: null,
          permissionPreset: "edit_worktree",
          contextPolicy: "compact",
          compactThreshold: 75,
        }),
    },
    guard,
  );
  await settle();
  await settle(() => fireEvent.click(screen.getByRole("button", { name: /^impl / })));
  await settle(() => fireEvent.click(subPage().getByRole("button", { name: "Edit impl" })));
  const form = within(screen.getByRole("dialog", { name: "Edit impl" }));
  fireEvent.change(form.getByLabelText("Permission preset"), { target: { value: "ask" } });
  await settle(() => fireEvent.click(form.getByRole("button", { name: "Save" })));
  // The harness records the holds of the sub page only.
  expect(holds).toEqual([AGENT_DIALOG_REASON]);
  await settle(() => edit.resolve());
  expect(holds).toEqual([]);
});
