import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useLayoutEffect, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MemberErrorKind } from "../../bindings/MemberErrorKind";
import type { MemberState } from "../../bindings/MemberState";
import type { MemberView } from "../../bindings/MemberView";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { CoreError } from "../../core/errors";
import { deferred, HUMAN, member, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { RETRY_WAIT_MS } from "./MemberCard";
import { MembersPanel } from "./MembersPanel";
import { ERROR_TEXT_LIMIT, MODEL_LIMIT, ROLE_LIMIT } from "./memberText";
import {
  FULL_AUTO_ENDING_NAME,
  FULL_AUTO_ENDING_NOTE,
  FULL_AUTO_NAME,
  FULL_AUTO_WARNING,
  UNKNOWN_PRESET_NAME,
  UNKNOWN_PRESET_NOTE,
  UNKNOWN_PRESET_WARNING,
} from "./PresetWarningBadge";
import type { PresetWarning } from "./presetWarning";
import { type PanelProps, ROOM_PROPS } from "./testing";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const PROVIDER = provider("provider-a", {
  displayName: "Alpha CLI",
  loginCommand: "alpha auth login",
});

function renderPanel(change: Partial<PanelProps> = {}) {
  const props: PanelProps = {
    members: [HUMAN, member("impl")],
    providers: [PROVIDER],
    activity: {},
    onRetry: vi.fn(() => Promise.resolve()),
    ...ROOM_PROPS,
    ...change,
  };
  const view = render(<MembersPanel {...props} />);
  return {
    ...view,
    props,
    update(next: Partial<PanelProps>) {
      Object.assign(props, next);
      view.rerender(<MembersPanel {...props} />);
    },
  };
}

/** The card of an agent, found by its accessible name (the agent name). */
function card(name: string): HTMLElement {
  return screen.getByRole("article", { name });
}

function cardText(name: string): string {
  return card(name).textContent ?? "";
}

/** The visible text of the state label of a card, without the screen reader prefix. */
function stateOf(name: string): string {
  const label = card(name).querySelector(".member-state");
  return (label?.textContent ?? "").replace("State: ", "");
}

/** The text of an element that the accessibility tree has (no `aria-hidden` ancestor). */
function isExposed(element: Element): boolean {
  for (let node: Element | null = element; node !== null; node = node.parentElement) {
    if (node.getAttribute("aria-hidden") === "true") {
      return false;
    }
  }
  return true;
}

// One row for each value of the bindings. A new value fails the type check.
const STATE_LABELS = {
  starting: "Starting",
  idle: "Ready",
  running: "Working",
  needs_approval: "Needs approval",
  compacting: "Compacting",
  held: "Held",
  error: "Error",
  stopped: "Stopped",
} satisfies Record<MemberState, string>;

const ERROR_KINDS = {
  login_needed: "Log in to the CLI in a terminal, then click Retry.",
  provider_not_found:
    "The app did not find the CLI of this provider. Install the CLI, then click Retry.",
  start_check_failed: "The CLI did not pass the start check. Update the CLI, then click Retry.",
  process_exited: "The process of the agent stopped. Click Retry to start it again.",
  worktree_failed:
    "The app could not make the git worktree of the agent. Correct the repository, then click Retry.",
  rate_limited: "Wait until the limit of the provider resets, then click Retry.",
  session_not_found:
    "The CLI did not find the session. Remove the agent, or click Retry to try again.",
  session_busy:
    "The CLI still has this session open. Close it there, wait some minutes, then click Retry.",
  api_key_refused:
    "Add credit at the provider, store a valid key, or log in with your subscription. Then click Retry. To stop using the key, turn off Use my API key in Settings, Providers.",
  working_directory_failed:
    "Make the working directory again, or give the app access to it. Then click Retry. Or remove the agent.",
  other: "Click Retry to try again.",
} satisfies Record<MemberErrorKind, string>;

function rows<K extends string, V>(table: Record<K, V>): [K, V][] {
  // Safe: `Record<K, V>` has exactly the keys `K`.
  return Object.entries(table) as [K, V][];
}

/** A value that the type cannot hold: the core is newer than the UI. */
function fromNewerCore<T>(value: unknown): T {
  return value as T;
}

/**
 * A panel whose members change from outside React. When the commit shows
 * `again`, a layout effect calls `onShown`: a reply resolved there continues
 * after the layout effects of the commit and before its passive effects, as
 * an IPC reply can in the app (a separate task).
 */
function RetryRaceHarness(props: {
  first: MemberView;
  again: MemberView;
  onRetry: (memberId: string) => Promise<void>;
  onShown: () => void;
  expose: { members: (list: MemberView[]) => void };
}): JSX.Element {
  const { again, onShown } = props;
  const [members, setMembers] = useState<MemberView[]>([props.first]);
  props.expose.members = setMembers;
  useLayoutEffect(() => {
    if (members[0] === again) {
      onShown();
    }
  }, [members, again, onShown]);
  return (
    <MembersPanel
      members={members}
      providers={[PROVIDER]}
      activity={{}}
      onRetry={props.onRetry}
      {...ROOM_PROPS}
    />
  );
}

/** Lets one task of the event loop run (a message to itself), with no clock. */
function nextTask(): Promise<void> {
  return new Promise((resolve) => {
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      channel.port1.close();
      resolve();
    };
    channel.port2.postMessage(null);
  });
}

function errored(kind: MemberErrorKind, message = `failure of kind ${kind}`): MemberView {
  return member("impl", { state: "error", error: { kind, message } });
}

