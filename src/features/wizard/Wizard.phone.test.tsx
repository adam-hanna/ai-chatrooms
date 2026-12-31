// The phone form of the New room wizard (docs/design-phone.md, sections 14.2
// and 15; phone issue 3.3): one step at a time with Back and Next at the
// bottom, the folder browser, Enter on a phone keyboard, the scroll of a
// field into view when the keyboard opens, and the rule of Back while Start
// runs (`usePageWrite`).

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { FolderPage } from "../../bindings/FolderPage";
import type { NewRoom } from "../../bindings/NewRoom";
import type { RepoInfo } from "../../bindings/RepoInfo";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  ACTIONS_OFF_TEXT,
  ActionsOffContext,
  LinkDownContext,
  NOT_CONNECTED_TEXT,
} from "../actionsOff/actionsOff";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { type PageGuard, PageGuardContext } from "../roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "../roomSettings/pageWrite";
import type { WizardApi } from "./api";
import { MORE_FOLDERS_TEXT, ROOTS_TITLE } from "./FolderBrowser";
import type { FolderApi } from "./folderApi";
import {
  CREATE_ANOTHER_QUESTION,
  CREATE_WAITING_TEXT,
  KEYBOARD_DELAY_MS,
  PHONE_STEP_NAMES,
  PHONE_STEPS,
  WIZARD_START_REASON,
  Wizard,
  type WizardProps,
} from "./Wizard";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  const phone = await import("../../phone/core/platform");
  return { ...real, platform: phone.platform };
});

failOnConsoleErrors();

let scrolled: Element[] = [];
beforeEach(() => {
  scrolled = [];
  // The test DOM has no layout and no `scrollIntoView`.
  Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
    scrolled.push(this);
  };
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  Reflect.deleteProperty(Element.prototype, "scrollIntoView");
});

const READY = provider("a", { displayName: "Alpha CLI" });

function repoInfo(path: string): RepoInfo {
  return {
    path,
    isGit: true,
    missing: false,
    toplevel: path,
    branch: "main",
    branches: ["main"],
    dirty: false,
    error: null,
  };
}

function makeApi(): WizardApi {
  return {
    inspectRepo: vi.fn((path: string) => Promise.resolve(repoInfo(path))),
    listModels: vi.fn(() => Promise.resolve({ models: [], fromFallback: false })),
    getTemplate: vi.fn(() =>
      Promise.resolve({ id: "t1", name: "Pair", spec: { ...SPEC_OF_TEMPLATE } }),
    ),
    saveTemplate: vi.fn(() => Promise.resolve({ id: "t2", name: "x", agentCount: 0, brief: "" })),
    deleteTemplate: vi.fn(() => Promise.resolve()),
    getRepoTrust: vi.fn((path: string) =>
      Promise.resolve({ path, root: path, trusted: false, settings: [], instructions: [] }),
    ),
    setRepoTrust: vi.fn((path: string, trusted: boolean) =>
      Promise.resolve({ path, root: path, trusted, settings: [], instructions: [] }),
    ),
  };
}

const SPEC_OF_TEMPLATE: NewRoom = {
  fullAuto: false,
  name: "From template",
  brief: "",
  repoPath: "/work/app",
  baseBranch: null,
  settings: DEFAULT_ROOM_SETTINGS,
  agents: [],
  moderator: null,
};

const ROOTS: FolderPage = {
  path: null,
  parent: null,
  folders: [
    { name: "Home", path: "/home/demo", isGitRepo: false },
    { name: "app", path: "/work/app", isGitRepo: true },
  ],
  more: false,
};

const HOME: FolderPage = {
  path: "/home/demo",
  parent: null,
  folders: [
    { name: "notes", path: "/home/demo/notes", isGitRepo: false },
    { name: "parser", path: "/home/demo/parser", isGitRepo: true },
  ],
  more: false,
};

const PARSER: FolderPage = {
  path: "/home/demo/parser",
  parent: "/home/demo",
  folders: [],
  more: true,
  isGitRepo: true,
};

