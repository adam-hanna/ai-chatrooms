import { describe, expect, test } from "vitest";
import { CoreError, isCommandError, toCoreError } from "./errors";

describe("isCommandError", () => {
  test("accepts the shape that Rust commands return", () => {
    expect(isCommandError({ kind: "database", message: "locked" })).toBe(true);
  });

  test("rejects an unknown kind and other shapes", () => {
    expect(isCommandError({ kind: "toString", message: "x" })).toBe(false);
    expect(isCommandError({ kind: "database" })).toBe(false);
    expect(isCommandError("database")).toBe(false);
    expect(isCommandError(null)).toBe(false);
  });
});

describe("toCoreError", () => {
  test("keeps the kind and the message of a command error", () => {
    const error = toCoreError({ kind: "startup", message: "the core did not start" });
    expect(error).toBeInstanceOf(CoreError);
    expect(error.kind).toBe("startup");
    expect(error.message).toBe("the core did not start");
  });

  test("makes an IPC rejection string an internal error", () => {
    const error = toCoreError("app_info not allowed");
    expect(error.kind).toBe("internal");
    expect(error.message).toBe("app_info not allowed");
  });
});
