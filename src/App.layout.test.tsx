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

import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import type { MemberView } from "./bindings/MemberView";
import type { RoomSummary } from "./bindings/RoomSummary";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import {
  flushPromises,
  HUMAN,
  member,
  message,
  provider,
  snapshot,
  summary,
} from "./state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "./state/testingDom";

// The pages that this file does not check are doubles.
vi.mock("./features/wizard/Wizard", async () => ({
  Wizard: (await import("./features/room/testDoubles")).WizardDouble,
}));
vi.mock("./features/settings/SettingsPage", async () => ({
  SettingsPage: (await import("./features/room/testDoubles")).SettingsPageDouble,
}));

failOnConsoleErrors();

afterEach(async () => {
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

/** Starts the app on a fake core, and shows the room `ROOM_ID`. */
async function startRoom(room: RoomSummary, members: MemberView[]) {
  const core = new FakeCore();
  const view = render(<App api={core.api} />);
  await settle(() => core.listen());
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
      '<div class="room"><aside class="app-main"><span class="members-sr-only">x</span></aside></div>';
    expect(escapes(root)).toEqual(['<span class="members-sr-only"> in <aside class="app-main">']);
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
