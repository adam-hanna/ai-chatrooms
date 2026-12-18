// The gate in the timeline with the real controller and the fake core
// (docs/design-m5.md, sections 5.3, 5.5, 9.3 and 15.4). `message://appended`
// carries the decided message with `noticeSeq`, then the decision notice.
// For a failed gate delivery the view "needs human" comes last. The view
// follows the events in their order, a replay changes nothing, and a resync
// shows the state of the core.

import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { App } from "../../App";
import type { MessageView } from "../../bindings/MessageView";
import { CoreError } from "../../core/errors";
import { type CommandName, FakeCore, INFO } from "../../state/fakeCore";
import {
  appended,
  flushPromises,
  HUMAN,
  member,
  message,
  provider,
  ROOM_ID,
  roomChanged,
  snapshot,
  summary,
} from "../../state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "../../state/testingDom";
import { NOT_DECIDED_TEXT, WAITING_FOR_MODERATOR_TEXT } from "./describe";

vi.mock("../wizard/Wizard", async () => ({
  Wizard: (await import("../room/testDoubles")).WizardDouble,
}));
vi.mock("../settings/SettingsPage", async () => ({
  SettingsPage: (await import("../room/testDoubles")).SettingsPageDouble,
}));

failOnConsoleErrors();

afterEach(async () => {
  cleanup();
  await flushPromises();
});

const MOD = member("mod", { name: "moderator", role: "moderator", isModerator: true });
const IMPL = member("impl");
const REV = member("rev", { name: "reviewer" });
const MEMBERS = [HUMAN, MOD, IMPL, REV];
const ROOM = summary({ hasModerator: true, waiting: 1, lastSeq: 1 });

const WAITS: MessageView = message(1, {
  from: IMPL.id,
  to: [REV.id],
  routingState: "needs_routing",
});
const REFUSED: MessageView = {
  ...WAITS,
  routingState: "dismissed",
  decision: {
    decidedBy: MOD.id,
    action: "refuse",
    to: [],
    note: "not needed now",
    decidedAt: 5,
    noticeSeq: 2,
  },
};
const NOTICE: MessageView = message(2, {
  from: MOD.id,
  to: [IMPL.id],
  kind: "decision",
  replyTo: 1,
  depth: 1,
  body: "Your message #1 to reviewer was not delivered. Reason: not needed now",
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

async function startRoom(cached: MessageView[] = [WAITS]) {
  const core = new FakeCore();
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [ROOM]);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", { ...snapshot(MEMBERS), room: ROOM });
    core.resolve("readMessages", cached);
  });
  const screen = await settledScreen();
  const row = (seq: number) =>
    screen.getByRole("article", { name: new RegExp(`^Message #${seq} from `) });
  const rows = () => screen.getAllByRole("article").map((item) => item.getAttribute("aria-label"));
  return { core, screen, row, rows };
}

describe("the events of a gate decision (design-m5 5.3, 9.3)", () => {
  test("the decided message, then the notice; a replay of both changes nothing", async () => {
    const { core, screen, row, rows } = await startRoom();
    expect(within(row(1)).getByText(WAITING_FOR_MODERATOR_TEXT)).toBeTruthy();
    await settle(() => {
      core.emit(appended(REFUSED));
      core.emit(appended(NOTICE));
      core.emit(roomChanged({ ...ROOM, waiting: 0, lastSeq: 2 }));
    });
    const decided = () => row(1).querySelector(".timeline-decision-line")?.textContent;
    expect(decided()).toBe("moderator refused this:");
    expect(row(1).querySelector(".timeline-needs")).toBeNull();
    expect(row(2).querySelector(".timeline-notice-line")?.textContent).toMatch(
      /^#2 moderator to impl: decision on #1 /,
    );
    expect(screen.queryByRole("button", { name: /wait.? for a decision$/ })).toBeNull();
    const before = rows();
    // The core sends the two events again (a replay): the view stays.
    await settle(() => {
      core.emit(appended(REFUSED));
      core.emit(appended(NOTICE));
    });
    expect(rows()).toEqual(before);
    expect(decided()).toBe("moderator refused this:");
  });

  test("a failed gate delivery: the view needs human comes last, with its actions", async () => {
    const { core, screen, row } = await startRoom();
    const failed = { ...WAITS, failedFor: [MOD.id] };
    await settle(() => {
      core.emit(appended(failed));
      core.emit(appended({ ...failed, routingState: "needs_human" }));
      core.emit(roomChanged({ ...ROOM, waiting: 0, needsRouting: 1 }));
    });
    expect(within(row(1)).getByText(NOT_DECIDED_TEXT)).toBeTruthy();
    expect(within(row(1)).getByRole("button", { name: "Deliver message #1" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "1 message waits for a decision" })).toBeTruthy();
    expect(within(row(1)).getByText(/not delivered to/).textContent).toBe(
      "not delivered to moderator",
    );
  });

  test("Deliver sends decide_message; the decision of the core replaces the actions", async () => {
    const { core, row } = await startRoom();
    await settle(() =>
      fireEvent.click(within(row(1)).getByRole("button", { name: "Deliver message #1" })),
    );
    expect(core.calls("decideMessage")).toEqual([[ROOM_ID, 1, { action: "allow" }]]);
    // The core commits, then sends the event, then answers.
    await settle(() => {
      core.emit(
        appended({
          ...WAITS,
          routingState: "routed",
          decision: {
            decidedBy: HUMAN.id,
            action: "allow",
            to: [REV.id],
            note: null,
            decidedAt: 6,
            noticeSeq: null,
          },
        }),
      );
      core.resolve("decideMessage", {
        seq: 1,
        deliveredTo: [REV.id],
        toHuman: false,
        waiting: null,
        noticeSeq: null,
      });
    });
    expect(row(1).querySelector(".timeline-allowed")?.textContent).toBe("Delivered by you.");
    expect(within(row(1)).queryByRole("button", { name: "Deliver message #1" })).toBeNull();
    expect(document.activeElement).toBe(row(1));
  });

  test("an error of the hub shows under the buttons, and the message still waits", async () => {
    const { core, row } = await startRoom();
    await settle(() =>
      fireEvent.click(within(row(1)).getByRole("button", { name: "Deliver message #1" })),
    );
    await settle(() =>
      core.reject(
        "decideMessage",
        new CoreError(
          "invalid",
          "decide message #10 first: it is an earlier message of the same sender that waits",
        ),
      ),
    );
    expect(within(row(1)).getByRole("alert").textContent).toBe(
      "Decide message #10 first: it is an earlier message of the same sender that waits.",
    );
    expect(within(row(1)).getByText(WAITING_FOR_MODERATOR_TEXT)).toBeTruthy();
  });

  test("a resync shows the state of the core, also when an event was lost", async () => {
    const { core, row } = await startRoom();
    // The decision events were lost; the core asks for a resync.
    await settle(() => core.emit({ name: "core://resync", payload: { lost: 2 } }));
    await settle(() => {
      core.resolve("listProviders", [provider("a")]);
      core.resolve("listRooms", [{ ...ROOM, waiting: 0, lastSeq: 2 }]);
      core.resolve("getRoom", { ...snapshot(MEMBERS), room: { ...ROOM, waiting: 0, lastSeq: 2 } });
      core.resolve("readMessages", [REFUSED, NOTICE]);
    });
    expect(row(1).querySelector(".timeline-decision-line")?.textContent).toBe(
      "moderator refused this:",
    );
    expect(row(1).querySelector(".timeline-needs")).toBeNull();
    expect(row(2).querySelector(".timeline-notice-line")).toBeTruthy();
  });
});
