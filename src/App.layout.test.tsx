// The layout of the room view (issues #440 and #441).
//
// jsdom has no layout and applies no CSS. So this test reads the CSS files as
// text (`?raw`, `test.css.include` in vite.config.ts), finds the rules that
// apply to each element of the rendered app by its classes, and checks a
// structure rule. It cannot measure a height or a scroll position: the owner
// checks those by eye in the bundle.
//
// The rule (issue #440): text for a screen reader only has
// `position: absolute`. Its containing block is its nearest positioned
// ancestor. When a box that scrolls (`overflow: auto`) is between the text
// and that ancestor, the text is not in the overflow of the box. It is in the
// overflow of the next box that scrolls above the ancestor, at its place in
// the content. In a long members panel that place is far below the end of
// the room, so `.app-main` scrolled past the room. Thus each box that scrolls
// and holds such text must be positioned itself, or hold a positioned element
// around the text.

import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import type { MemberView } from "./bindings/MemberView";
import type { RoomSummary } from "./bindings/RoomSummary";
import type { AgentViewApi } from "./features/agentView/controller";
import { header, row } from "./features/agentView/testing";
import { MARK_READ_INTERVAL_MS } from "./state/controller";
import { AGENT_DEFAULTS, type CommandName, FakeCore, INFO } from "./state/fakeCore";
import {
  activity,
  appended,
  approval,
  approvalChanged,
  flushPromises,
  HUMAN,
  member,
  message,
  provider,
  ROOM_ID,
  roomChanged,
  snapshot,
  summary,
  turn,
} from "./state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "./state/testingDom";

failOnConsoleErrors();

afterEach(async () => {
  vi.useRealTimers();
  cleanup();
  await flushPromises();
});

const CSS = import.meta.glob<string>("/src/**/*.css", {
  query: "?raw",
  import: "default",
  eager: true,
});

type Rule = { file: string; selector: string; body: Map<string, string> };

