// The settings group "Defaults for new rooms" (docs/design-m4.md, sections 9
// and 14.3; issue 5.1; docs/design-m5.md, section 15.6): the guardrail
// limits with the ranges, labels and hints of the room settings dialog.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { RoomSettings } from "../../bindings/RoomSettings";
import { CoreError } from "../../core/errors";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  LIMIT_KEYS,
  ROOM_SETTING_FIELDS,
  ROUTING_TIMEOUT_LABEL,
  UNLIMITED_TEXT,
} from "../roomSettings/form";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "../roomSettings/limits";
import { RoomDefaultsGroup } from "./RoomDefaultsGroup";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderGroup(
  defaults: RoomSettings = DEFAULT_ROOM_SETTINGS,
  onSave: (next: RoomSettings) => Promise<void> = () => Promise.resolve(),
) {
  const save = vi.fn(onSave);
  return { ...render(<RoomDefaultsGroup defaults={defaults} onSave={save} />), save };
}

function field(label: string): HTMLInputElement {
  return screen.getByLabelText<HTMLInputElement>(label);
}

function save(): Promise<void> {
  return settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
}

describe("Defaults for new rooms", () => {
  test("each field shows the value of the core and its range", async () => {
    renderGroup({ ...DEFAULT_ROOM_SETTINGS, turnBudget: 40 });
    await settle();
    for (const item of ROOM_SETTING_FIELDS) {
      const expected = item.key === "turnBudget" ? "40" : String(DEFAULT_ROOM_SETTINGS[item.key]);
      expect(field(item.label).value).toBe(expected);
      const range = SETTINGS_LIMITS[item.key];
      expect(screen.getByText(`${item.hint} ${range.min} to ${range.max}.`)).toBeTruthy();
    }
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save" }).disabled).toBe(true);
  });

  test("Save sends each field; the box of the turn budget is no budget", async () => {
    const { save: onSave } = renderGroup({ ...DEFAULT_ROOM_SETTINGS, turnBudget: 40 });
    await settle();
    fireEvent.change(field("Depth cap"), { target: { value: "20" } });
    fireEvent.change(field("Turns for each agent in one hour"), { target: { value: "10" } });
    fireEvent.change(field("Concurrent turns"), { target: { value: "2" } });
    fireEvent.click(screen.getByRole("checkbox", { name: "Turn budget: no limit" }));
    fireEvent.change(field("Duplicate window (seconds)"), { target: { value: "0" } });
    fireEvent.change(field(ROUTING_TIMEOUT_LABEL), { target: { value: "600" } });
    fireEvent.change(field("Moderator turns in one hour"), { target: { value: "600" } });
    fireEvent.change(field("Waiting messages for each agent"), { target: { value: "1" } });
    await save();
    expect(onSave).toHaveBeenCalledWith({
      depthCap: 20,
      turnsPerAgentPerHour: 10,
      concurrentTurns: 2,
      turnBudget: null,
      duplicateWindowSecs: 0,
      routingTimeoutSecs: 600,
      moderatorTurnsPerHour: 600,
      waitingPerAgent: 1,
    });
    expect(screen.getByText("The defaults are saved. They apply to each new room.")).toBeTruthy();
  });

  test.each(ROOM_SETTING_FIELDS.map((item) => [item.label, item.key] as const))(
    "%s: a value out of its range is refused with its text, and nothing is sent",
    async (label, key) => {
      const { save: onSave } = renderGroup();
      await settle();
      const range = SETTINGS_LIMITS[key];
      // The default turn budget is "no limit": the box goes off first.
      const box = screen.queryByRole<HTMLInputElement>("checkbox", { name: `${label}: no limit` });
      if (box?.checked === true) fireEvent.click(box);
      fireEvent.change(field(label), { target: { value: String(range.max + 1) } });
      await save();
      expect(onSave).not.toHaveBeenCalled();
      const text = `Enter a whole number from ${range.min} to ${range.max}.`;
      expect(screen.getByText(text)).toBeTruthy();
      expect(field(label).getAttribute("aria-invalid")).toBe("true");
      expect(document.activeElement).toBe(field(label));
      // A text that is not a number.
      fireEvent.change(field(label), { target: { value: "5oo" } });
      await save();
      expect(onSave).not.toHaveBeenCalled();
      expect(screen.getByText(text)).toBeTruthy();
    },
  );

  test("M5: the two limits of design-m5 15.6, with the new label of the time limit", async () => {
    renderGroup();
    await settle();
    expect(field("Moderator turns in one hour").value).toBe("120");
    expect(field("Waiting messages for each agent").value).toBe("5");
    expect(SETTINGS_LIMITS.moderatorTurnsPerHour).toEqual({ min: 1, max: 600 });
    expect(SETTINGS_LIMITS.waitingPerAgent).toEqual({ min: 1, max: 50 });
    expect(field("Time until a waiting message asks for you (seconds)")).toBeTruthy();
    expect(
      screen.getByText(
        /^A message that the moderator does not decide in this time shows for you\. The moderator can still decide it\./,
      ),
    ).toBeTruthy();
    expect(screen.queryByLabelText("Routing timeout (seconds)")).toBeNull();
  });

  test.each([
    ["Moderator turns in one hour", "moderatorTurnsPerHour", "60"],
    ["Waiting messages for each agent", "waitingPerAgent", "9"],
  ] as const)("a change of only %s counts as a change and is saved", async (label, key, value) => {
    const { save: onSave } = renderGroup();
    await settle();
    const saveButton = screen.getByRole<HTMLButtonElement>("button", { name: "Save" });
    expect(saveButton.disabled).toBe(true);
    fireEvent.change(field(label), { target: { value } });
    expect(saveButton.disabled).toBe(false);
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Undo changes" }).disabled).toBe(
      false,
    );
    await save();
    expect(onSave).toHaveBeenCalledWith({ ...DEFAULT_ROOM_SETTINGS, [key]: Number(value) });
  });

  test("issue #447: a default with no limit shows Unlimited, the box is a change, and Undo puts it back", async () => {
    const { save: onSave } = renderGroup({ ...DEFAULT_ROOM_SETTINGS, depthCap: null });
    await settle();
    const box = (name: string) =>
      screen.getByRole<HTMLInputElement>("checkbox", { name: `${name}: no limit` });
    expect(box("Depth cap").checked).toBe(true);
    expect(field("Depth cap").value).toBe(UNLIMITED_TEXT);
    const saveButton = screen.getByRole<HTMLButtonElement>("button", { name: "Save" });
    expect(saveButton.disabled).toBe(true);
    fireEvent.click(box("Concurrent turns"));
    expect(saveButton.disabled).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Undo changes" }));
    expect(box("Concurrent turns").checked).toBe(false);
    expect(saveButton.disabled).toBe(true);
    fireEvent.click(box("Waiting messages for each agent"));
    await save();
    expect(onSave).toHaveBeenCalledWith({
      ...DEFAULT_ROOM_SETTINGS,
      depthCap: null,
      waitingPerAgent: null,
    });
    expect(LIMIT_KEYS).toHaveLength(6);
  });

  test("an empty field that needs a number is refused", async () => {
    const { save: onSave } = renderGroup();
    await settle();
    fireEvent.change(field("Depth cap"), { target: { value: " " } });
    await save();
    expect(onSave).not.toHaveBeenCalled();
    expect(screen.getByText("Enter a number.")).toBeTruthy();
  });

  test("a refused save shows the error of the core and keeps the form", async () => {
    renderGroup(DEFAULT_ROOM_SETTINGS, () =>
      Promise.reject(new CoreError("invalid", "the depth cap is out of range")),
    );
    await settle();
    fireEvent.change(field("Depth cap"), { target: { value: "30" } });
    await save();
    expect(screen.getByRole("alert").textContent).toBe(
      "The defaults were not saved: the depth cap is out of range",
    );
    expect(field("Depth cap").value).toBe("30");
  });

  test("the form is busy during the save", async () => {
    const saving = deferred<void>();
    renderGroup(DEFAULT_ROOM_SETTINGS, () => saving.promise);
    await settle();
    fireEvent.change(field("Depth cap"), { target: { value: "30" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("button", { name: "Saving…" })).toBeTruthy();
    expect(field("Depth cap").closest("fieldset")?.disabled).toBe(true);
    await settle(() => saving.resolve());
    expect(screen.getByRole("button", { name: "Save" })).toBeTruthy();
  });

  test("Undo changes, and new defaults from the core replace a form with no change", async () => {
    const { rerender, save: onSave } = renderGroup();
    await settle();
    fireEvent.change(field("Depth cap"), { target: { value: "30" } });
    fireEvent.click(screen.getByRole("button", { name: "Undo changes" }));
    expect(field("Depth cap").value).toBe(String(DEFAULT_ROOM_SETTINGS.depthCap));
    rerender(
      <RoomDefaultsGroup defaults={{ ...DEFAULT_ROOM_SETTINGS, depthCap: 9 }} onSave={onSave} />,
    );
    expect(field("Depth cap").value).toBe("9");
    // A form with a change keeps it.
    fireEvent.change(field("Concurrent turns"), { target: { value: "5" } });
    rerender(
      <RoomDefaultsGroup defaults={{ ...DEFAULT_ROOM_SETTINGS, depthCap: 8 }} onSave={onSave} />,
    );
    expect(field("Depth cap").value).toBe("9");
    expect(field("Concurrent turns").value).toBe("5");
  });
});
