// The answer "The app is locked" (phone issue 4.1, point 3 of PR #609).

import { describe, expect, test, vi } from "vitest";
import { isLockedAnswer, LOCKED_TEXT, onLockedAnswer, watchLocked } from "./lockedAnswer";

const LOCK_RS = import.meta.glob("../../../mobile/src-tauri/src/lock.rs", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

describe("the answer of a locked app", () => {
  test("the text is lock::LOCKED of the phone Rust", () => {
    expect(Object.values(LOCK_RS).join("")).toContain(`pub const LOCKED: &str = "${LOCKED_TEXT}";`);
  });

  test("only the kind unavailable with exactly this text counts", () => {
    expect(isLockedAnswer({ kind: "unavailable", message: LOCKED_TEXT })).toBe(true);
    expect(isLockedAnswer({ kind: "invalid", message: LOCKED_TEXT })).toBe(false);
    expect(isLockedAnswer({ kind: "unavailable", message: `${LOCKED_TEXT} ` })).toBe(false);
    expect(isLockedAnswer(LOCKED_TEXT)).toBe(false);
    expect(isLockedAnswer(null)).toBe(false);
  });

  test("watchLocked tells each listener, and the caller still gets the error", async () => {
    const one = vi.fn();
    const two = vi.fn();
    const stopOne = onLockedAnswer(one);
    const stopTwo = onLockedAnswer(two);
    const locked = { kind: "unavailable", message: LOCKED_TEXT };
    await expect(watchLocked(Promise.reject(locked))).rejects.toBe(locked);
    expect(one).toHaveBeenCalledOnce();
    expect(two).toHaveBeenCalledOnce();
    // Another error and a success tell nobody.
    await expect(
      watchLocked(Promise.reject({ kind: "unavailable", message: "x" })),
    ).rejects.toBeDefined();
    await expect(watchLocked(Promise.resolve(5))).resolves.toBe(5);
    expect(one).toHaveBeenCalledOnce();
    stopOne();
    stopTwo();
    await expect(watchLocked(Promise.reject(locked))).rejects.toBe(locked);
    expect(one).toHaveBeenCalledOnce();
  });
});
