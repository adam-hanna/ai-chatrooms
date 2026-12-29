// The room switch "Full auto for every agent" and its one confirmation
// (#500; docs/design-m3.md, section 19).

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { CoreError } from "../../core/errors";
import { failOnConsoleErrors } from "../../state/testingDom";
import { FULL_AUTO_WARNING } from "../members/PresetWarningBadge";
import {
  FULL_AUTO_SWITCH_LABEL,
  FULL_AUTO_TIMING,
  FullAutoSwitch,
  type FullAutoSwitchProps,
} from "./FullAutoSwitch";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderSwitch(change: Partial<FullAutoSwitchProps> = {}): FullAutoSwitchProps {
  const props: FullAutoSwitchProps = {
    on: false,
    agentNames: ["impl", "review"],
    timing: FULL_AUTO_TIMING,
    onChange: vi.fn(() => Promise.resolve()),
    ...change,
  };
  render(<FullAutoSwitch {...props} />);
  return props;
}

function box(): HTMLInputElement {
  return screen.getByRole("checkbox", { name: new RegExp(FULL_AUTO_SWITCH_LABEL) });
}

describe("turn on", () => {
  test("asks one confirmation that names the agents and gives the Full auto warning", () => {
    const props = renderSwitch();
    fireEvent.click(box());
    const dialog = screen.getByRole("dialog", { name: "Turn on Full auto for every agent?" });
    const names = within(dialog).getByRole("list", { name: "Agents that run on Full auto" });
    expect(
      within(names)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["impl", "review"]);
    expect(dialog.textContent).toContain(FULL_AUTO_WARNING);
    expect(dialog.textContent).toContain("The moderator stays on Ask.");
    expect(dialog.textContent).toContain(FULL_AUTO_TIMING);
    // Cancel has the focus: Enter does not turn it on.
    expect(document.activeElement).toBe(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(props.onChange).not.toHaveBeenCalled();
  });

  test("Cancel sends nothing and the switch stays off", () => {
    const props = renderSwitch();
    fireEvent.click(box());
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(props.onChange).not.toHaveBeenCalled();
    expect(box().checked).toBe(false);
  });

  test("the confirmation sends on with the value that the form loaded", async () => {
    const props = renderSwitch();
    fireEvent.click(box());
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Turn on Full auto" }));
    });
    expect(props.onChange).toHaveBeenCalledWith(true, false);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("a room with no agent says so in the dialog", () => {
    renderSwitch({ agentNames: [] });
    fireEvent.click(box());
    expect(screen.getByRole("dialog").textContent).toContain("The room has no agents now.");
  });
});

describe("turn off", () => {
  test("needs no confirmation, and sends off with the value that the form loaded", async () => {
    const props = renderSwitch({ on: true });
    expect(box().checked).toBe(true);
    await act(async () => {
      fireEvent.click(box());
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(props.onChange).toHaveBeenCalledWith(false, true);
  });
});

describe("errors", () => {
  test("a conflict shows the text of the core, and the switch keeps the stored value", async () => {
    const text = "This changed on another device. Look at the new values and save again.";
    const onChange = vi.fn(() => Promise.reject(new CoreError("conflict", text)));
    renderSwitch({ onChange });
    fireEvent.click(box());
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Turn on Full auto" }));
    });
    expect(screen.getByRole("alert").textContent).toContain(text);
    expect(box().checked).toBe(false);
  });

  test("a disabled switch takes no input", () => {
    renderSwitch({ disabled: true });
    expect(box().disabled).toBe(true);
  });
});
