import { useEffect, useState, useSyncExternalStore } from "react";
import {
  appInfo,
  createRoom,
  getRoom,
  listProviders,
  listRooms,
  postMessage,
  readMessages,
  retryMember,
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
};

/**
 * Gives the state of the UI and the actions of the user. The hook listens to
 * the six events of the core first, then reads `app_info`, `list_providers`,
 * `list_rooms`, and the snapshot and the messages of the active room. After a
 * gap in `seq` it reads the missing messages (`createCoreController`). `api` is
 * read one time, at the first render.
 */
export function useCore(api: CoreApi = coreApi): { state: UiState; actions: CoreActions } {
  const [controller] = useState(() => createCoreController(api));
  const state = useSyncExternalStore(controller.subscribe, controller.getState);
  useEffect(() => controller.start(), [controller]);
  return { state, actions: controller };
}
