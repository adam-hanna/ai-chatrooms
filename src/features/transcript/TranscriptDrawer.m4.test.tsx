// The `steered` row of the transcript drawer (docs/design-m4.md, section 7.7):
// an urgent message that the CLI took into a running turn. Its payload is
// `{ inputId, text }`, and it is the last row of its turn.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import { member, turn } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { TranscriptDrawer } from "./TranscriptDrawer";
import { INPUT_LIMIT, rowsOf } from "./transcriptView";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function event(idx: number, kind: TranscriptEvent["kind"], payload: unknown): TranscriptEvent {
  return { idx, kind, payload: JSON.stringify(payload) };
}

const URGENT_TEXT = '[room "billing"] 1 urgent message for you. <b>Stop</b> the deploy.';

function renderTurn(events: TranscriptEvent[]) {
  render(
    <TranscriptDrawer
      member={member("impl")}
      turns={[turn("t1", { events })]}
      fromStart
      activity={null}
      onLoadOlder={vi.fn(() => Promise.resolve())}
      onMessage={vi.fn()}
      onClose={vi.fn()}
    />,
  );
  const box = screen.getAllByRole("region")[0];
  if (box === undefined) throw new Error("no turn");
  return box;
}

describe("the steered row", () => {
  test("rowsOf reads the text and leaves out the input ID", () => {
    const rows = rowsOf([event(3, "steered", { inputId: "in-9", text: URGENT_TEXT })]);
    expect(rows).toEqual([{ kind: "steered", idx: 3, text: { text: URGENT_TEXT, cut: 0 } }]);
  });

  test("a long text is cut at the limit of a turn input", () => {
    const long = "x".repeat(INPUT_LIMIT + 5);
    const [row] = rowsOf([event(0, "steered", { inputId: "in-1", text: long })]);
    expect(row).toMatchObject({ kind: "steered", text: { cut: 5 } });
  });

  test("the drawer shows it as the last row of its turn, labelled and folded", () => {
    const box = renderTurn([
      event(0, "text", { text: "Working on the deploy." }),
      event(1, "steered", { inputId: "in-9", text: URGENT_TEXT }),
    ]);
    const rows = within(box).getAllByRole("listitem");
    const last = rows.at(-1);
    if (last === undefined) throw new Error("no rows");
    expect(within(last).getByText("Urgent message")).toBeTruthy();
    // Folded: the text has no element until the user opens it.
    expect(within(last).queryByText(URGENT_TEXT)).toBeNull();
    const button = within(last).getByRole("button", { name: /Show message/ });
    expect(button.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(button);
    expect(button.getAttribute("aria-expanded")).toBe("true");
    // Text only: the markup shows as characters.
    const text = within(last).getByText(URGENT_TEXT);
    expect(text.querySelector("b")).toBeNull();
    expect(text.getAttribute("dir")).toBe("auto");
    expect(within(last).queryByText("in-9")).toBeNull();
  });

  test("a payload with no text shows an empty folded message", () => {
    const box = renderTurn([event(0, "steered", { inputId: "in-1" })]);
    expect(within(box).getByText("Urgent message")).toBeTruthy();
    expect(within(box).getByRole("button", { name: /Show message \(0 characters\)/ })).toBeTruthy();
  });
});
