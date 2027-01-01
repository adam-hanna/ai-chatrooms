// The agent dialog (docs/design-m5.md, sections 15.2 and 15.7). One modal
// dialog holds the agent form: the wizard, Add agent, Edit, and the
// moderator (Edit moderator, Replace moderator, Add moderator). The dialog
// changes where the form shows, not its rules: the validation, the model
// list, the role default fill, the preset help and the rules list are the
// code of `AgentForm`.
//
// The dialog is `Modal` (a portal, `inert` on the rest of the page, a focus
// trap, Escape). It adds:
// - the first focus of each use (the table of section 15.2);
// - the discard question: with a changed field, Cancel and Escape ask
//   "Discard your changes?" in the dialog;
// - busy: while `onSubmit` runs, the fields are disabled, and Escape and
//   Cancel do nothing (the M4 rule);
// - the error of the core: it shows in the dialog, and the dialog stays open.
//
// The caller keeps the value of the form, and closes the dialog after a
// call that succeeded. The UI holds no source of truth: the members panel
// shows the result from the events of the core.
//
// The phone form (docs/design-phone.md, sections 14.1 and 14.2; phone issue
// 3.3): the dialog is a sheet (`Modal`), in one column with the help texts
// open. The save keeps the sheet and its page for at most 30 s
// (`usePageWrite`). The back gesture follows the rule of a layer: the dialog
// has a second layer over the layer of `Modal`. With changes, the first Back
// asks the question of Cancel and the dialog stays with its layer; a second
// Back discards and closes. Back never leaves a dialog open with no layer.

import {
  type FormEvent,
  type JSX,
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoleDefault } from "../../bindings/RoleDefault";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { ERROR_TEXT_LIMIT, firstChars } from "../members/memberText";
import { Modal, useBackLayer } from "../roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { AgentForm, type AgentFormProps } from "./AgentForm";
import { DialogWriteContext } from "./dialogWrite";
import { MODERATOR_MODEL_HINT } from "./moderatorStart";
import { MODERATOR_ROLE } from "./rolePresets";
import { agentErrors, editErrors, hasErrors } from "./validate";
import "./agentDialog.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

/** The text above the buttons of "Replace moderator" (design-m5 15.2). */
export const REPLACE_WARNING =
  "The session of the moderator ends, and its context is lost. Messages that wait stay. The new moderator gets them.";

/** The hint under the name of "Add moderator" (design-m5 13.4). */
export const REMOVED_NAME_NOTE = "A name of a removed member cannot be used again.";

/** The question of Cancel and Escape with a changed field. */
export const DISCARD_QUESTION = "Discard your changes?";

type Common = {
  title: string;
  /**
   * The bytes of the prompts of the other active agents of the room (or of
   * the wizard), with the moderator. The form adds its own prompt for the
   * size line.
   */
  roomPromptBytes: number;
  /**
   * Sends the value. The caller checks the value first: with an error it
   * shows the errors and resolves with no call. A rejection is an error of
   * the core: the dialog shows it and stays open. After a call that
   * succeeded the caller closes the dialog with `close`, never with
   * `onClose`: `close` does nothing when the dialog went before the call
   * ended (the user closed it after the time limit). A late write then
   * cannot close a second dialog that the parent shows in its place
   * (review of PR #608, P1-C).
   */
  onSubmit(close: () => void): Promise<void>;
  /** Closes the dialog with no save (Cancel, Escape, Discard). */
  onClose(): void;
  /**
   * The phone: the item of the write, for the notice of a failure after the
   * dialog went. `key` is unique for each item: the member ID for an edit,
   * the room ID and the name for an add (review of PR #608, P3 3). With no
   * value (the wizard: its dialogs send nothing), the title and the name.
   */
  item?: { key: string; roomId: string } | undefined;
  /** The controls that get the focus back at the close (see `Modal`). */
  returnFocus: RefObject<HTMLElement | null>[];
  /** The label of the submit button. With no value: by the use (section 15.2). */
  submitLabel?: string | undefined;
  /** The text before the error of the core, for example "The agent was not added:". */
  failurePrefix?: string | undefined;
  /** The submit button is shown as disabled (the value has errors that the form shows). */
  submitBlocked?: boolean | undefined;
  /** More parts under the form, above the buttons (a note, a field error). */
  children?: ReactNode;
};