/** Each rule of each CSS file, also a rule in a media query. */
function allRules(): Rule[] {
  return Object.entries(CSS).flatMap(([file, text]) => {
    const plain = text.replace(/\/\*[\s\S]*?\*\//g, "");
    return [...plain.matchAll(/([^{}]+)\{([^{}]*)\}/g)].flatMap((match) => {
      const body = new Map(
        (match[2] ?? "")
          .split(";")
          .map((line) => line.trim())
          .filter((line) => line.includes(":"))
          .map((line) => {
            const colon = line.indexOf(":");
            return [line.slice(0, colon).trim(), line.slice(colon + 1).trim()] as const;
          }),
      );
      return (match[1] ?? "")
        .split(",")
        .map((selector) => selector.trim())
        .filter((selector) => selector.length > 0)
        .map((selector) => ({ file, selector, body }));
    });
  });
}

/**
 * The classes of the last compound selector, or `null` for a selector that
 * this test does not match (no class, or a pseudo-class or an attribute).
 * The test ignores the ancestor parts: a rule applies to each element with
 * these classes.
 */
function lastClasses(selector: string): string[] | null {
  const last = selector.split(/[\s>+~]+/).at(-1) ?? "";
  if (/[:[]/.test(last)) {
    return null;
  }
  const classes = [...last.matchAll(/\.([\w-]+)/g)].map((match) => match[1] ?? "");
  return classes.length === 0 ? null : classes;
}

const RULES = allRules();

function rulesOf(element: Element): Rule[] {
  return RULES.filter((rule) => {
    const classes = lastClasses(rule.selector);
    return classes?.every((name) => element.classList.contains(name)) === true;
  });
}

function hiddenText(element: Element): boolean {
  return rulesOf(element).some(
    (rule) =>
      rule.body.get("position") === "absolute" && rule.body.get("clip-path") === "inset(50%)",
  );
}

function positioned(element: Element): boolean {
  return rulesOf(element).some((rule) =>
    ["relative", "absolute", "fixed", "sticky"].includes(rule.body.get("position") ?? ""),
  );
}

function scrollBox(element: Element): boolean {
  return rulesOf(element).some((rule) =>
    ["overflow", "overflow-x", "overflow-y"].some((property) =>
      (rule.body.get(property) ?? "")
        .split(/\s+/)
        .some((value) => ["auto", "scroll", "hidden"].includes(value)),
    ),
  );
}

function describeElement(element: Element): string {
  return `<${element.tagName.toLowerCase()} class="${element.className}">`;
}

/**
 * Each element with hidden text whose containing block is above a box that
 * scrolls: "text in box".
 */
function escapes(root: Element): string[] {
  const found: string[] = [];
  for (const element of root.querySelectorAll("[class]")) {
    if (!hiddenText(element)) {
      continue;
    }
    for (let up = element.parentElement; up !== null && up !== root; up = up.parentElement) {
      if (positioned(up)) {
        break;
      }
      if (scrollBox(up)) {
        found.push(`${describeElement(element)} in ${describeElement(up)}`);
        break;
      }
    }
  }
  return found;
}

const MOD = member("mod", { name: "moderator", role: "moderator", isModerator: true });
const IMPL = member("impl");
const REV = member("rev", { name: "reviewer" });

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

/** The core of the view "Agents": the agent has one turn with a plan. */
const AGENT_API: AgentViewApi = {
  onCoreEvent: () => Promise.resolve(() => undefined),
  getAgent: () => Promise.resolve(header({ member: MOD })),
  readTranscript: () =>
    Promise.resolve([
      turn("t1", {
        events: [row(0, "plan", { explanation: null, steps: [{ step: "a", status: "pending" }] })],
      }),
    ]),
  readTurn: () => Promise.resolve(turn("t1")),
  readTurnRow: () => Promise.resolve(row(0, "plan", {})),
  readRoomEvents: () => Promise.resolve([]),
  sendOpenPart: () => Promise.resolve(),
};

/** Starts the app on a fake core, and shows the room `ROOM_ID`. */
async function startRoom(room: RoomSummary, members: MemberView[]) {
  const core = new FakeCore();
  const view = render(<App api={core.api} agentApi={AGENT_API} />);
  await settle(() => core.listen());
  // Phone issue 1.3: a person is at the window (an input in the last 2
  // minutes), so the shown room is marked read.
  fireEvent.pointerDown(window);
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a"), provider("b")]);
    core.resolve("listRooms", [room, summary({ id: "room-2", name: "Second room" })]);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", { ...snapshot(members), room });
    core.resolve("readMessages", [message(1, { from: IMPL.id, to: [REV.id] })]);
  });
  const screen = await settledScreen();
  return { core, screen, container: view.container };
}

describe("the CSS rules that this test reads", () => {
  test("each CSS file is read as text, with the rules of the room layout", () => {
    expect(Object.keys(CSS)).toContain("/src/styles.css");
    const selectors = RULES.map((rule) => rule.selector);
    expect(selectors).toContain(".room-members");
    expect(selectors).toContain(".members-sr-only");
    expect(selectors).toContain(".composer-below");
  });

  test("the check finds hidden text in a box that scrolls with no positioned element between", () => {
    const root = document.createElement("div");
    root.innerHTML =
      '<div class="room"><section class="room-brief"><span class="members-sr-only">x</span></section></div>';
    expect(escapes(root)).toEqual([
      '<span class="members-sr-only"> in <section class="room-brief">',
    ]);
    root.innerHTML =
      '<div class="app-main"><div class="room"><span class="room-sr-only">x</span></div></div>';
    expect(escapes(root)).toEqual([]);
  });
});