function folderApi(
  answer: (path: string | null) => Promise<FolderPage> = (path) =>
    Promise.resolve(path === null ? ROOTS : path === HOME.path ? HOME : PARSER),
): FolderApi & { listFolders: ReturnType<typeof vi.fn> } {
  return { listFolders: vi.fn((query: { path: string | null }) => answer(query.path)) };
}

function renderWizard(
  props: Partial<WizardProps> & { guard?: PageGuard; folders?: FolderApi } = {},
) {
  const api = props.api ?? makeApi();
  const onCreate = vi.fn(props.onCreate ?? (() => Promise.resolve()));
  const folders = props.folders ?? folderApi();
  const view = render(
    <PageGuardContext.Provider value={props.guard ?? null}>
      <Wizard
        providers={[READY]}
        templates={props.templates ?? []}
        api={api}
        onCreate={onCreate}
        onCancel={vi.fn()}
        initialView={props.initialView}
        folderApi={folders}
        createWaiting={props.createWaiting}
      />
    </PageGuardContext.Provider>,
  );
  return { ...view, api, onCreate, folders };
}

function step(name: string): HTMLElement {
  return screen.getByRole("region", { name, hidden: true });
}

function shownSteps(): string[] {
  return screen
    .getAllByRole("region", { hidden: true })
    .filter((region) => region.classList.contains("wizard-card") && !region.hidden)
    .map((region) => region.getAttribute("aria-labelledby") ?? "")
    .map((id) => document.getElementById(id)?.textContent ?? "");
}

function field(label: string): HTMLInputElement {
  return screen.getByLabelText(label) as HTMLInputElement;
}

async function next(): Promise<void> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name: /^Next/ })));
}

async function goToLastStep(): Promise<void> {
  while (screen.queryByRole("button", { name: /^Next/ }) !== null) await next();
}

/** A guard of a page that records each hold (the shell has one for each page). */
function recordingGuard() {
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => {
        const index = holds.indexOf(reason);
        if (index !== -1) holds.splice(index, 1);
      };
    },
  };
  return { guard, holds };
}

describe("the steps", () => {
  test("one step shows at a time, with Back and Next at the bottom", async () => {
    renderWizard();
    await settle();
    expect(shownSteps()).toEqual(["Room"]);
    expect(screen.getByText(`Step 1 of ${PHONE_STEPS.length - 1}: Room`)).toBeTruthy();
    // One number for one step: the headings of the steps have no number
    // (review of PR #608, P3 5).
    for (const heading of screen.getAllByRole("heading", { level: 2, hidden: true })) {
      expect(heading.textContent ?? "").not.toMatch(/^\d/);
    }
    // The page bar of the shell cancels: no Cancel, and no Start before the last step.
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Start" })).toBeNull();

    await next();
    expect(shownSteps()).toEqual(["Moderator"]);
    // The heading of the new step takes the focus and scrolls into view.
    const heading = within(step("Moderator")).getByRole("heading", { level: 2 });
    expect(document.activeElement).toBe(heading);
    expect(scrolled).toContain(heading);

    await next();
    await next();
    expect(shownSteps()).toEqual(["Guardrails"]);
    // The last step shows the guardrails open, and Start.
    expect(field("Turn budget")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Start" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /^Next/ })).toBeNull();

    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: `Back to ${PHONE_STEP_NAMES.agents}` })),
    );
    expect(shownSteps()).toEqual(["Agents"]);
  });

  test("a value stays when the user moves between the steps", async () => {
    renderWizard();
    await settle();
    fireEvent.change(field("Room name"), { target: { value: "Parser" } });
    await next();
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: `Back to ${PHONE_STEP_NAMES.room}` })),
    );
    expect(field("Room name").value).toBe("Parser");
  });

  test("the Templates button opens the template step, and Use goes to the room step", async () => {
    const { api } = renderWizard({
      initialView: "templates",
      templates: [{ id: "t1", name: "Pair", agentCount: 0, brief: "" }],
    });
    await settle();
    expect(shownSteps()).toEqual(["Start from a template"]);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Menu" })));
    const menu = screen.getByRole("dialog", { name: "Pair" });
    await settle(() => fireEvent.click(within(menu).getByRole("button", { name: "Use" })));
    expect(api.getTemplate).toHaveBeenCalledWith("t1");
    expect(shownSteps()).toEqual(["Room"]);
    expect(field("Room name").value).toBe("From template");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("Start with an error shows the step of the first error", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await goToLastStep();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    expect(onCreate).not.toHaveBeenCalled();
    expect(shownSteps()).toEqual(["Room"]);
    expect(screen.getByText("Correct these fields:")).toBeTruthy();
  });
});

