// The history of an agent on the phone (docs/design-phone.md, sections 6.5
// and 14.2 "View Agents"; phone issue 3.2): a page has a preview of each
// long tool result, and the whole result loads only at a tap.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { member, turn } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentHistory } from "./AgentHistory";
import { wholeSizeText } from "./RowItem";
import { FakeAgentCore, header, MEMBER_ID, row } from "./testing";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

/**
 * Gives the history box a height, and puts each block in the visible area.
 * jsdom has no layout: with no height the view reads nothing near the view
 * on any form, so a test with no layout cannot see the rule of the phone.
 */
function layout(): void {
  const element = screen.getByRole("region", { name: "History of impl" });
  Object.defineProperties(element, {
    clientHeight: { configurable: true, get: () => 500 },
    scrollHeight: { configurable: true, get: () => 500 },
  });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(
    () => ({ top: 0, bottom: 100, height: 100 }) as DOMRect,
  );
}

const IMPL = member(MEMBER_ID, { name: "impl" });
const OUTPUT = "ok 1 - parses the date\n".repeat(2000);
const PREVIEW = 2048;

/** The first 2 KiB of a long result, as the core gives it to a phone. */
function preview(idx: number) {
  const cutBytes = OUTPUT.length - PREVIEW;
  const summary = `${OUTPUT.slice(0, PREVIEW)}\n[${cutBytes} more bytes]`;
  return { ...row(idx, "tool_result", { id: `x${idx}`, ok: true, summary }), cutBytes };
}

test("the first page is 5 turns with a preview; Show all reads the whole result only at a tap", async () => {
  const core = new FakeAgentCore();
  render(<AgentHistory member={IMPL} active={true} api={core.api} />);
  await settle(() => core.listen());
  await settle(() => core.answer("getAgent", header()));
  const read = core.answer("readTranscript", [turn("t1", { events: [preview(0)] })]);
  expect(read.args).toEqual([MEMBER_ID, null, 5, PREVIEW]);
  await settle();
  // The result is in the visible area: the desktop reads it now by itself (M6).
  layout();
  await settle(() => fireEvent.scroll(screen.getByRole("region", { name: "History of impl" })));
  const button = screen.getByRole("button", { name: `Show all (${wholeSizeText(OUTPUT.length)})` });
  expect(screen.getByText(/^This result has [\d,]+ bytes more\./)).toBeTruthy();
  // No read of the whole result before the tap.
  expect(core.waiting).toEqual([]);
  await settle(() => fireEvent.click(button));
  expect(core.waiting).toEqual([{ name: "readTurnRow", args: [MEMBER_ID, "t1", 0] }]);
  await settle(() =>
    core.answer("readTurnRow", row(0, "tool_result", { id: "x0", ok: true, summary: OUTPUT })),
  );
  expect(screen.queryByRole("button", { name: /^Show all/ })).toBeNull();
  const block = document.querySelector('[data-unit="t1/0"] pre');
  expect(block?.textContent).toBe(OUTPUT);
});

test("the size of Show all counts 1024 bytes to the KB", () => {
  expect(wholeSizeText(900)).toBe("900 bytes");
  expect(wholeSizeText(38 * 1024)).toBe("38 KB");
});
