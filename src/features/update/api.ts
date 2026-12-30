// The calls of the updater UI (docs/design-updater.md, section 4.2). The app
// gives the wrappers of `src/core/commands.ts`; the tests give a fake. The
// state comes from the core (`UiState.update`, `update://changed`); these
// calls only send the actions of the user.

import type { ConfirmWhen } from "../../bindings/ConfirmWhen";
import {
  cancelUpdate,
  checkForUpdate,
  confirmUpdate,
  dismissUpdateResult,
  openReleasePage,
  setUpdateSettings,
  skipUpdate,
  startUpdate,
} from "../../core/commands";

/** Each call rejects with a `CoreError`. */
export type UpdateApi = {
  checkForUpdate(): Promise<void>;
  startUpdate(): Promise<void>;
  confirmUpdate(when: ConfirmWhen): Promise<void>;
  cancelUpdate(): Promise<void>;
  skipUpdate(version: string): Promise<void>;
  dismissUpdateResult(): Promise<void>;
  openReleasePage(): Promise<void>;
  setUpdateSettings(autoCheck: boolean): Promise<void>;
};

export const updateApi: UpdateApi = {
  checkForUpdate,
  startUpdate,
  confirmUpdate,
  cancelUpdate,
  skipUpdate,
  dismissUpdateResult,
  openReleasePage,
  setUpdateSettings,
};
