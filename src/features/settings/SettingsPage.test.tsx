// The settings page (PRD 11.8, #52; docs/design-m3.md, section 12).

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { CoreError } from "../../core/errors";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS, THRESHOLD_MAX } from "../members/agentSettings";
import { FULL_AUTO_WARNING } from "../members/PresetWarningBadge";
import { CHANGED_ELSEWHERE, USE_NEW_VALUES } from "./ChangedLine";
import { SettingsPage } from "./SettingsPage";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderPage(
  defaults: AgentDefaults = BUILT_IN_DEFAULTS,
  onSave: (defaults: AgentDefaults, expectedPreset: PermissionPreset) => Promise<void> = () =>
    Promise.resolve(),
) {
  const save = vi.fn(onSave);
  const onClose = vi.fn();
  const view = render(<SettingsPage defaults={defaults} onSave={save} onClose={onClose} />);
  return { ...view, save, onClose };
}

function field<T extends HTMLElement>(label: string): T {
  return screen.getByLabelText(label) as T;
}

describe("the settings page", () => {
  test("it shows the group Defaults for new agents with the values of the core", async () => {
    renderPage({ ...BUILT_IN_DEFAULTS, moderatorPolicy: "manual", compactThreshold: 60 });
    await settle();
    expect(screen.getByRole("group", { name: "Defaults for new agents" })).toBeTruthy();
    expect(field<HTMLSelectElement>("Permission preset").value).toBe("edit_worktree");
    expect(field<HTMLSelectElement>("When the context is full: agents").value).toBe("compact");
    expect(field<HTMLSelectElement>("When the context is full: the moderator").value).toBe(
      "manual",
    );
    expect(field<HTMLInputElement>("Threshold (percent)").value).toBe("60");
    expect(field<HTMLInputElement>("Own git worktree").checked).toBe(true);
    // No change: nothing to save.
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save" }).disabled).toBe(true);
  });

  test("Save sends each changed value", async () => {
    const { save } = renderPage();
    await settle();
    fireEvent.change(field("Permission preset"), { target: { value: "ask" } });
    fireEvent.change(field("When the context is full: agents"), { target: { value: "restart" } });
    fireEvent.change(field("Threshold (percent)"), { target: { value: "80" } });
    fireEvent.click(field("Own git worktree"));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    // Phone issue 1.3: the second value is the preset that the form loaded.
    expect(save).toHaveBeenCalledWith(
      {
        permissionPreset: "ask",
        workerPolicy: "restart",
        moderatorPolicy: BUILT_IN_DEFAULTS.moderatorPolicy,
        compactThreshold: 80,
        worktree: false,
        roles: {},
      },
      BUILT_IN_DEFAULTS.permissionPreset,
    );
    expect(screen.getByText("The defaults are saved. They apply to each new agent.")).toBeTruthy();
  });

  // Phone issue 1.3 (docs/design-phone.md, section 11.2): another screen
  // changes the defaults while the page shows.
  test("new defaults from the core replace a form with no change, and show no line", async () => {
    const { rerender, save, onClose } = renderPage();
    await settle();
    const elsewhere = {
      ...BUILT_IN_DEFAULTS,
      permissionPreset: "ask" as const,
      compactThreshold: 70,
    };
    rerender(<SettingsPage defaults={elsewhere} onSave={save} onClose={onClose} />);
    expect(field<HTMLSelectElement>("Permission preset").value).toBe("ask");
    expect(field<HTMLInputElement>("Threshold (percent)").value).toBe("70");
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    fireEvent.change(field("Threshold (percent)"), { target: { value: "65" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    // The form loaded Ask: the save expects Ask.
    expect(save).toHaveBeenCalledWith({ ...elsewhere, compactThreshold: 65 }, "ask");
  });

  test("a form with an edit keeps its text, shows the line, and Use the new values takes them", async () => {
    const { rerender, save, onClose } = renderPage();
    await settle();
    fireEvent.change(field("Permission preset"), { target: { value: "full_auto" } });
    fireEvent.change(field("Threshold (percent)"), { target: { value: "90" } });
    const elsewhere = { ...BUILT_IN_DEFAULTS, permissionPreset: "ask" as const };
    rerender(<SettingsPage defaults={elsewhere} onSave={save} onClose={onClose} />);
    // The text of the user stays.
    expect(field<HTMLSelectElement>("Permission preset").value).toBe("full_auto");
    expect(field<HTMLInputElement>("Threshold (percent)").value).toBe("90");
    expect(screen.getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    // A save sends the preset that the form loaded: the core refuses it.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(save).toHaveBeenLastCalledWith(
      expect.objectContaining({ permissionPreset: "full_auto", compactThreshold: 90 }),
      BUILT_IN_DEFAULTS.permissionPreset,
    );
    fireEvent.click(screen.getByRole("button", { name: USE_NEW_VALUES }));
    expect(field<HTMLSelectElement>("Permission preset").value).toBe("ask");
    expect(field<HTMLInputElement>("Threshold (percent)").value).toBe(
      String(BUILT_IN_DEFAULTS.compactThreshold),
    );
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    fireEvent.change(field("Permission preset"), { target: { value: "full_auto" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(save).toHaveBeenLastCalledWith(
      expect.objectContaining({ permissionPreset: "full_auto" }),
      "ask",
    );
  });

  test("a form whose edit equals the new defaults shows no line", async () => {
    const { rerender, save, onClose } = renderPage();
    await settle();
    fireEvent.change(field("Permission preset"), { target: { value: "ask" } });
    const elsewhere = { ...BUILT_IN_DEFAULTS, permissionPreset: "ask" as const };
    rerender(<SettingsPage defaults={elsewhere} onSave={save} onClose={onClose} />);
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save" }).disabled).toBe(true);
  });

  test("Full auto shows the badge and the warning", async () => {
    renderPage();
    await settle();
    expect(screen.queryByText(FULL_AUTO_WARNING, { exact: false })).toBeNull();
    fireEvent.change(field("Permission preset"), { target: { value: "full_auto" } });
    expect(screen.getByText("Full auto: this agent runs commands without asking")).toBeTruthy();
    expect(screen.getByRole("note").textContent).toBe(
      `Each new agent runs on Full auto. ${FULL_AUTO_WARNING}`,
    );
  });

  test("a threshold out of the range is refused, and nothing is sent", async () => {
    const { save } = renderPage();
    await settle();
    fireEvent.change(field("Threshold (percent)"), {
      target: { value: String(THRESHOLD_MAX + 1) },
    });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(save).not.toHaveBeenCalled();
    expect(screen.getByText(/Enter a whole number from/)).toBeTruthy();
    fireEvent.change(field("Threshold (percent)"), { target: { value: "" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(save).not.toHaveBeenCalled();
  });

  test("a refused save shows the error of the core and keeps the form", async () => {
    renderPage(BUILT_IN_DEFAULTS, () =>
      Promise.reject(new CoreError("invalid", "the compaction threshold must be from 50 to 95")),
    );
    await settle();
    fireEvent.change(field("Threshold (percent)"), { target: { value: "70" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(
      screen.getByText(
        "The defaults were not saved: the compaction threshold must be from 50 to 95",
      ),
    ).toBeTruthy();
    expect(field<HTMLInputElement>("Threshold (percent)").value).toBe("70");
  });

  test("Undo changes and new defaults from the core", async () => {
    const { rerender, save, onClose } = renderPage();
    await settle();
    fireEvent.change(field("Threshold (percent)"), { target: { value: "70" } });
    fireEvent.click(screen.getByRole("button", { name: "Undo changes" }));
    expect(field<HTMLInputElement>("Threshold (percent)").value).toBe(
      String(BUILT_IN_DEFAULTS.compactThreshold),
    );
    // New values from the core replace a form with no change.
    rerender(
      <SettingsPage
        defaults={{ ...BUILT_IN_DEFAULTS, compactThreshold: 90 }}
        onSave={save}
        onClose={onClose}
      />,
    );
    expect(field<HTMLInputElement>("Threshold (percent)").value).toBe("90");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  test("Escape closes the page also during a save, as Close does", async () => {
    const saving = deferred<void>();
    const { onClose } = renderPage(BUILT_IN_DEFAULTS, () => saving.promise);
    await settle();
    fireEvent.change(field("Threshold (percent)"), { target: { value: "70" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    fireEvent.keyDown(field("Threshold (percent)"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    await settle(() => saving.resolve());
  });
});
