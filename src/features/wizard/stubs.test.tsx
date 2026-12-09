// M2 wave 0 (#213): the stubs of the M2 parts mount with their props. The
// issue that builds a part replaces its case here with its own tests.

import { render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { AgentForm } from "../agentForm/AgentForm";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { RoomSettings } from "../roomSettings/RoomSettings";
import type { WizardApi } from "./api";
import { Wizard } from "./Wizard";

failOnConsoleErrors();

const api: WizardApi = {
  inspectRepo: vi.fn(),
  listModels: vi.fn(),
  getTemplate: vi.fn(),
  saveTemplate: vi.fn(),
  deleteTemplate: vi.fn(),
};

test("each M2 stub mounts and says that it is not built yet", () => {
  render(
    <>
      <Wizard providers={[]} templates={[]} api={api} onCreate={vi.fn()} onCancel={vi.fn()} />
      <AgentForm
        value={{
          name: "impl",
          role: "",
          provider: "p",
          model: null,
          effort: null,
          prompt: "",
          isModerator: false,
          worktree: false,
        }}
        providers={[]}
        repo={null}
        roomHasModerator={false}
        listModels={vi.fn()}
        onChange={vi.fn()}
      />
      <RoomSettings
        room={summary({ settings: DEFAULT_ROOM_SETTINGS })}
        onSave={vi.fn()}
        onClose={vi.fn()}
      />
    </>,
  );
  expect(screen.getAllByText(/not built yet/)).toHaveLength(3);
});
