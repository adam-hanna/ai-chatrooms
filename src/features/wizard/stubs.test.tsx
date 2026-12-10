// M2 wave 0 (#213): the stubs of the M2 parts mount with their props. The
// issue that builds a part replaces its case here with its own tests. #225
// built the wizard and the agent form (Wizard.test.tsx, AgentForm.test.tsx).

import { render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { RoomSettings } from "../roomSettings/RoomSettings";

failOnConsoleErrors();

test("each M2 stub mounts and says that it is not built yet", () => {
  render(
    <RoomSettings
      room={summary({ settings: DEFAULT_ROOM_SETTINGS })}
      onSave={vi.fn()}
      onClose={vi.fn()}
    />,
  );
  expect(screen.getAllByText(/not built yet/)).toHaveLength(1);
});
