// @vitest-environment node
// The window of the shown rows (docs/design-agent-view.md, section 4.4).

import { describe, expect, test } from "vitest";
import { turn } from "../../state/testing";
import {
  isLargeWindow,
  stepBefore,
  UNIT_WEIGHT,
  type Unit,
  unitsOf,
  WINDOW_WEIGHT,
  windowStart,
} from "./historyWindow";
import { row, textRow } from "./testing";

const unit = (key: string, weight: number): Unit => ({ key, turnId: "t", weight });

describe("unitsOf", () => {
  test("a head and one unit for each row, with the size of their stored text", () => {
    const rows = [
      row(0, "tool_call", { id: "c", name: "Bash", input: {} }),
      row(1, "tool_result", { id: "c", ok: true, summary: "x".repeat(5000) }),
      textRow(2, "done"),
    ];
    const units = unitsOf([turn("t1", { input: "go", events: rows }), turn("t2", { input: "" })]);
    expect(units.map((item) => item.key)).toEqual(["t1/head", "t1/0", "t1/2", "t2/head"]);
    expect(units[0]?.weight).toBe(UNIT_WEIGHT + 2);
    // The result is in the row of its call.
    expect(units[1]?.weight).toBe(
      UNIT_WEIGHT + (rows[0]?.payload.length ?? 0) + (rows[1]?.payload.length ?? 0),
    );
  });
});

describe("the window", () => {
  const third = WINDOW_WEIGHT / 3;
  const units = Array.from({ length: 10 }, (_, index) => unit(`u${index}`, third));

  test("a step holds whole units up to its size", () => {
    expect(stepBefore(units, 10)).toBe(7);
    expect(stepBefore(units, 7)).toBe(4);
    expect(stepBefore(units, 2)).toBe(0);
    expect(stepBefore(units, 0)).toBe(0);
  });

  test("a unit larger than a step is a step of its own", () => {
    expect(stepBefore([unit("a", 1), unit("b", 10 * WINDOW_WEIGHT)], 2)).toBe(1);
  });

  test("the start is the unit of the key, else one step before the end", () => {
    expect(windowStart(units, "u2")).toBe(2);
    expect(windowStart(units, "gone")).toBe(7);
    expect(windowStart(units, null)).toBe(7);
    expect(windowStart([], null)).toBe(0);
  });

  test("a window of more than two steps is large", () => {
    expect(isLargeWindow(units, 4)).toBe(false);
    expect(isLargeWindow(units, 2)).toBe(true);
  });
});
