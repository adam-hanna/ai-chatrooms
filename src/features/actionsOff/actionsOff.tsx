// "Each action is off" while the phone has no connection (docs/design-phone.md,
// section 12; issue #632). The shell of the phone app gives the state; the
// desktop never gives it, so on the desktop each hook here gives "on" and
// the controls render as before (no attribute, no element).
//
// The state comes from the link of the phone Rust: the UI holds no source of
// truth, it only shows that state. The controls that a change starts use
// `useActionsOff`: Send of the composer, the answers of an approval, Stop
// turn, the confirm button of `Confirm` (Remove, Compact, Restart), and Save
// and Delete of the forms. Back, the tabs, Settings, Cancel, scrolling and
// reading stay on.

import { createContext, type JSX, useContext, useId } from "react";

/**
 * The text of the client with no session (`CallError::NotConnected` in
 * `src-tauri/remote/src/client.rs`). A control that asks the user for a
 * proof before the client can refuse (a create with Full auto) checks
 * `down` first and shows this text (review of PR #635, P3-3).
 */
export const NOT_CONNECTED_TEXT = "The phone is not connected to the computer.";

/** The sentence near each control that is off. */
export const ACTIONS_OFF_TEXT = "Off while the phone has no connection to the computer.";

/**
 * `true` while the phone has no connection (the phone shell gives it).
 * `false`: the desktop, a connected phone, and each test that gives nothing.
 */
export const ActionsOffContext = createContext<boolean>(false);

/**
 * `true` while the link of the phone is not connected, also in the short
 * delay before `ActionsOffContext` turns on. `false` on the desktop.
 */
export const LinkDownContext = createContext<boolean>(false);

export type ActionsOff = {
  /** The control is off. */
  off: boolean;
  /** The ID of the sentence for `aria-describedby`, or `undefined` while on. */
  noteId: string | undefined;
  /** The link is not connected now (`LinkDownContext`). */
  down: boolean;
};

/** The state for the controls of one component. */
export function useActionsOff(): ActionsOff {
  const off = useContext(ActionsOffContext);
  const down = useContext(LinkDownContext);
  const id = useId();
  return { off, noteId: off ? `${id}-actions-off` : undefined, down: down || off };
}

/** The visible sentence, or nothing while the actions are on. */
export function ActionsOffNote(props: { state: ActionsOff }): JSX.Element | null {
  if (!props.state.off) return null;
  return (
    <p className="hint actions-off-note" id={props.state.noteId}>
      {ACTIONS_OFF_TEXT}
    </p>
  );
}

/** The IDs for `aria-describedby`: each one that is set, or `undefined` with none. */
export function describedBy(...ids: (string | null | undefined | false)[]): string | undefined {
  const kept = ids.filter((value): value is string => typeof value === "string" && value !== "");
  return kept.length === 0 ? undefined : kept.join(" ");
}