describe("the card of an agent", () => {
  test("shows the name, role, provider, model and effort", () => {
    renderPanel({
      members: [
        HUMAN,
        member("impl", { role: "implementer", model: "model-x", effort: "high" }),
        member("rev", { role: "reviewer" }),
      ],
    });
    const impl = within(card("impl"));
    expect(impl.getByRole("heading", { name: "impl" })).toBeTruthy();
    expect(impl.getByText("implementer")).toBeTruthy();
    expect(impl.getByText("Alpha CLI")).toBeTruthy();
    expect(impl.getByText("model-x")).toBeTruthy();
    expect(impl.getByText("High")).toBeTruthy();
    // M5 (design-m5 15.2): no model is "Provider default"; no effort leaves
    // the effort out of the line.
    const rev = card("rev");
    expect(within(rev).getByText("Provider default")).toBeTruthy();
    expect(rev.querySelector(".member-line-effort")).toBeNull();
    expect(rev.querySelector(".member-line")?.textContent).toBe(
      "Role: reviewer · Provider: Alpha CLI · Model: Provider default",
    );
  });

  test.each(rows(STATE_LABELS))("state %s shows the label %s", (state, label) => {
    renderPanel({ members: [member("impl", { state })] });
    expect(stateOf("impl")).toBe(label);
    // The label is text: a screen reader reads the state with its name.
    expect(cardText("impl")).toContain(`State: ${label}`);
  });

  test("a state that this version does not know shows its name and does not crash", () => {
    renderPanel({ members: [member("impl", { state: fromNewerCore("paused_by_guardrail") })] });
    expect(stateOf("impl")).toBe("paused_by_guardrail");
  });

  test.each([
    ["subscription", "Subscription login"],
    ["api_key", "API key"],
  ] as const)("route %s shows %s", (route, label) => {
    renderPanel({ members: [member("impl", { route })] });
    // The route is a fact of "More". The API key route is also a badge of
    // the head (design-m5 15.2).
    const more = card("impl").querySelector("details.member-more");
    if (!(more instanceof HTMLElement)) throw new Error("no More");
    expect(within(more).getByText(label).tagName).toBe("DD");
    const flags = card("impl").querySelector(".member-flags");
    const badge = flags === null ? null : within(flags as HTMLElement).queryByText(label);
    expect(badge?.classList.contains("badge-warning") ?? false).toBe(route === "api_key");
  });

  test("no route before the session is ready", () => {
    renderPanel({ members: [member("impl", { route: null, state: "starting" })] });
    expect(within(card("impl")).queryByText("Route")).toBeNull();
    expect(cardText("impl")).not.toContain("Subscription login");
    expect(cardText("impl")).not.toContain("API key");
  });

  test("the pending count shows at 0 and at 2 (design-m5 15.2)", () => {
    const view = renderPanel({ members: [member("impl", { pendingDeliveries: 0 })] });
    expect(within(card("impl")).getByText("Pending deliveries: 0")).toBeTruthy();
    view.update({ members: [member("impl", { pendingDeliveries: 2 })] });
    expect(within(card("impl")).getByText("Pending deliveries: 2")).toBeTruthy();
    // Only the moderator card has the count of the gate.
    expect(cardText("impl")).not.toContain("Waiting for a decision");
  });

  test("with no provider status (the read failed) the card shows the provider ID", () => {
    renderPanel({ providers: [], members: [HUMAN, member("impl", { provider: "provider-a" })] });
    expect(within(card("impl")).getByText("provider-a")).toBeTruthy();
    expect(screen.getByText("No provider status is available.")).toBeTruthy();
  });
});

describe("the live activity", () => {
  function activityText(name: string): string | null | undefined {
    return card(name).querySelector(".member-activity-text")?.textContent;
  }

  test("shows the tool name during a tool call", () => {
    renderPanel({
      members: [member("impl", { state: "running" })],
      activity: { impl: { turnId: "t1", text: "Reading the parser", tool: "Bash" } },
    });
    expect(card("impl").querySelector(".member-activity-label")?.textContent).toBe("Tool:");
    expect(activityText("impl")).toBe("Bash");
  });

  test("shows the end of the text when no tool runs", () => {
    renderPanel({
      members: [member("impl", { state: "running" })],
      activity: { impl: { turnId: "t1", text: "First line\nNow the tests", tool: null } },
    });
    expect(card("impl").querySelector(".member-activity-label")?.textContent).toBe("Now:");
    expect(activityText("impl")).toBe("Now the tests");
    expect(card("impl").querySelector(".member-activity-text")?.getAttribute("dir")).toBe("auto");
  });

  test("is not shown when the member does not work", () => {
    renderPanel({
      members: [member("impl", { state: "idle" })],
      activity: { impl: { turnId: "t1", text: "Done", tool: "Bash" } },
    });
    expect(card("impl").querySelector(".member-activity")).toBeNull();
  });

  test("a long text shows its newest end, fits in 3 lines, and stays text", () => {
    const hostile = `<img src=x onerror=alert(1)>${"y".repeat(5000)}<b>end</b>`;
    renderPanel({
      members: [member("impl", { state: "running" })],
      activity: { impl: { turnId: "t1", text: hostile, tool: null } },
    });
    const text = activityText("impl") ?? "";
    expect(text.endsWith("<b>end</b>")).toBe(true);
    // 3 lines of the narrowest card hold about 75 characters. The clip box
    // hides the oldest text if a line is longer (no layout in jsdom).
    // The last 89 characters and the "…" mark.
    expect(text.length).toBe(90);
    expect(card("impl").querySelector("img, b")).toBeNull();
    // The text is the last child of the box that clips at the top.
    const clip = card("impl").querySelector(".member-activity-clip");
    expect(clip?.lastElementChild?.classList.contains("member-activity-text")).toBe(true);
    expect(clip?.contains(card("impl").querySelector(".member-activity-label") ?? null)).toBe(
      false,
    );
  });
});

/** The safety badges in a scope, found by their screen reader name. */
function badges(scope: HTMLElement, name: string): HTMLElement[] {
  return within(scope)
    .queryAllByText(name)
    .map((text) => {
      const badge = text.closest(".member-warning");
      if (!(badge instanceof HTMLElement)) {
        throw new Error("the badge name is not in a badge");
      }
      return badge;
    });
}

function allBadges(scope: HTMLElement): HTMLElement[] {
  return [...badges(scope, FULL_AUTO_NAME), ...badges(scope, UNKNOWN_PRESET_NAME)];
}

