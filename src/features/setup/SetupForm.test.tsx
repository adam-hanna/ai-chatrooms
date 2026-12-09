import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settledScreen } from "../../state/testingDom";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { SetupForm } from "./SetupForm";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const READY_A = provider("a", { displayName: "Alpha CLI" });
const READY_B = provider("b", { displayName: "Beta CLI" });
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

type Props = {
  providers?: ProviderStatus[];
  providersError?: CoreError | null;
  onCreate?: (spec: NewRoom) => Promise<unknown>;
  onRefreshProviders?: () => Promise<void>;
};

function renderForm(props: Props = {}) {
  const onCreate = vi.fn(props.onCreate ?? (() => Promise.resolve()));
  const onRefreshProviders = vi.fn(props.onRefreshProviders ?? (() => Promise.resolve()));
  const view = render(
    <SetupForm
      providers={props.providers ?? [READY_A, READY_B]}
      providersError={props.providersError ?? null}
      onCreate={onCreate}
      onRefreshProviders={onRefreshProviders}
    />,
  );
  return { ...view, onCreate, onRefreshProviders };
}

function input(label: string, index = 0): HTMLInputElement {
  const element = screen.getAllByLabelText(label)[index];
  if (!(element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement)) {
    throw new Error(`${label} is not a text field`);
  }
  return element as HTMLInputElement;
}

function select(label: string, index = 0): HTMLSelectElement {
  const element = screen.getAllByLabelText(label)[index];
  if (!(element instanceof HTMLSelectElement)) {
    throw new Error(`${label} is not a select`);
  }
  return element;
}

function type(element: HTMLElement, value: string): void {
  fireEvent.change(element, { target: { value } });
}

/** Fills a valid form with two agents. */
function fillValid(): void {
  type(input("Room name"), "Review loop");
  type(input("Brief"), "Fix the parser.");
  type(input("Repository path"), "/work/repo");
  type(input("Name", 0), "impl");
  type(input("Name", 1), "rev");
}

function submit(): void {
  fireEvent.click(screen.getByRole("button", { name: "Create room" }));
}

describe("the start of the form", () => {
  test("it starts with two agents, each with a Full auto badge", () => {
    renderForm();
    expect(screen.getAllByRole("group", { name: /^Agent \d/ })).toHaveLength(2);
    for (const group of screen.getAllByRole("group", { name: /^Agent \d/ })) {
      expect(within(group).getByText("Full auto")).toBeTruthy();
    }
  });

  test("the Full auto warning is visible", () => {
    renderForm();
    const warning = screen.getByRole("complementary", { name: "Full auto warning" });
    expect(warning.textContent).toContain("Each agent runs on Full auto");
    expect(warning.textContent).toContain("Nothing stops a write outside the repository path");
  });

  test("each agent gets a usable provider, a different one where possible", () => {
    renderForm({ providers: [NOT_FOUND, READY_A, READY_B] });
    expect(select("Provider", 0).value).toBe("a");
    expect(select("Provider", 1).value).toBe("b");
  });

  test("providers that arrive after the form fill the empty provider fields", () => {
    const view = renderForm({ providers: [] });
    expect(select("Provider", 0).value).toBe("");
    view.rerender(
      <SetupForm
        providers={[READY_A]}
        providersError={null}
        onCreate={view.onCreate}
        onRefreshProviders={view.onRefreshProviders}
      />,
    );
    expect(select("Provider", 0).value).toBe("a");
    expect(select("Provider", 1).value).toBe("a");
  });

  test("each control has a label", () => {
    renderForm();
    for (const label of ["Room name", "Brief", "Repository path"]) {
      expect(screen.getByLabelText(label)).toBeTruthy();
    }
    for (const label of ["Name", "Role", "Provider", "Model", "Effort", "Prompt"]) {
      expect(screen.getAllByLabelText(label)).toHaveLength(2);
    }
  });
});