describe("the room view (issue #440)", () => {
  test("no hidden text is in the overflow of a box above its own box that scrolls", async () => {
    // A moderator that cannot run shows the gate banner. The agents are on
    // Full auto, so each card shows a safety badge with hidden text.
    const room = summary({ hasModerator: true, waiting: 2 });
    const { container } = await startRoom(room, [HUMAN, { ...MOD, state: "error" }, IMPL, REV]);
    // Each place of hidden text in the room view is there.
    for (const selector of [
      ".room-members .members-sr-only",
      ".room-members .member-warning-name",
      ".room-gate-banner .room-sr-only",
      ".composer-below .composer-sr-only",
      ".sidebar .sidebar-sr-only",
    ]) {
      expect(container.querySelector(selector), selector).not.toBeNull();
    }
    expect(escapes(container)).toEqual([]);
  });

  test("the view Agents (#489): its hidden text stays in its own boxes that scroll", async () => {
    const room = summary({ hasModerator: true, waiting: 2 });
    const { container, screen } = await startRoom(room, [HUMAN, MOD, IMPL, REV]);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Agents" })));
    for (const selector of [
      ".room-switch .room-sr-only",
      ".agent-history .agent-sr-only",
      ".agent-history-scroll .agent-turn",
    ]) {
      expect(container.querySelector(selector), selector).not.toBeNull();
    }
    expect(escapes(container)).toEqual([]);
  });
});

/** Starts the app with no room, with Full auto as the default preset of new agents. */
async function startFullAuto() {
  const core = new FakeCore();
  core.manual("getAgentDefaults");
  const view = render(<App api={core.api} />);
  await settle(() => core.listen());
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a"), provider("b")]);
    core.resolve("listRooms", []);
    core.resolve("getAgentDefaults", { ...AGENT_DEFAULTS, permissionPreset: "full_auto" });
  });
  const screen = await settledScreen();
  return { core, screen, container: view.container };
}

describe("the pages with no positioned box of their own (issue #440, review P1-1)", () => {
  test("the New room wizard with an agent on Full auto", async () => {
    const { container, screen } = await startFullAuto();
    await settle(() =>
      fireEvent.click(screen.getAllByRole("button", { name: "New room" })[0] as HTMLElement),
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const dialog = screen.getByRole("dialog", { name: "Add agent" });
    expect(within(dialog).getByLabelText<HTMLSelectElement>("Permission preset").value).toBe(
      "full_auto",
    );
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Name" }), {
      target: { value: "impl" },
    });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Add agent" })));
    expect(screen.queryByRole("dialog", { name: "Add agent" })).toBeNull();
    for (const selector of [
      ".app-main .wizard-full-auto .member-warning-name",
      ".app-main .wizard-summary-row .member-warning-name",
    ]) {
      expect(container.querySelector(selector), selector).not.toBeNull();
    }
    expect(escapes(container)).toEqual([]);
  });

  test("the Settings page with Full auto as the default preset", async () => {
    const { container, screen } = await startFullAuto();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    expect(container.querySelector(".app-main .member-warning-name")).not.toBeNull();
    expect(escapes(container)).toEqual([]);
  });
});

describe("the switch in the app (#489)", () => {
  test("a draft of the composer and its text box stay while Agents shows", async () => {
    const { screen } = await startRoom(summary({ hasModerator: true }), [HUMAN, MOD, IMPL, REV]);
    const box = screen.getByLabelText<HTMLTextAreaElement>("Message");
    await settle(() => fireEvent.change(box, { target: { value: "a draft" } }));
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "Open the transcript of reviewer" })),
    );
    const select = screen.getByRole<HTMLSelectElement>("combobox", { name: "Agent" });
    expect(select.value).toBe(REV.id);
    expect(document.activeElement).toBe(select);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: /^Chat/ })));
    expect(screen.getByLabelText("Message")).toBe(box);
    expect(box.value).toBe("a draft");
  });
});

