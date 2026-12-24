// The calls of the core that the agent window makes in the app (#459). The
// tests give a fake in their place.

import { getAgent, readTranscript, readTurn, stopTurn } from "../../core/commands";
import { onCoreEvent } from "../../core/events";
import type { AgentWindowApi } from "./controller";

export const agentWindowApi: AgentWindowApi = {
  onCoreEvent,
  getAgent,
  readTranscript,
  readTurn,
  stopTurn,
};