describe("providers that are not usable", () => {
  test("cannot be selected, and the form shows the reason of each", () => {
    renderForm({ providers: [READY_A, NOT_FOUND, LOGIN, FLAGS] });
    const options = within(select("Provider")).getAllByRole("option") as HTMLOptionElement[];
    const byValue = Object.fromEntries(options.map((option) => [option.value, option]));
    expect(byValue.a?.disabled).toBe(false);
    expect(byValue.a?.textContent).toBe("Alpha CLI (installed 1.0.0, subscription login)");
    expect(byValue.nf?.disabled).toBe(true);
    expect(byValue.login?.disabled).toBe(true);
    expect(byValue.flags?.disabled).toBe(true);
    expect(byValue.nf?.textContent).toContain("not found");
    expect(byValue.login?.textContent).toContain("login needed");

    const list = screen.getByRole("region", { name: "Providers" });
    expect(list.textContent).toContain("The CLI was not found.");
    expect(list.textContent).toContain('Run "login-cli auth login" in a terminal');
    expect(list.textContent).toContain("does not support --strict-mcp-config, --resume");
  });

  test("an agent on a provider that became not usable shows the reason and is refused", async () => {
    const view = renderForm({ providers: [READY_A] });
    fillValid();
    view.rerender(
      <SetupForm
        providers={[{ ...LOGIN, id: "a" }]}
        providersError={null}
        onCreate={view.onCreate}
        onRefreshProviders={view.onRefreshProviders}
      />,
    );
    expect(screen.getAllByText(/Run "login-cli auth login" in a terminal/).length).toBeGreaterThan(
      1,
    );
    submit();
    expect(view.onCreate).not.toHaveBeenCalled();
    expect(screen.getAllByText("Login CLI is not usable.").length).toBeGreaterThan(0);
  });

  test("the error of the providers read is shown", () => {
    renderForm({ providers: [], providersError: new CoreError("io", "probe timed out") });
    expect(screen.getByText(/The providers could not be read: probe timed out/)).toBeTruthy();
  });

  test("a configured path and a core error show each home directory as ~ (issue #147)", () => {
    const missing = provider("cfg", {
      displayName: "Configured CLI",
      install: { state: "configured_path_missing", path: "/Users/someone/bin/cli" },
      usable: false,
    });
    renderForm({
      providers: [READY_A, missing],
      providersError: new CoreError("io", "cannot run /home/someone/bin/probe"),
    });
    const list = screen.getByRole("region", { name: "Providers" });
    expect(list.textContent).toContain("The CLI was not found at the configured path ~/bin/cli.");
    expect(list.textContent).toContain("The providers could not be read: cannot run ~/bin/probe");
    expect(list.textContent).not.toContain("someone");
  });
});

