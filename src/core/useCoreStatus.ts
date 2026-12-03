import { useEffect, useState } from "react";
import type { AppInfo } from "../bindings/AppInfo";
import { appInfo } from "./commands";
import { type CoreError, toCoreError } from "./errors";
import { onCoreReady } from "./events";

export type CoreStatus =
  | { state: "starting" }
  | { state: "ready"; info: AppInfo }
  | { state: "failed"; error: CoreError };

/**
 * Returns the startup status of the core. The core is the source of truth: the
 * hook only shows what the event or the command reports.
 */
export function useCoreStatus(): CoreStatus {
  const [status, setStatus] = useState<CoreStatus>({ state: "starting" });

  useEffect(() => {
    let active = true;
    const ready = (info: AppInfo) => {
      if (active) {
        setStatus({ state: "ready", info });
      }
    };

    // Listen first, then ask. The event can arrive before the listener exists.
    const unlisten = onCoreReady(ready);
    unlisten
      .then(() => appInfo())
      .then(ready)
      .catch((reason: unknown) => {
        if (active) {
          setStatus({ state: "failed", error: toCoreError(reason) });
        }
      });

    return () => {
      active = false;
      unlisten.then(
        (stop) => {
          stop();
        },
        () => undefined,
      );
    };
  }, []);

  return status;
}
