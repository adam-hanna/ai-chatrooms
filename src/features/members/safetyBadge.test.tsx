// The one safety badge in each place of the app: the room header, the member
// cards, the note of the members panel and the agent form show the same badge
// for the same members (issue #129).

import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { NewAgent } from "../../bindings/NewAgent";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { HUMAN, member, messages, provider, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { AgentForm } from "../agentForm/AgentForm";
import { RoomView } from "../room/RoomView";
import { fakeRoomCalls } from "../room/testDoubles";
import {
  FULL_AUTO_ENDING_NAME,
  FULL_AUTO_NAME,
  FULL_AUTO_WARNING,
  UNKNOWN_PRESET_NAME,
  UNKNOWN_PRESET_NOTE,
} from "./PresetWarningBadge";
import { type PresetWarning, presetWarning } from "./presetWarning";

// The parts of the room that this issue does not own.
vi.mock("../timeline/Timeline", async () => ({
  Timeline: (await import("../room/testDoubles")).TimelineDouble,
}));
vi.mock("../composer/Composer", async () => ({
  Composer: (await import("../room/testDoubles")).ComposerDouble,
}));

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

/** A value that the type cannot hold: the core is newer than the UI. */
function fromNewerCore<T>(value: unknown): T {
  return value as T;
}

// One row for each preset. A new `PermissionPreset` value fails the type check here.
const PRESETS = {
  full_auto: "full_auto",
  ask: null,
  edit_worktree: null,
} satisfies Record<PermissionPreset, PresetWarning>;

const NEW_AGENT: NewAgent = {
  name: "impl",
  role: "implementer",
  about: "",
  provider: "provider-a",
  model: null,
  effort: null,
  prompt: "",
  isModerator: false,
  worktree: false,
  permissionPreset: "full_auto",
  contextPolicy: null,
  compactThreshold: null,
};

const NAMES = {
  full_auto: FULL_AUTO_NAME,
  full_auto_ending: FULL_AUTO_ENDING_NAME,
  unknown: UNKNOWN_PRESET_NAME,
} as const;

function renderRoom(members: MemberView[]): void {
  render(
    <RoomView
      summary={summary()}
      room={{
        members: Object.fromEntries(members.map((item) => [item.id, item])),
        messages: messages(1, 2),
        activity: {},
        stale: false,
        events: [],
        eventsFromStart: true,
      }}
      providers={[provider("provider-a")]}
      messagesError={null}
      providersError={null}
      roomError={null}
      onLoadOlder={() => Promise.resolve()}
      onSend={() => Promise.resolve()}
      onRetry={() => Promise.resolve()}
      onReload={() => Promise.resolve()}
      calls={fakeRoomCalls()}
    />,
  );
}

function header(): HTMLElement {
  const element = screen.getByRole("heading", { level: 1 }).closest("header");
  if (element === null) {
    throw new Error("no room header");
  }
  return element;
}

/** The badges in a scope: their screen reader names, in document order. */
function badgeNames(scope: HTMLElement): string[] {
  return [...scope.querySelectorAll(".member-warning")].map(
    (badge) => badge.querySelector(".member-warning-name")?.textContent ?? "",
  );
}

/** The badge elements of the member cards, each one time by its name. */
function cardBadges(): Map<string, Element> {
  const panel = screen.getByRole("region", { name: "Room members" });
  const found = new Map<string, Element>();
  for (const badge of panel.querySelectorAll("article .member-warning")) {
    const name = badge.querySelector(".member-warning-name")?.textContent ?? "";
    found.set(name, badge);
  }
  return found;
}

const SETS: [string, MemberView[]][] = [
  ["each agent on full_auto", [HUMAN, member("impl"), member("rev")]],
  [
    "safe presets only",
    [
      HUMAN,
      member("impl", { permissionPreset: "ask" }),
      member("rev", { permissionPreset: "edit_worktree" }),
    ],
  ],
  ["an agent with no preset", [HUMAN, member("impl", { permissionPreset: null })]],
  [
    "a preset from a newer core and full_auto",
    [
      HUMAN,
      member("impl", { permissionPreset: fromNewerCore("bypass") }),
      member("rev", { permissionPreset: "full_auto" }),
    ],
  ],
  [
    "a member kind from a newer core",
    [HUMAN, member("odd", { kind: fromNewerCore("robot"), permissionPreset: null })],
  ],
  [
    "a removed agent on full_auto and a safe agent",
    [
      HUMAN,
      member("gone", { removed: true }),
      member("impl", { permissionPreset: "edit_worktree" }),
    ],
  ],
  [
    "the human and an external member only",
    [HUMAN, member("ext", { kind: "external", permissionPreset: null })],
  ],
];

describe("the header and the cards show the same badge", () => {
  test.each(SETS)("%s", (_case, members) => {
    renderRoom(members);
    const inHeader = badgeNames(header());
    const inCards = cardBadges();
    // The same set of warnings, from the same rule.
    expect([...inCards.keys()].sort()).toEqual([...inHeader].sort());
    const expected = new Set(
      members
        .filter((item) => !item.removed)
        .map((item) => presetWarning(item.permissionPreset, item.kind))
        .filter((warning) => warning !== null)
        .map((warning) => NAMES[warning]),
    );
    expect(new Set(inHeader)).toEqual(expected);
    // The same element: the header badge and the card badge have the same markup.
    for (const badge of header().querySelectorAll(".member-warning")) {
      const name = badge.querySelector(".member-warning-name")?.textContent ?? "";
      expect(badge.outerHTML).toBe(inCards.get(name)?.outerHTML);
    }
    // The panel note names the same warnings.
    const panel = screen.getByRole("region", { name: "Room members" });
    expect(within(panel).queryByText(FULL_AUTO_WARNING) !== null).toBe(
      expected.has(FULL_AUTO_NAME),
    );
    expect(within(panel).queryByText(UNKNOWN_PRESET_NOTE) !== null).toBe(
      expected.has(UNKNOWN_PRESET_NAME),
    );
  });

  test.each(Object.entries(PRESETS))("preset %s", (preset, warning) => {
    renderRoom([HUMAN, member("impl", { permissionPreset: fromNewerCore(preset) })]);
    expect(badgeNames(header())).toEqual(warning === null ? [] : [NAMES[warning]]);
    expect([...cardBadges().keys()]).toEqual(warning === null ? [] : [NAMES[warning]]);
  });
});

test("the agent form shows the same Full auto badge as a card", () => {
  render(
    <AgentForm
      value={NEW_AGENT}
      providers={[provider("provider-a")]}
      repo={null}
      roomHasModerator={false}
      listModels={() => new Promise<never>(() => undefined)}
      onChange={() => undefined}
    />,
  );
  const formBadge = document.querySelector(".member-warning");
  expect(formBadge).not.toBeNull();
  cleanup();
  renderRoom([HUMAN, member("impl")]);
  expect(formBadge?.outerHTML).toBe(cardBadges().get(FULL_AUTO_NAME)?.outerHTML);
});