describe("the keyboard of the phone", () => {
  test("Enter in a field of a step that is not the last moves the focus to Next", async () => {
    const { onCreate } = renderWizard();
    await settle();
    const name = field("Room name");
    act(() => name.focus());
    await settle(() => fireEvent.keyDown(name, { key: "Enter" }));
    expect(document.activeElement).toBe(screen.getByRole("button", { name: /^Next/ }));
    expect(shownSteps()).toEqual(["Room"]);
    expect(onCreate).not.toHaveBeenCalled();
  });

  test("on the last step, Enter with the Full auto warning moves the focus to the warning (#593)", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await next();
    await next();
    // The switch of the room is on the agents step.
    await settle(() =>
      fireEvent.click(screen.getByRole("checkbox", { name: "Full auto for every agent" })),
    );
    await next();
    const input = field("Turn budget");
    act(() => input.focus());
    await settle(() => fireEvent.keyDown(input, { key: "Enter" }));
    expect(document.activeElement).toBe(
      screen.getByRole("complementary", { name: "Full auto warning" }),
    );
    expect(onCreate).not.toHaveBeenCalled();
  });

  test("each field of each step scrolls into view after the keyboard opened", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    renderWizard();
    await settle();
    const checked: string[] = [];
    for (const name of PHONE_STEPS.slice(1)) {
      const region = step(PHONE_STEP_NAMES[name]);
      const fields = within(region).queryAllByRole("textbox");
      const target = fields[0] ?? within(region).queryAllByRole("spinbutton")[0];
      if (target !== undefined) {
        scrolled = [];
        act(() => target.focus());
        fireEvent.focus(target);
        expect(scrolled).not.toContain(target);
        act(() => {
          vi.advanceTimersByTime(KEYBOARD_DELAY_MS);
        });
        expect(scrolled).toContain(target);
        checked.push(name);
      }
      if (name !== "guardrails") await next();
    }
    expect(checked).toEqual(["room", "guardrails"]);
  });

  test("a field that lost the focus before the keyboard opened does not scroll", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    renderWizard();
    await settle();
    const name = field("Room name");
    act(() => name.focus());
    fireEvent.focus(name);
    act(() => name.blur());
    scrolled = [];
    act(() => {
      vi.advanceTimersByTime(KEYBOARD_DELAY_MS);
    });
    expect(scrolled).not.toContain(name);
  });
});

