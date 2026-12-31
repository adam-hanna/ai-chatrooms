// The room switch "Full auto for every agent" (#500; docs/design-m3.md,
// section 19). The room settings and the New room wizard use it.
//
// To turn it on, the user confirms one time in a modal dialog. The dialog
// names the agents and gives the warning of Full auto. Off needs no
// confirmation, because it takes a permission away. The moderator never
// changes: it stays on Ask.

import { type JSX, type RefObject, useId, useRef, useState } from "react";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { FULL_AUTO_WARNING, PresetWarningBadge } from "../members/PresetWarningBadge";
import { LateLine } from "./LateLine";
import { Modal } from "./Modal";
import { type PageWriteItem, pageWriteReason, usePageWrite } from "./pageWrite";

/** The phone: why Back waits while the switch changes. */
export const FULL_AUTO_REASON = pageWriteReason("Changing Full auto for every agent.");

import "./roomSettings.css";
import {
  type ActionsOff,
  ActionsOffNote,
  describedBy as joinIds,
  useActionsOff,
} from "../actionsOff/actionsOff";

/** The label of the switch. */
export const FULL_AUTO_SWITCH_LABEL = "Full auto for every agent";

/** The help under the switch. */
export const FULL_AUTO_SWITCH_HELP =
  "Each agent of the room runs on Full auto, also an agent that you add later. The moderator stays on Ask. Off gives each agent its own preset again.";

/** The note of the form of a new agent in a room with the switch on. */
export const FULL_AUTO_NEW_AGENT_NOTE =
  "This room is on Full auto. The new agent also runs on Full auto.";

/** The note of the Edit form of an agent in a room with the switch on. */
export const FULL_AUTO_EDIT_NOTE =
  "This room is on Full auto: the agent runs on Full auto, whatever this preset is. The room switch overrides it. When the room switch goes off, the agent runs on this preset.";

/**
 * What "off" does to an agent that works now (#500, docs/design-m3.md,
 * section 19.4). The room settings show it under the switch while it is on.
 */
export const FULL_AUTO_OFF_TIMING =
  'Off: an agent that runs a turn now keeps Full auto until that turn ends. Its badge says "Full auto until this turn ends" until then.';

/** What the change does to an agent that works now (the dialog of the room settings). */
export const FULL_AUTO_TIMING =
  "An agent that runs a turn now changes when that turn ends. A request that waits in the approvals tray still waits for your answer. The change can restart the process of an agent. Its context stays.";

export type FullAutoSwitchProps = {
  /** The value of the switch: the value that the form loaded. */
  on: boolean;
  /** The names of the agents that the switch changes (not the moderator). */
  agentNames: readonly string[];
  /** The text after the names in the dialog, for example `FULL_AUTO_TIMING`. */
  timing?: string | undefined;
  /** The text under the switch while it is on, for example `FULL_AUTO_OFF_TIMING`. */
  offTiming?: string | undefined;
  /** The phone: the item of the change, for a notice when it fails after the user left. */
  writeItem?: PageWriteItem | undefined;
  /** The switch is off for input (a closed room, a save in progress). */
  disabled?: boolean | undefined;
  /**
   * Sets the new value. The switch calls it after the confirmation for on, and
   * at once for off. `expected` is the value of `on` when the user clicked the
   * switch: the value that the form loaded (`set_room_full_auto` compares it,
   * docs/design-phone.md, section 11.2). A rejection shows its `CoreError` text
   * under the switch.
   */
  onChange: (on: boolean, expected: boolean) => Promise<void> | void;
};

/**
 * The switch with its help and its confirmation. It shows the stored value
 * of `on` and keeps no value of its own: after a change, the new value comes
 * from the caller (for the room, from the core with `room://changed`).
 */
