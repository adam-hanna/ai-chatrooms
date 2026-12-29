// The M4 parts of the approvals tray: the bidi isolation of the paths (#293;
// docs/design-m4.md, section 13.3) and the note of the catalog for a command
// request with no note of the driver (section 5.5).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test } from "vitest";
import type { ApprovalView } from "../../bindings/ApprovalView";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { approval, member, provider, ROOM_ID, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { ApprovalsTray, noteOf } from "./ApprovalsTray";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const ROOMS = { [ROOM_ID]: summary() };
const MEMBERS = { impl: member("impl", { provider: "a" }) };
const CATALOG_NOTE = "This command can run with no sandbox after Allow.";
const PROVIDERS: ProviderStatus[] = [
  provider("a", {
    texts: { presetHelp: {}, settingsNote: null, adoptNote: null, approvalNote: CATALOG_NOTE },
  }),
];

function setup(approvals: ApprovalView[], providers: ProviderStatus[] | "none" = PROVIDERS) {
  render(
    <ApprovalsTray
      approvals={approvals}
      rooms={ROOMS}
      members={(id) => MEMBERS[id as keyof typeof MEMBERS] ?? null}
      providers={providers === "none" ? undefined : providers}
      onAnswer={() => Promise.resolve()}
    />,
  );
  fireEvent.click(screen.getByRole("button", { name: /^Approvals/ }));
  return screen.getByRole("article");
}

// U+202E (right-to-left override) shows as a code; Hebrew letters stay, and
// can move the end of a path in the line. The path is isolated.
const RTL_DIR = "/work/אבג/repo";

describe("the paths of a request", () => {
  test("the working directory shows isolated and left to right", () => {
    const request = setup([approval("a", { cwd: RTL_DIR })]);
    const value = within(request).getByText(RTL_DIR);
    expect(value.tagName).toBe("BDI");
    expect(value.getAttribute("dir")).toBe("ltr");
  });

  test("a direction mark in the working directory shows as a code, isolated", () => {
    const request = setup([approval("a", { cwd: "/work/a‮gpj.exe" })]);
    const value = within(request).getByText("/work/a[U+202E]gpj.exe");
    expect(value.tagName).toBe("BDI");
  });

  test("the path of a file change shows isolated and left to right", () => {
    const request = setup([
      approval("a", {
        tool: "fileChange",
        input: JSON.stringify({
          changes: [{ path: `${RTL_DIR}/a.txt`, kind: { type: "add" }, diff: "+x\n" }],
        }),
      }),
    ]);
    const value = within(request).getByText(`${RTL_DIR}/a.txt`);
    expect(value.tagName).toBe("BDI");
    expect(value.getAttribute("dir")).toBe("ltr");
  });
});

describe("the note of the catalog", () => {
  test("a command request with no note of the driver shows the note of its provider", () => {
    const request = setup([approval("a")]);
    expect(request.textContent).toContain(`Warning: ${CATALOG_NOTE}`);
  });

  test("the note of the driver wins", () => {
    const request = setup([approval("a", { note: "The driver says so." })]);
    expect(request.textContent).toContain("Warning: The driver says so.");
    expect(request.textContent).not.toContain(CATALOG_NOTE);
  });

  test("a request that is not a command, or a provider with no note, shows none", () => {
    const view = approval("b", { tool: "Write", input: JSON.stringify({ text: "x" }) });
    expect(noteOf(view, false, PROVIDERS[0])).toBeNull();
    expect(noteOf(approval("a"), true, provider("a"))).toBeNull();
    expect(noteOf(approval("a"), true, undefined)).toBeNull();
    const request = setup([approval("a")], "none");
    expect(request.textContent).not.toContain("Warning:");
  });
});
