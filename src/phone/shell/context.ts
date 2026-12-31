// What the shell of the phone gives to the pages in the app (phone issue 4.1):
// the settings group "This phone" reads the state of the phone and its
// actions from here.

import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import type { PhoneApi } from "./phoneApi";
import type { PhoneView } from "./types";

export type PhoneShell = {
  /** The state of the phone, as the phone Rust gave it last. */
  view: PhoneView;
  api: PhoneApi;
  /** Reads the state of the phone again. */
  refresh(): void;
  /** Shows the list of computers. */
  chooseComputer(): void;
};

export const PhoneShellContext = createContext<PhoneShell | null>(null);

/** The shell of the phone, or `null` outside of it (the tests of other pages). */
export function usePhoneShell(): PhoneShell | null {
  return useContext(PhoneShellContext);
}

/** The text of the error of a command, as `errorText` shows each text of the core. */
export function errorMessage(reason: unknown): string {
  return errorText(toCoreError(reason));
}

/** The kind of the error of a command. */
export function errorKind(reason: unknown): string {
  return toCoreError(reason).kind;
}

export type Action = {
  busy: boolean;
  error: string | null;
  /** Runs `work` when no work of this action runs. Its result goes to `done`. */
  run<T>(
    work: () => Promise<T>,
    done?: (value: T) => void,
    failed?: (reason: unknown) => boolean,
  ): void;
  clear(): void;
};

/**
 * One action of a screen: busy while it runs, then its error. A result that
 * comes after the screen went changes nothing. `failed` can take an error
 * itself: when it gives `true`, the action shows no error.
 */
export function useAction(): Action {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);
  const running = useRef(false);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const run = useCallback(
    <T>(
      work: () => Promise<T>,
      done?: (value: T) => void,
      failed?: (reason: unknown) => boolean,
    ) => {
      if (running.current) return;
      running.current = true;
      setBusy(true);
      setError(null);
      work().then(
        (value) => {
          running.current = false;
          if (!alive.current) return;
          setBusy(false);
          done?.(value);
        },
        (reason: unknown) => {
          running.current = false;
          if (!alive.current) return;
          setBusy(false);
          if (failed?.(reason) === true) return;
          setError(errorMessage(reason));
        },
      );
    },
    [],
  );
  const clear = useCallback(() => setError(null), []);
  return { busy, error, run, clear };
}
