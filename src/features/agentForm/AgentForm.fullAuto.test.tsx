// The notes of the room switch "Full auto for every agent" in the agent form
// (#500; docs/design-m3.md, section 19.9).

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { FULL_AUTO_EDIT_NOTE, FULL_AUTO_NEW_AGENT_NOTE } from "../roomSettings/FullAutoSwitch";
import { emptyAgent } from "../wizard/draft";
import { AgentForm, type AgentFormProps } from "./AgentForm";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

async function renderForm(change: Partial<AgentFormProps>): Promise<void> {
  render(
    <AgentForm
      value={{ ...emptyAgent("a"), name: "impl", permissionPreset: "ask" }}
      providers={[provider("a")]}
      repo={null}
      roomHasModerator
      listModels={() => Promise.resolve({ models: [], fromFallback: false })}
      onChange={vi.fn()}
      {...change}
    />,
  );
  await settle();
}

function presetSelect(): HTMLSelectElement {
  return screen.getByLabelText("Permission preset");
}

describe("the room switch on", () => {
  test("Add agent says that the new agent also runs on Full auto", async () => {
    await renderForm({
      mode: "add",
      roomFullAuto: true,
      catchUp: { value: { kind: "none", count: 0 }, moderatorPresent: true, onChange: vi.fn() },
    });
    expect(screen.getByTestId("room-full-auto-note").textContent).toContain(
      FULL_AUTO_NEW_AGENT_NOTE,
    );
    // The form keeps the preset of the agent: it applies at off.
    expect(presetSelect().value).toBe("ask");
  });

  test("Edit shows the own preset of the agent and says that the switch overrides it", async () => {
    await renderForm({ mode: "edit", roomFullAuto: true });
    expect(presetSelect().value).toBe("ask");
    expect(screen.getByTestId("room-full-auto-note").textContent).toContain(FULL_AUTO_EDIT_NOTE);
  });
});

describe("the room switch off", () => {
  test("the form has no note of the switch", async () => {
    await renderForm({ mode: "edit", roomFullAuto: false });
    expect(screen.queryByTestId("room-full-auto-note")).toBeNull();
  });

  test("the moderator form has no note, also with the switch on", async () => {
    await renderForm({ mode: "edit", roomFullAuto: true, variant: "moderator" });
    expect(screen.queryByTestId("room-full-auto-note")).toBeNull();
  });
});