describe("the chat behind Agents in the app (#489)", () => {
  const roomWith = (change: Partial<RoomSummary> = {}) =>
    summary({ hasModerator: true, lastSeq: 1, ...change });
  const MEMBERS = [HUMAN, MOD, IMPL, REV];

  test("a message and a close proposal show on the button Chat, and are read when the chat shows", async () => {
    const { core, screen } = await startRoom(roomWith(), MEMBERS);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const chat = () => screen.getByRole("button", { name: /^Chat/ });
    expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 1]]);
    await settle(() => core.emit(roomChanged(roomWith({ readSeq: 1 }))));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Agents" })));
    expect(chat().textContent).toBe("Chat");
    await settle(() => {
      core.emit(appended(message(2, { from: IMPL.id, to: [HUMAN.id], body: "I need you." })));
      core.emit(appended(message(3, { from: MOD.id, to: [HUMAN.id] })));
      core.emit(roomChanged(roomWith({ lastSeq: 3, readSeq: 1, closeProposal: 3 })));
      core.emit(approvalChanged(approval("a")));
      // #490: the thinking of an agent is no message.
      core.emit({
        name: "member://activity",
        payload: activity(IMPL.id, "thinking", { turnId: "t1", text: "I look." }),
      });
    });
    expect(chat().textContent).toContain("2 new");
    expect(chat().textContent).toContain("close proposed");
    // The approvals tray is in the header of the app: it shows in both views.
    expect(screen.getByRole("button", { name: /approval/i })).toBeTruthy();
    // The time between two calls is over, and still nothing is read.
    await settle(() => vi.advanceTimersByTimeAsync(2 * MARK_READ_INTERVAL_MS));
    expect(core.answered.markRoomRead).toHaveLength(1);
    await settle(() => fireEvent.click(chat()));
    expect(core.answered.markRoomRead).toEqual([
      [ROOM_ID, 1],
      [ROOM_ID, 3],
    ]);
    expect(chat().textContent).toBe("Chat");
  });

  test("a change of the room while Agents shows starts with the chat of the new room", async () => {
    const { core, screen } = await startRoom(roomWith(), MEMBERS);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Agents" })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: /Second room/ })));
    const second = { ...summary({ id: "room-2", name: "Second room", lastSeq: 1 }) };
    await settle(() => {
      core.resolve("getRoom", { room: second, members: [{ ...HUMAN, roomId: "room-2" }] });
      core.resolve("readMessages", [message(1, { roomId: "room-2" })]);
    });
    expect(screen.getByRole("button", { name: /^Chat/ }).getAttribute("aria-pressed")).toBe("true");
    await settle(() => vi.advanceTimersByTimeAsync(2 * MARK_READ_INTERVAL_MS));
    expect(core.answered.markRoomRead?.at(-1)).toEqual(["room-2", 1]);
  });
});

describe("the composer in the app (issue #441)", () => {
  test("typing keeps the same text box with the focus, and the room view is not mounted again", async () => {
    const room = summary({ hasModerator: true });
    const { container, screen } = await startRoom(room, [HUMAN, MOD, IMPL, REV]);
    const box = screen.getByLabelText("Message");
    const roomView = container.querySelector(".room");
    const members = container.querySelector(".room-members");
    const timeline = container.querySelector(".timeline-scroll");
    expect(roomView).not.toBeNull();
    box.focus();
    let text = "";
    for (const key of "@impl hello") {
      text += key;
      await settle(() => {
        fireEvent.change(box, { target: { value: text } });
      });
      expect(screen.getByLabelText("Message")).toBe(box);
      expect(document.activeElement).toBe(box);
    }
    expect(container.querySelector(".room")).toBe(roomView);
    expect(container.querySelector(".room-members")).toBe(members);
    expect(container.querySelector(".timeline-scroll")).toBe(timeline);
    expect(screen.getByText("To: impl.")).not.toBeNull();
  });
});