/** Checks one badge: visible text, the icon, a screen reader name, and the tooltip. */
function expectBadge(badge: HTMLElement | undefined, text: string, name: string, title: string) {
  if (badge === undefined) {
    throw new Error(`no badge ${text}`);
  }
  const visible = within(badge).getByText(text);
  expect(visible.getAttribute("aria-hidden")).toBe("true");
  expect(badge.querySelector("svg[aria-hidden='true'] .member-warning-triangle")).not.toBeNull();
  expect(isExposed(within(badge).getByText(name))).toBe(true);
  expect(badge.getAttribute("title")).toBe(title);
  // The same look for both warnings.
  expect(badge.classList.contains("badge-warning")).toBe(true);
  expect(badge.parentElement?.classList.contains("member-flags")).toBe(true);
}

// The warning of each preset. A new `PermissionPreset` value fails the type
// check here and in `presetWarning.ts`.
const PRESET_WARNINGS = {
  full_auto: "full_auto",
  ask: null,
  edit_worktree: null,
} satisfies Record<PermissionPreset, PresetWarning>;

describe("the safety badge", () => {
  test.each(rows(PRESET_WARNINGS))("preset %s gives the warning %s", (preset, warning) => {
    renderPanel({ members: [member("impl", { permissionPreset: preset })] });
    const article = card("impl");
    if (warning === "full_auto") {
      expectBadge(
        badges(article, FULL_AUTO_NAME)[0],
        "Full auto",
        FULL_AUTO_NAME,
        FULL_AUTO_WARNING,
      );
      expect(allBadges(article)).toHaveLength(1);
      expect(screen.getByText(FULL_AUTO_WARNING)).toBeTruthy();
    } else {
      expect(allBadges(article)).toHaveLength(0);
      expect(screen.queryByText(FULL_AUTO_WARNING)).toBeNull();
      expect(screen.queryByText(UNKNOWN_PRESET_NOTE)).toBeNull();
    }
  });

  test("is on each agent on full_auto", () => {
    renderPanel({
      members: [
        HUMAN,
        member("impl", { permissionPreset: "full_auto" }),
        member("rev", { permissionPreset: "full_auto" }),
        member("ask", { permissionPreset: "ask" }),
      ],
    });
    expect(badges(card("impl"), FULL_AUTO_NAME)).toHaveLength(1);
    expect(badges(card("rev"), FULL_AUTO_NAME)).toHaveLength(1);
    expect(allBadges(card("ask"))).toHaveLength(0);
  });

  // #500: the room switch "Full auto for every agent" (docs/design-m3.md, section 19).
  test("with the room switch on, is on each agent but not on the moderator", () => {
    renderPanel({
      room: { ...ROOM_PROPS.room, fullAuto: true },
      members: [
        HUMAN,
        member("ask", { permissionPreset: "ask" }),
        member("mod", { permissionPreset: "ask", isModerator: true, role: "moderator" }),
      ],
    });
    expect(badges(card("ask"), FULL_AUTO_NAME)).toHaveLength(1);
    expect(allBadges(card("mod"))).toHaveLength(0);
    const note = screen.getByText("This room is on Full auto.").closest("p");
    expect(note?.textContent).toContain("The moderator stays on Ask.");
  });

  test("with the room switch off again, each agent shows its own preset", () => {
    renderPanel({
      room: { ...ROOM_PROPS.room, fullAuto: false },
      members: [HUMAN, member("ask", { permissionPreset: "ask" })],
    });
    expect(allBadges(card("ask"))).toHaveLength(0);
    expect(screen.queryByText("This room is on Full auto.")).toBeNull();
  });

  // Review of PR #516: off applies when the running turn ends.
  test("after off, a card says Full auto until this turn ends while its process has Full auto", () => {
    renderPanel({
      room: { ...ROOM_PROPS.room, fullAuto: false },
      members: [
        HUMAN,
        member("busy", { permissionPreset: "ask", processPreset: "full_auto" }),
        member("idle", { permissionPreset: "ask", processPreset: "ask" }),
      ],
    });
    expect(badges(card("busy"), FULL_AUTO_ENDING_NAME)).toHaveLength(1);
    expect(allBadges(card("idle"))).toHaveLength(0);
    expect(screen.getByText(FULL_AUTO_ENDING_NOTE)).toBeTruthy();
    expect(screen.queryByText("This room is on Full auto.")).toBeNull();
  });

  test.each([
    ["no preset on an agent", member("impl", { permissionPreset: null })],
    ["a preset from a newer core", member("impl", { permissionPreset: fromNewerCore("bypass") })],
    [
      "a member kind from a newer core with no preset",
      member("impl", { kind: fromNewerCore("moderator"), permissionPreset: null }),
    ],
    [
      "a member kind from a newer core with a preset from a newer core",
      member("impl", { kind: fromNewerCore("moderator"), permissionPreset: fromNewerCore("x") }),
    ],
  ])("fails closed: %s shows Safety unknown and the note", (_case, value) => {
    renderPanel({ members: [HUMAN, value] });
    const article = card("impl");
    expectBadge(
      badges(article, UNKNOWN_PRESET_NAME)[0],
      "Safety unknown",
      UNKNOWN_PRESET_NAME,
      UNKNOWN_PRESET_WARNING,
    );
    expect(allBadges(article)).toHaveLength(1);
    expect(screen.getByText(UNKNOWN_PRESET_NOTE)).toBeTruthy();
  });

  test("a member kind from a newer core on full_auto shows the Full auto badge", () => {
    renderPanel({
      members: [
        member("impl", { kind: fromNewerCore("moderator"), permissionPreset: "full_auto" }),
      ],
    });
    expect(badges(card("impl"), FULL_AUTO_NAME)).toHaveLength(1);
    expect(screen.getByText(FULL_AUTO_WARNING)).toBeTruthy();
  });

  test("a member kind from a newer core with a safe preset shows no badge", () => {
    renderPanel({
      members: [member("impl", { kind: fromNewerCore("moderator"), permissionPreset: "ask" })],
    });
    expect(allBadges(card("impl"))).toHaveLength(0);
  });

  test("the note names each warning that a member has", () => {
    renderPanel({
      members: [
        member("impl", { permissionPreset: "full_auto" }),
        member("rev", { permissionPreset: null }),
      ],
    });
    expect(screen.getByText(FULL_AUTO_WARNING)).toBeTruthy();
    expect(screen.getByText(UNKNOWN_PRESET_NOTE)).toBeTruthy();
  });

  test("is not on the human, an external member or a removed member", () => {
    renderPanel({
      members: [
        member("human", { kind: "human", permissionPreset: "full_auto" }),
        member("ext", { kind: "external", permissionPreset: null }),
        member("gone", { permissionPreset: "full_auto", removed: true }),
        member("gone2", { permissionPreset: null, removed: true }),
      ],
    });
    expect(allBadges(document.body)).toHaveLength(0);
    expect(screen.queryByText(FULL_AUTO_WARNING)).toBeNull();
    expect(screen.queryByText(UNKNOWN_PRESET_NOTE)).toBeNull();
  });

  test("a long name, role, model and activity text do not move the badge out of the flags", () => {
    const name = "n".repeat(10_000);
    renderPanel({
      members: [
        member("impl", {
          name,
          state: "running",
          role: "r".repeat(10_000),
          model: "m".repeat(10_000),
        }),
      ],
      activity: { impl: { turnId: "t1", text: "z".repeat(4000), tool: null } },
    });
    const article = card(name);
    const [badge] = badges(article, FULL_AUTO_NAME);
    if (badge === undefined) {
      throw new Error("no badge");
    }
    const heading = within(article).getByRole("heading");
    const activity = article.querySelector(".member-activity");
    // The badge is in the flags row, not in the name or the activity. The
    // name comes first in the DOM (for a screen reader that moves by
    // heading); the CSS shows the flags first.
    expect(heading.contains(badge)).toBe(false);
    expect(activity?.contains(badge)).toBe(false);
    expect(badge.parentElement?.classList.contains("member-flags")).toBe(true);
    expect(heading.nextElementSibling?.classList.contains("member-flags")).toBe(true);
    // The card names the flags as its description.
    const flags = badge.parentElement;
    expect(article.getAttribute("aria-describedby")).toBe(flags?.id);
    // The role and the model are cut.
    expect(article.querySelector(".member-line-role")?.textContent?.length).toBe(ROLE_LIMIT);
    expect(within(article).getByText(/^m+…$/).textContent?.length).toBe(MODEL_LIMIT);
  });
});