describe("the folder browser", () => {
  test("lists the roots, opens a folder, goes up, and puts the chosen path in the field", async () => {
    const { api, folders } = renderWizard();
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Choose a folder" })));
    const sheet = screen.getByRole("dialog", { name: "Choose a folder" });
    expect(folders.listFolders).toHaveBeenLastCalledWith({ path: null });
    expect(within(sheet).getByText(ROOTS_TITLE)).toBeTruthy();
    expect(within(sheet).getByRole("button", { name: "Use this folder" })).toHaveProperty(
      "disabled",
      true,
    );
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Home" })));
    expect(folders.listFolders).toHaveBeenLastCalledWith({ path: "/home/demo" });
    // The full path is text, not a hover title.
    expect(within(sheet).getByText("/home/demo")).toBeTruthy();
    // The page of the home folder has no mark of its own.
    expect(sheet.querySelector(".folder-browser-page-git")).toBeNull();
    expect(within(sheet).getByRole("button", { name: `Up to ${ROOTS_TITLE}` })).toBeTruthy();
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "parser Git repository" })),
    );
    expect(within(sheet).getByText(MORE_FOLDERS_TEXT)).toBeTruthy();
    expect(within(sheet).getByText("This folder has no folders.")).toBeTruthy();
    // The mark of the folder that shows (`FolderPage.isGitRepo`).
    expect(
      within(sheet).getByText("Git repository").closest(".folder-browser-page-git"),
    ).not.toBeNull();
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "Up one folder" })),
    );
    expect(folders.listFolders).toHaveBeenLastCalledWith({ path: "/home/demo" });
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "parser Git repository" })),
    );
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "Use this folder" })),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(field("Repository path").value).toBe("/home/demo/parser");
    expect(api.inspectRepo).toHaveBeenLastCalledWith("/home/demo/parser");
    // The focus goes back to the button that opened the sheet.
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Choose a folder" }));
  });

  test("starts at the path of the field, and at the roots when the core refuses it", async () => {
    const folders = folderApi((path) =>
      path === "/gone"
        ? Promise.reject(new CoreError("not_found", "the folder does not exist"))
        : Promise.resolve(path === null ? ROOTS : HOME),
    );
    renderWizard({ folders });
    await settle();
    fireEvent.change(field("Repository path"), { target: { value: "/gone" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Choose a folder" })));
    expect(folders.listFolders.mock.calls.map((call) => call[0])).toEqual([
      { path: "/gone" },
      { path: null },
    ]);
    const sheet = screen.getByRole("dialog", { name: "Choose a folder" });
    expect(within(sheet).queryByRole("alert")).toBeNull();
    expect(within(sheet).getByText(ROOTS_TITLE)).toBeTruthy();
  });

  test("starts at the path of the field, and Use this folder takes the folder that shows", async () => {
    // Review of PR #608, P3 6 (mutation X9): not the start path.
    const { folders } = renderWizard();
    await settle();
    fireEvent.change(field("Repository path"), { target: { value: "/home/demo" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Choose a folder" })));
    expect(folders.listFolders).toHaveBeenLastCalledWith({ path: "/home/demo" });
    const sheet = screen.getByRole("dialog", { name: "Choose a folder" });
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "parser Git repository" })),
    );
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "Use this folder" })),
    );
    expect(field("Repository path").value).toBe("/home/demo/parser");
  });

  test("a name or a path with an invisible character shows it as [U+XXXX]", async () => {
    // Review of PR #608, P3 8: the function of the approvals tray.
    const odd: FolderPage = {
      path: "/home/demo/a\u202Eb",
      parent: "/home/demo",
      folders: [{ name: "x\u200By", path: "/home/demo/a\u202Eb/x\u200By", isGitRepo: false }],
      more: false,
    };
    const folders = folderApi((path) =>
      Promise.resolve(
        path === null ? ROOTS : path === odd.path ? odd : { ...PARSER, path, parent: odd.path },
      ),
    );
    renderWizard({ folders });
    await settle();
    fireEvent.change(field("Repository path"), { target: { value: odd.path ?? "" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Choose a folder" })));
    const sheet = screen.getByRole("dialog", { name: "Choose a folder" });
    expect(within(sheet).getByText("/home/demo/a[U+202E]b")).toBeTruthy();
    const item = within(sheet).getByRole("button", { name: "x[U+200B]y" });
    // The path that the field gets is the real path.
    await settle(() => fireEvent.click(item));
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "Use this folder" })),
    );
    expect(field("Repository path").value).toBe("/home/demo/a\u202Eb/x\u200By");
  });

  test("a refusal of the core shows its sentence, with Try again", async () => {
    const asks =
      "the app cannot read this folder. If the computer asks for permission, answer there, or choose another folder.";
    let fail = true;
    const folders = folderApi((path) => {
      if (path === "/home/demo" && fail) return Promise.reject(new CoreError("io", asks));
      return Promise.resolve(path === null ? ROOTS : HOME);
    });
    renderWizard({ folders });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Choose a folder" })));
    const sheet = screen.getByRole("dialog", { name: "Choose a folder" });
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Home" })));
    expect(within(sheet).getByRole("alert").textContent).toContain(asks);
    fail = false;
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Try again" })));
    expect(within(sheet).queryByRole("alert")).toBeNull();
    expect(within(sheet).getByRole("button", { name: "notes" })).toBeTruthy();
  });

  test("an older answer changes nothing", async () => {
    const slow = deferred<FolderPage>();
    const folders = folderApi((path) =>
      path === "/home/demo" ? slow.promise : Promise.resolve(path === null ? ROOTS : PARSER),
    );
    renderWizard({ folders });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Choose a folder" })));
    const sheet = screen.getByRole("dialog", { name: "Choose a folder" });
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Home" })));
    // Cancel closes the sheet: a read can always be left.
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Cancel" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    await settle(() => slow.resolve(HOME));
    expect(field("Repository path").value).toBe("");
  });
});