/** The rules inside each `@media (max-height: 520px)` block: a phone on its side. */
function sideRules(): Rule[] {
  return Object.entries(CSS).flatMap(([file, text]) => {
    const plain = text.replace(/\/\*[\s\S]*?\*\//g, "");
    const found: Rule[] = [];
    let at = plain.indexOf("@media (max-height: 520px)");
    while (at !== -1) {
      const open = plain.indexOf("{", at);
      let depth = 1;
      let end = open + 1;
      while (depth > 0 && end < plain.length) {
        if (plain[end] === "{") depth += 1;
        if (plain[end] === "}") depth -= 1;
        end += 1;
      }
      const inner = plain.slice(open + 1, end - 1);
      for (const rule of RULES.filter((item) => item.file === file)) {
        if (inner.includes(`${rule.selector}`) && !found.includes(rule)) found.push(rule);
      }
      at = plain.indexOf("@media (max-height: 520px)", end);
    }
    return found;
  });
}

/** The weight of a selector: its classes, attributes and pseudo-classes. */
function weight(selector: string): number {
  return (selector.match(/[.[]|:(?!:)/g) ?? []).length;
}

function sets(rule: Rule, values: string[]): boolean {
  return ["overflow", "overflow-x", "overflow-y"].some((property) =>
    values.some((value) => (rule.body.get(property) ?? "").split(/\s+/).includes(value)),
  );
}

// The pages of the phone (review of PR #594, P2-A): a page under another page
// stays mounted (App.tsx, `PageSlot`). On a phone on its side the page of a
// room scrolls as a whole. When the shell scrolled, the list under the room
// made the page scroll into a blank area, and lost its own scroll place.
describe("the pages of the phone: a hidden page never adds to the height of the screen", () => {
  const slotRules = RULES.filter((rule) => lastClasses(rule.selector)?.includes("phone-slot"));

  test("the shell never scrolls: each page scrolls in its own slot", () => {
    const shell = RULES.filter((rule) => lastClasses(rule.selector)?.includes("phone-app"));
    expect(shell.length).toBeGreaterThan(0);
    for (const rule of shell) {
      expect(sets(rule, ["auto", "scroll", "visible"]), rule.selector).toBe(false);
    }
  });

  test("a page slot always clips or scrolls its content", () => {
    expect(slotRules.length).toBeGreaterThan(0);
    for (const rule of slotRules) {
      expect(sets(rule, ["visible"]), rule.selector).toBe(false);
    }
  });

  test("on its side the slot of a room is the scroller", () => {
    const side = sideRules();
    expect(side.map((rule) => rule.selector)).toContain(
      '[data-form="phone"] .phone-slot.phone-slot-room',
    );
    const room = side.find((rule) => rule.selector.endsWith(".phone-slot.phone-slot-room"));
    expect(room?.body.get("overflow-y")).toBe("auto");
  });

  test("on its side the slot of a page of forms is the scroller (phone issue 3.3)", () => {
    const side = sideRules();
    expect(side.map((rule) => rule.selector)).toContain(
      '[data-form="phone"] .phone-slot.phone-slot-page',
    );
    const page = side.find((rule) => rule.selector.endsWith(".phone-slot.phone-slot-page"));
    expect(page?.body.get("overflow-y")).toBe("auto");
  });

  test("the rule of a hidden slot outweighs each other rule of a slot", () => {
    const hidden = slotRules.filter((rule) =>
      lastClasses(rule.selector)?.includes("phone-slot-under"),
    );
    expect(hidden).toHaveLength(1);
    const under = hidden[0];
    if (under === undefined) throw new Error("no rule of a hidden slot");
    expect(under.body.get("overflow")).toBe("hidden");
    expect(under.body.get("position")).toBe("absolute");
    for (const rule of slotRules) {
      if (rule === under || !sets(rule, ["auto", "scroll", "hidden", "visible"])) continue;
      expect(weight(rule.selector), rule.selector).toBeLessThan(weight(under.selector));
    }
  });
});

/** The rules inside each `@media` block of one file whose query is `query`. */
function mediaRules(file: string, query: string): Rule[] {
  const text = (CSS[file] ?? "").replace(/\/\*[\s\S]*?\*\//g, "");
  const found: Rule[] = [];
  let at = text.indexOf(`@media ${query} {`);
  while (at !== -1) {
    const open = text.indexOf("{", at);
    let depth = 1;
    let end = open + 1;
    while (depth > 0 && end < text.length) {
      if (text[end] === "{") depth += 1;
      if (text[end] === "}") depth -= 1;
      end += 1;
    }
    const inner = text.slice(open + 1, end - 1);
    for (const match of inner.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const body = new Map(
        (match[2] ?? "")
          .split(";")
          .map((line) => line.trim())
          .filter((line) => line.includes(":"))
          .map(
            (line) =>
              [
                line.slice(0, line.indexOf(":")).trim(),
                line.slice(line.indexOf(":") + 1).trim(),
              ] as const,
          ),
      );
      for (const selector of (match[1] ?? "").split(",")) {
        if (selector.trim().length > 0)
          found.push({ file, selector: selector.trim().replace(/\s+/g, " "), body });
      }
    }
    at = text.indexOf(`@media ${query} {`, end);
  }
  return found;
}

// Upright with the keyboard open, a phone 360 CSS px wide has a page of 520 px
// or less, so the rules of a low screen apply. Enter adds a line on a phone,
// so only Send sends, and Send must be in view (review of PR #635, verify
// round 3, P2-1). A headless Chrome check (the PR) measured Send in view at
// 320 x 357, 360 x 496 and 360 x 468, and no change at 384 x 522 and wider.
describe("the keyboard on a low, narrow phone screen", () => {
  const query = "(max-height: 520px) and (max-width: 480px)";
  const room = mediaRules("/src/features/room/room.phone.css", query);
  const shell = mediaRules("/src/App.phone.css", query);
  const focus = ":has(.room-composer textarea:focus)";

  test("only the focus of the text field hides the facts, the switch and the signs", () => {
    for (const name of ["room-phone-facts", "room-switch", "room-phone-signs"]) {
      const hides = room.filter(
        (rule) => lastClasses(rule.selector)?.includes(name) && rule.body.get("display") === "none",
      );
      expect(hides.length, name).toBe(1);
      for (const rule of hides) expect(rule.selector, name).toContain(focus);
    }
  });

  // Verify round 4, P3-1: 48 px more for the messages while typing. "Filters: on" stays.
  test("only the focus of the text field hides the Filters row, and only with no filter on", () => {
    const hides = room.filter(
      (rule) =>
        /\.timeline-filter-bar(?![\w-])/.test(rule.selector) && rule.body.get("display") === "none",
    );
    expect(hides.map((rule) => rule.selector.replace(/\s+/g, " ").trim())).toEqual([
      `[data-form="phone"] .room-phone${focus} .timeline-filter-bar:not(.timeline-filter-bar-on)`,
    ]);
  });

  test("the view fills the slot of the room, and the slot is a size container", () => {
    const views = room.filter((rule) => lastClasses(rule.selector)?.includes("room-views"));
    expect(views.map((rule) => rule.body.get("height"))).toEqual([
      "calc(100cqh - var(--room-phone-side-line))",
    ]);
    const slot = shell.filter((rule) => lastClasses(rule.selector)?.includes("phone-slot-room"));
    expect(slot.map((rule) => rule.body.get("container-type"))).toEqual(["size"]);
  });

  test("the count of the requests leaves the line of the room only for the bar of all rooms", () => {
    const count = room.filter((rule) =>
      lastClasses(rule.selector)?.includes("room-phone-requests"),
    );
    expect(count.map((rule) => rule.body.get("display"))).toEqual(["none"]);
    const bar = shell.filter((rule) => lastClasses(rule.selector)?.includes("phone-approvals-bar"));
    expect(bar.map((rule) => rule.body.get("display"))).toEqual(["block"]);
    // The bar of the narrow block comes after the rule of a low screen that hides it, with the same weight.
    const text = CSS["/src/App.phone.css"] ?? "";
    expect(text.lastIndexOf(`@media ${query}`)).toBeGreaterThan(
      text.indexOf("@media (max-height: 520px) {"),
    );
  });
});
