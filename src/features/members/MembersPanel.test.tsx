import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MemberErrorKind } from "../../bindings/MemberErrorKind";
import type { MemberState } from "../../bindings/MemberState";
import type { MemberView } from "../../bindings/MemberView";
import { CoreError } from "../../core/errors";
import { deferred, HUMAN, member, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { FULL_AUTO_WARNING } from "../setup/FullAuto";
import { FULL_AUTO_NAME } from "./AgentFullAutoBadge";
import { MembersPanel } from "./MembersPanel";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const PROVIDER = provider("provider-a", {
  displayName: "Alpha CLI",
  loginCommand: "alpha auth login",
});

type PanelProps = Parameters<typeof MembersPanel>[0];

function renderPanel(change: Partial<PanelProps> = {}) {
  const props: PanelProps = {
    members: [HUMAN, member("impl")],
    providers: [PROVIDER],
    activity: {},
    onRetry: vi.fn(() => Promise.resolve()),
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

function fullAutoBadges(scope: HTMLElement): HTMLElement[] {
  return within(scope)
    .queryAllByText(FULL_AUTO_NAME)
    .map((text) => {
      const badge = text.closest(".member-full-auto");
      if (!(badge instanceof HTMLElement)) {
        throw new Error("the Full auto name is not in a badge");
      }
      return badge;
    });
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
    // No model and no effort: the defaults of the CLI.
    expect(within(card("rev")).getAllByText("CLI default")).toHaveLength(2);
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
    const value = within(card("impl")).getByText(label);
    expect(value.classList.contains("badge-warning")).toBe(route === "api_key");
  });

  test("no route before the session is ready", () => {
    renderPanel({ members: [member("impl", { route: null, state: "starting" })] });
    expect(within(card("impl")).queryByText("Route")).toBeNull();
    expect(cardText("impl")).not.toContain("Subscription login");
    expect(cardText("impl")).not.toContain("API key");
  });

  test("the pending count is hidden at 0 and shown at 2", () => {
    const view = renderPanel({ members: [member("impl", { pendingDeliveries: 0 })] });
    expect(within(card("impl")).queryByText("Pending deliveries")).toBeNull();
    view.update({ members: [member("impl", { pendingDeliveries: 2 })] });
    const term = within(card("impl")).getByText("Pending deliveries");
    expect(term.nextElementSibling?.textContent).toBe("2");
  });

  test("with no provider status (the read failed) the card shows the provider ID", () => {
    renderPanel({ providers: [], members: [HUMAN, member("impl", { provider: "provider-a" })] });
    expect(within(card("impl")).getByText("provider-a")).toBeTruthy();
    expect(screen.getByText("No provider status is available.")).toBeTruthy();
  });
});

describe("the live activity", () => {
  test("shows the tool name during a tool call", () => {
    renderPanel({
      members: [member("impl", { state: "running" })],
      activity: { impl: { turnId: "t1", text: "Reading the parser", tool: "Bash" } },
    });
    const line = card("impl").querySelector(".member-activity");
    expect(line?.textContent).toBe("Tool: Bash");
  });

  test("shows the end of the text when no tool runs", () => {
    renderPanel({
      members: [member("impl", { state: "running" })],
      activity: { impl: { turnId: "t1", text: "First line\nNow the tests", tool: null } },
    });
    expect(card("impl").querySelector(".member-activity")?.textContent).toBe("Now: Now the tests");
  });

  test("is not shown when the member does not work", () => {
    renderPanel({
      members: [member("impl", { state: "idle" })],
      activity: { impl: { turnId: "t1", text: "Done", tool: "Bash" } },
    });
    expect(card("impl").querySelector(".member-activity")).toBeNull();
  });

  test("a long text is cut to its end and stays text", () => {
    const hostile = `<img src=x onerror=alert(1)>${"y".repeat(5000)}<b>end</b>`;
    renderPanel({
      members: [member("impl", { state: "running" })],
      activity: { impl: { turnId: "t1", text: hostile, tool: null } },
    });
    const line = card("impl").querySelector(".member-activity");
    expect(line?.textContent?.endsWith("<b>end</b>")).toBe(true);
    expect((line?.textContent ?? "").length).toBeLessThan(220);
    expect(card("impl").querySelector("img, b")).toBeNull();
  });
});

