// The timeline in the phone form (docs/design-phone.md, section 14.2,
// "Timeline"; phone issue 3.2): full width, the filters open as a sheet, and
// a safety badge opens its text at a tap.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { JSX } from "react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import { HUMAN, member, message } from "../../state/testing";
import { chooseOption, failOnConsoleErrors, settle } from "../../state/testingDom";
import { FULL_AUTO_WARNING } from "../members/PresetWarningBadge";
import { SHEET_CLASS } from "../roomSettings/Modal";
import { Timeline } from "./Timeline";
import { type FakeLayout, installFakeLayout } from "./testLayout";
import { M2_PROPS } from "./testProps";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});

failOnConsoleErrors();

let layout: FakeLayout;

beforeEach(() => {
  layout = installFakeLayout();
});

afterEach(() => {
  cleanup();
  layout.restore();
});

const IMPL = member("m-impl", { name: "impl", role: "implementer", permissionPreset: "full_auto" });
const REVIEWER = member("m-rev", { name: "reviewer", role: "reviewer" });
const MEMBERS: Record<string, MemberView> = Object.fromEntries(
  [HUMAN, IMPL, REVIEWER].map((item) => [item.id, item]),
);
const LIST: MessageView[] = [
  message(1, { from: IMPL.id, to: [REVIEWER.id] }),
  message(2, { from: REVIEWER.id, to: [IMPL.id], kind: "question" }),
];

function TimelineWithFilter(): JSX.Element {
  return <Timeline {...M2_PROPS} messages={LIST} members={MEMBERS} />;
}

describe("the filters (design 14.2, Timeline)", () => {
  test("open as a sheet from a button; the button says when a filter is on, and Clear filters goes", async () => {
    render(<TimelineWithFilter />);
    // The desktop row of the filters is not on the page.
    expect(screen.queryByLabelText("Member")).toBeNull();
    const button = screen.getByRole("button", { name: "Filters" });
    expect(button.getAttribute("aria-haspopup")).toBe("dialog");
    await settle(() => fireEvent.click(button));
    const sheet = screen.getByRole("dialog", { name: "Filters" });
    expect(sheet.classList.contains(SHEET_CLASS)).toBe(true);
    await settle(() =>
      chooseOption(within(sheet).getByLabelText("Kind") as HTMLSelectElement, "question"),
    );
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Done" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "Filters: on" })).toBeTruthy();
    expect(screen.getAllByRole("article")).toHaveLength(1);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Clear filters" })));
    expect(screen.getByRole("button", { name: "Filters" })).toBeTruthy();
    expect(screen.getAllByRole("article")).toHaveLength(2);
  });
});

describe("the safety badge of a sender", () => {
  test("opens its whole text at a tap", async () => {
    render(<TimelineWithFilter />);
    const row = screen.getByRole("article", { name: /^Message #1 from / });
    const badge = within(row).getByRole("button", { name: /Full auto/ });
    const text = within(row).getByText(FULL_AUTO_WARNING);
    expect(text.hidden).toBe(true);
    await settle(() => fireEvent.click(badge));
    expect(text.hidden).toBe(false);
  });
});