export type AgentDialogProps =
  | (Common & {
      kind: "agent";
      mode: "new" | "add" | "edit";
      form: AgentFormProps;
    })
  | (Common & {
      kind: "moderator";
      mode: "new" | "edit" | "replace" | "add";
      value: NewModerator;
      providers: ProviderStatus[];
      defaults: AgentDefaults;
      listModels(provider: string, refresh: boolean): Promise<ModelOptions>;
      onChange(next: NewModerator): void;
      /** New and Add: the names that the moderator cannot have. */
      takenNames?: readonly string[] | undefined;
      /** The role default of `moderator`: step 1 of the start values (design-m5 14). */
      fillOnOpen?: RoleDefault | undefined;
      /**
       * When the start values of design-m5 14 apply (see `AgentFormProps`).
       * With no value: `open` for "add", `change` for "new" and "replace",
       * none for "edit". The wizard gives `open` while its moderator has its
       * start values.
       */
      startValues?: "open" | "change" | undefined;
    });

/** The label of the submit button of each use, with no `submitLabel`. */
function defaultSubmitLabel(props: AgentDialogProps): string {
  if (props.kind === "agent") {
    return props.mode === "edit" ? "Save" : "Add agent";
  }
  switch (props.mode) {
    case "new":
      return "Done";
    case "edit":
      return "Save";
    case "replace":
      return "Replace moderator";
    case "add":
      return "Add moderator";
  }
}

/** The label of the submit button while the call runs. */
function busyLabel(label: string): string {
  switch (label) {
    case "Add agent":
    case "Add moderator":
      return "Adding…";
    case "Save":
      return "Saving…";
    case "Replace moderator":
      return "Replacing…";
    default:
      return label;
  }
}

/**
 * The element that takes the focus when the dialog opens (the column
 * "First focus" of section 15.2). `null`: Cancel.
 */
function firstFocus(props: AgentDialogProps): string | null {
  if (props.kind === "agent") {
    switch (props.mode) {
      case "new":
        return '[data-field="name"]';
      case "add":
        return '[data-field="session"] input:checked, [data-field="name"]';
      case "edit":
        return '[data-field="role"]';
    }
  }
  switch (props.mode) {
    case "new":
    case "add":
      return '[data-field="provider"]';
    case "edit":
      return '[data-field="model"]';
    case "replace":
      return null;
  }
}

/** The moderator as the value of the agent form (the form works on `NewAgent`). */
export function agentOfModerator(moderator: NewModerator): NewAgent {
  const { settings } = moderator;
  return {
    name: moderator.name,
    role: MODERATOR_ROLE,
    provider: settings.provider,
    model: settings.model,
    effort: settings.effort,
    about: settings.about,
    prompt: settings.prompt,
    // Only for the form: the policy default of the moderator. The core never
    // gets this value from the dialog.
    isModerator: true,
    worktree: false,
    permissionPreset: "ask",
    contextPolicy: settings.contextPolicy,
    compactThreshold: settings.compactThreshold,
  };
}

/** The value of the agent form back as the moderator. */
function moderatorOfAgent(agent: NewAgent): NewModerator {
  return {
    name: agent.name,
    settings: {
      provider: agent.provider,
      model: agent.model,
      effort: agent.effort,
      about: agent.about,
      prompt: agent.prompt,
      contextPolicy: agent.contextPolicy,
      compactThreshold: agent.compactThreshold,
    },
  };
}

/** The errors of the moderator form, by the use. */
export function moderatorErrors(
  moderator: NewModerator,
  mode: "new" | "edit" | "replace" | "add",
  providers: readonly ProviderStatus[],
  takenNames: readonly string[] = [],
): boolean {
  const agent = agentOfModerator(moderator);
  if (mode === "edit") return hasErrors(editErrors(agent));
  // At a replace the name is the name of the moderator: it is not taken.
  return hasErrors(agentErrors(agent, providers, null, mode === "replace" ? [] : takenNames));
}

/** The phone: why Back waits while the dialog saves. */
export const AGENT_DIALOG_REASON = pageWriteReason("Saving the agent.");