describe("the Full auto badge", () => {
  test("is on each agent whose preset is full_auto, with an accessible name", () => {
    renderPanel({
      members: [
        HUMAN,
        member("impl", { permissionPreset: "full_auto" }),
        member("rev", { permissionPreset: "full_auto" }),
        member("ask", { permissionPreset: "ask" }),
        member("edit", { permissionPreset: "edit_worktree" }),
        member("none", { permissionPreset: null }),
      ],
    });
    for (const name of ["impl", "rev"]) {
      const [badge, ...more] = fullAutoBadges(card(name));
      expect(more).toHaveLength(0);
      if (badge === undefined) {
        throw new Error(`no badge on ${name}`);
      }
      // Visible text, an icon, and a name that says what it means.
      expect(within(badge).getByText("Full auto")).toBeTruthy();
      expect(badge.querySelector("svg[aria-hidden='true']")).not.toBeNull();
      const name_ = within(badge).getByText(FULL_AUTO_NAME);
      expect(isExposed(name_)).toBe(true);
      // The tooltip has the full warning. The panel also shows it as text.
      expect(badge.getAttribute("title")).toBe(FULL_AUTO_WARNING);
    }
    for (const name of ["ask", "edit", "none"]) {
      expect(fullAutoBadges(card(name))).toHaveLength(0);
    }
    expect(screen.getByText(FULL_AUTO_WARNING)).toBeTruthy();
  });

  test("is not on the human or on a removed member", () => {
    renderPanel({
      members: [
        member("human", { kind: "human", permissionPreset: "full_auto" }),
        member("gone", { permissionPreset: "full_auto", removed: true }),
      ],
    });
    expect(fullAutoBadges(document.body)).toHaveLength(0);
    // No agent on Full auto: no warning note.
    expect(screen.queryByText(FULL_AUTO_WARNING)).toBeNull();
  });

  test("a long name and a long activity text do not move the badge out of the card", () => {
    const name = "n".repeat(10_000);
    renderPanel({
      members: [member("impl", { name, state: "running", role: "r".repeat(10_000) })],
      activity: { impl: { turnId: "t1", text: "z".repeat(4000), tool: null } },
    });
    const article = card(name);
    const [badge] = fullAutoBadges(article);
    if (badge === undefined) {
      throw new Error("no badge");
    }
    const heading = within(article).getByRole("heading");
    const activity = article.querySelector(".member-activity");
    // The badge is not in the name or the activity, and it comes before both.
    expect(heading.contains(badge)).toBe(false);
    expect(activity?.contains(badge)).toBe(false);
    expect(badge.compareDocumentPosition(heading) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(badge.parentElement?.classList.contains("member-flags")).toBe(true);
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
    expect(within(card("impl")).queryByRole("button")).toBeNull();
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
    await settle(() => call.resolve());
    const again = within(card("impl")).getByRole("button", { name: "Retry impl" });
    expect(again.getAttribute("aria-disabled")).toBe("false");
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
    expect(within(card("impl")).queryByRole("button")).toBeNull();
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
});

describe("the other members", () => {
  test("the human is one small row with no state", () => {
    renderPanel({ members: [HUMAN, member("impl")] });
    const row = screen.getByText("human").closest("li");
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

  test("the members keep the order of the snapshot", () => {
    renderPanel({ members: [member("b"), HUMAN, member("a")] });
    const section = screen.getByRole("region", { name: "Room members" });
    const names = within(section)
      .getAllByRole("listitem")
      .map((item) => item.querySelector(".member-name, .members-row-name")?.textContent);
    expect(names).toEqual(["b", "human", "a"]);
  });

  test("a member kind that this version does not know shows its name only", () => {
    renderPanel({ members: [member("odd", { kind: fromNewerCore("robot") })] });
    expect(screen.getByText("odd").closest("li")?.textContent).toBe("odd (member)");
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
    return screen.getByRole("status").textContent ?? "";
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
  });

  test("shows not found, login needed and the missing flags", () => {
    renderPanel({ providers: [NOT_FOUND, LOGIN, FLAGS] });
    expect(item("Missing CLI").textContent).toContain("not found");
    expect(item("Missing CLI").textContent).toContain("The CLI was not found.");
    expect(item("Login CLI").textContent).toContain("login needed");
    expect(item("Login CLI").textContent).toContain("login-cli auth login");
    expect(item("Old CLI").textContent).toContain("--strict-mcp-config, --resume");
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
