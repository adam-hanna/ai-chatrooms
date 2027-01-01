// The sheets of the templates on the phone (phone issue 3.3; review of PR
// #608, P1-B and P3 9). iOS has no back gesture: after the time limit of a
// write, the visible Cancel closes each sheet, and the fields and the submit
// stay locked. The brief of a template shows in full.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useState } from "react";
import { afterEach, expect, test, vi } from "vitest";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "../roomSettings/pageWrite";
import { SaveTemplateDialog } from "./SaveTemplateDialog";
import { TemplateList } from "./TemplateList";
import phoneCss from "./templates.phone.css?raw";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  const phone = await import("../../phone/core/platform");
  return { ...real, platform: phone.platform };
});

failOnConsoleErrors();
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function SaveHarness(props: { onSave: () => Promise<void>; existing?: string[] }): JSX.Element {
  const [open, setOpen] = useState(true);
  return open ? (
    <SaveTemplateDialog
      initialName="Loop"
      existingNames={props.existing ?? []}
      onSave={props.onSave}
      onClose={() => setOpen(false)}
    />
  ) : (
    <p>closed</p>
  );
}

test("Save as template: after the limit, Cancel closes the sheet; before it, Cancel is off", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const save = deferred<void>();
  render(<SaveHarness onSave={() => save.promise} />);
  const sheet = screen.getByRole("dialog", { name: "Save as template" });
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Save" })));
  const cancel = within(sheet).getByRole("button", { name: "Cancel" }) as HTMLButtonElement;
  expect(cancel.disabled).toBe(true);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(within(sheet).getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  expect(cancel.disabled).toBe(false);
  // The field and Save stay locked.
  expect(within(sheet).getByLabelText("Template name").matches(":disabled")).toBe(true);
  expect(
    (within(sheet).getByRole("button", { name: "Saving…" }) as HTMLButtonElement).disabled,
  ).toBe(true);
  await settle(() => fireEvent.click(cancel));
  expect(screen.queryByRole("dialog")).toBeNull();
  await settle(() => save.resolve());
  expect(screen.getByText("closed")).toBeTruthy();
});

test("Save as template: after the limit, the Cancel of the replace question closes the sheet", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const save = deferred<void>();
  render(<SaveHarness onSave={() => save.promise} existing={["Loop"]} />);
  const sheet = screen.getByRole("dialog", { name: "Save as template" });
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Save" })));
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Replace" })));
  const question = within(sheet).getByRole("group", { name: "Replace the template" });
  const cancel = within(question).getByRole("button", { name: "Cancel" }) as HTMLButtonElement;
  expect(cancel.disabled).toBe(true);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(cancel.disabled).toBe(false);
  await settle(() => fireEvent.click(cancel));
  expect(screen.queryByRole("dialog")).toBeNull();
  await settle(() => save.resolve());
});

/** The sheet and a button that opens it again: each open is a new sheet. */
function ReopenHarness(props: { onSave: () => Promise<void> }): JSX.Element {
  const [opens, setOpens] = useState(1);
  const [open, setOpen] = useState(true);
  return (
    <>
      <button
        type="button"
        onClick={() => {
          setOpens((count) => count + 1);
          setOpen(true);
        }}
      >
        Save as template
      </button>
      {open && (
        <SaveTemplateDialog
          key={opens}
          initialName="Loop"
          existingNames={[]}
          onSave={props.onSave}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

// Review of PR #608, P1-C and V13: a late save never closes a second sheet.
test("Save as template: a late save does not close the sheet that the user opened again", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const first = deferred<void>();
  const onSave = vi.fn(() => first.promise);
  render(<ReopenHarness onSave={onSave} />);
  let sheet = screen.getByRole("dialog", { name: "Save as template" });
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Save" })));
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Cancel" })));
  expect(screen.queryByRole("dialog")).toBeNull();
  vi.useRealTimers();
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
  sheet = screen.getByRole("dialog", { name: "Save as template" });
  fireEvent.change(within(sheet).getByLabelText("Template name"), {
    target: { value: "My draft" },
  });
  await settle(() => first.resolve());
  sheet = screen.getByRole("dialog", { name: "Save as template" });
  expect((within(sheet).getByLabelText("Template name") as HTMLInputElement).value).toBe(
    "My draft",
  );
  expect(onSave).toHaveBeenCalledTimes(1);
});

const TEMPLATE = {
  id: "t-1",
  name: "Loop",
  agentCount: 2,
  brief: "A long brief. ".repeat(40).trim(),
};

test("the template menu: after the limit of a delete, Cancel closes the sheet", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const remove = deferred<void>();
  render(
    <TemplateList
      templates={[TEMPLATE]}
      onUse={() => Promise.resolve()}
      onDelete={() => remove.promise}
    />,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Menu" })));
  const sheet = screen.getByRole("dialog", { name: "Loop" });
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Delete" })));
  await settle(() =>
    fireEvent.click(within(sheet).getByRole("button", { name: "Delete the template" })),
  );
  const cancel = within(sheet).getByRole("button", { name: "Cancel" }) as HTMLButtonElement;
  expect(cancel.disabled).toBe(true);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(within(sheet).getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  expect(cancel.disabled).toBe(false);
  expect(
    (within(sheet).getByRole("button", { name: "Deleting…" }) as HTMLButtonElement).disabled,
  ).toBe(true);
  await settle(() => fireEvent.click(cancel));
  expect(screen.queryByRole("dialog")).toBeNull();
  await settle(() => remove.resolve());
});

test("the template menu: a late delete does not close the sheet that the user opened again", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const remove = deferred<void>();
  render(
    <TemplateList
      templates={[TEMPLATE]}
      onUse={() => Promise.resolve()}
      onDelete={() => remove.promise}
    />,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Menu" })));
  let sheet = screen.getByRole("dialog", { name: "Loop" });
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Delete" })));
  await settle(() =>
    fireEvent.click(within(sheet).getByRole("button", { name: "Delete the template" })),
  );
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Cancel" })));
  expect(screen.queryByRole("dialog")).toBeNull();
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Menu" })));
  sheet = screen.getByRole("dialog", { name: "Loop" });
  await settle(() => remove.resolve());
  expect(screen.getByRole("dialog", { name: "Loop" })).toBe(sheet);
});

test("the brief of a template shows in full on the phone", () => {
  render(
    <TemplateList
      templates={[TEMPLATE]}
      onUse={() => Promise.resolve()}
      onDelete={() => Promise.resolve()}
    />,
  );
  expect(screen.getByText(TEMPLATE.brief).classList).toContain("templates-brief");
  // jsdom applies no CSS: the phone rule of the brief undoes the clamp of templates.css.
  const plain = phoneCss.replace(/\/\*[\s\S]*?\*\//g, "");
  const rule = /\[data-form="phone"\] \.templates-brief \{([^}]*)\}/.exec(plain)?.[1] ?? "";
  expect(rule).toMatch(/-webkit-line-clamp:\s*unset/);
  expect(rule).toMatch(/display:\s*block/);
  expect(rule).toMatch(/overflow:\s*visible/);
});
