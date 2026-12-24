// The root component of each window (#459, docs/design-agent-view.md,
// section 3.1): the label `main` renders the app, a label `agent-<member
// id>` renders the agent window of that member, and each other label an
// error text.

import type { JSX } from "react";
import { App } from "../../App";
import { AgentWindow } from "./AgentWindow";
import type { AgentWindowApi } from "./controller";
import { windowRoot } from "./root";

/** The text of a window with a label that the app does not know. */
export const UNKNOWN_WINDOW_TEXT = "The app does not know this window. Close it.";

export function WindowRoot(props: {
  label: string;
  agentApi?: AgentWindowApi | undefined;
}): JSX.Element {
  const root = windowRoot(props.label);
  switch (root.kind) {
    case "main":
      return <App />;
    case "agent":
      return <AgentWindow memberId={root.memberId} api={props.agentApi} />;
    case "unknown":
      return (
        <p className="field-error" role="alert">
          {UNKNOWN_WINDOW_TEXT}
        </p>
      );
  }
}
