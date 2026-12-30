// The texts of a held member (docs/design-m2.md, 11.4; #211).

import { describe, expect, test } from "vitest";
import type { HoldReason } from "../../bindings/HoldReason";
import { clockTime, holdText } from "./memberText";

// A local time, so that the test passes in each time zone.
const NOW = new Date(2026, 11, 10, 13, 40);
const AT_1405 = new Date(2026, 11, 10, 14, 5).getTime();
const NEXT_DAY = new Date(2026, 11, 11, 9, 0).getTime();

// One row for each value of the bindings. A new value fails the type check.
const WITH_UNTIL = {
  room_paused: "Held: room paused",
  room_busy: "Waiting for a turn slot",
  turn_limit: "Held until 14:05: 30 turns in an hour",
  rate_limited: "Rate limited, next try at 14:05",
  app_update: "Held: the app updates",
} satisfies Record<HoldReason, string>;

const WITHOUT_UNTIL = {
  room_paused: "Held: room paused",
  room_busy: "Waiting for a turn slot",
  turn_limit: "Held: 30 turns in an hour",
  rate_limited: "Rate limited",
  app_update: "Held: the app updates",
} satisfies Record<HoldReason, string>;

function rows<T extends string>(table: Record<T, string>): [T, string][] {
  return Object.entries(table) as [T, string][];
}

describe("holdText", () => {
  test.each(rows(WITH_UNTIL))("%s with until gives %s", (reason, text) => {
    expect(holdText({ reason, until: AT_1405 }, 30, NOW)).toBe(text);
  });

  test.each(rows(WITHOUT_UNTIL))("%s with no until gives %s", (reason, text) => {
    expect(holdText({ reason, until: null }, 30, NOW)).toBe(text);
  });

  test("the turn limit of the room is in the text", () => {
    expect(holdText({ reason: "turn_limit", until: AT_1405 }, 45, NOW)).toBe(
      "Held until 14:05: 45 turns in an hour",
    );
  });

  test("issue #447: a hold with no limit now names no count", () => {
    expect(holdText({ reason: "turn_limit", until: AT_1405 }, null, NOW)).toBe(
      "Held until 14:05: the turn limit",
    );
    expect(holdText({ reason: "turn_limit", until: null }, null, NOW)).toBe("Held: the turn limit");
  });

  test("a time on another day also gives the date", () => {
    expect(holdText({ reason: "rate_limited", until: NEXT_DAY }, 30, NOW)).toBe(
      "Rate limited, next try at Dec 11, 09:00",
    );
  });

  test("no hold gives Held", () => {
    expect(holdText(null, 30, NOW)).toBe("Held");
  });

  test("a reason that this version does not know gives Held", () => {
    expect(holdText({ reason: "new_reason" as HoldReason, until: null }, 30, NOW)).toBe("Held");
  });
});

describe("clockTime", () => {
  test("gives hours and minutes with two digits", () => {
    expect(clockTime(new Date(2026, 11, 10, 7, 3).getTime(), NOW)).toBe("07:03");
  });

  test("a time that is not a number does not crash", () => {
    expect(clockTime(Number.NaN, NOW)).toBe("an unknown time");
  });
});
