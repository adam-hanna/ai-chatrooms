import { useEffect, useState, useSyncExternalStore } from "react";
import {
  addMember,
  answerApproval,
  answerClose,
  appInfo,
  compactMember,
  continueMessage,
  createRoom,
  decideMessage,
  deleteTemplate,
  deleteWorktree,
  describeSession,
  editMember,
  getAgentDefaults,
  getMemberSettings,
  getRoom,
  getTemplate,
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
  readTranscript,
  removeMember,
  restartMember,
  retryMember,
  revokeApprovalRule,
  roomTemplate,
  saveTemplate,
  setAgentDefaults,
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
  addMember,
  removeMember,
  decideMessage,
  continueMessage,
  answerClose,
  listTemplates,
  getTemplate,
  saveTemplate,
  deleteTemplate,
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
  readTranscript,
  getAgentDefaults,
  setAgentDefaults,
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
