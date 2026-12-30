import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, test } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import type { RoomSummary } from "../bindings/RoomSummary";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import { type CoreEvent, EVENTS, onCoreEvent, onMemberChanged, onRoomChanged } from "./events";

const ROOM: RoomSummary = {
  fullAuto: false,
  fullAutoEnding: false,
  id: "r1",
  name: "billing",
  brief: "",
  repoPath: "/repo",
  state: "running",
  lastSeq: 0,
  createdAt: 1,
  baseBranch: null,
  settings: DEFAULT_ROOM_SETTINGS,
  pauseReason: null,
  quiet: false,
  needsRouting: 0,
  readSeq: 0,
  closeProposal: null,
  hasModerator: false,
  needsApproval: 0,
  waiting: 0,
  moderatorTurns: 0,
  turnsUsed: 0,
};

const MEMBER: MemberView = {
  id: "m1",
  roomId: "r1",
  name: "impl",
  kind: "agent",
  role: "implementer",
  about: "",
  provider: "p",
  model: null,
  effort: null,
  permissionPreset: "full_auto",
  state: "idle",
  error: null,
  route: "subscription",
  pendingDeliveries: 0,
  removed: false,
  isModerator: false,
  hold: null,
  cwd: "/repo",
  worktreePath: null,
  branch: null,
  joinedSeq: 0,
  contextPolicy: "compact",
  compactThreshold: 75,
  context: null,
  queued: null,
  adopted: false,
  promptBytes: 0,
  processPreset: null,
};

beforeEach(() => {
  mockIPC(() => null, { shouldMockEvents: true });
});

afterEach(() => {
  clearMocks();
});

test("a wrapper gets the payload of its event only", async () => {
  const rooms: RoomSummary[] = [];
  const members: MemberView[] = [];
  const stopRooms = await onRoomChanged((room) => rooms.push(room));
  const stopMembers = await onMemberChanged((member) => members.push(member));

  await emit(EVENTS.roomChanged, ROOM);
  await emit(EVENTS.memberChanged, MEMBER);

  expect(rooms).toEqual([ROOM]);
  expect(members).toEqual([MEMBER]);
  stopRooms();
  stopMembers();
});

test("onCoreEvent gets each event with its name, until unlisten", async () => {
  const seen: CoreEvent[] = [];
  const unlisten = await onCoreEvent((event) => seen.push(event));

  for (const name of Object.values(EVENTS)) {
    await emit(name, { from: name });
  }
  expect(seen.map((event) => event.name)).toEqual(Object.values(EVENTS));
  expect(seen[0]?.payload).toEqual({ from: Object.values(EVENTS)[0] });

  unlisten();
  await emit(EVENTS.roomChanged, ROOM);
  expect(seen).toHaveLength(Object.values(EVENTS).length);
});
