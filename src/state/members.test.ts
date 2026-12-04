// @vitest-environment node

import { expect, test } from "vitest";
import { isRemoved } from "./members";
import { member } from "./testing";

test("isRemoved reads MemberView.removed", () => {
  expect(isRemoved(member("a"))).toBe(false);
  expect(isRemoved(member("a", { removed: true }))).toBe(true);
});