export function FullAutoSwitch(props: FullAutoSwitchProps): JSX.Element {
  const id = useId();
  const box = useRef<HTMLInputElement>(null);
  // The value of the switch when the user clicked it. `null`: no dialog.
  const [asking, setAsking] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  // The phone: the page and the dialog wait for the change, at most 30 s.
  const write = usePageWrite(busy, FULL_AUTO_REASON, props.writeItem);
  const [error, setError] = useState<CoreError | null>(null);
  // Design 12 (issue #632): the switch is off while the phone has no connection.
  const actionsOff = useActionsOff();

  async function change(on: boolean, expected: boolean): Promise<void> {
    if (actionsOff.off) return;
    setBusy(true);
    setError(null);
    try {
      await props.onChange(on, expected);
      write.succeeded();
      setAsking(null);
    } catch (reason: unknown) {
      setError(toCoreError(reason));
      setAsking(null);
      write.failed(reason);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="full-auto-switch">
      <label className="full-auto-switch-label">
        <input
          ref={box}
          type="checkbox"
          checked={props.on}
          disabled={props.disabled === true || busy || actionsOff.off}
          aria-describedby={joinIds(
            `${id}-help`,
            props.on && props.offTiming !== undefined && `${id}-off`,
            actionsOff.noteId,
          )}
          onChange={(event) => {
            if (event.target.checked) {
              setError(null);
              setAsking(props.on);
            } else {
              void change(false, props.on);
            }
          }}
        />
        {FULL_AUTO_SWITCH_LABEL}
        {props.on && <PresetWarningBadge warning="room" />}
      </label>
      <p className="hint" id={`${id}-help`}>
        {FULL_AUTO_SWITCH_HELP}
      </p>
      <ActionsOffNote state={actionsOff} />
      {props.on && props.offTiming !== undefined && (
        <p className="hint" id={`${id}-off`}>
          {props.offTiming}
        </p>
      )}
      {error !== null && (
        <p className="field-error" role="alert">
          The switch did not change:{" "}
          <span className="room-settings-untrusted">{errorText(error)}</span>
        </p>
      )}
      {asking !== null && (
        <FullAutoConfirm
          agentNames={props.agentNames}
          timing={props.timing}
          busy={write.holding}
          late={write.late}
          off={actionsOff}
          returnFocus={box}
          onConfirm={() => void change(true, asking)}
          onCancel={() => setAsking(null)}
        />
      )}
    </div>
  );
}

/**
 * The one confirmation of the switch: the names of the agents and what Full
 * auto means. The button that takes the focus is Cancel.
 */
export function FullAutoConfirm(props: {
  agentNames: readonly string[];
  /** Design 12 (issue #632): the phone has no connection. */
  off?: ActionsOff | undefined;
  timing?: string | undefined;
  busy: boolean;
  /** The phone: the change runs after its time limit (`usePageWrite`). Cancel works, confirm does not. */
  late?: boolean | undefined;
  returnFocus: RefObject<HTMLElement | null>;
  onConfirm: () => void;
  onCancel: () => void;
}): JSX.Element {
  const id = useId();
  const cancel = useRef<HTMLButtonElement>(null);
  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-warning`}
      initialFocus={cancel}
      returnFocus={[props.returnFocus]}
      busy={props.busy}
      onClose={props.onCancel}
    >
      <h2 id={`${id}-title`}>Turn on Full auto for every agent?</h2>
      {props.agentNames.length === 0 ? (
        <p>The room has no agents now.</p>
      ) : (
        <>
          <p>These agents run on Full auto:</p>
          <ul className="full-auto-names" aria-label="Agents that run on Full auto">
            {props.agentNames.map((name) => (
              <li key={name}>
                <bdi className="room-settings-untrusted">{name}</bdi>
              </li>
            ))}
          </ul>
        </>
      )}
      <p>Each agent that you add later also runs on Full auto. The moderator stays on Ask.</p>
      <p id={`${id}-warning`} className="room-actions-warning">
        <strong>Full auto:</strong> {FULL_AUTO_WARNING}
      </p>
      {props.timing !== undefined && <p className="hint">{props.timing}</p>}
      <LateLine late={props.late === true} />
      <div className="room-actions-dialog-buttons">
        <button
          type="button"
          className="primary"
          disabled={props.busy || props.late === true || props.off?.off === true}
          aria-describedby={props.off?.noteId}
          onClick={props.onConfirm}
        >
          {props.busy ? "Turning on…" : "Turn on Full auto"}
        </button>
        <button ref={cancel} type="button" disabled={props.busy} onClick={props.onCancel}>
          Cancel
        </button>
      </div>
      {props.off !== undefined && <ActionsOffNote state={props.off} />}
    </Modal>
  );
}