describe("validation", () => {
  test.each([
    ["a name that does not match the pattern", "Bad Name", /lowercase letters, digits and hyphens/],
    ["a name that is too long", "a".repeat(25), /lowercase letters, digits and hyphens/],
    ["the name all", "all", /The name "all" is reserved/],
    ["the name human", "human", /The name "human" is reserved/],
    ["a duplicate name", "rev", /Another agent has the name "rev"/],
  ])("%s shows an error and does not call createRoom", (_, name, message) => {
    const { onCreate } = renderForm();
    fillValid();
    type(input("Name", 0), name);
    submit();
    expect(onCreate).not.toHaveBeenCalled();
    expect(screen.getAllByText(message).length).toBeGreaterThan(0);
  });

  test("an empty room name shows an error and does not call createRoom", () => {
    const { onCreate } = renderForm();
    fillValid();
    type(input("Room name"), "  ");
    submit();
    expect(onCreate).not.toHaveBeenCalled();
    expect(input("Room name").getAttribute("aria-invalid")).toBe("true");
    expect(screen.getAllByText("Enter a room name.").length).toBeGreaterThan(0);
  });

  test("a relative repository path shows an error and does not call createRoom", () => {
    const { onCreate } = renderForm();
    fillValid();
    type(input("Repository path"), "work/repo");
    submit();
    expect(onCreate).not.toHaveBeenCalled();
    expect(screen.getAllByText(/Enter an absolute path/).length).toBeGreaterThan(0);
  });

  test("the focus moves to the first field with an error, and the summary lists each error", () => {
    renderForm();
    type(input("Repository path"), "/work/repo");
    type(input("Name", 0), "impl");
    type(input("Name", 1), "BAD");
    submit();
    expect(document.activeElement).toBe(input("Room name"));
    const summary = screen.getByRole("region", { name: "Correct these fields:" });
    expect(summary.getAttribute("role")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(within(summary).getAllByRole("listitem")).toHaveLength(2);
  });

  test("the errors follow each change after the first submit", () => {
    renderForm();
    fillValid();
    type(input("Room name"), "");
    submit();
    expect(screen.queryAllByText("Enter a room name.").length).toBeGreaterThan(0);
    type(input("Room name"), "Room");
    expect(screen.queryAllByText("Enter a room name.")).toHaveLength(0);
    expect(input("Room name").getAttribute("aria-invalid")).toBe("false");
  });

  test("the error text of a field is linked to the field", () => {
    renderForm();
    submit();
    const field = input("Room name");
    const described = field.getAttribute("aria-describedby") ?? "";
    expect(document.getElementById(described)?.textContent).toBe("Enter a room name.");
  });
});

describe("submit", () => {
  test("a valid form calls createRoom with the NewRoom", () => {
    const { onCreate } = renderForm();
    fillValid();
    type(input("Model", 1), "model-x");
    type(select("Effort", 1), "low");
    type(input("Role", 0), "implementer");
    type(input("Prompt", 0), "Write the code.");
    submit();
    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(onCreate.mock.calls[0]?.[0]).toEqual({
      name: "Review loop",
      brief: "Fix the parser.",
      repoPath: "/work/repo",
      agents: [
        {
          name: "impl",
          role: "implementer",
          provider: "a",
          model: null,
          effort: null,
          prompt: "Write the code.",
          isModerator: false,
          worktree: false,
        },
        {
          name: "rev",
          role: "",
          provider: "b",
          model: "model-x",
          effort: "low",
          prompt: "",
          isModerator: false,
          worktree: false,
        },
      ],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
    });
  });

  test("the controls are disabled while the command runs", async () => {
    const reply = deferred<unknown>();
    const { onCreate } = renderForm({ onCreate: () => reply.promise });
    fillValid();
    submit();
    const button = screen.getByRole("button", { name: "Creating the room…" }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(input("Room name").closest("fieldset")?.disabled).toBe(true);
    fireEvent.click(button);
    fireEvent.submit(button.closest("form") as HTMLFormElement);
    expect(onCreate).toHaveBeenCalledTimes(1);
    await act(async () => {
      reply.resolve(undefined);
      await reply.promise;
    });
  });

  test("a CommandError of the kind invalid shows its message at the form", async () => {
    const { onCreate } = renderForm({
      onCreate: () =>
        Promise.reject({ kind: "invalid", message: "/Users/someone/repo does not exist" }),
    });
    fillValid();
    submit();
    const error = (await settledScreen()).getByText(/does not exist/);
    // A home directory shows as ~ (issue #147).
    expect(error.textContent).toBe("The core refused the room: ~/repo does not exist");
    expect(error.getAttribute("role")).toBe("alert");
    expect(document.activeElement).toBe(error);
    expect(onCreate).toHaveBeenCalledTimes(1);
    // The form is enabled again.
    const button = screen.getByRole("button", { name: "Create room" }) as HTMLButtonElement;
    expect(button.disabled).toBe(false);
  });

  test("another kind of error also shows its message", async () => {
    renderForm({
      onCreate: () =>
        Promise.reject(new CoreError("unavailable", "the hub stopped at /home/someone")),
    });
    fillValid();
    submit();
    const error = (await settledScreen()).getByText(/the hub stopped/);
    expect(error.textContent).toBe("The room was not created: the hub stopped at ~");
  });
});

describe("agents", () => {
  test("Add agent adds a row and moves the focus to its name", () => {
    renderForm();
    fireEvent.click(screen.getByRole("button", { name: "Add agent" }));
    expect(screen.getAllByRole("group", { name: /^Agent \d/ })).toHaveLength(3);
    expect(document.activeElement).toBe(input("Name", 2));
  });

  test("the last agent cannot be removed", () => {
    renderForm();
    fireEvent.click(screen.getByRole("button", { name: "Remove agent 2" }));
    expect(screen.getAllByRole("group", { name: /^Agent \d/ })).toHaveLength(1);
    const remove = screen.getByRole("button", { name: "Remove agent 1" }) as HTMLButtonElement;
    expect(remove.disabled).toBe(true);
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Add agent" }));
  });

  test("a removed agent keeps the values of the other agents", () => {
    renderForm();
    type(input("Name", 0), "first");
    type(input("Name", 1), "second");
    fireEvent.click(screen.getByRole("button", { name: "Remove agent 1" }));
    expect(input("Name", 0).value).toBe("second");
  });
});

describe("refresh", () => {
  test("Refresh calls the command and is disabled while it runs", async () => {
    const reply = deferred<void>();
    const { onRefreshProviders } = renderForm({ onRefreshProviders: () => reply.promise });
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(onRefreshProviders).toHaveBeenCalledTimes(1);
    const button = screen.getByRole("button", { name: "Refreshing…" }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    await act(async () => {
      reply.resolve();
      await reply.promise;
    });
    expect(screen.getByRole("button", { name: "Refresh" })).toBeTruthy();
  });

  test("a failed refresh shows its error", async () => {
    renderForm({
      onRefreshProviders: () => Promise.reject(new CoreError("io", "no shell at /Users/someone")),
    });
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect((await settledScreen()).getByText("The refresh failed: no shell at ~")).toBeTruthy();
  });
});

test("text from the core is shown as text, not as HTML", () => {
  renderForm({
    providers: [
      provider("x", { displayName: "<b>bold</b>", usable: false, install: { state: "not_found" } }),
    ],
  });
  expect(document.querySelector("b")).toBeNull();
  expect(screen.getAllByText(/<b>bold<\/b>/).length).toBeGreaterThan(0);
});
