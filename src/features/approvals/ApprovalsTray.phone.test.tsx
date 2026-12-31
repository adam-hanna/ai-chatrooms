// The approvals in the phone form (docs/design-phone.md, sections 14.2
// "Approvals tray" and 16.2; phone issue 3.2): a page with each request
// open, and "Always allow" as a sheet with the choices of the core. The UI
// sends only the ID of a choice: it has no rule logic.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ApprovalAnswer } from "../../bindings/ApprovalAnswer";
import type { ApprovalView } from "../../bindings/ApprovalView";
import { approval, member, ROOM_ID, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { ACTIONS_OFF_TEXT, ActionsOffContext } from "../actionsOff/actionsOff";
import { SHEET_CLASS } from "../roomSettings/Modal";
import { ApprovalsTray, ONLY_AT_COMPUTER, PHONE_EXACT_TEXT } from "./ApprovalsTray";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const MEMBERS = { impl: member("impl") };

function setup(list: ApprovalView[], members: (id: string) => ReturnType<typeof member> | null) {
  const onAnswer = vi.fn((_id: string, _answer: ApprovalAnswer) => Promise.resolve());
  render(
    <ApprovalsTray
      approvals={list}
      rooms={{ [ROOM_ID]: summary() }}
      members={members}
      onAnswer={onAnswer}
    />,
  );
  return { onAnswer };
}

const GIT = approval("a", {
  input: JSON.stringify({ command: "git commit -m x" }),
  choices: [
    { id: "c-commit", kind: "prefix", starts: [["git", "commit"]], proposal: true },
    { id: "c-git", kind: "prefix", starts: [["git"]], proposal: false },
    { id: "c-exact", kind: "exact", starts: [], proposal: false },
  ],
});

describe("the approvals page", () => {
  test("shows each request open, with no toggle and no Close", () => {
    setup([GIT, approval("b", { createdAt: 101 })], (id) => MEMBERS[id as "impl"] ?? null);
    expect(screen.queryByRole("button", { name: /^Approvals/ })).toBeNull();
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
    expect(screen.getAllByRole("article")).toHaveLength(2);
    // The whole input is there to read before the buttons (design 14.2).
    const first = screen.getAllByRole("article")[0];
    if (first === undefined) throw new Error("no request");
    const text = first.textContent ?? "";
    expect(text.indexOf("git commit -m x")).toBeLessThan(text.indexOf("Allow once"));
  });

  test("Always allow opens a sheet with the choices of the core, and a choice sends its ID", async () => {
    const { onAnswer } = setup([GIT], (id) => MEMBERS[id as "impl"] ?? null);
    const open = screen.getByRole("button", { name: "Always allow…" });
    expect(open.getAttribute("aria-haspopup")).toBe("dialog");
    // No choice is on the page before the sheet opens.
    expect(screen.queryByRole("button", { name: /^Always allow each/ })).toBeNull();
    await settle(() => fireEvent.click(open));
    const sheet = screen.getByRole("dialog", { name: "Always allow for impl" });
    expect(sheet.classList.contains(SHEET_CLASS)).toBe(true);
    const choices = within(sheet).getAllByRole("button", { name: /^Always allow/ });
    expect(choices.map((button) => button.getAttribute("aria-label"))).toEqual([
      "Always allow each git commit command (proposed)",
      "Always allow each git command",
      `Always allow this exact input${ONLY_AT_COMPUTER}`,
    ]);
    await settle(() =>
      fireEvent.click(within(sheet).getByRole("button", { name: "Always allow each git command" })),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(onAnswer).toHaveBeenCalledWith("a", { kind: "always_allow", choice: "c-git" });
  });

  test("the exact choice is only at the computer: it is off, and the sheet says why (PR #609, point 10)", async () => {
    const { onAnswer } = setup([GIT], (id) => MEMBERS[id as "impl"] ?? null);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Always allow…" })));
    const sheet = screen.getByRole("dialog");
    const exact = within(sheet).getByRole("button", {
      name: `Always allow this exact input${ONLY_AT_COMPUTER}`,
    });
    expect((exact as HTMLButtonElement).disabled).toBe(true);
    const why = within(sheet).getByText(PHONE_EXACT_TEXT);
    expect(exact.getAttribute("aria-describedby")).toBe(why.id);
    fireEvent.click(exact);
    expect(onAnswer).not.toHaveBeenCalled();
    // Each prefix choice stays on.
    for (const name of ["Always allow each git command"]) {
      expect((within(sheet).getByRole("button", { name }) as HTMLButtonElement).disabled).toBe(
        false,
      );
    }
  });

  test("the text is the one of the phone Rust", () => {
    const sources = import.meta.glob("../../../mobile/src-tauri/src/proof.rs", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>;
    const source = Object.values(sources).join("");
    expect(source).toContain(PHONE_EXACT_TEXT);
  });

  test("the page opens at its top: the heading has the focus, not the first request", () => {
    setup([GIT], (id) => MEMBERS[id as "impl"] ?? null);
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Open requests" }));
  });

  test("the sheet repeats the note of the core about the request (P3-7)", async () => {
    const note = "An allowed command runs with no sandbox.";
    const exactOnly = {
      ...GIT,
      note,
      choices: [{ id: "c-exact", kind: "exact" as const, starts: [], proposal: true }],
    };
    setup([exactOnly], (id) => MEMBERS[id as "impl"] ?? null);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Always allow…" })));
    const sheet = screen.getByRole("dialog");
    expect(within(sheet).getByText(note)).toBeTruthy();
  });

  test("Cancel closes the sheet and sends nothing", async () => {
    const { onAnswer } = setup([GIT], (id) => MEMBERS[id as "impl"] ?? null);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Always allow…" })));
    const sheet = screen.getByRole("dialog");
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Cancel" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(onAnswer).not.toHaveBeenCalled();
  });

  test("an agent that the app does not know gets no Always allow", () => {
    setup([{ ...GIT, memberName: null }], () => null);
    expect(screen.queryByRole("button", { name: "Always allow…" })).toBeNull();
    expect(screen.getByText(/^Always allow is off/)).toBeTruthy();
  });
});

// Design 12 (issue #632; review of PR #635, P2-1 and P3-4): one rule for a
// button that only opens a form or a sheet: it stays on, and each control in
// the form or the sheet that sends the answer is off and says why.
describe("with no connection", () => {
  function setupOff() {
    const onAnswer = vi.fn((_id: string, _answer: ApprovalAnswer) => Promise.resolve());
    render(
      <ActionsOffContext.Provider value={true}>
        <ApprovalsTray
          approvals={[GIT]}
          rooms={{ [ROOM_ID]: summary() }}
          members={(id) => MEMBERS[id as "impl"] ?? null}
          onAnswer={onAnswer}
        />
      </ActionsOffContext.Provider>,
    );
    return { onAnswer };
  }

  function reasonOf(element: HTMLElement): string | null {
    const ids = (element.getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean);
    const texts = ids.map((id) => document.getElementById(id)?.textContent ?? "");
    return texts.find((text) => text === ACTIONS_OFF_TEXT) ?? null;
  }

  test("Always allow… opens the sheet; each choice is off, and the sheet says why", async () => {
    const { onAnswer } = setupOff();
    const open = screen.getByRole("button", { name: "Always allow…" });
    expect((open as HTMLButtonElement).disabled).toBe(false);
    await settle(() => fireEvent.click(open));
    const sheet = screen.getByRole("dialog", { name: "Always allow for impl" });
    // The sentence is in the sheet, which covers the sentence of the row.
    expect(within(sheet).getByText(ACTIONS_OFF_TEXT)).toBeTruthy();
    for (const choice of within(sheet).getAllByRole("button", { name: /^Always allow/ })) {
      expect((choice as HTMLButtonElement).disabled).toBe(true);
      expect(reasonOf(choice)).toBe(ACTIONS_OFF_TEXT);
      fireEvent.click(choice);
    }
    expect(onAnswer).not.toHaveBeenCalled();
    // Cancel stays on.
    expect(
      (within(sheet).getByRole("button", { name: "Cancel" }) as HTMLButtonElement).disabled,
    ).toBe(false);
  });

  test("Deny… opens the reason form; Deny in the form is off and says why", async () => {
    const { onAnswer } = setupOff();
    const allow = screen.getByRole("button", { name: "Allow once" });
    expect((allow as HTMLButtonElement).disabled).toBe(true);
    const open = screen.getByRole("button", { name: "Deny…" });
    expect((open as HTMLButtonElement).disabled).toBe(false);
    await settle(() => fireEvent.click(open));
    const deny = screen.getByRole("button", { name: "Deny" });
    expect((deny as HTMLButtonElement).disabled).toBe(true);
    expect(reasonOf(deny)).toBe(ACTIONS_OFF_TEXT);
    // Enter in the reason field sends nothing.
    const field = screen.getByLabelText("Reason for the agent (optional)");
    fireEvent.keyDown(field, { key: "Enter" });
    await settle();
    expect(onAnswer).not.toHaveBeenCalled();
  });
});
