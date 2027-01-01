import { useEffect, useState, useSyncExternalStore } from "react";
import {
  addMember,
  answerApproval,
  answerClose,
  appInfo,
  chooseCliPath,
  clearCliPath,
  compactMember,
  continueMessage,
  createRoom,
  decideMessage,
  deleteDatabaseCopies,
  deleteRoom,
  deleteTemplate,
  deleteWorktree,
  describeSession,
  editMember,
  exportRoom,
  exportTemplateFile,
  getAgentDefaults,
  getDataInfo,
  getMemberSettings,
  getNotificationSettings,
  getProviderSettings,
  getRepoTrust,
  getRoom,
  getRoomDefaults,
  getTemplate,
  getUpdateStatus,
  importTemplateFile,
  inspectRepo,
  listApprovalRules,
  listApprovals,
  listModels,
  listProviders,
  listRooms,
  listSessions,
  listTemplates,
  markRoomRead,
  postMessage,
  readMessages,
  readRoomEvents,
  removeMember,
  restartMember,
  retryMember,
  revealDataDir,
  revokeApprovalRule,
  roomTemplate,
  saveTemplate,
  sendTestNotification,
  setAgentDefaults,
  setApiKeyFallback,
  setModerator,
  setNotificationSettings,
  setRepoTrust,
  setRoomDefaults,
  setRoomFullAuto,
  setRoomState,
  startFresh,
  stopTurn,
  updateRoom,
  worktreeStatus,
} from "../core/commands";
import { onCoreEvent } from "../core/events";
import { type CoreActions, type CoreApi, createCoreController } from "./controller";
import type { UiState } from "./reducer";

/** The commands and events of the app. */
export const coreApi: CoreApi = {
  appInfo,
  listProviders,
  listRooms,
  createRoom,
  getRoom,
  readMessages,
  postMessage,
  retryMember,
  onCoreEvent,
  readRoomEvents,
  markRoomRead,
  setRoomState,
  updateRoom,
  setRoomFullAuto,
  addMember,
  removeMember,
  // M5 (docs/design-m5.md, section 15.7).
  setModerator,
  decideMessage,
  continueMessage,
  answerClose,
  listTemplates,
  getTemplate,
  saveTemplate,
  deleteTemplate,
  importTemplateFile,
  exportTemplateFile,
  roomTemplate,
  inspectRepo,
  worktreeStatus,
  deleteWorktree,
  listModels,
  // M3 (docs/design-m3.md, section 13.1).
  listApprovals,
  answerApproval,
  listApprovalRules,
  revokeApprovalRule,
  compactMember,
  restartMember,
  stopTurn,
  startFresh,
  editMember,
  getMemberSettings,
  listSessions,
  describeSession,
  getAgentDefaults,
  setAgentDefaults,
  // M4 (docs/design-m4.md, section 14.1).
  chooseCliPath,
  clearCliPath,
  getProviderSettings,
  setApiKeyFallback,
  getRoomDefaults,
  setRoomDefaults,
  getNotificationSettings,
  setNotificationSettings,
  sendTestNotification,
  getDataInfo,
  revealDataDir,
  exportRoom,
  deleteRoom,
  // Issue #370 (docs/design-m4.md, section 20.5).
  getRepoTrust,
  setRepoTrust,
  // The updater (docs/design-updater.md, sections 4.2 and 8.3).
  getUpdateStatus,
  deleteDatabaseCopies,
};

/**
 * Gives the state of the UI and the actions of the user. The hook listens to
 * each event of the core first, then reads `app_info`, `list_providers`,
 * `list_rooms`, and the snapshot and the messages of the active room. After a
 * gap in `seq` it reads the missing messages (`createCoreController`). On
 * `core://resync`, and when the window comes back to the front, it reads each
 * snapshot again. `api` is read one time, at the first render.
 */
export function useCore(api: CoreApi = coreApi): { state: UiState; actions: CoreActions } {
  const [controller] = useState(() => createCoreController(api));
  const state = useSyncExternalStore(controller.subscribe, controller.getState);
  useEffect(() => controller.start(), [controller]);

  // A resync that the core could not send waits for the next event of the
  // core, and a quiet room sends none. So read each snapshot again when the
  // window comes back to the front (design 8.2). The controller coalesces
  // the reads of a burst of such events.
  useEffect(() => {
    const again = () => {
      if (document.visibilityState === "visible") {
        void controller.resync();
      }
    };
    document.addEventListener("visibilitychange", again);
    window.addEventListener("focus", again);
    return () => {
      document.removeEventListener("visibilitychange", again);
      window.removeEventListener("focus", again);
    };
  }, [controller]);
  return { state, actions: controller };
}