export function AgentDialog(props: AgentDialogProps): JSX.Element {
  const id = useId();
  const titleId = `${id}-title`;
  const box = useRef<HTMLFormElement>(null);
  const initialFocus = useRef<HTMLElement | null>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const submitButton = useRef<HTMLButtonElement>(null);
  const fields = useRef<HTMLFieldSetElement>(null);
  const keep = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  // The name of the item for the notice of a failure after the dialog went.
  const itemName = (props.kind === "agent" ? props.form.value.name : props.value.name).trim();
  const write = usePageWrite(busy, AGENT_DIALOG_REASON, {
    key: props.item?.key ?? `agent-dialog:${props.title}:${itemName}`,
    roomId: props.item?.roomId ?? null,
    what: `${props.failurePrefix?.replace(/:\s*$/, "") ?? `${props.title}: the change was not saved`}${itemName.length > 0 ? ` (${itemName})` : ""}`,
  });
  // The writes of the parts of the dialog (`useDialogWrite`).
  const [partWrites, setPartWrites] = useState(0);
  const partWrite = useMemo(
    () => ({
      hold() {
        setPartWrites((count) => count + 1);
        return () => setPartWrites((count) => count - 1);
      },
    }),
    [],
  );
  const holding = write.holding || partWrites > 0;
  const [failure, setFailure] = useState<string | null>(null);
  // The user changed a field: Cancel and Escape ask first.
  const [dirty, setDirty] = useState(false);
  const [asking, setAsking] = useState(false);
  // The phone: the back gesture (see the head of this file). This layer is
  // over the layer of `Modal` (the effects of a child run first).
  useBackLayer(platform.form === "phone", () => {
    if (holding) return false;
    if (dirty && !asking && !busy) {
      setAsking(true);
      return false;
    }
    props.onClose();
    return true;
  });
  // Only the moderator form checks its value here. The agent form gets
  // `showErrors` from its caller.
  const [showErrors, setShowErrors] = useState(false);
  const submitLabel = props.submitLabel ?? defaultSubmitLabel(props);
  const selector = firstFocus(props);

  // Before the focus effect of `Modal`: the layout effects of the children
  // run first.
  useLayoutEffect(() => {
    if (selector === null) {
      initialFocus.current = cancel.current;
      return;
    }
    initialFocus.current =
      box.current?.querySelector<HTMLElement>(selector) ?? cancel.current ?? null;
  }, [selector]);

  // The question takes the focus on its safe choice; its end gives it back to Cancel.
  const wasAsking = useRef(false);
  useEffect(() => {
    if (asking) {
      keep.current?.focus();
    } else if (wasAsking.current) {
      cancel.current?.focus();
    }
    wasAsking.current = asking;
  }, [asking]);

  /**
   * Cancel and Escape. They wait while a write holds the dialog. After the
   * time limit of the write (the phone), they close it at once: the fields
   * stay locked, and the write goes on (review of PR #608, P1-B).
   */
  function requestClose(): void {
    if (holding || (running.current && !write.late)) return;
    if (write.late) {
      props.onClose();
      return;
    }
    if (asking) {
      // Escape while the question shows: keep editing.
      setAsking(false);
      return;
    }
    if (dirty) {
      setAsking(true);
      return;
    }
    props.onClose();
  }

  // Design 12 (issue #632): the write is off while the phone has no connection.
  const actionsOff = useActionsOff();

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (running.current || actionsOff.off) return;
    setFailure(null);
    if (props.kind === "moderator") {
      setShowErrors(true);
      if (moderatorErrors(props.value, props.mode, props.providers, props.takenNames)) return;
    }
    running.current = true;
    // The fields are disabled while the call runs: a field with the focus
    // (Enter in the name) would lose it. The submit button keeps it.
    if (fields.current?.contains(document.activeElement) === true) {
      submitButton.current?.focus();
    }
    setBusy(true);
    try {
      await props.onSubmit(() => {
        if (!write.gone()) props.onClose();
      });
      write.succeeded();
    } catch (reason: unknown) {
      setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
      write.failed(reason);
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  const blocked =
    props.submitBlocked === true ||
    (props.kind === "moderator" &&
      showErrors &&
      moderatorErrors(props.value, props.mode, props.providers, props.takenNames));

  return (
    <Modal
      titleId={titleId}
      initialFocus={initialFocus}
      returnFocus={props.returnFocus}
      busy={holding}
      onClose={requestClose}
      className="agent-dialog"
    >
      <h2 id={titleId} className="agent-dialog-title">
        {props.title}
      </h2>
      <DialogWriteContext.Provider value={partWrite}>
        <form
          ref={box}
          className="agent-dialog-form"
          noValidate
          onSubmit={(event) => void submit(event)}
          // Each change of the user marks the dialog as changed. A change that
          // the form makes by itself (a default that came, the model list)
          // sends no DOM event, so it does not count.
          //
          // Only `onChange`, never `onInput` (issue #439). For a select, the
          // browser sends `input` first and `change` after it. A state change
          // at `input` renders the form between the two events, and that
          // render sets the select back to the old value: the `change` then
          // gives the old value, and the first choice in the dialog is lost.
          // The `onChange` of React comes in the same event as the `onChange`
          // of the field, for each kind of field.
          onChange={() => setDirty(true)}
        >
          <fieldset ref={fields} className="agent-dialog-fields" disabled={busy}>
            {props.kind === "agent" ? (
              <AgentForm
                {...props.form}
                mode={props.mode}
                roomPromptBytes={props.roomPromptBytes}
              />
            ) : (
              <AgentForm
                variant="moderator"
                mode={props.mode === "edit" ? "edit" : "new"}
                nameLocked={props.mode === "replace"}
                nameNote={props.mode === "add" ? REMOVED_NAME_NOTE : undefined}
                value={agentOfModerator(props.value)}
                providers={props.providers}
                repo={null}
                roomHasModerator
                listModels={props.listModels}
                onChange={(next) => props.onChange(moderatorOfAgent(next))}
                takenNames={props.takenNames}
                showErrors={showErrors}
                defaults={props.defaults}
                roomPromptBytes={props.roomPromptBytes}
                fillOnOpen={props.fillOnOpen}
                // Design-m5 14: the start values of a new moderator. Add starts
                // from them; each use but Edit applies them to a new provider.
                startValues={
                  props.mode === "edit"
                    ? undefined
                    : (props.startValues ?? (props.mode === "add" ? "open" : "change"))
                }
                modelHint={MODERATOR_MODEL_HINT}
              />
            )}
            {props.children}
          </fieldset>
          {props.kind === "moderator" && props.mode === "replace" && (
            <p className="agent-dialog-warning">{REPLACE_WARNING}</p>
          )}
          {asking ? (
            <fieldset className="agent-dialog-discard" aria-labelledby={`${id}-discard`}>
              <p id={`${id}-discard`}>{DISCARD_QUESTION}</p>
              <div className="agent-dialog-buttons">
                <button type="button" ref={keep} onClick={() => setAsking(false)}>
                  Keep editing
                </button>
                <button type="button" onClick={props.onClose}>
                  Discard
                </button>
              </div>
            </fieldset>
          ) : (
            <div className="agent-dialog-buttons">
              {/* A submit while the call runs does nothing (`running`). */}
              <button
                type="submit"
                ref={submitButton}
                className="primary"
                aria-disabled={busy || blocked || actionsOff.off}
                aria-describedby={actionsOff.noteId}
              >
                {busy ? busyLabel(submitLabel) : submitLabel}
              </button>
              <button
                type="button"
                ref={cancel}
                // The desktop: as before (a part write leaves Cancel as it is).
                aria-disabled={write.holding || (platform.form === "phone" && partWrites > 0)}
                onClick={requestClose}
              >
                Cancel
              </button>
            </div>
          )}
          {!asking && <ActionsOffNote state={actionsOff} />}
          {write.late && (
            <p className="hint" role="status">
              {PAGE_WRITE_LATE_TEXT}
            </p>
          )}
          {failure !== null && (
            <p className="field-error" role="alert">
              {props.failurePrefix === undefined ? null : `${props.failurePrefix} `}
              <span className="agent-form-untrusted" dir="auto">
                {failure}
              </span>
            </p>
          )}
        </form>
      </DialogWriteContext.Provider>
    </Modal>
  );
}
