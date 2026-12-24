// The root of each window (#459, docs/design-agent-view.md, section 3.1).
// `src/main.tsx` reads the label of its own window and renders the part that
// this function names. Each window loads the same `index.html`.

/** The label of the main window in `tauri.conf.json` (`MAIN_WINDOW` of the core). */
export const MAIN_LABEL = "main";

/** The prefix of the label of an agent window (`AGENT_WINDOW_PREFIX` of the core). */
export const AGENT_PREFIX = "agent-";

export type WindowRoot =
  | { kind: "main" }
  | { kind: "agent"; memberId: string }
  | { kind: "unknown"; label: string };

/**
 * The root of the window with the label `label`. An agent window names its
 * member after the prefix: ASCII letters, digits and `-`, as the core makes
 * the label.
 */
export function windowRoot(label: string): WindowRoot {
  if (label === MAIN_LABEL) {
    return { kind: "main" };
  }
  if (label.startsWith(AGENT_PREFIX)) {
    const memberId = label.slice(AGENT_PREFIX.length);
    if (/^[A-Za-z0-9-]+$/.test(memberId)) {
      return { kind: "agent", memberId };
    }
  }
  return { kind: "unknown", label };
}
