import type { CommandError } from "../bindings/CommandError";
import type { ErrorKind } from "../bindings/ErrorKind";

/** An error from the core. Make decisions on `kind`, never on `message`. */
export class CoreError extends Error {
  readonly kind: ErrorKind;

  constructor(kind: ErrorKind, message: string) {
    super(message);
    this.name = "CoreError";
    this.kind = kind;
  }
}

/**
 * Tells if a value has the shape of the `CommandError` that Rust commands return.
 * Tauri rejects with a plain string, so the shape is enough to tell the two
 * apart. The values of `kind` come from the generated `ErrorKind`. This file
 * keeps no copy of them, so a new kind in Rust needs no change here.
 */
export function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "kind" in value &&
    "message" in value &&
    typeof value.kind === "string" &&
    typeof value.message === "string"
  );
}

/** Converts the rejection value of `invoke` to a `CoreError`. */
export function toCoreError(reason: unknown): CoreError {
  if (reason instanceof CoreError) {
    return reason;
  }
  if (isCommandError(reason)) {
    return new CoreError(reason.kind, reason.message);
  }
  // Tauri rejects with a string when the IPC layer fails, for example when the
  // capability does not grant the command.
  if (typeof reason === "string") {
    return new CoreError("internal", reason);
  }
  if (reason instanceof Error) {
    return new CoreError("internal", reason.message);
  }
  return new CoreError("internal", String(reason));
}
