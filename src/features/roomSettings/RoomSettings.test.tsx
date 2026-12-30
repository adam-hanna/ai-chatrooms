// The room settings (PRD 7.5, 11.4; docs/design-m2.md, sections 5.6, 11.4 and
// 11.5). #228 built the part and replaced its stub case of
// src/features/wizard/stubs.test.tsx.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { RoomPatch } from "../../bindings/RoomPatch";
import type { RoomSettings as Settings } from "../../bindings/RoomSettings";
import { CoreError } from "../../core/errors";
import { summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { CHANGED_ELSEWHERE, USE_NEW_VALUES } from "../settings/ChangedLine";
import {
  isLimitKey,
  LIMIT_KEYS,
  NO_LIMIT_HINT,
  patchOf,
  ROOM_SETTING_FIELDS,
  settingError,
  UNLIMITED_TEXT,
} from "./form";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "./limits";
import { BRIEF_NOTE, RoomSettings } from "./RoomSettings";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderSettings(
  onSave = vi.fn((_patch: RoomPatch) => Promise.resolve()),
  settings: Settings = DEFAULT_ROOM_SETTINGS,
) {
  const onClose = vi.fn();
  render(
    <RoomSettings
      room={summary({ brief: "Fix the parser.", settings })}
      onSave={onSave}
      onClose={onClose}
    />,
  );
  return { onSave, onClose };
}

function field(label: string): HTMLInputElement {
  return screen.getByLabelText(label) as HTMLInputElement;
}

const label = (key: keyof Settings): string =>
  ROOM_SETTING_FIELDS.find((item) => item.key === key)?.label ?? key;

/** The "No limit" box of a limit (issue #447). */
function noLimitBox(key: keyof Settings): HTMLInputElement {
  return screen.getByRole<HTMLInputElement>("checkbox", { name: `${label(key)}: no limit` });
}

/** Types `value` in the field of `key`, after the "No limit" box is off. */
function typeIn(key: keyof Settings, value: string): void {
  if (isLimitKey(key) && noLimitBox(key).checked) fireEvent.click(noLimitBox(key));
  fireEvent.change(field(label(key)), { target: { value } });
}

describe("the form", () => {
  test("starts with the brief and the settings of the room, and the brief has the focus", () => {
    renderSettings();
    expect(field("Brief").value).toBe("Fix the parser.");
    expect(document.activeElement).toBe(field("Brief"));
    for (const item of ROOM_SETTING_FIELDS) {
      const value = DEFAULT_ROOM_SETTINGS[item.key];
      expect(field(item.label).value).toBe(value === null ? UNLIMITED_TEXT : String(value));
    }
  });

  test("a changed brief shows the note", () => {
    renderSettings();
    expect(screen.queryByText(BRIEF_NOTE)).toBeNull();
    fireEvent.change(field("Brief"), { target: { value: "Fix the lexer." } });
    expect(screen.getByText(BRIEF_NOTE)).toBeTruthy();
  });

  test("Save sends only the brief when only the brief changed", async () => {
    const { onSave, onClose } = renderSettings();
    fireEvent.change(field("Brief"), { target: { value: " Fix the lexer. " } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave.mock.calls).toEqual([[{ brief: "Fix the lexer.", settings: null }]]);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  test("Save sends the settings when a setting changed", async () => {
    const { onSave } = renderSettings();
    typeIn("depthCap", "20");
    typeIn("turnBudget", "500");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave.mock.calls).toEqual([
      [{ brief: null, settings: { ...DEFAULT_ROOM_SETTINGS, depthCap: 20, turnBudget: 500 } }],
    ]);
  });

  test("Save with no change sends nothing and closes", async () => {
    const { onSave, onClose } = renderSettings();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  test.each(
    ROOM_SETTING_FIELDS.flatMap((item) => {
      const range = SETTINGS_LIMITS[item.key];
      return [
        [item.key, String(range.min - 1)],
        [item.key, String(range.max + 1)],
        [item.key, "1.5"],
      ] as [keyof Settings, string][];
    }),
  )("%s = %s is refused before the call", async (key, value) => {
    const { onSave, onClose } = renderSettings();
    typeIn(key, value);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    const range = SETTINGS_LIMITS[key];
    expect(
      screen.getByText(`Enter a whole number from ${range.min} to ${range.max}.`),
    ).toBeTruthy();
    expect(field(label(key)).getAttribute("aria-invalid")).toBe("true");
    expect(document.activeElement).toBe(field(label(key)));
  });

  test("a typo in a set turn budget is refused, not read as no budget (review of PR #259)", async () => {
    const { onSave } = renderSettings(undefined, { ...DEFAULT_ROOM_SETTINGS, turnBudget: 500 });
    fireEvent.change(field(label("turnBudget")), { target: { value: "5oo" } });
    expect(field(label("turnBudget")).value).toBe("5oo");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave).not.toHaveBeenCalled();
    const range = SETTINGS_LIMITS.turnBudget;
    expect(
      screen.getByText(`Enter a whole number from ${range.min} to ${range.max}.`),
    ).toBeTruthy();
  });

  test("an empty field is refused, also the turn budget", async () => {
    const { onSave } = renderSettings(undefined, { ...DEFAULT_ROOM_SETTINGS, turnBudget: 500 });
    fireEvent.change(field(label("turnBudget")), { target: { value: "" } });
    fireEvent.change(field(label("depthCap")), { target: { value: "" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave).not.toHaveBeenCalled();
    expect(screen.getAllByText("Enter a number.")).toHaveLength(2);
    expect(settingError("", SETTINGS_LIMITS.turnBudget)).toBe("Enter a number.");
  });

  test("a refused save shows the message of the core and keeps the form", async () => {
    const { onClose } = renderSettings(
      vi.fn(() => Promise.reject(new CoreError("invalid", "depth_cap must be 1 to 100"))),
    );
    fireEvent.change(field(label("depthCap")), { target: { value: "20" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(screen.getByRole("alert").textContent).toContain("depth_cap must be 1 to 100");
    expect(onClose).not.toHaveBeenCalled();
  });

  test("Cancel and Escape close with no call", () => {
    const { onSave, onClose } = renderSettings();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    fireEvent.keyDown(field("Brief"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(onSave).not.toHaveBeenCalled();
  });
});

// Issue #447: each count limit can be "no limit".
describe("No limit", () => {
  test("each limit has the box, and the two time limits have none", () => {
    renderSettings();
    for (const item of ROOM_SETTING_FIELDS) {
      const box = screen.queryByRole("checkbox", { name: `${item.label}: no limit` });
      expect(box !== null, item.key).toBe(isLimitKey(item.key));
    }
    // The default turn budget is "no limit": the field shows "Unlimited".
    expect(noLimitBox("turnBudget").checked).toBe(true);
    expect(field(label("turnBudget")).disabled).toBe(true);
    expect(field(label("turnBudget")).value).toBe(UNLIMITED_TEXT);
  });

  test.each(LIMIT_KEYS.filter((key) => key !== "turnBudget"))(
    "%s: the box sends null, shows Unlimited and the help text",
    async (key) => {
      const { onSave } = renderSettings();
      expect(noLimitBox(key).checked).toBe(false);
      fireEvent.click(noLimitBox(key));
      expect(field(label(key)).value).toBe(UNLIMITED_TEXT);
      expect(field(label(key)).disabled).toBe(true);
      expect(screen.getAllByText(NO_LIMIT_HINT)).toHaveLength(2);
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
      expect(onSave.mock.calls).toEqual([
        [{ brief: null, settings: { ...DEFAULT_ROOM_SETTINGS, [key]: null } }],
      ]);
    },
  );

  test("a room with no limits shows Unlimited in each limit, and the box off gives the number back", async () => {
    const none = Object.fromEntries(LIMIT_KEYS.map((key) => [key, null]));
    const { onSave } = renderSettings(undefined, { ...DEFAULT_ROOM_SETTINGS, ...none });
    for (const key of LIMIT_KEYS) {
      expect(noLimitBox(key).checked, key).toBe(true);
      expect(field(label(key)).value, key).toBe(UNLIMITED_TEXT);
    }
    fireEvent.click(noLimitBox("turnsPerAgentPerHour"));
    expect(field(label("turnsPerAgentPerHour")).value).toBe(
      String(DEFAULT_ROOM_SETTINGS.turnsPerAgentPerHour),
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave.mock.calls).toEqual([
      [
        {
          brief: null,
          settings: {
            ...DEFAULT_ROOM_SETTINGS,
            ...none,
            turnsPerAgentPerHour: DEFAULT_ROOM_SETTINGS.turnsPerAgentPerHour,
          },
        },
      ],
    ]);
  });

  test("the box off gives back the number that the user typed", () => {
    renderSettings();
    typeIn("depthCap", "40");
    fireEvent.click(noLimitBox("depthCap"));
    fireEvent.click(noLimitBox("depthCap"));
    expect(field(label("depthCap")).value).toBe("40");
  });

  test("-1 typed in a limit is no limit", async () => {
    const { onSave } = renderSettings();
    field(label("turnsPerAgentPerHour")).focus();
    fireEvent.change(field(label("turnsPerAgentPerHour")), { target: { value: "-1" } });
    expect(noLimitBox("turnsPerAgentPerHour").checked).toBe(true);
    expect(field(label("turnsPerAgentPerHour")).value).toBe(UNLIMITED_TEXT);
    // The field is disabled now: the focus is on the box, in the form.
    expect(document.activeElement).toBe(noLimitBox("turnsPerAgentPerHour"));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave.mock.calls).toEqual([
      [{ brief: null, settings: { ...DEFAULT_ROOM_SETTINGS, turnsPerAgentPerHour: null } }],
    ]);
  });

  test("-1 in a time limit is refused", async () => {
    const { onSave } = renderSettings();
    fireEvent.change(field(label("duplicateWindowSecs")), { target: { value: "-1" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave).not.toHaveBeenCalled();
    expect(field(label("duplicateWindowSecs")).getAttribute("aria-invalid")).toBe("true");
  });

  test("another negative number in a limit is refused", async () => {
    const { onSave } = renderSettings();
    fireEvent.change(field(label("depthCap")), { target: { value: "-2" } });
    expect(noLimitBox("depthCap").checked).toBe(false);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave).not.toHaveBeenCalled();
  });
});

test("patchOf gives null with no change", () => {
  const room = { brief: "a", settings: DEFAULT_ROOM_SETTINGS };
  expect(patchOf(room, "a ", DEFAULT_ROOM_SETTINGS)).toBeNull();
  expect(patchOf(room, "b", DEFAULT_ROOM_SETTINGS)).toEqual({ brief: "b", settings: null });
});

describe("the limits of M5 (design-m5 6.2, 15.6)", () => {
  test("the two new fields and the new label of the time limit, with their ranges", () => {
    renderSettings();
    expect(field("Moderator turns in one hour").value).toBe("120");
    expect(field("Waiting messages for each agent").value).toBe("5");
    expect(field("Time until a waiting message asks for you (seconds)").value).toBe("300");
    expect(screen.queryByLabelText("Routing timeout (seconds)")).toBeNull();
    const hint = (label: string) =>
      document.getElementById(field(label).getAttribute("aria-describedby") ?? "")?.textContent;
    expect(hint("Moderator turns in one hour")).toMatch(/ 1 to 600\.$/);
    expect(hint("Waiting messages for each agent")).toMatch(/ 1 to 50\.$/);
    expect(hint("Time until a waiting message asks for you (seconds)")).toBe(
      "A message that the moderator does not decide in this time shows for you. The moderator can still decide it. 30 to 86400.",
    );
    expect(SETTINGS_LIMITS.moderatorTurnsPerHour).toEqual({ min: 1, max: 600 });
    expect(SETTINGS_LIMITS.waitingPerAgent).toEqual({ min: 1, max: 50 });
  });

  test("each key of the settings has one field", () => {
    expect(ROOM_SETTING_FIELDS.map((item) => item.key).sort()).toEqual(
      Object.keys(DEFAULT_ROOM_SETTINGS).sort(),
    );
  });

  test.each([
    ["Moderator turns in one hour", "moderatorTurnsPerHour", "1", 1],
    ["Moderator turns in one hour", "moderatorTurnsPerHour", "600", 600],
    ["Waiting messages for each agent", "waitingPerAgent", "1", 1],
    ["Waiting messages for each agent", "waitingPerAgent", "50", 50],
  ] as const)("%s takes %s at its limit (%s)", async (name, key, text, value) => {
    const { onSave } = renderSettings();
    fireEvent.change(field(name), { target: { value: text } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    // A change of only one M5 limit is a change: the patch has it.
    expect(onSave.mock.calls).toEqual([
      [{ brief: null, settings: { ...DEFAULT_ROOM_SETTINGS, [key]: value } }],
    ]);
  });
});

// Phone issue 1.3 (docs/design-phone.md, section 11.2): another screen
// changes the room while the form shows.
describe("a change from another screen", () => {
  function show(room: ReturnType<typeof summary>, onSave: (patch: RoomPatch) => Promise<void>) {
    return <RoomSettings room={room} onSave={onSave} onClose={() => undefined} />;
  }

  test("a form with no change takes the new values and shows no line", () => {
    const onSave = vi.fn((_patch: RoomPatch) => Promise.resolve());
    const view = render(show(summary({ brief: "Fix the parser." }), onSave));
    view.rerender(show(summary({ brief: "Fix the lexer." }), onSave));
    expect(field("Brief").value).toBe("Fix the lexer.");
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
  });

  test("a form with a new brief keeps its text, and sends no guardrail", async () => {
    const onSave = vi.fn((_patch: RoomPatch) => Promise.resolve());
    const first = summary({ brief: "Fix the parser.", settings: DEFAULT_ROOM_SETTINGS });
    const view = render(show(first, onSave));
    fireEvent.change(field("Brief"), { target: { value: "Fix the parser and the tests." } });
    const changed = { ...DEFAULT_ROOM_SETTINGS, turnBudget: 50 };
    view.rerender(show(summary({ brief: "Fix the lexer.", settings: changed }), onSave));
    expect(field("Brief").value).toBe("Fix the parser and the tests.");
    expect(screen.getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    // The guardrails of the other screen stay: the form did not change them.
    expect(onSave.mock.calls).toEqual([
      [{ brief: "Fix the parser and the tests.", settings: null }],
    ]);
  });

  test("a form with a new guardrail sends the guardrails of the room with only that field changed", async () => {
    // The probe of the review of PR #583 (P2-1): the user changes the depth
    // cap, another screen sets a turn budget of 50.
    const onSave = vi.fn((_patch: RoomPatch) => Promise.resolve());
    const first = summary({ brief: "Fix the parser.", settings: DEFAULT_ROOM_SETTINGS });
    const view = render(show(first, onSave));
    typeIn("depthCap", "3");
    const changed = { ...DEFAULT_ROOM_SETTINGS, turnBudget: 50 };
    view.rerender(show(summary({ brief: "Fix the parser.", settings: changed }), onSave));
    expect(screen.getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSave.mock.calls).toEqual([
      [{ brief: null, settings: { ...DEFAULT_ROOM_SETTINGS, depthCap: 3, turnBudget: 50 } }],
    ]);
  });

  test("Use the new values puts the values of the room into the form", () => {
    const onSave = vi.fn((_patch: RoomPatch) => Promise.resolve());
    const view = render(show(summary({ brief: "Fix the parser." }), onSave));
    fireEvent.change(field("Brief"), { target: { value: "Mine." } });
    view.rerender(show(summary({ brief: "Theirs." }), onSave));
    fireEvent.click(screen.getByRole("button", { name: USE_NEW_VALUES }));
    expect(field("Brief").value).toBe("Theirs.");
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
  });
});