describe("the error and Retry", () => {
  test.each(rows(ERROR_KINDS))("kind %s shows the message, the hint and Retry", (kind, hint) => {
    renderPanel({ members: [errored(kind)] });
    const impl = within(card("impl"));
    expect(impl.getByText(`failure of kind ${kind}`)).toBeTruthy();
    expect(impl.getByText(hint)).toBeTruthy();
    expect(impl.getByRole("button", { name: "Retry impl" })).toBeTruthy();
    // Only login_needed shows the login command.
    expect(impl.queryByLabelText("Login command") !== null).toBe(kind === "login_needed");
  });

  test("login_needed shows the login command of the provider in a field that can be copied", () => {
    renderPanel({ members: [errored("login_needed", "The login expired.")] });
    const field = within(card("impl")).getByLabelText("Login command");
    if (!(field instanceof HTMLInputElement)) {
      throw new Error("the login command is not a text field");
    }
    expect(field.value).toBe("alpha auth login");
    expect(field.readOnly).toBe(true);
    // The focus selects the whole command, ready to copy.
    fireEvent.focus(field);
    expect(field.selectionStart).toBe(0);
    expect(field.selectionEnd).toBe("alpha auth login".length);
  });

  test("login_needed with no provider status shows the message and no empty field", () => {
    renderPanel({ providers: [], members: [errored("login_needed", "Run: alpha auth login")] });
    expect(within(card("impl")).getByText("Run: alpha auth login")).toBeTruthy();
    expect(within(card("impl")).queryByLabelText("Login command")).toBeNull();
  });

  test("an error kind that this version does not know shows the message and Retry", () => {
    renderPanel({
      members: [
        member("impl", { state: "error", error: { kind: fromNewerCore("quota"), message: "m" } }),
      ],
    });
    expect(within(card("impl")).getByText("Click Retry to try again.")).toBeTruthy();
    expect(within(card("impl")).getByRole("button", { name: "Retry impl" })).toBeTruthy();
  });

  test("the state error with no error value shows a general text and Retry", () => {
    renderPanel({ members: [member("impl", { state: "error", error: null })] });
    expect(within(card("impl")).getByText("The agent stopped with an error.")).toBeTruthy();
    expect(within(card("impl")).getByRole("button", { name: "Retry impl" })).toBeTruthy();
  });

  test("no error part in a state that is not error", () => {
    renderPanel({
      members: [member("impl", { state: "idle", error: { kind: "other", message: "old" } })],
    });
    expect(within(card("impl")).queryByRole("button", { name: /^Retry/ })).toBeNull();
    expect(within(card("impl")).queryByText("old")).toBeNull();
  });

  test("Retry calls onRetry one time with the member ID and is disabled while the call runs", async () => {
    const call = deferred<void>();
    const onRetry = vi.fn(() => call.promise);
    renderPanel({ members: [errored("process_exited")], onRetry });
    const button = within(card("impl")).getByRole("button", { name: "Retry impl" });
    await settle(() => fireEvent.click(button));
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledWith("impl");
    const busy = within(card("impl")).getByRole("button", { name: "Retrying… impl" });
    expect(busy.getAttribute("aria-disabled")).toBe("true");
    await settle(() => {
      fireEvent.click(busy);
      fireEvent.click(busy);
    });
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  test("Retry stays busy while the call runs, also when a new member value arrives", async () => {
    const reply = deferred<void>();
    const onRetry = vi.fn(() => reply.promise);
    const view = renderPanel({ members: [errored("other")], onRetry });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    // A new value of the member (for example a new pending count) while the call runs.
    await settle(() => view.update({ members: [{ ...errored("other"), pendingDeliveries: 1 }] }));
    const busy = within(card("impl")).getByRole("button", { name: "Retrying… impl" });
    expect(busy.getAttribute("aria-disabled")).toBe("true");
    await settle(() => fireEvent.click(busy));
    expect(onRetry).toHaveBeenCalledTimes(1);
    // The reply. A new value in `error` came while the call ran: the panel
    // takes it as the result (it says "Error" again), and the card agrees and
    // does not wait for another value (issue #137).
    await settle(() => reply.resolve());
    expect(within(card("impl")).getByRole("button", { name: "Retry impl" })).toBeTruthy();
  });

  test("Retry stays busy after the reply when the card renders again with the same member", async () => {
    const value = errored("other");
    const view = renderPanel({ members: [value] });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    // A new provider object renders the card again. The member is the same value.
    await settle(() => view.update({ providers: [{ ...PROVIDER }] }));
    expect(within(card("impl")).getByRole("button", { name: "Retrying… impl" })).toBeTruthy();
  });

  test("Retry is active again after the time limit when no new member value comes", async () => {
    vi.useFakeTimers();
    try {
      renderPanel({ members: [errored("other")] });
      await settle(() =>
        fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
      );
      expect(within(card("impl")).getByRole("button", { name: "Retrying… impl" })).toBeTruthy();
      await settle(() => vi.advanceTimersByTime(RETRY_WAIT_MS - 1));
      expect(within(card("impl")).getByRole("button", { name: "Retrying… impl" })).toBeTruthy();
      await settle(() => vi.advanceTimersByTime(1));
      const again = within(card("impl")).getByRole("button", { name: "Retry impl" });
      expect(again.getAttribute("aria-disabled")).toBe("false");
    } finally {
      vi.useRealTimers();
    }
  });

  test("Retry stays busy after the reply until the core sends a new member value", async () => {
    const onRetry = vi.fn(() => Promise.resolve());
    const view = renderPanel({ members: [errored("process_exited")], onRetry });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    // The reply came first. The event of the member did not arrive yet.
    const busy = within(card("impl")).getByRole("button", { name: "Retrying… impl" });
    expect(busy.getAttribute("aria-disabled")).toBe("true");
    await settle(() => fireEvent.click(busy));
    expect(onRetry).toHaveBeenCalledTimes(1);
    // The core sends the member again: still in error, with the same error.
    await settle(() => view.update({ members: [errored("process_exited")] }));
    const again = within(card("impl")).getByRole("button", { name: "Retry impl" });
    expect(again.getAttribute("aria-disabled")).toBe("false");
    await settle(() => fireEvent.click(again));
    expect(onRetry).toHaveBeenCalledTimes(2);
  });

  test("a double click before the next render calls onRetry one time", async () => {
    const onRetry = vi.fn(() => new Promise<void>(() => undefined));
    renderPanel({ members: [errored("other")], onRetry });
    const button = within(card("impl")).getByRole("button", { name: "Retry impl" });
    await settle(() => {
      button.click();
      button.click();
    });
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  test("a rejected Retry shows the message of the CoreError near the button", async () => {
    const onRetry = vi.fn(
      (): Promise<void> => Promise.reject(new CoreError("unavailable", "The core stopped.")),
    );
    renderPanel({ members: [errored("other")], onRetry });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    const alert = within(card("impl")).getByRole("alert");
    expect(alert.textContent).toBe("Retry failed: The core stopped.");
    expect(alert.querySelector("[dir='auto']")?.textContent).toBe("The core stopped.");
    // A rejected call makes Retry active again at once.
    expect(
      within(card("impl"))
        .getByRole("button", { name: "Retry impl" })
        .getAttribute("aria-disabled"),
    ).toBe("false");
    // A new attempt clears the old error while it runs.
    onRetry.mockImplementation(() => new Promise<void>(() => undefined));
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    expect(within(card("impl")).queryByRole("alert")).toBeNull();
  });

  test("the focus moves to the card when the member leaves the state error", async () => {
    const view = renderPanel({ members: [errored("other")] });
    within(card("impl")).getByRole("button", { name: "Retry impl" }).focus();
    await settle(() => view.update({ members: [member("impl", { state: "starting" })] }));
    expect(within(card("impl")).queryByRole("button", { name: /^Retry/ })).toBeNull();
    expect(document.activeElement).toBe(card("impl"));
  });

  test("a new error does not show the Retry error of the last one", async () => {
    const onRetry = vi.fn(() => Promise.reject(new CoreError("invalid", "No.")));
    const view = renderPanel({ members: [errored("other")], onRetry });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    expect(within(card("impl")).getByRole("alert")).toBeTruthy();
    await settle(() => view.update({ members: [member("impl", { state: "starting" })] }));
    await settle(() => view.update({ members: [errored("other")] }));
    expect(within(card("impl")).queryByRole("alert")).toBeNull();
  });

  test("a new message of the same error kind drops the old Retry error", async () => {
    const onRetry = vi.fn(() => Promise.reject(new CoreError("invalid", "first failure")));
    const view = renderPanel({ members: [errored("other", "one")], onRetry });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    expect(within(card("impl")).getByRole("alert")).toBeTruthy();
    await settle(() => view.update({ members: [errored("other", "two")] }));
    expect(within(card("impl")).queryByRole("alert")).toBeNull();
  });

  test("a new message that differs only in the home directory also drops the old Retry error (review round 1 of PR #148, P3-3)", async () => {
    const onRetry = vi.fn(() => Promise.reject(new CoreError("invalid", "first failure")));
    const view = renderPanel({ members: [errored("other", "cannot read /Users/one/x")], onRetry });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    expect(within(card("impl")).getByRole("alert")).toBeTruthy();
    await settle(() => view.update({ members: [errored("other", "cannot read /Users/two/x")] }));
    expect(within(card("impl")).queryByRole("alert")).toBeNull();
  });

  test("a change from one error to another error drops the old Retry error", async () => {
    const onRetry = vi.fn(() => Promise.reject(new CoreError("invalid", "first failure")));
    const view = renderPanel({ members: [errored("other", "one")], onRetry });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    expect(within(card("impl")).getByRole("alert").textContent).toContain("first failure");
    await settle(() => view.update({ members: [errored("login_needed", "two")] }));
    expect(within(card("impl")).queryByRole("alert")).toBeNull();
    expect(within(card("impl")).getByText("two")).toBeTruthy();
  });

  test("the error text is a box that the keyboard can focus, with a name", () => {
    renderPanel({ members: [errored("other", "line\n".repeat(50))] });
    const box = within(card("impl")).getByRole("region", { name: "Error of impl" });
    expect(box.tabIndex).toBe(0);
    expect(box.querySelector("[dir='auto']")?.textContent).toContain("line");
  });

  test("a long error text and a long Retry error are cut", async () => {
    const onRetry = vi.fn(() => Promise.reject(new CoreError("invalid", "f".repeat(5000))));
    renderPanel({ members: [errored("other", "e".repeat(5000))], onRetry });
    const box = within(card("impl")).getByRole("region", { name: "Error of impl" });
    expect(box.textContent?.length).toBe(ERROR_TEXT_LIMIT);
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    const failure = within(card("impl")).getByRole("alert").querySelector("[dir='auto']");
    expect(failure?.textContent?.length).toBe(ERROR_TEXT_LIMIT);
  });

  test("a home directory in the error text and in the Retry error shows as ~", async () => {
    const onRetry = vi.fn(() =>
      Promise.reject(new CoreError("invalid", "cannot read /home/someone/.config/x")),
    );
    renderPanel({
      members: [
        errored(
          "provider_not_found",
          "the configured path /Users/someone/bin/cli of Alpha is not an executable file",
        ),
      ],
      onRetry,
    });
    expect(
      within(card("impl")).getByText(
        "the configured path ~/bin/cli of Alpha is not an executable file",
      ),
    ).toBeTruthy();
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    expect(within(card("impl")).getByRole("alert").textContent).toBe(
      "Retry failed: cannot read ~/.config/x",
    );
    expect(document.body.textContent).not.toContain("someone");
  });
});

describe("the other members", () => {
  test("the human is one small row with no state", () => {
    renderPanel({ members: [HUMAN, member("impl")] });
    const name = screen.getByText("human");
    expect(name.getAttribute("dir")).toBe("auto");
    const row = name.closest("li");
    expect(row?.textContent).toBe("human (you)");
    expect(row?.querySelector("article, .member-state, button")).toBeNull();
  });

  test("a removed agent is one row with the text removed, never an active card", () => {
    renderPanel({
      members: [
        HUMAN,
        member("gone", {
          state: "running",
          removed: true,
          pendingDeliveries: 3,
          error: null,
        }),
        member("impl"),
      ],
      activity: { gone: { turnId: "t", text: "still talking", tool: "Bash" } },
    });
    expect(screen.queryByRole("article", { name: "gone" })).toBeNull();
    const row = screen.getByText("gone").closest("li");
    expect(row?.textContent).toBe("gone (removed)");
    expect(screen.queryByText("still talking")).toBeNull();
    expect(screen.getAllByRole("article")).toHaveLength(1);
  });

  test("the order: the moderator, the agents by join, the human, the removed members (design-m5 15.2)", () => {
    renderPanel({
      members: [
        member("gone", { removed: true, joinedSeq: 1 }),
        member("b", { joinedSeq: 5 }),
        HUMAN,
        member("a", { joinedSeq: 3 }),
        member("c", { joinedSeq: 5 }),
        member("mod", { isModerator: true, role: "moderator", joinedSeq: 9 }),
      ],
    });
    const section = screen.getByRole("region", { name: "Room members" });
    const names = within(section)
      .getAllByRole("listitem")
      .map((item) => item.querySelector(".member-name, .members-row-name")?.textContent);
    expect(names).toEqual(["mod", "a", "b", "c", "human", "gone"]);
  });

  test("a member kind that this version does not know gets a full card", () => {
    renderPanel({ members: [member("odd", { kind: fromNewerCore("robot"), state: "running" })] });
    expect(stateOf("odd")).toBe("Working");
  });

  test("an external member is one small row", () => {
    renderPanel({ members: [member("ext", { kind: "external" })] });
    expect(screen.getByText("ext").closest("li")?.textContent).toBe("ext (external member)");
    expect(screen.queryByRole("article")).toBeNull();
  });

  test("an empty room says so", () => {
    renderPanel({ members: [] });
    expect(screen.getByText("This room has no members.")).toBeTruthy();
  });
});

describe("untrusted text", () => {
  test("names, roles, models and errors from the core render as text with dir=auto", () => {
    const markup = "<img src=x onerror=alert(1)>";
    renderPanel({
      members: [
        member("impl", {
          name: `impl${markup}`,
          role: `role${markup}`,
          model: `model${markup}`,
          state: "error",
          error: { kind: "other", message: `error${markup}` },
        }),
      ],
      providers: [provider("provider-a", { displayName: `Alpha${markup}` })],
    });
    const article = card(`impl${markup}`);
    expect(article.querySelector("img")).toBeNull();
    for (const text of ["impl", "role", "model", "error", "Alpha"]) {
      const element = within(article).getByText(`${text}${markup}`);
      expect(element.getAttribute("dir")).toBe("auto");
      expect(element.classList.contains("members-untrusted")).toBe(true);
    }
    expect(document.querySelector("img")).toBeNull();
  });
});

describe("announcements", () => {
  function liveText(): string {
    // Each announcement is one element that ends with a space.
    return (screen.getByRole("status").textContent ?? "").trim();
  }

  function liveElements(): Element[] {
    return [...screen.getByRole("status").children];
  }

  test("say nothing at the first render, also for an agent in error", () => {
    renderPanel({ members: [errored("other")] });
    expect(liveText()).toBe("");
  });

  test("say nothing when an agent flips between idle and running", async () => {
    const view = renderPanel({ members: [member("impl", { state: "idle" })] });
    for (let turn = 0; turn < 5; turn += 1) {
      await settle(() => view.update({ members: [member("impl", { state: "running" })] }));
      await settle(() => view.update({ members: [member("impl", { state: "idle" })] }));
    }
    expect(liveText()).toBe("");
  });

  test("say the state when an agent goes to error, and keep it polite", async () => {
    const view = renderPanel({ members: [member("impl", { state: "running" }), member("rev")] });
    await settle(() =>
      view.update({ members: [errored("login_needed"), member("rev", { state: "stopped" })] }),
    );
    expect(liveText()).toBe("impl: Error. rev: Stopped.");
    expect(screen.getByRole("status").getAttribute("aria-live")).toBeNull();
    // role=status is polite by its definition: no assertive live region.
    expect(document.querySelector("[aria-live='assertive']")).toBeNull();
  });

  test("say nothing for a removed agent or for an activity event", async () => {
    const view = renderPanel({ members: [member("impl", { state: "running" })] });
    await settle(() =>
      view.update({ members: [member("impl", { state: "error", removed: true })] }),
    );
    await settle(() => view.update({ activity: { impl: { turnId: "t", text: "x", tool: null } } }));
    expect(liveText()).toBe("");
  });

  test("say a second error of the same agent again, with a new element", async () => {
    const view = renderPanel({ members: [member("impl", { state: "running" })] });
    await settle(() => view.update({ members: [errored("other")] }));
    const first = screen.getByRole("status").firstElementChild;
    expect(first?.textContent?.trim()).toBe("impl: Error.");
    // Retry: the agent starts, works, and fails again.
    await settle(() => view.update({ members: [member("impl", { state: "starting" })] }));
    // No member needs the user: the old text goes away.
    expect(liveText()).toBe("");
    await settle(() => view.update({ members: [member("impl", { state: "idle" })] }));
    await settle(() => view.update({ members: [errored("other")] }));
    const second = screen.getByRole("status").firstElementChild;
    expect(second?.textContent?.trim()).toBe("impl: Error.");
    expect(second).not.toBe(first);
  });

  test("say the same text again while another agent stays in error", async () => {
    const rev = member("rev", { state: "error", error: { kind: "other", message: "m" } });
    const view = renderPanel({ members: [member("impl", { state: "running" }), rev] });
    await settle(() => view.update({ members: [errored("other"), rev] }));
    const first = screen.getByRole("status").firstElementChild;
    expect(first?.textContent?.trim()).toBe("impl: Error.");
    // rev stays in error (it was never announced). impl starts: its text
    // is no longer true and goes away. Then impl fails again.
    await settle(() => view.update({ members: [member("impl", { state: "starting" }), rev] }));
    expect(liveText()).toBe("");
    await settle(() => view.update({ members: [errored("other"), rev] }));
    const second = screen.getByRole("status").firstElementChild;
    expect(second?.textContent?.trim()).toBe("impl: Error.");
    // A new element: a screen reader announces the same text again.
    expect(second).not.toBe(first);
  });

  test("keep only the texts that are still true", async () => {
    const view = renderPanel({
      members: [member("a", { state: "running" }), member("b", { state: "running" })],
    });
    const errorOf = (id: string) =>
      member(id, { state: "error", error: { kind: "other", message: "m" } });
    await settle(() => view.update({ members: [errorOf("a"), member("b", { state: "running" })] }));
    await settle(() => view.update({ members: [errorOf("a"), errorOf("b")] }));
    expect(liveText()).toBe("a: Error. b: Error.");
    const [elementOfA] = liveElements();
    // b recovers while a stays in error: only "a: Error." stays, in the same
    // element (a removal is not announced, and a is not announced again).
    await settle(() =>
      view.update({ members: [errorOf("a"), member("b", { state: "starting" })] }),
    );
    expect(liveText()).toBe("a: Error.");
    expect(liveElements()).toEqual([elementOfA]);
  });

  test("say an error again after a Retry when starting and error arrive in one render", async () => {
    const view = renderPanel({ members: [member("impl", { state: "running" })] });
    await settle(() => view.update({ members: [errored("other")] }));
    const first = liveElements()[0];
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    // The reply came. The core then sends a new value that is again the same
    // error (the change to starting was in the same batch).
    await settle(() => view.update({ members: [errored("other")] }));
    expect(liveText()).toBe("impl: Error.");
    expect(liveElements()[0]).not.toBe(first);
  });

  test("say an error again after a Retry when the new value comes before the reply", async () => {
    const reply = deferred<void>();
    const onRetry = vi.fn(() => reply.promise);
    const view = renderPanel({ members: [member("impl", { state: "running" })], onRetry });
    await settle(() => view.update({ members: [errored("other")] }));
    const first = liveElements()[0];
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    await settle(() => view.update({ members: [errored("other")] }));
    // Not yet: the call still runs.
    expect(liveElements()[0]).toBe(first);
    await settle(() => reply.resolve());
    expect(liveText()).toBe("impl: Error.");
    expect(liveElements()[0]).not.toBe(first);
    // The screen reader hears "Error", and Retry is active again at once, not
    // after the time limit (issue #137).
    const button = within(card("impl")).getByRole("button", { name: "Retry impl" });
    expect(button.getAttribute("aria-disabled")).not.toBe("true");
  });

  test("Retry is active at once when the repeated error is committed before the reply and its effects run (review of PR #146, P2-1)", async () => {
    const reply = deferred<void>();
    const onRetry = vi.fn(() => reply.promise);
    const first = errored("other");
    const again = errored("other");
    const set: { members: (list: MemberView[]) => void } = { members: () => undefined };
    render(
      <RetryRaceHarness
        first={first}
        again={again}
        onRetry={onRetry}
        onShown={() => reply.resolve()}
        expose={set}
      />,
    );
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", false);
    try {
      set.members([again]);
      // Let React render, commit and run its passive effects (scheduler
      // tasks): one task at a time, a bounded count, no clock.
      for (let hop = 0; hop < 50; hop += 1) {
        await nextTask();
      }
    } finally {
      Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", true);
    }
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(liveText()).toBe("impl: Error.");
    const button = within(card("impl")).getByRole("button", { name: "Retry impl" });
    expect(button.getAttribute("aria-disabled")).not.toBe("true");
  });

  test("say nothing more after a Retry that the core rejects, or that starts the agent", async () => {
    const onRetry = vi.fn((): Promise<void> => Promise.reject(new CoreError("invalid", "No.")));
    const view = renderPanel({ members: [member("impl", { state: "running" })], onRetry });
    await settle(() => view.update({ members: [errored("other")] }));
    const first = liveElements()[0];
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    // The card shows the rejection itself. A later value of the same error is not news.
    await settle(() => view.update({ members: [errored("other")] }));
    expect(liveElements()).toEqual([first]);
    // A Retry that starts the agent: no announcement for starting.
    onRetry.mockImplementation(() => Promise.resolve());
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    await settle(() => view.update({ members: [member("impl", { state: "starting" })] }));
    expect(liveText()).toBe("");
  });

  test("say nothing for a member that joins in error (no earlier state)", async () => {
    const view = renderPanel({ members: [member("impl")] });
    await settle(() =>
      view.update({
        members: [
          member("impl"),
          member("late", { state: "error", error: { kind: "other", message: "m" } }),
        ],
      }),
    );
    expect(liveText()).toBe("");
  });

  test("say the state of a member kind from a newer core, which has a card", async () => {
    const odd = { kind: fromNewerCore<MemberView["kind"]>("robot") };
    const view = renderPanel({ members: [member("odd", { ...odd, state: "running" })] });
    await settle(() => view.update({ members: [member("odd", { ...odd, state: "stopped" })] }));
    expect(liveText()).toBe("odd: Stopped.");
  });
});

describe("the provider list", () => {
  const NOT_FOUND = provider("nf", {
    displayName: "Missing CLI",
    install: { state: "not_found" },
    usable: false,
  });
  const LOGIN = provider("login", {
    displayName: "Login CLI",
    credential: "login_needed",
    loginCommand: "login-cli auth login",
    usable: false,
  });
  const FLAGS = provider("flags", {
    displayName: "Old CLI",
    missingFlags: ["--strict-mcp-config", "--resume"],
    usable: false,
  });
  const READY = provider("ready", {
    displayName: "Ready CLI",
    install: { state: "installed", path: "/Users/someone/.local/bin/ready", version: "2.1.0" },
  });

  function item(name: string): HTMLElement {
    const section = screen.getByRole("region", { name: "Providers" });
    const element = within(section).getByText(name).closest("li");
    if (element === null) {
      throw new Error(`no provider ${name}`);
    }
    return element;
  }

  test("shows the path, the version and the credential state", () => {
    renderPanel({ providers: [READY] });
    const text = item("Ready CLI").textContent ?? "";
    expect(text).toContain("~/.local/bin/ready");
    expect(text).toContain("2.1.0");
    expect(text).toContain("Subscription login");
    // The home directory is not shown.
    expect(document.body.textContent).not.toContain("/Users/someone");
    // The name and the path are untrusted text.
    expect(within(item("Ready CLI")).getByText("~/.local/bin/ready").getAttribute("dir")).toBe(
      "auto",
    );
  });

  test("shows not found, login needed and the missing flags", () => {
    renderPanel({ providers: [NOT_FOUND, LOGIN, FLAGS] });
    expect(item("Missing CLI").textContent).toContain("not found");
    expect(item("Missing CLI").textContent).toContain("The CLI was not found.");
    expect(item("Login CLI").textContent).toContain("login needed");
    expect(item("Login CLI").textContent).toContain("login-cli auth login");
    expect(item("Old CLI").textContent).toContain("--strict-mcp-config, --resume");
    const reason = within(item("Old CLI")).getByText(/--strict-mcp-config, --resume/);
    expect(reason.getAttribute("dir")).toBe("auto");
  });

  test("a configured path that is missing shows the short path", () => {
    renderPanel({
      providers: [
        provider("cfg", {
          displayName: "Configured CLI",
          install: { state: "configured_path_missing", path: "/home/someone/bin/cli" },
          usable: false,
        }),
      ],
    });
    expect(item("Configured CLI").textContent).toContain("~/bin/cli");
    expect(document.body.textContent).not.toContain("/home/someone");
  });

  test("a failed login-shell probe shows a hint", () => {
    renderPanel({ providers: [provider("p", { displayName: "Probe CLI", probeFailed: true })] });
    expect(item("Probe CLI").textContent).toContain("The login shell could not be read.");
  });
});

describe("accessibility", () => {
  test("the panel has labelled regions with lists, and each card is named by the agent", () => {
    renderPanel({ members: [HUMAN, member("impl"), member("rev")] });
    const members = screen.getByRole("region", { name: "Room members" });
    expect(within(members).getAllByRole("list").length).toBeGreaterThan(0);
    // WebKit drops the list role of a list with no bullets. Each list sets it.
    for (const list of document.querySelectorAll("ul")) {
      expect(list.getAttribute("role")).toBe("list");
    }
    expect(screen.getByRole("region", { name: "Providers" })).toBeTruthy();
    expect(within(members).getAllByRole("article")).toHaveLength(2);
  });

  test("Retry works with the keyboard: it is a real button", async () => {
    const onRetry = vi.fn(() => Promise.resolve());
    renderPanel({ members: [errored("other")], onRetry });
    const button = within(card("impl")).getByRole("button", { name: "Retry impl" });
    expect(button.tagName).toBe("BUTTON");
    expect(button.getAttribute("type")).toBe("button");
    expect(button.tabIndex).toBe(0);
  });
});
