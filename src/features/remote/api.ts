// The calls of the settings group "Remote access" (docs/design-phone.md,
// sections 5.4 and 9.1). The app gives the wrappers of `src/core/`; the tests
// give a fake. The state comes only from the core: the group reads
// `get_remote_access` at its start, at each `remote://changed` and at each
// `core://resync` (design 11.2). The answers of the changes are not used as
// the state, so an answer and an event that come in another order cannot
// show an old state.

import type { RemoteAccessChange } from "../../bindings/RemoteAccessChange";
import type { RemoteAccessView } from "../../bindings/RemoteAccessView";
import type { UpdateSystem } from "../../bindings/UpdateSystem";
import {
  beginPairing,
  cancelPairing,
  getRemoteAccess,
  getUpdateStatus,
  revokePhone,
  setRemoteAccess,
} from "../../core/commands";
import { EVENTS, onCoreEvent } from "../../core/events";

/** Each call rejects with a `CoreError` or a value that `toCoreError` reads. */
export type RemoteApi = {
  getRemoteAccess(): Promise<RemoteAccessView>;
  setRemoteAccess(change: RemoteAccessChange): Promise<unknown>;
  beginPairing(): Promise<unknown>;
  cancelPairing(): Promise<unknown>;
  revokePhone(key: string): Promise<unknown>;
  /**
   * The system of this computer, for the texts of section 19.3 that apply
   * only on Windows and Linux. A fact of the core (`UpdateStatus.system`,
   * issue U5), not a guess from the webview.
   */
  getSystem(): Promise<UpdateSystem>;
  /**
   * Calls `changed` at each `remote://changed` and `core://resync`. Resolves
   * with the function that stops it.
   */
  listen(changed: () => void): Promise<() => void>;
};

export const remoteApi: RemoteApi = {
  getRemoteAccess,
  setRemoteAccess,
  beginPairing,
  cancelPairing,
  revokePhone,
  getSystem: async () => (await getUpdateStatus()).system,
  listen: (changed) =>
    onCoreEvent((event) => {
      if (event.name === EVENTS.remoteChanged || event.name === EVENTS.coreResync) {
        changed();
      }
    }),
};
