import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { existingTemplateName, SaveTemplateDialog } from "./SaveTemplateDialog";
import { TemplateList } from "./TemplateList";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderDialog(existingNames: string[] = ["Review pair"]) {
  const onSave = vi.fn((_name: string, _replace: boolean) => Promise.resolve());
  const onClose = vi.fn();
  render(
    <SaveTemplateDialog
      initialName=""
      existingNames={existingNames}
      onSave={onSave}
      onClose={onClose}
    />,
  );
  const dialog = screen.getByRole("dialog", { name: "Save as template" });
  return { dialog, onSave, onClose };
}

test("an empty template name gives an error and saves nothing", async () => {
  const { dialog, onSave } = renderDialog();
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await settle();
  expect(within(dialog).getByText("Enter a template name.")).toBeTruthy();
  expect(onSave).not.toHaveBeenCalled();
});

test("a new name saves with no replace, then closes", async () => {
  const { dialog, onSave, onClose } = renderDialog();
  fireEvent.change(within(dialog).getByLabelText("Template name"), {
    target: { value: "  Pair  " },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await settle();
  expect(onSave).toHaveBeenCalledWith("Pair", false);
  expect(onClose).toHaveBeenCalledTimes(1);
});

test("Cancel of the replace question saves nothing and keeps the dialog", async () => {
  const { dialog, onSave } = renderDialog();
  fireEvent.change(within(dialog).getByLabelText("Template name"), {
    target: { value: "REVIEW PAIR" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  const confirm = screen.getByRole("group", { name: "Replace the template" });
  fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
  await settle();
  expect(onSave).not.toHaveBeenCalled();
  expect(screen.queryByRole("group", { name: "Replace the template" })).toBeNull();
  expect(within(dialog).getByRole("button", { name: "Save" })).toBeTruthy();
});

test("existingTemplateName folds the case like the core and ignores the spaces at the ends", () => {
  expect(existingTemplateName(" review PAIR ", ["Review pair"])).toBe("Review pair");
  expect(existingTemplateName("MASS", ["Maß"])).toBe("Maß");
  expect(existingTemplateName("other", ["Review pair"])).toBeUndefined();
});

test("the template list says when there is no template", () => {
  render(<TemplateList templates={[]} onUse={vi.fn()} onDelete={vi.fn()} />);
  expect(screen.getByText(/No templates yet/)).toBeTruthy();
});

test("the Cancel of the delete question gives the focus back to Delete", async () => {
  const onDelete = vi.fn(() => Promise.resolve());
  render(
    <TemplateList
      templates={[{ id: "t1", name: "Pair", agentCount: 2, brief: "" }]}
      onUse={vi.fn()}
      onDelete={onDelete}
    />,
  );
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await settle();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Delete" }));
  expect(onDelete).not.toHaveBeenCalled();
});

test("the Cancel of the replace question gives the focus back to the name", async () => {
  const { dialog } = renderDialog();
  const name = within(dialog).getByLabelText("Template name");
  fireEvent.change(name, { target: { value: "review pair" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await settle();
  expect(document.activeElement).toBe(name);
});

test("a delete failure shows its message at the template", async () => {
  const { CoreError } = await import("../../core/errors");
  render(
    <TemplateList
      templates={[{ id: "t1", name: "Pair", agentCount: 1, brief: "" }]}
      onUse={vi.fn()}
      onDelete={() => Promise.reject(new CoreError("not_found", "no template t1"))}
    />,
  );
  expect(screen.getByText("(1 agent)")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  fireEvent.click(screen.getByRole("button", { name: "Delete the template" }));
  await settle();
  expect(screen.getByRole("alert").textContent).toBe(
    "The template was not deleted: no template t1",
  );
});