describe("Back while Start runs", () => {
  test("Start keeps the page for at most 30 s, then Back works and the form says why", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const create = deferred<void>();
    const { guard, holds } = recordingGuard();
    renderWizard({ guard, onCreate: () => create.promise });
    await settle();
    fireEvent.change(field("Room name"), { target: { value: "Parser" } });
    fireEvent.change(field("Repository path"), { target: { value: "/work/app" } });
    await settle(() => fireEvent.blur(field("Repository path")));
    await next();
    await next();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const box = screen.getByRole("dialog", { name: "Add agent" });
    fireEvent.change(within(box).getByLabelText("Name"), { target: { value: "dev" } });
    fireEvent.change(within(box).getByLabelText("Prompt"), { target: { value: "Build it." } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
    await next();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    expect(holds).toEqual([WIZARD_START_REASON]);
    expect(screen.queryByText(PAGE_WRITE_LATE_TEXT)).toBeNull();
    act(() => {
      vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
    });
    expect(holds).toEqual([]);
    expect(screen.getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
    // The form stays locked: no second create.
    expect(screen.getByRole("button", { name: "Starting…" })).toHaveProperty("disabled", true);
    await settle(() => create.resolve());
  });
});

describe("a create of an earlier wizard that still waits (review of PR #608, P1-A, P2-D)", () => {
  async function fillToLastStep(): Promise<void> {
    fireEvent.change(field("Room name"), { target: { value: "Parser" } });
    fireEvent.change(field("Repository path"), { target: { value: "/work/app" } });
    await settle(() => fireEvent.blur(field("Repository path")));
    await next();
    await next();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const box = screen.getByRole("dialog", { name: "Add agent" });
    fireEvent.change(within(box).getByLabelText("Name"), { target: { value: "dev" } });
    fireEvent.change(within(box).getByLabelText("Prompt"), { target: { value: "Build it." } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
    await next();
  }

  test("the wizard says why it waits; Start and Enter ask, and No sends nothing", async () => {
    const onCreate = vi.fn(() => Promise.resolve());
    renderWizard({ onCreate, createWaiting: true });
    await settle();
    expect(screen.getByText(CREATE_WAITING_TEXT).getAttribute("role")).toBe("status");
    await fillToLastStep();
    const start = screen.getByRole("button", { name: "Start" });
    // Start is never off for a create that waits: the computer can never answer.
    expect(start).toHaveProperty("disabled", false);
    // Enter in a field is a submit of the form: it asks too.
    const form = start.closest("form");
    if (form === null) throw new Error("no form");
    await settle(() => fireEvent.submit(form));
    const question = screen.getByRole("dialog", { name: CREATE_ANOTHER_QUESTION });
    expect(onCreate).not.toHaveBeenCalled();
    // The safe choice has the focus.
    expect(document.activeElement).toBe(
      within(question).getByRole("button", { name: "Do not start" }),
    );
    await settle(() =>
      fireEvent.click(within(question).getByRole("button", { name: "Do not start" })),
    );
    expect(screen.queryByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).toBeNull();
    expect(onCreate).not.toHaveBeenCalled();
    // Start asks again, each time.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    expect(screen.getByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).toBeTruthy();
    expect(onCreate).not.toHaveBeenCalled();
  });

  test("Yes sends the create once", async () => {
    const onCreate = vi.fn((_spec: NewRoom) => Promise.resolve());
    renderWizard({ onCreate, createWaiting: true });
    await settle();
    await fillToLastStep();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    const question = screen.getByRole("dialog", { name: CREATE_ANOTHER_QUESTION });
    await settle(() =>
      fireEvent.click(within(question).getByRole("button", { name: "Start another room" })),
    );
    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(onCreate.mock.calls[0]?.[0].name).toBe("Parser");
    expect(screen.queryByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).toBeNull();
  });

  test("two taps on Start another room send one create", async () => {
    const onCreate = vi.fn((_spec: NewRoom) => new Promise<void>(() => undefined));
    renderWizard({ onCreate, createWaiting: true });
    await settle();
    await fillToLastStep();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    const yes = within(screen.getByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).getByRole(
      "button",
      { name: "Start another room" },
    );
    // Both taps before React renders again.
    await settle(() => {
      yes.click();
      yes.click();
    });
    expect(onCreate).toHaveBeenCalledTimes(1);
  });

  test("the earlier create answers while the question shows: it closes, and Start starts", async () => {
    const onCreate = vi.fn((_spec: NewRoom) => Promise.resolve());
    const view = renderWizard({ onCreate, createWaiting: true });
    await settle();
    await fillToLastStep();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    expect(screen.getByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).toBeTruthy();
    view.rerender(
      <PageGuardContext.Provider value={null}>
        <Wizard
          providers={[READY]}
          templates={[]}
          api={view.api}
          onCreate={view.onCreate}
          onCancel={vi.fn()}
          initialView={undefined}
          folderApi={view.folders}
          createWaiting={false}
        />
      </PageGuardContext.Provider>,
    );
    await settle();
    expect(screen.queryByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).toBeNull();
    expect(screen.queryByText(CREATE_WAITING_TEXT)).toBeNull();
    expect(view.onCreate).not.toHaveBeenCalled();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    expect(screen.queryByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).toBeNull();
    expect(view.onCreate).toHaveBeenCalledTimes(1);
  });

  test("with no create that waits, Start does not ask", async () => {
    const onCreate = vi.fn(() => Promise.resolve());
    renderWizard({ onCreate, createWaiting: false });
    await settle();
    expect(screen.queryByText(CREATE_WAITING_TEXT)).toBeNull();
    await fillToLastStep();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    expect(screen.queryByRole("dialog", { name: CREATE_ANOTHER_QUESTION })).toBeNull();
    expect(onCreate).toHaveBeenCalledTimes(1);
  });
});

// Design 12 (issue #632; review of PR #635, P2-1, P3-3, P3-6): each control
// of the wizard that starts a create is off with no connection.
describe("the wizard with no connection", () => {
  function renderLinked(props: Partial<WizardProps> = {}) {
    const onCreate = vi.fn(props.onCreate ?? (() => Promise.resolve()));
    const api = makeApi();
    const folders = folderApi();
    const tree = (off: boolean, down: boolean) => (
      <ActionsOffContext.Provider value={off}>
        <LinkDownContext.Provider value={down}>
          <Wizard
            providers={[READY]}
            templates={[]}
            api={api}
            onCreate={onCreate}
            onCancel={vi.fn()}
            folderApi={folders}
            createWaiting={props.createWaiting}
          />
        </LinkDownContext.Provider>
      </ActionsOffContext.Provider>
    );
    const view = render(tree(false, false));
    return {
      onCreate,
      link(off: boolean, down = off) {
        view.rerender(tree(off, down));
      },
    };
  }

  async function fillToLastStep(fullAuto = false): Promise<void> {
    fireEvent.change(field("Room name"), { target: { value: "Parser" } });
    fireEvent.change(field("Repository path"), { target: { value: "/work/app" } });
    await settle(() => fireEvent.blur(field("Repository path")));
    await next();
    await next();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const box = screen.getByRole("dialog", { name: "Add agent" });
    fireEvent.change(within(box).getByLabelText("Name"), { target: { value: "dev" } });
    fireEvent.change(within(box).getByLabelText("Prompt"), { target: { value: "Build it." } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
    if (fullAuto) {
      await settle(() =>
        fireEvent.click(screen.getByRole("checkbox", { name: "Full auto for every agent" })),
      );
    }
    await next();
  }

  function reasonOf(element: HTMLElement): string | null {
    const ids = (element.getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean);
    const texts = ids.map((id) => document.getElementById(id)?.textContent ?? "");
    return texts.find((text) => text === ACTIONS_OFF_TEXT) ?? null;
  }

  test("Start is off with its reason, and a submit sends nothing", async () => {
    const { onCreate, link } = renderLinked();
    await settle();
    await fillToLastStep();
    link(true);
    const start = screen.getByRole("button", { name: "Start" });
    expect(start).toHaveProperty("disabled", true);
    expect(reasonOf(start)).toBe(ACTIONS_OFF_TEXT);
    const form = start.closest("form");
    if (form === null) throw new Error("no form");
    await settle(() => fireEvent.submit(form));
    expect(onCreate).not.toHaveBeenCalled();
    link(false);
    expect(screen.getByRole("button", { name: "Start" })).toHaveProperty("disabled", false);
  });

  test("the confirm of Full auto: Turn on Full auto is off with its reason while it shows", async () => {
    const { onCreate, link } = renderLinked();
    await settle();
    await fillToLastStep(true);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    const confirm = screen.getByRole("dialog", { name: "Turn on Full auto for every agent?" });
    link(true);
    const turnOn = within(confirm).getByRole("button", { name: "Turn on Full auto" });
    expect(turnOn).toHaveProperty("disabled", true);
    expect(reasonOf(turnOn)).toBe(ACTIONS_OFF_TEXT);
    await settle(() => fireEvent.click(turnOn));
    expect(onCreate).not.toHaveBeenCalled();
    // Cancel stays on.
    expect(within(confirm).getByRole("button", { name: "Cancel" })).toHaveProperty(
      "disabled",
      false,
    );
    link(false);
    await settle(() => fireEvent.click(turnOn));
    expect(onCreate).toHaveBeenCalledTimes(1);
  });

  test("the question about another room: Start another room is off with its reason", async () => {
    const { onCreate, link } = renderLinked({ createWaiting: true });
    await settle();
    await fillToLastStep();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    const question = screen.getByRole("dialog", { name: CREATE_ANOTHER_QUESTION });
    link(true);
    const yes = within(question).getByRole("button", { name: "Start another room" });
    expect(yes).toHaveProperty("disabled", true);
    expect(reasonOf(yes)).toBe(ACTIONS_OFF_TEXT);
    await settle(() => fireEvent.click(yes));
    expect(onCreate).not.toHaveBeenCalled();
    expect(within(question).getByRole("button", { name: "Do not start" })).toHaveProperty(
      "disabled",
      false,
    );
  });

  test("in the short delay before the controls go off, a create with Full auto says 'not connected' and sends nothing (no proof prompt)", async () => {
    const { onCreate, link } = renderLinked();
    await settle();
    await fillToLastStep(true);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    // The link broke less than ACTIONS_OFF_DELAY_MS ago: the controls are still on.
    link(false, true);
    const confirm = screen.getByRole("dialog", { name: "Turn on Full auto for every agent?" });
    const turnOn = within(confirm).getByRole("button", { name: "Turn on Full auto" });
    expect(turnOn).toHaveProperty("disabled", false);
    await settle(() => fireEvent.click(turnOn));
    expect(onCreate).not.toHaveBeenCalled();
    expect(screen.getByText(NOT_CONNECTED_TEXT, { exact: false })).toBeTruthy();
  });
});
