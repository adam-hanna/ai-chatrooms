// The New room wizard (PRD F1; docs/design-m2.md, sections 10 and 11.5;
// docs/design-m5.md, section 15.1). One page with these steps: a template to
// start from; (1) the room, with the git state of its repository path; (2)
// the moderator, one summary row with the agent dialog; (3) the agents, one
// summary row for each agent with the agent dialog; (4) the guardrails,
// folded. Start calls `onCreate`.
//
// Enter in a field of the form starts the room, as a click on Start, but not
// while the Full auto warning above Start shows: then Enter moves the view and
// the focus to the warning, and only Start starts the room (#593).
//
// The dialogs keep no draft: the wizard gives a copy of the value to the
// dialog and writes it back only on Done (or Add agent).
//
// The phone form (docs/design-phone.md, sections 14.2 and 15; phone issue
// 3.3): one step at a time, with "Back" and "Next" at the bottom, and the
// folder browser next to the path field. The steps are the same sections,
// and each one stays mounted, so no value goes when the user moves between
// them. Enter in a field of a step that is not the last moves the focus to
// Next; on the last step the rule of #593 above holds. A field that takes
// the focus scrolls into view when the keyboard of the phone opens. Start
// and Save as template keep the page for at most 30 s (`usePageWrite`).

import {
  type FocusEvent,
  type FormEvent,
  type JSX,
  type KeyboardEvent,
  type RefObject,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { TemplateSummary } from "../../bindings/TemplateSummary";
import { COMMANDS } from "../../core/commands";
import { errorText, shortenHome, shortenHomePaths } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { AgentDialog } from "../agentForm/AgentDialog";
import { moderatorStartProvider, moderatorStartValues } from "../agentForm/moderatorStart";
import { agentErrors, hasErrors, providerError } from "../agentForm/validate";
import { BUILT_IN_DEFAULTS, withPolicy } from "../members/agentSettings";
import { effortLabel } from "../members/memberText";
import { FULL_AUTO_WARNING, PresetWarningBadge } from "../members/PresetWarningBadge";
import {
  FULL_AUTO_SWITCH_HELP,
  FULL_AUTO_SWITCH_LABEL,
  FullAutoConfirm,
} from "../roomSettings/FullAutoSwitch";
import { ROOM_SETTING_FIELDS } from "../roomSettings/form";
import { GuardrailField } from "../roomSettings/GuardrailField";
import { Modal } from "../roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { SaveTemplateDialog, templateNameKey } from "../templates/SaveTemplateDialog";
import { TemplateList } from "../templates/TemplateList";
import { RepoTrustPanel } from "../trust/RepoTrust";
import type { WizardApi } from "./api";
import {
  AGENT_LIMIT_TEXT,
  type AgentDraft,
  ALL_CHOSEN,
  agentNames,
  baseInUse,
  baseNote,
  type ChosenFields,
  checkDraft,
  chosenAfter,
  type DraftErrors,
  defaultProvider,
  draftInUse,
  draftWanted,
  emptyAgent,
  emptyDraft,
  errorList,
  isAbsolutePath,
  losesValues,
  MAX_OTHER_AGENTS,
  type ModeratorDraft,
  moderatorForCreate,
  moderatorRole,
  NOTHING_CHOSEN,
  otherNames,
  type PathState,
  promptBytes,
  settingsDraft,
  startModerator,
  templateAgent,
  type WizardDraft,
  withNewDefaults,
  worktreeInUse,
} from "./draft";
import { FolderBrowser } from "./FolderBrowser";
import {
  fileDraft,
  type NotePart,
  type RoleModelFill,
  roleModelNote,
  withRoleModels,
} from "./fileDraft";
import { type FolderApi, folderApi } from "./folderApi";
import "./wizard.css";
import "./wizard.phone.css";
import { type ActionsOff, ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";
import { ChangedLine, CLOSE_LINE, usePresetChange } from "../settings/ChangedLine";

/** The hint of the moderator step (design-m5 15.1). */
export const MODERATOR_STEP_HINT =
  "Each room has one moderator. It decides each message that an agent sends to another agent: it allows it, sends it to another agent, or refuses it. It does no work in the repository.";

/**
 * The phone: the line of a new wizard while the create of an earlier wizard
 * still waits for the computer (review of PR #608, P1-A).
 */
export const CREATE_WAITING_TEXT =
  "The app still waits for the computer to make a room that you started before. When the computer answers, that room shows in the list of rooms. Start asks before it starts one more room.";

/** The phone: the question of Start while an earlier create waits (review of PR #608, P2-D). */
export const CREATE_ANOTHER_QUESTION = "A room is still being made. Start another room anyway?";

/** #500: the note of the room switch in the wizard. */
export const WIZARD_CONFIRM_NOTE = "Start asks you to confirm it.";

/** The line of the agent step with no agent (a text of issue 4.2). */
export const NO_AGENTS_TEXT = "No agents yet. Add one agent or more.";

/** The hint of the agent step (design-m5 15.1). */
export const AGENT_STEP_HINT =
  "Each agent sees the name, the role and the description of the other agents. The moderator also gets their prompts.";

/** The state of a repository path with no folder, for example from a template. */
export const MISSING_FOLDER_TEXT =
  "This folder does not exist. Change the path. The other values of the form stay.";

/** The mark of an agent that wants a worktree in a folder with no repository. */
export const NO_WORKTREE_TEXT = "No worktree: the folder is not a git repository";

/** The message when the check at Start took a worktree or the base branch away. */
export const START_HELD_TEXT =
  "The room did not start, because the check of the folder changed its values: an agent gets no worktree, or the base branch is not used. Look at the form, then click Start again to use these values.";

/** The steps of the wizard in the phone form, in their order (design-phone 14.2). */
export const PHONE_STEPS = ["templates", "room", "moderator", "agents", "guardrails"] as const;

export type PhoneStep = (typeof PHONE_STEPS)[number];

/** The name of each step in the phone form. */
export const PHONE_STEP_NAMES: Record<PhoneStep, string> = {
  templates: "Template",
  room: "Room",
  moderator: "Moderator",
  agents: "Agents",
  guardrails: "Guardrails",
};

/** The time that the keyboard of a phone takes to open, before a field scrolls into view. */
export const KEYBOARD_DELAY_MS = 300;

/** The phone: the reasons that the shell shows when Back waits for a write of the wizard. */
export const WIZARD_START_REASON = pageWriteReason("Starting the room.");
export const WIZARD_SAVE_REASON = pageWriteReason("Checking the folder.");

/** The first step of the phone form with an error, or `null`. */
export function firstErrorStep(errors: DraftErrors): PhoneStep | null {
  if (errors.name !== undefined || errors.repoPath !== undefined) return "room";
  if (errors.moderator !== undefined) return "moderator";
  if (
    errors.agents !== undefined ||
    errors.prompts !== undefined ||
    Object.keys(errors.agent).length > 0
  ) {
    return "agents";
  }
  if (Object.keys(errors.settings).length > 0) return "guardrails";
  return null;
}

/** The model of a summary row: the ID, or "Provider default" (design-m5 15.1). */
export function rowModel(model: string | null): string {
  const text = model?.trim() ?? "";
  return text.length === 0 ? "Provider default" : text;
}

export type WizardProps = {
  providers: ProviderStatus[];
  templates: TemplateSummary[];
  api: WizardApi;
  onCreate: (spec: NewRoom) => Promise<void>;
  onCancel: () => void;
  /**
   * `templates`: the wizard opens on its template list (the Templates button
   * of the sidebar). Optional: the default is the room step.
   */
  initialView?: "room" | "templates" | undefined;
  /**
   * The defaults for new agents (docs/design-m3.md, section 12), also the
   * role default of the moderator (design-m5 13.3). `undefined` before the
   * first read: the wizard uses the built-in defaults.
   */
  defaults?: AgentDefaults | undefined;
  /**
   * M4 (docs/design-m4.md, sections 9 and 14.3): the defaults for new rooms,
   * or `null` before the first read and after a failed read. They fill the
   * guardrails of the new room. With `null`, the wizard uses the built-in
   * values, and the defaults fill the guardrails when they arrive, until the
   * user changes a guardrail or applies a template.
   */
  roomDefaults?: RoomSettings | null | undefined;
  /**
   * The phone: a create of an earlier wizard still waits (the user left it
   * after the time limit). The wizard says so, and Start asks before it
   * sends one more create (`CREATE_ANOTHER_QUESTION`). The computer can
   * never answer, so Start never stays off for this reason.
   */
  createWaiting?: boolean | undefined;
  /** The phone form: the call of the folder browser (design-phone 15). Tests give a fake. */
  folderApi?: FolderApi | undefined;
};

/** The result of `inspect_repo` for one path. */
type RepoCheck =
  | { state: "checking"; path: string }
  | { state: "done"; path: string; info: RepoInfo; movedFrom: string | null }
  | { state: "failed"; path: string; error: CoreError };

/** The answer of one check of the repository path. `stale`: a newer check replaced it. */
type CheckOutcome = Exclude<PathState, { state: "unchecked" }> | { state: "stale" };

/**
 * The draft after the git state of `target` came. A folder inside a repository
 * becomes the top-level folder (docs/design-m2.md, section 9, "Repository
 * path"). A repository at the path of the template binds the base branch of
 * the template to it. The check changes no other value: the draft keeps the
 * wanted worktrees and the wanted base branch, and `draftInUse` calculates
 * the values that the room gets (docs/design-m2.md, section 10, "Wanted
 * values").
 */
export function withRepoInfo(draft: WizardDraft, target: string, info: RepoInfo): WizardDraft {
  if (!info.isGit) return draft;
  const top = info.toplevel ?? target;
  const base = draft.baseBranch;
  return {
    ...draft,
    repoPath: draft.repoPath.trim() === target ? top : draft.repoPath,
    baseBranch:
      base !== null && !base.bound && base.path === target
        ? { ...base, path: top, bound: true }
        : base,
  };
}

/** What `check` says about the folder at `path`. */
function pathStateOf(check: RepoCheck | null, path: string): PathState {
  if (check === null || check.path !== path || check.state === "checking") {
    return { state: "unchecked" };
  }
  return check.state === "done" ? { state: "done", info: check.info } : { state: "failed" };
}

/** The open dialog of the wizard: the moderator, a new agent, or an agent of the list. */
type DialogState =
  | { kind: "moderator"; value: NewModerator; opened: NewModerator }
  | {
      kind: "agent";
      key: number | null;
      /** `worktree` is the wanted value. The dialog shows the value in use. */
      value: NewAgent;
      /**
       * The default fields that the user changed in this dialog, also when a
       * later change gave back the value at the open (#593). A new default
       * that came while the dialog was open changes no field of the dialog,
       * so it is no choice of the user (phone issue 1.3, review of PR #583).
       * `worktree` is not used: `worktreeChosen` holds it.
       */
      touched: ChosenFields;
      /** The user or a template set the worktree toggle. */
      worktreeChosen: boolean;
      showErrors: boolean;
    };

/** Tells if two moderators have the same provider, model and effort (the start values). */
function sameStartFields(a: NewModerator, b: NewModerator): boolean {
  return (
    a.settings.provider === b.settings.provider &&
    a.settings.model === b.settings.model &&
    a.settings.effort === b.settings.effort
  );
}

export function Wizard(props: WizardProps): JSX.Element {
  const { providers, api } = props;
  const defaults = props.defaults ?? BUILT_IN_DEFAULTS;
  const id = useId();
  const nextKey = useRef(0);
  const newKey = (): number => {
    nextKey.current += 1;
    return nextKey.current;
  };
  const [draft, setDraft] = useState<WizardDraft>(() => ({
    ...emptyDraft(providers, props.defaults),
    ...(props.roomDefaults != null ? { settings: settingsDraft(props.roomDefaults) } : {}),
  }));
  const [repoCheck, setRepoCheck] = useState<RepoCheck | null>(null);
  const repoRequest = useRef(0);
  // Counts each load of a template or a file: the model check of a file
  // import applies only to the draft of that import. (A late answer also
  // finds no agent of its import, because each load gives new keys.)
  const loadRun = useRef(0);
  // The draft of the last render, for the model check of a file import.
  const draftNow = useRef(draft);
  draftNow.current = draft;
  // The check that runs, so that Start waits for it and does not start a second one.
  const running = useRef<{ target: string; promise: Promise<CheckOutcome> } | null>(null);
  const saveButton = useRef<HTMLButtonElement>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const moderatorButton = useRef<HTMLButtonElement>(null);
  // The Edit button of the agent of the open dialog, for the focus at the close.
  const rowButton = useRef<HTMLButtonElement | null>(null);
  // After the first Start or Save as template, the errors follow each change.
  // `template`: the checks of a template, which may have no room name.
  const [checked, setChecked] = useState<false | "room" | "template">(false);
  const [guardrailsOpen, setGuardrailsOpen] = useState(false);
  // `start` and `save`: Start or Save as template waits for the check of the
  // path, then for the core. The form is locked. The ref stops a second
  // click before the next render: two quick clicks send one command.
  const [busy, setBusy] = useState<null | "start" | "save">(null);
  const busyRef = useRef(false);
  const submitting = busy !== null;
  // Design 12 (issue #632): Start is off while the phone has no connection.
  const actionsOff = useActionsOff();
  // The phone: Start and Save as template keep the page for at most 30 s.
  const write = usePageWrite(
    submitting,
    busy === "save" ? WIZARD_SAVE_REASON : WIZARD_START_REASON,
  );
  const [submitError, setSubmitError] = useState<CoreError | null>(null);
  const [templateNote, setTemplateNote] = useState<readonly NotePart[] | null>(null);
  // #665: the import of a template file runs, or failed.
  const [importing, setImporting] = useState(false);
  const [importError, setImportError] = useState<CoreError | null>(null);
  const [saving, setSaving] = useState(false);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  // The changes of the template list in this wizard: a saved template and a
  // deleted template. They win over the props for the life of the wizard,
  // because the controller does not have to read the list again.
  const [savedTemplates, setSavedTemplates] = useState<TemplateSummary[]>([]);
  const [deletedTemplates, setDeletedTemplates] = useState<string[]>([]);
  const summaryRef = useRef<HTMLElement>(null);
  const templatesRef = useRef<HTMLHeadingElement>(null);
  const [focusSummary, setFocusSummary] = useState(0);
  const [focusAdd, setFocusAdd] = useState(0);
  // The key of a new row whose Edit button takes the focus (the list is full).
  const [focusRow, setFocusRow] = useState<number | null>(null);
  const editButtons = useRef(new Map<number, HTMLButtonElement>());
  // The phone form: the step that shows, and the folder browser.
  const phone = platform.form === "phone";
  // #665: only the computer opens a file panel (design-template-files 11).
  const canImport = !phone && platform.canRun(COMMANDS.importTemplateFile);
  const canExport = !phone && platform.canRun(COMMANDS.exportTemplateFile);
  const waiting = phone && props.createWaiting === true;
  const [step, setStep] = useState<PhoneStep>(
    props.initialView === "templates" ? "templates" : "room",
  );
  const stepHeadings = useRef(new Map<PhoneStep, HTMLHeadingElement>());
  const [stepMoved, setStepMoved] = useState(0);
  const nextButton = useRef<HTMLButtonElement>(null);
  const browseButton = useRef<HTMLButtonElement>(null);
  const [browsing, setBrowsing] = useState(false);

  // The providers can arrive after the wizard. Give each agent with no provider a default.
  useEffect(() => {
    setDraft((current) => {
      if (current.agents.every((item) => item.agent.provider !== "")) return current;
      return {
        ...current,
        agents: current.agents.map((item, index) =>
          item.agent.provider === ""
            ? { ...item, agent: { ...item.agent, provider: defaultProvider(providers, index) } }
            : item,
        ),
      };
    });
  }, [providers]);

  // The start values of the moderator (design-m5 14). Until the user or a
  // template sets the moderator, its provider, model and effort follow the
  // providers, the role default of `moderator` and the model list of the
  // provider. `startRun` starts them again after a template with no moderator.
  const [startRun, setStartRun] = useState(0);
  const role = moderatorRole(props.defaults);
  // #665: a provider from a template file keeps its start values.
  const startProvider =
    draft.moderator.providerChosen === true
      ? draft.moderator.value.settings.provider
      : moderatorStartProvider(providers, role);
  const startKey = JSON.stringify([
    startProvider,
    role ?? null,
    providers.find((status) => status.id === startProvider)?.moderatorDefault ?? null,
  ]);
  const moderatorFixed = draft.moderator.fixed;
  const startInput = useRef({ providers, role });
  startInput.current = { providers, role };
  const startRequest = useRef(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `startKey` holds the inputs; the answer reads the latest through a ref.
  useEffect(() => {
    startRequest.current += 1;
    if (moderatorFixed) return;
    const mine = startRequest.current;
    const provider = startProvider;
    const unfixed = (current: WizardDraft) =>
      !current.moderator.fixed && current.moderator.value.settings.provider === provider;
    setDraft((current) =>
      current.moderator.fixed
        ? current
        : withModeratorStart(current, { provider, model: null, effort: null }),
    );
    if (provider === "") return;
    api.listModels(provider, false).then(
      (answer) => apply(answer.models),
      () => apply(null),
    );
    function apply(list: Parameters<typeof moderatorStartValues>[1]): void {
      if (startRequest.current !== mine) return;
      const status = startInput.current.providers.find((item) => item.id === provider);
      const values = moderatorStartValues(status, list, startInput.current.role);
      setDraft((current) =>
        unfixed(current) ? withModeratorStart(current, { provider, ...values }) : current,
      );
    }
  }, [startKey, moderatorFixed, startRun]);

  useEffect(() => {
    if (props.initialView === "templates") {
      templatesRef.current?.focus();
    }
  }, [props.initialView]);

  useEffect(() => {
    if (focusSummary > 0) {
      summaryRef.current?.focus();
    }
  }, [focusSummary]);

  // The phone: after Back or Next, the heading of the new step takes the
  // focus, and the step shows from its top.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `stepMoved` counts each move.
  useEffect(() => {
    if (stepMoved === 0) return;
    const heading = stepHeadings.current.get(step);
    if (heading === undefined) return;
    if (typeof heading.scrollIntoView === "function") heading.scrollIntoView({ block: "start" });
    heading.focus();
  }, [stepMoved]);

  useEffect(() => {
    if (focusAdd > 0) {
      addButton.current?.focus();
    }
  }, [focusAdd]);

  // After the return of the focus of the dialog, which can only find the
  // disabled "Add agent".
  useEffect(() => {
    if (focusRow === null) return;
    editButtons.current.get(focusRow)?.focus();
    setFocusRow(null);
  }, [focusRow]);

  // The git state applies only to the path that it was read for.
  const repoPath = draft.repoPath.trim();
  const pathState = pathStateOf(repoCheck, repoPath);
  const repo = pathState.state === "done" ? pathState.info : null;
  // The state of the path at the press on Start. The press ends the edit of
  // the path field, so its check can end before the click.
  const pressed = useRef<PathState | null>(null);
  // The check at Start took values away: Start waits for a second click.
  const [held, setHeld] = useState(false);
  // #500: the room that waits for the confirmation of the switch.
  const [confirmFullAuto, setConfirmFullAuto] = useState<NewRoom | null>(null);
  // The phone: the room that waits for the answer to `CREATE_ANOTHER_QUESTION`.
  const [askAnother, setAskAnother] = useState<NewRoom | null>(null);
  // The earlier create answered while the question shows: the reason of the
  // question is gone, so it closes, and Start acts as a normal Start.
  useEffect(() => {
    if (!waiting) setAskAnother(null);
  }, [waiting]);
  const startButton = useRef<HTMLButtonElement>(null);
  // #593: the Full auto warning above Start, for Enter in a field.
  const fullAutoWarning = useRef<HTMLElement>(null);

  // The room defaults can arrive after the wizard. They fill the guardrails
  // until the user changes one or applies a template (docs/design-m4.md,
  // section 9).
  const guardrailsChosen = useRef(false);
  const roomDefaults = props.roomDefaults ?? null;
  useEffect(() => {
    if (roomDefaults === null || guardrailsChosen.current) return;
    setDraft((current) => ({ ...current, settings: settingsDraft(roomDefaults) }));
  }, [roomDefaults]);

  // The defaults can arrive after the wizard (the read of the core is slow
  // or failed first). They fill each field that nobody chose.
  const stored = props.defaults;
  useEffect(() => {
    if (stored === undefined) return;
    setDraft((current) => ({
      ...current,
      agents: current.agents.map((item) => withNewDefaults(item, stored)),
    }));
  }, [stored]);
  // Phone issue 1.3: a new default preset while the wizard is open (another
  // screen or window saved it) shows the line, also when the user changed
  // nothing. A field that the user chose (each field of a template agent
  // too) keeps its value; "OK" only closes the line.
  const presetChange = usePresetChange(stored);

  const templates = [
    ...props.templates
      .filter((template) => !deletedTemplates.includes(template.id))
      .map((template) => savedTemplates.find((saved) => saved.id === template.id) ?? template),
    ...savedTemplates.filter(
      (saved) =>
        !deletedTemplates.includes(saved.id) &&
        !props.templates.some((template) => template.id === saved.id),
    ),
  ];

  const inUse = draftInUse(draft, pathState, defaults);
  const result =
    checked === "template"
      ? checkDraft(draftWanted(draft, defaults), providers, pathState, true)
      : checkDraft(inUse, providers, pathState);
  const errors: DraftErrors = checked !== false ? result.errors : { settings: {}, agent: {} };

  function inspect(path: string): Promise<CheckOutcome> {
    const target = path.trim();
    if (target.length === 0) return Promise.resolve({ state: "failed" });
    if (running.current?.target === target) return running.current.promise;
    repoRequest.current += 1;
    const mine = repoRequest.current;
    setHeld(false);
    setRepoCheck({ state: "checking", path: target });
    const promise = api.inspectRepo(target).then(
      (info): CheckOutcome => {
        if (repoRequest.current !== mine) return { state: "stale" };
        running.current = null;
        const top = info.isGit && info.toplevel !== null ? info.toplevel : target;
        setRepoCheck({ state: "done", path: top, info, movedFrom: top !== target ? target : null });
        setDraft((current) => withRepoInfo(current, target, info));
        return { state: "done", info };
      },
      (reason: unknown): CheckOutcome => {
        if (repoRequest.current !== mine) return { state: "stale" };
        running.current = null;
        setRepoCheck({ state: "failed", path: target, error: toCoreError(reason) });
        return { state: "failed" };
      },
    );
    running.current = { target, promise };
    return promise;
  }

  /**
   * The draft and the state of its path for Start and Save as template. When the
   * current path has no check yet, or its check runs, it waits for that check,
   * so that the core never gets a path or a base branch that the wizard did
   * not check. A missing folder gets a new check: the user can make the folder
   * again. `null`: the user changed the path while the check ran.
   */
  async function checkedDraft(): Promise<{ draft: WizardDraft; path: PathState } | null> {
    const target = draft.repoPath.trim();
    const done = pathState.state !== "unchecked" && repo?.missing !== true;
    if (target.length === 0 || !isAbsolutePath(target) || done) {
      return { draft, path: pathState };
    }
    const outcome = await inspect(target);
    switch (outcome.state) {
      case "stale":
        return null;
      case "failed":
        return { draft, path: outcome };
      case "done":
        return { draft: withRepoInfo(draft, target, outcome.info), path: outcome };
    }
  }

  function openAgent(item: AgentDraft | null, button: HTMLButtonElement | null): void {
    rowButton.current = button;
    const value =
      item?.agent ?? emptyAgent(defaultProvider(providers, draft.agents.length), defaults);
    setDialog({
      kind: "agent",
      key: item?.key ?? null,
      value,
      touched: NOTHING_CHOSEN,
      worktreeChosen: item?.chosen.worktree ?? false,
      showErrors: item !== null && checked !== false,
    });
  }

  /** The agent of the dialog with the worktree in use, also when a check ends. */
  function dialogAgent(open: DialogState & { kind: "agent" }): NewAgent {
    const chosen = { ...NOTHING_CHOSEN, worktree: open.worktreeChosen };
    const worktree = worktreeInUse({ key: 0, agent: open.value, chosen }, pathState, defaults);
    return { ...open.value, worktree };
  }

  /**
   * A change in the dialog. Only a change of the toggle changes the wanted
   * worktree. Each change of a default field marks it as touched (#593). The
   * form changes these fields only on an action of the user: the fills of
   * the form change only the model and the effort.
   */
  function changeAgent(open: DialogState & { kind: "agent" }, next: NewAgent): void {
    const toggled = next.worktree !== dialogAgent(open).worktree;
    setDialog({
      ...open,
      value: toggled ? next : { ...next, worktree: open.value.worktree },
      touched: chosenAfter(open.touched, open.value, { ...next, worktree: open.value.worktree }),
      worktreeChosen: open.worktreeChosen || toggled,
    });
  }

  /**
   * Done or Add agent of the agent dialog: the value goes back to the draft.
   * A field that the user changed in the dialog is chosen, also when the
   * user changed it back to the value at the open (#593). Each other field
   * keeps its earlier state; a field that nobody chose takes the current
   * default, also when the default changed while the dialog was open
   * (docs/design-phone.md, section 11.2).
   */
  async function submitAgent(): Promise<void> {
    if (dialog?.kind !== "agent") return;
    const taken = otherNames(draft, dialog.key);
    if (hasErrors(agentErrors(dialogAgent(dialog), providers, repo, taken))) {
      setDialog({ ...dialog, showErrors: true });
      return;
    }
    const { key, value, touched, worktreeChosen } = dialog;
    const chosenOf = (chosen: ChosenFields): ChosenFields => ({
      preset: chosen.preset || touched.preset,
      policy: chosen.policy || touched.policy,
      threshold: chosen.threshold || touched.threshold,
      worktree: worktreeChosen,
    });
    const backToDraft = (item: AgentDraft): AgentDraft => withNewDefaults(item, defaults);
    const addedKey = key === null ? newKey() : null;
    // The eleventh agent disables "Add agent": the focus goes to the Edit
    // button of the new row, not to the disabled button.
    if (addedKey !== null && draft.agents.length + 1 >= MAX_OTHER_AGENTS) {
      setFocusRow(addedKey);
    }
    setDraft((current) => {
      if (addedKey !== null) {
        const added = backToDraft({
          key: addedKey,
          agent: value,
          chosen: chosenOf(NOTHING_CHOSEN),
        });
        return { ...current, agents: [...current.agents, added] };
      }
      return {
        ...current,
        agents: current.agents.map((item) =>
          item.key === key
            ? backToDraft({ ...item, agent: value, chosen: chosenOf(item.chosen) })
            : item,
        ),
      };
    });
    closeDialog();
  }

  /**
   * Done of the moderator dialog (the dialog checked the value). The
   * provider, the model and the effort count as a choice only when they
   * differ from the value at the open of the dialog and from the current
   * draft (start values that came while the dialog was open). With no such
   * change the draft keeps its values and `fixed` stays: a change of only
   * the prompt does not pin the model.
   */
  async function submitModerator(): Promise<void> {
    if (dialog?.kind !== "moderator") return;
    const { value, opened } = dialog;
    setDraft((current) => {
      const now = current.moderator.value;
      const chosen = !sameStartFields(value, opened) && !sameStartFields(value, now);
      const { provider, model, effort } = now.settings;
      return {
        ...current,
        moderator: {
          value: chosen
            ? value
            : { ...value, settings: { ...value.settings, provider, model, effort } },
          fixed: current.moderator.fixed || chosen,
          ...(current.moderator.providerChosen === true ? { providerChosen: true as const } : {}),
        },
      };
    });
    closeDialog();
  }

  function closeDialog(): void {
    setDialog(null);
  }

  function removeAgent(key: number): void {
    setDraft((current) => ({
      ...current,
      agents: current.agents.filter((item) => item.key !== key),
    }));
    // The row and its buttons go: the focus goes to Add agent, after the
    // render that enables it again.
    setFocusAdd((count) => count + 1);
  }

  /** Shows each error: opens the guardrails with an error, and moves the focus to the list. */
  function showErrors(found: DraftErrors, mode: "room" | "template"): void {
    setChecked(mode);
    if (Object.keys(found.settings).length > 0) setGuardrailsOpen(true);
    setFocusSummary((count) => count + 1);
    // The phone: the step of the first error shows under the list.
    const errorStep = phone ? firstErrorStep(found) : null;
    if (errorStep !== null) setStep(errorStep);
  }

  /** The phone: shows a step and moves the focus to its heading. */
  function goToStep(next: PhoneStep): void {
    setStep(next);
    setStepMoved((count) => count + 1);
  }

  /** The phone: a field that takes the focus scrolls into view after the keyboard opened. */
  function focusIn(event: FocusEvent<HTMLFormElement>): void {
    if (!phone) return;
    const target = event.target;
    if (
      !(
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement
      )
    ) {
      return;
    }
    setTimeout(() => {
      if (document.activeElement === target && typeof target.scrollIntoView === "function") {
        target.scrollIntoView({ block: "center" });
      }
    }, KEYBOARD_DELAY_MS);
  }

  async function applyTemplate(templateId: string): Promise<void> {
    const template = await api.getTemplate(templateId);
    loadRun.current += 1;
    const spec = template.spec;
    guardrailsChosen.current = true;
    const agents = spec.agents.map((agent) => ({
      key: newKey(),
      agent: templateAgent(agent, defaults),
      chosen: ALL_CHOSEN,
    }));
    // M5: the moderator of the template. A template of an earlier version
    // with no moderator gets the start values (design-m5 13.3).
    const moderator: ModeratorDraft =
      spec.moderator !== null
        ? { value: spec.moderator, fixed: true }
        : startModerator(
            providers,
            props.defaults,
            agents.map((item) => item.agent.name),
          );
    setDraft({
      name: spec.name,
      brief: spec.brief,
      repoPath: spec.repoPath,
      baseBranch:
        spec.baseBranch === null
          ? null
          : { name: spec.baseBranch, path: spec.repoPath.trim(), bound: false },
      settings: settingsDraft(spec.settings),
      agents,
      moderator,
      // #500: a template holds the switch. Start asks the confirmation.
      fullAuto: spec.fullAuto,
    });
    setStartRun((count) => count + 1);
    setChecked(false);
    setSubmitError(null);
    setTemplateNote([
      `The form has the values of the template "${template.name}". Change them as you need.`,
    ]);
    setRepoCheck(null);
    inspect(spec.repoPath);
    if (phone) goToStep("room");
  }

  async function deleteTemplate(templateId: string): Promise<void> {
    await api.deleteTemplate(templateId);
    setDeletedTemplates((current) => [...current, templateId]);
  }

  /**
   * #665 (docs/design-template-files.md, sections 5, 7.1 and 11): the core
   * opens the open panel and checks the file. The form gets the fields of the
   * file and, for each other field, the value of a new room. Nothing starts,
   * and nothing opens the repository path of the file (no folder check, no
   * git, no trust read) before an action of the user: Check, Start, Save as
   * template, or leaving the path field.
   */
  async function importFile(): Promise<void> {
    setImporting(true);
    setImportError(null);
    try {
      const file = await api.importTemplateFile();
      if (file === null) return;
      const result = fileDraft(file, providers, props.defaults, props.roomDefaults, newKey);
      guardrailsChosen.current = result.guardrailsChosen;
      setDraft(result.draft);
      // The model check can answer before the next render.
      draftNow.current = result.draft;
      setStartRun((count) => count + 1);
      setChecked(false);
      setSubmitError(null);
      setTemplateNote(result.note);
      repoRequest.current += 1;
      running.current = null;
      setRepoCheck(null);
      loadRun.current += 1;
      checkRoleModels(result.roleFills, loadRun.current);
    } catch (reason: unknown) {
      setImportError(toCoreError(reason));
    } finally {
      setImporting(false);
    }
  }

  /**
   * The model and the effort of a role default of an imported agent, checked
   * against the model list of its provider, as the agent form checks them
   * (docs/design-template-files.md, section 5). A later load drops the answer.
   */
  function checkRoleModels(fills: readonly RoleModelFill[], run: number): void {
    for (const provider of new Set(fills.map((fill) => fill.provider))) {
      api.listModels(provider, false).then(
        (answer) => apply(provider, answer.models),
        () => apply(provider, null),
      );
    }
    function apply(provider: string, list: Parameters<typeof withRoleModels>[3]): void {
      if (loadRun.current !== run) return;
      // The note names only the agents that the check changed in the draft.
      const base = draftNow.current;
      const result = withRoleModels(base, fills, provider, list);
      if (result.draft === base) return;
      draftNow.current = result.draft;
      setDraft((current) =>
        current === base ? result.draft : withRoleModels(current, fills, provider, list).draft,
      );
      const note = roleModelNote(result.dropped, list);
      if (note.length > 0) {
        setTemplateNote((current) => [...(current ?? []), ...note]);
      }
    }
  }

  async function saveTemplate(name: string, replace: boolean): Promise<void> {
    const found = checkDraft(draftWanted(draft, defaults), providers, pathState, true);
    if (found.spec === null) {
      throw new Error("The form has errors.");
    }
    const summary = await api.saveTemplate(name, found.spec, replace);
    setSavedTemplates((current) => [
      ...current.filter((saved) => saved.id !== summary.id),
      summary,
    ]);
    // A replace keeps the name and can give a new ID: drop the old row.
    const key = templateNameKey(summary.name);
    setDeletedTemplates((current) => [
      ...current,
      ...templates
        .filter((template) => template.id !== summary.id && templateNameKey(template.name) === key)
        .map((template) => template.id),
    ]);
  }

  async function openSave(): Promise<void> {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy("save");
    const prepared = await checkedDraft();
    busyRef.current = false;
    setBusy(null);
    if (prepared === null) return;
    const wanted = draftWanted(prepared.draft, defaults);
    const found = checkDraft(wanted, providers, prepared.path, true);
    if (found.spec === null) {
      showErrors(found.errors, "template");
      return;
    }
    setSaving(true);
  }

  function closeSave(): void {
    setSaving(false);
  }

  // When the dialog closes, the focus goes back to Save as template. The
  // button is enabled again only after the render, so this is an effect.
  const wasSaving = useRef(false);
  useEffect(() => {
    if (wasSaving.current && !saving) {
      saveButton.current?.focus();
    }
    wasSaving.current = saving;
  }, [saving]);

  /**
   * #593: Enter in a field submits the form (implicit submission). While the
   * Full auto warning shows, it can be out of view. Then Enter does not start
   * the room: it moves the view and the focus to the warning, and the user
   * starts the room with Start. With no warning, Enter works as before.
   */
  function keyDown(event: KeyboardEvent<HTMLFormElement>): void {
    if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
    const target = event.target;
    // Only an `input`: Enter on a button runs the button (Start starts the
    // room), and Enter in a text area makes a new line. The form has no
    // `input` of the type `submit` or `button`.
    if (!(target instanceof HTMLInputElement)) return;
    // The phone: a step that is not the last has no Start. Enter moves the
    // focus to Next, and only Next moves on.
    if (phone && step !== "guardrails") {
      event.preventDefault();
      nextButton.current?.focus();
      return;
    }
    const warning = fullAutoWarning.current;
    if (warning === null) return;
    event.preventDefault();
    if (typeof warning.scrollIntoView === "function") {
      warning.scrollIntoView({ block: "center" });
    }
    warning.focus();
  }

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (busyRef.current || actionsOff.off) return;
    busyRef.current = true;
    setSubmitError(null);
    setHeld(false);
    setBusy("start");
    // The values that the form showed when the user pressed Start.
    const before = draftInUse(draft, pressed.current ?? pathState, defaults);
    pressed.current = null;
    const done = () => {
      busyRef.current = false;
      setBusy(null);
    };
    const prepared = await checkedDraft();
    if (prepared === null) {
      done();
      return;
    }
    const after = draftInUse(prepared.draft, prepared.path, defaults);
    const found = checkDraft(after, providers, prepared.path);
    if (found.spec === null || found.spec.moderator === null) {
      done();
      showErrors(found.errors, "room");
      return;
    }
    // The room must not get less than the form showed at the press on Start.
    if (losesValues(before, after)) {
      done();
      setHeld(true);
      return;
    }
    setChecked("room");
    // The policy of each role comes from the defaults (section 12), and the
    // core gets it explicitly, also for the moderator (review of PR #413).
    const spec: NewRoom = {
      ...found.spec,
      agents: found.spec.agents.map((agent) => withPolicy(agent, defaults)),
      moderator: moderatorForCreate(found.spec.moderator, defaults),
    };
    if (spec.fullAuto) {
      // #500: the one confirmation of the switch, also for a template with
      // the switch on (the warning comes at the create, not at the save).
      done();
      setConfirmFullAuto(spec);
      return;
    }
    await create(spec, done);
  }

  async function create(spec: NewRoom, done: () => void, anyway = false): Promise<void> {
    if (waiting && !anyway) {
      // An earlier create waits: ask first. Nothing is sent until "yes".
      done();
      setAskAnother(spec);
      return;
    }
    try {
      await props.onCreate(spec);
      // The app shows the room. The wizard goes away.
    } catch (reason: unknown) {
      setSubmitError(toCoreError(reason));
      done();
    }
  }

  /** The "yes" of `CREATE_ANOTHER_QUESTION`: the create goes. */
  function createAnyway(spec: NewRoom): void {
    if (busyRef.current || actionsOff.off) return;
    busyRef.current = true;
    setAskAnother(null);
    setBusy("start");
    void create(
      spec,
      () => {
        busyRef.current = false;
        setBusy(null);
      },
      true,
    );
  }

  function confirmCreate(spec: NewRoom): void {
    if (busyRef.current || actionsOff.off) return;
    busyRef.current = true;
    setBusy("start");
    void create(spec, () => {
      busyRef.current = false;
      setBusy(null);
      setConfirmFullAuto(null);
    });
  }

  const list = checked !== false ? errorList(draft, errors) : [];
  const note = baseNote(draft, pathState);
  const fullAuto = draft.agents.filter((item) => item.agent.permissionPreset === "full_auto");
  const full = draft.agents.length >= MAX_OTHER_AGENTS;
  // The phone form shows one step; the desktop each one.
  const stepIndex = PHONE_STEPS.indexOf(step);
  const lastStep = !phone || step === "guardrails";
  const hiddenStep = (name: PhoneStep): boolean => phone && step !== name;
  const stepRef =
    (name: PhoneStep) =>
    (element: HTMLHeadingElement | null): void => {
      if (element === null) stepHeadings.current.delete(name);
      else stepHeadings.current.set(name, element);
    };
  const stepFocus = phone ? -1 : undefined;
  const guardrailFields = (
    <>
      <p className="hint">
        {roomDefaults !== null
          ? "The values come from Settings, Defaults for new rooms."
          : "The app has not read the defaults for new rooms, so these are the built-in values."}{" "}
        Change them for this room here, or later in the room settings.
      </p>
      <div className="wizard-grid">
        {ROOM_SETTING_FIELDS.map((field) => (
          <GuardrailField
            key={field.key}
            field={field}
            fieldId={`${id}-setting-${field.key}`}
            className="wizard-field"
            draft={draft.settings}
            error={errors.settings[field.key]}
            onChange={(next) => {
              guardrailsChosen.current = true;
              setDraft((current) => ({ ...current, settings: next(current.settings) }));
            }}
          />
        ))}
      </div>
    </>
  );

  return (
    <div className={phone ? "wizard wizard-phone" : "wizard"}>
      <form
        noValidate
        aria-labelledby={phone ? undefined : `${id}-title`}
        aria-label={phone ? "New room" : undefined}
        onSubmit={submit}
        onKeyDown={keyDown}
        onFocus={focusIn}
      >
        {/* The phone: the page bar of the shell has the heading "New room". */}
        {!phone && <h1 id={`${id}-title`}>New room</h1>}
        {phone && (
          <p className="wizard-step-count">
            {/* The steps of the form have the numbers of their headings; the
                templates come before them, with no number. */}
            {step === "templates"
              ? PHONE_STEP_NAMES.templates
              : `Step ${stepIndex} of ${PHONE_STEPS.length - 1}: ${PHONE_STEP_NAMES[step]}`}
          </p>
        )}
        {waiting && (
          <p className="wizard-warning" role="status">
            {CREATE_WAITING_TEXT}
          </p>
        )}

        {list.length > 0 && (
          <section
            className="wizard-error-summary"
            ref={summaryRef}
            tabIndex={-1}
            aria-labelledby={`${id}-errors-title`}
          >
            <p id={`${id}-errors-title`}>Correct these fields:</p>
            <ul>
              {list.map((text) => (
                <li key={text}>{text}</li>
              ))}
            </ul>
          </section>
        )}

        <fieldset className="wizard-body" disabled={submitting}>
          <section
            className="wizard-card"
            aria-labelledby={`${id}-templates-title`}
            hidden={hiddenStep("templates")}
          >
            <h2
              id={`${id}-templates-title`}
              ref={(element) => {
                templatesRef.current = element;
                stepRef("templates")(element);
              }}
              tabIndex={-1}
            >
              Start from a template
            </h2>
            {canImport && (
              <div className="wizard-import">
                <button type="button" disabled={importing} onClick={() => void importFile()}>
                  {importing ? "Reading the file…" : "Import template…"}
                </button>
                <span className="hint">A template file in JSON, TOML or YAML.</span>
                {importError !== null && (
                  <p className="field-error" role="alert">
                    The file was not imported: {errorText(importError)}
                  </p>
                )}
              </div>
            )}
            <TemplateList
              templates={templates}
              onUse={applyTemplate}
              onDelete={deleteTemplate}
              onExport={canExport ? api.exportTemplateFile : undefined}
            />
            {templateNote !== null && (
              <p className="hint" role="status">
                {templateNote.map((part, index) =>
                  typeof part === "string" ? (
                    part
                  ) : (
                    // biome-ignore lint/suspicious/noArrayIndexKey: the parts of one note do not move.
                    <bdi key={index} className="templates-untrusted" dir="ltr">
                      {part.untrusted}
                    </bdi>
                  ),
                )}
              </p>
            )}
          </section>

          <section
            className="wizard-card"
            aria-labelledby={`${id}-room-title`}
            hidden={hiddenStep("room")}
          >
            <h2 id={`${id}-room-title`} ref={stepRef("room")} tabIndex={stepFocus}>
              {phone ? "Room" : "1. Room"}
            </h2>
            <div className="wizard-field">
              <label htmlFor={`${id}-room-name`}>Room name</label>
              <input
                id={`${id}-room-name`}
                type="text"
                autoComplete="off"
                value={draft.name}
                aria-invalid={errors.name !== undefined}
                aria-describedby={errors.name !== undefined ? `${id}-room-name-error` : undefined}
                onChange={(event) => {
                  const value = event.target.value;
                  setDraft((current) => ({ ...current, name: value }));
                }}
              />
              {errors.name !== undefined && (
                <p className="field-error" id={`${id}-room-name-error`}>
                  {errors.name}
                </p>
              )}
            </div>
            <div className="wizard-field">
              <label htmlFor={`${id}-brief`}>Brief</label>
              <textarea
                id={`${id}-brief`}
                rows={3}
                value={draft.brief}
                aria-describedby={`${id}-brief-hint`}
                onChange={(event) => {
                  const value = event.target.value;
                  setDraft((current) => ({ ...current, brief: value }));
                }}
              />
              <p className="hint" id={`${id}-brief-hint`}>
                Each agent gets the brief at the start of its session.
              </p>
            </div>
            <div className="wizard-field">
              <label htmlFor={`${id}-repo-path`}>Repository path</label>
              <div className="wizard-row">
                <input
                  id={`${id}-repo-path`}
                  type="text"
                  autoComplete="off"
                  spellCheck={false}
                  placeholder="/path/to/repository"
                  value={draft.repoPath}
                  aria-invalid={errors.repoPath !== undefined}
                  aria-describedby={[
                    `${id}-repo-path-hint`,
                    `${id}-repo-state`,
                    errors.repoPath !== undefined ? `${id}-repo-path-error` : "",
                  ]
                    .filter((value) => value.length > 0)
                    .join(" ")}
                  onChange={(event) => {
                    const value = event.target.value;
                    setHeld(false);
                    setDraft((current) => ({ ...current, repoPath: value }));
                  }}
                  onBlur={() => {
                    if (repoPath.length > 0 && repoCheck?.path !== repoPath) void inspect(repoPath);
                  }}
                />
                <button
                  type="button"
                  disabled={repoPath.length === 0 || repoCheck?.state === "checking"}
                  onClick={() => void inspect(repoPath)}
                >
                  Check
                </button>
              </div>
              {phone && (
                <button
                  type="button"
                  className="wizard-browse"
                  ref={browseButton}
                  aria-haspopup="dialog"
                  onClick={() => setBrowsing(true)}
                >
                  Choose a folder
                </button>
              )}
              <p className="hint" id={`${id}-repo-path-hint`}>
                An absolute path. An agent with no worktree works in this folder.
              </p>
              {errors.repoPath !== undefined && (
                <p className="field-error" id={`${id}-repo-path-error`}>
                  {errors.repoPath}
                </p>
              )}
              <div id={`${id}-repo-state`} aria-live="polite">
                <RepoState check={repoCheck} repoPath={repoPath} />
                {note !== null && <p className="hint wizard-untrusted">{note}</p>}
              </div>
            </div>
            {/* Issue #370: after a check, the trust of the settings of the
                repository (docs/design-m4.md, section 20.6). */}
            {repoCheck?.state === "done" && repo !== null && !repo.missing && (
              <div className="wizard-field">
                <RepoTrustPanel path={repoCheck.path} api={api} existing={false} />
              </div>
            )}
            {repo?.isGit === true && (
              <div className="wizard-field">
                <label htmlFor={`${id}-base-branch`}>Base branch</label>
                <select
                  id={`${id}-base-branch`}
                  value={baseInUse(draft, pathState)?.name ?? ""}
                  aria-describedby={`${id}-base-branch-hint`}
                  onChange={(event) => {
                    const value = event.target.value;
                    setDraft((current) => ({
                      ...current,
                      baseBranch:
                        value === ""
                          ? null
                          : { name: value, path: current.repoPath.trim(), bound: true },
                    }));
                  }}
                >
                  <option value="">
                    The current commit ({repo.branch === null ? "detached HEAD" : repo.branch})
                  </option>
                  {repo.branches.map((branch) => (
                    <option key={branch} value={branch}>
                      {branch}
                    </option>
                  ))}
                </select>
                <p className="hint" id={`${id}-base-branch-hint`}>
                  Each worktree starts from this branch.
                </p>
              </div>
            )}
          </section>

          <section
            className="wizard-card"
            aria-labelledby={`${id}-moderator-title`}
            hidden={hiddenStep("moderator")}
          >
            <h2 id={`${id}-moderator-title`} ref={stepRef("moderator")} tabIndex={stepFocus}>
              {phone ? "Moderator" : "2. Moderator"}
            </h2>
            <p className="hint">{MODERATOR_STEP_HINT}</p>
            <ul className="wizard-rows">
              <ModeratorRow
                moderator={draft.moderator.value}
                providers={providers}
                errors={errors.moderator}
                buttonRef={moderatorButton}
                onEdit={() =>
                  setDialog({
                    kind: "moderator",
                    value: draft.moderator.value,
                    opened: draft.moderator.value,
                  })
                }
              />
            </ul>
          </section>

          <section
            className="wizard-card"
            aria-labelledby={`${id}-agents-title`}
            hidden={hiddenStep("agents")}
          >
            <h2 id={`${id}-agents-title`} ref={stepRef("agents")} tabIndex={stepFocus}>
              {phone ? "Agents" : "3. Agents"}
            </h2>
            <p className="hint">{AGENT_STEP_HINT}</p>
            {presetChange.changed && <ChangedLine button={CLOSE_LINE} onUse={presetChange.seen} />}
            {stored === undefined && (
              <p className="wizard-warning" role="note">
                The app has not read the saved defaults for new agents. The agents start with Edit
                in worktree. They take the saved defaults when the app reads them.
              </p>
            )}
            {draft.agents.length === 0 && errors.agents === undefined && (
              <p className="muted">{NO_AGENTS_TEXT}</p>
            )}
            {draft.agents.length > 0 && (
              <ol className="wizard-rows">
                {inUse.agents.map((item, index) => (
                  <AgentRow
                    key={item.key}
                    agent={item.agent}
                    noWorktree={
                      item.chosen.worktree &&
                      draft.agents[index]?.agent.worktree === true &&
                      !item.agent.worktree
                    }
                    index={index}
                    roomFullAuto={draft.fullAuto}
                    providers={providers}
                    hasError={errors.agent[item.key] !== undefined}
                    editRef={(button) => {
                      if (button === null) editButtons.current.delete(item.key);
                      else editButtons.current.set(item.key, button);
                    }}
                    onEdit={(button) => openAgent(draft.agents[index] ?? null, button)}
                    onRemove={() => removeAgent(item.key)}
                  />
                ))}
              </ol>
            )}
            <button
              type="button"
              ref={addButton}
              disabled={full}
              aria-describedby={describedBy(
                full && `${id}-agents-full`,
                errors.agents !== undefined && `${id}-agents-error`,
              )}
              onClick={() => openAgent(null, addButton.current)}
            >
              Add agent
            </button>
            {full && (
              <p className="hint" id={`${id}-agents-full`}>
                {AGENT_LIMIT_TEXT}
              </p>
            )}
            {errors.agents !== undefined && (
              <p className="field-error" id={`${id}-agents-error`}>
                {errors.agents}
              </p>
            )}
            {errors.prompts !== undefined && <p className="field-error">{errors.prompts}</p>}
            {/* #500: Start asks the one confirmation (docs/design-m3.md, section 19.7). */}
            <div className="full-auto-switch wizard-room-full-auto">
              <label className="full-auto-switch-label">
                <input
                  type="checkbox"
                  checked={draft.fullAuto}
                  aria-describedby={`${id}-full-auto-help`}
                  onChange={(event) => {
                    const on = event.target.checked;
                    setDraft((current) => ({ ...current, fullAuto: on }));
                  }}
                />
                {FULL_AUTO_SWITCH_LABEL}
              </label>
              <p className="hint" id={`${id}-full-auto-help`}>
                {FULL_AUTO_SWITCH_HELP} {WIZARD_CONFIRM_NOTE}
              </p>
            </div>
          </section>

          <section
            className="wizard-card"
            aria-labelledby={`${id}-guardrails-title`}
            hidden={hiddenStep("guardrails")}
          >
            <h2 id={`${id}-guardrails-title`} ref={stepRef("guardrails")} tabIndex={stepFocus}>
              {phone ? "Guardrails" : "4. Guardrails"}
            </h2>
            {phone ? (
              // The phone: the step is the guardrails, so the fields show open.
              guardrailFields
            ) : (
              <details
                open={guardrailsOpen}
                onToggle={(event) => setGuardrailsOpen(event.currentTarget.open)}
              >
                <summary>Change the guardrails</summary>
                {guardrailFields}
              </details>
            )}
          </section>
        </fieldset>

        {phone && (
          <div className="wizard-step-nav">
            {stepIndex > 0 && (
              <button
                type="button"
                disabled={submitting}
                aria-label={`Back to ${PHONE_STEP_NAMES[PHONE_STEPS[stepIndex - 1] ?? "room"]}`}
                onClick={() => goToStep(PHONE_STEPS[stepIndex - 1] ?? "room")}
              >
                Back
              </button>
            )}
            {!lastStep && (
              <button
                type="button"
                className="primary"
                ref={nextButton}
                disabled={submitting}
                aria-label={`Next: ${PHONE_STEP_NAMES[PHONE_STEPS[stepIndex + 1] ?? "guardrails"]}`}
                onClick={() => goToStep(PHONE_STEPS[stepIndex + 1] ?? "guardrails")}
              >
                Next
              </button>
            )}
          </div>
        )}

        {lastStep && (fullAuto.length > 0 || draft.fullAuto) && (
          <aside
            ref={fullAutoWarning}
            tabIndex={-1}
            className="wizard-warning wizard-full-auto"
            aria-label="Full auto warning"
            aria-describedby={`${id}-full-auto-summary ${id}-full-auto-text`}
          >
            <p id={`${id}-full-auto-summary`}>
              <PresetWarningBadge warning={draft.fullAuto ? "room" : "full_auto"} />{" "}
              <strong>
                {draft.fullAuto
                  ? "Full auto for every agent is on: each agent runs on Full auto, also an agent that you add later. The moderator stays on Ask."
                  : fullAuto.length === draft.agents.length
                    ? "Each agent runs on Full auto."
                    : `${fullAuto.length} of ${draft.agents.length} agents run on Full auto.`}
              </strong>
            </p>
            <p id={`${id}-full-auto-text`}>{FULL_AUTO_WARNING}</p>
          </aside>
        )}

        {lastStep && (
          <div className="wizard-actions">
            {write.late && (
              <p className="wizard-warning" role="status">
                {PAGE_WRITE_LATE_TEXT}
              </p>
            )}
            {held && (
              <div className="wizard-warning" role="alert">
                {START_HELD_TEXT}
              </div>
            )}
            {submitError !== null && (
              <div className="wizard-submit-error" role="alert">
                {submitError.kind === "invalid"
                  ? "The core refused the room: "
                  : "The room was not created: "}
                {errorText(submitError)}
              </div>
            )}
            <div className="wizard-buttons">
              {/* The phone: Back of the page bar cancels. */}
              {!phone && (
                <button type="button" onClick={props.onCancel} disabled={submitting}>
                  Cancel
                </button>
              )}
              <button
                type="button"
                ref={saveButton}
                onClick={() => void openSave()}
                disabled={submitting || saving}
              >
                {busy === "save" ? "Checking the folder…" : "Save as template"}
              </button>
              <button
                ref={startButton}
                type="submit"
                className="primary"
                disabled={submitting || actionsOff.off}
                aria-describedby={actionsOff.noteId}
                onPointerDown={() => {
                  pressed.current = pathState;
                }}
              >
                {busy === "start" ? "Starting…" : "Start"}
              </button>
            </div>
            <ActionsOffNote state={actionsOff} />
          </div>
        )}
      </form>
      {browsing && (
        <FolderBrowser
          api={props.folderApi ?? folderApi}
          start={isAbsolutePath(repoPath) ? repoPath : null}
          returnFocus={[browseButton]}
          onClose={() => setBrowsing(false)}
          onChoose={(path) => {
            setBrowsing(false);
            setHeld(false);
            setDraft((current) => ({ ...current, repoPath: path }));
            void inspect(path);
          }}
        />
      )}
      {confirmFullAuto !== null && (
        <FullAutoConfirm
          agentNames={confirmFullAuto.agents.map((agent) => agent.name)}
          busy={busy === "start" && write.holding}
          late={busy === "start" && write.late}
          off={actionsOff}
          returnFocus={startButton}
          onConfirm={() => confirmCreate(confirmFullAuto)}
          onCancel={() => setConfirmFullAuto(null)}
        />
      )}
      {askAnother !== null && (
        <AnotherRoomQuestion
          off={actionsOff}
          returnFocus={startButton}
          onYes={() => createAnyway(askAnother)}
          onNo={() => setAskAnother(null)}
        />
      )}
      {saving && (
        <SaveTemplateDialog
          initialName={draft.name.trim()}
          existingNames={templates.map((template) => template.name)}
          onSave={saveTemplate}
          onClose={closeSave}
        />
      )}
      {dialog?.kind === "moderator" && (
        <AgentDialog
          kind="moderator"
          mode="new"
          title="Edit moderator"
          value={dialog.value}
          providers={providers}
          defaults={defaults}
          listModels={api.listModels}
          roomPromptBytes={promptBytes(draft, "moderator")}
          takenNames={agentNames(draft)}
          // The role default shows its status line only while the moderator
          // has its start values; then the fill changes nothing.
          // One rule with the row (design-m5 14): while the moderator has its
          // start values, the dialog applies the same chain when the model
          // list comes, with the role default as step 1.
          fillOnOpen={role}
          startValues={
            draft.moderator.fixed || draft.moderator.providerChosen === true ? "change" : "open"
          }
          onChange={(value) => setDialog({ ...dialog, value })}
          onSubmit={submitModerator}
          onClose={closeDialog}
          returnFocus={[moderatorButton]}
        />
      )}
      {dialog?.kind === "agent" && (
        <AgentDialog
          kind="agent"
          mode="new"
          title={
            dialog.key === null
              ? "Add agent"
              : `Edit ${dialog.value.name.trim().length > 0 ? dialog.value.name.trim() : "agent"}`
          }
          submitLabel={dialog.key === null ? "Add agent" : "Done"}
          roomPromptBytes={promptBytes(draft, dialog.key)}
          submitBlocked={
            dialog.showErrors &&
            hasErrors(
              agentErrors(dialogAgent(dialog), providers, repo, otherNames(draft, dialog.key)),
            )
          }
          onSubmit={submitAgent}
          onClose={closeDialog}
          returnFocus={[rowButton, addButton]}
          form={{
            value: dialogAgent(dialog),
            providers,
            repo,
            roomHasModerator: true,
            // #500: the note of the room switch, as in Add agent.
            roomFullAuto: draft.fullAuto,
            listModels: api.listModels,
            onChange: (value) => changeAgent(dialog, value),
            takenNames: otherNames(draft, dialog.key),
            showErrors: dialog.showErrors,
            defaults,
            mode: "new",
          }}
        >
          <DialogChangedLine defaults={stored} />
        </AgentDialog>
      )}
    </div>
  );
}

/**
 * #593: the line of a new default preset in the agent dialog of the wizard.
 * The dialog keeps the values of its open, so the line tells that a field
 * that the user does not change takes the new default at Done. It mounts with
 * the dialog: the default at the open is no change. "OK" only closes the line.
 */
function DialogChangedLine(props: { defaults: AgentDefaults | undefined }): JSX.Element | null {
  const change = usePresetChange(props.defaults);
  return change.changed ? <ChangedLine button={CLOSE_LINE} onUse={change.seen} /> : null;
}

/** The draft with the start values of the moderator in its provider, model and effort. */
function withModeratorStart(
  draft: WizardDraft,
  values: Pick<NewModerator["settings"], "provider" | "model" | "effort">,
): WizardDraft {
  const { settings } = draft.moderator.value;
  if (
    settings.provider === values.provider &&
    settings.model === values.model &&
    settings.effort === values.effort
  ) {
    return draft;
  }
  return {
    ...draft,
    moderator: {
      ...draft.moderator,
      value: { ...draft.moderator.value, settings: { ...settings, ...values } },
    },
  };
}

/**
 * The provider part of a summary row: the display name, or one error line
 * that says what to do ("Choose a provider." with no known provider, the
 * text of the form for a provider that is not usable).
 */
function ProviderFact(props: { provider: string; providers: ProviderStatus[] }): JSX.Element {
  const status = props.providers.find((item) => item.id === props.provider);
  if (status === undefined) return <span className="field-error">Choose a provider.</span>;
  const error = providerError(props.provider, props.providers);
  return error === null ? (
    <bdi>{status.displayName}</bdi>
  ) : (
    <span className="field-error">{error}</span>
  );
}

/** The summary row of the moderator (design-m5 15.1). It is never empty. */
function ModeratorRow(props: {
  moderator: NewModerator;
  providers: ProviderStatus[];
  errors: DraftErrors["moderator"];
  buttonRef: RefObject<HTMLButtonElement | null>;
  onEdit: () => void;
}): JSX.Element {
  const id = useId();
  const { settings } = props.moderator;
  const hasError = props.errors !== undefined;
  return (
    <li className="wizard-summary-row" aria-labelledby={`${id}-name`}>
      <div className="wizard-summary-main">
        <p className="wizard-summary-title">
          <span id={`${id}-name`} className="wizard-summary-name wizard-untrusted">
            {props.moderator.name.length > 0 ? props.moderator.name : "(no name)"}
          </span>
          {hasError && (
            <span className="field-error" id={`${id}-errors`}>
              {" "}
              Has errors
            </span>
          )}
        </p>
        <p className="wizard-summary-facts muted">
          <ProviderFact provider={settings.provider} providers={props.providers} />
          {" · "}
          <span className="wizard-untrusted">{rowModel(settings.model)}</span>
          {" · "}
          {effortLabel(settings.effort)}
        </p>
        {/* The provider error shows in the facts above: one line, not two. */}
        {props.errors?.name !== undefined && <p className="field-error">{props.errors.name}</p>}
      </div>
      <div className="wizard-summary-actions">
        <button
          type="button"
          ref={props.buttonRef}
          aria-label="Edit moderator"
          aria-describedby={hasError ? `${id}-errors` : undefined}
          onClick={props.onEdit}
        >
          Edit
        </button>
      </div>
    </li>
  );
}

/** The summary row of an agent (design-m5 15.1). */
function AgentRow(props: {
  agent: NewAgent;
  /** The agent wants a worktree, and the folder has no repository. */
  noWorktree: boolean;
  index: number;
  /** #500: the room switch "Full auto for every agent" is on. */
  roomFullAuto: boolean;
  providers: ProviderStatus[];
  hasError: boolean;
  editRef: (button: HTMLButtonElement | null) => void;
  onEdit: (button: HTMLButtonElement | null) => void;
  onRemove: () => void;
}): JSX.Element {
  const { agent } = props;
  const id = useId();
  const edit = useRef<HTMLButtonElement | null>(null);
  const name = agent.name.trim();
  const label = name.length > 0 ? name : `agent ${props.index + 1}`;
  const role = agent.role.trim();
  return (
    <li className="wizard-summary-row" aria-labelledby={`${id}-name`}>
      <div className="wizard-summary-main">
        <p className="wizard-summary-title">
          <span id={`${id}-name`} className="wizard-summary-name wizard-untrusted">
            {name.length > 0 ? name : "(no name)"}
          </span>
          {(props.roomFullAuto || agent.permissionPreset === "full_auto") && (
            <>
              {" "}
              <PresetWarningBadge warning="full_auto" />
            </>
          )}
          {agent.worktree && <span className="wizard-summary-mark">Own worktree</span>}
          {props.noWorktree && <span className="wizard-summary-mark">{NO_WORKTREE_TEXT}</span>}
          {props.hasError && (
            <span className="field-error" id={`${id}-errors`}>
              {" "}
              Has errors
            </span>
          )}
        </p>
        <p className="wizard-summary-facts muted">
          {role.length > 0 && (
            <>
              <span className="wizard-untrusted">{role}</span>
              {" · "}
            </>
          )}
          <ProviderFact provider={agent.provider} providers={props.providers} />
          {" · "}
          <span className="wizard-untrusted">{rowModel(agent.model)}</span>
          {" · "}
          {effortLabel(agent.effort)}
        </p>
      </div>
      <div className="wizard-summary-actions">
        <button
          type="button"
          ref={(button) => {
            edit.current = button;
            props.editRef(button);
          }}
          aria-label={`Edit ${label}`}
          aria-describedby={props.hasError ? `${id}-errors` : undefined}
          onClick={() => props.onEdit(edit.current)}
        >
          Edit
        </button>
        <button type="button" aria-label={`Remove ${label}`} onClick={props.onRemove}>
          Remove
        </button>
      </div>
    </li>
  );
}

function describedBy(...ids: (string | false)[]): string | undefined {
  const list = ids.filter((item): item is string => item !== false);
  return list.length > 0 ? list.join(" ") : undefined;
}

function RepoState(props: { check: RepoCheck | null; repoPath: string }): JSX.Element | null {
  const { check } = props;
  if (check === null || check.path !== props.repoPath) {
    if (check?.state === "checking") {
      return <p className="hint">Checking the folder…</p>;
    }
    return null;
  }
  switch (check.state) {
    case "checking":
      return <p className="hint">Checking the folder…</p>;
    case "failed":
      return (
        <p className="field-error">The folder could not be checked: {errorText(check.error)}</p>
      );
    case "done": {
      const { info } = check;
      if (info.missing) {
        return <p className="field-error">{MISSING_FOLDER_TEXT}</p>;
      }
      if (!info.isGit) {
        return (
          <div className="hint">
            <p>This folder is not a git repository. The agents cannot have their own worktrees.</p>
            {info.error !== null && (
              <p className="wizard-untrusted">{shortenHomePaths(info.error)}</p>
            )}
          </div>
        );
      }
      return (
        <div>
          <p className="hint">
            A git repository, on the branch {info.branch === null ? "(detached HEAD)" : info.branch}
            .
          </p>
          {check.movedFrom !== null && (
            <p className="hint">
              The room uses the top-level folder of the repository, {shortenHome(check.path)}. The
              path that you gave was {shortenHome(check.movedFrom)}.
            </p>
          )}
          {info.dirty && (
            <p className="wizard-warning">
              The main checkout has changes that are not committed. A worktree starts from the last
              commit of its base, so it does not get these changes.
            </p>
          )}
          {info.error !== null && (
            <p className="hint wizard-untrusted">{shortenHomePaths(info.error)}</p>
          )}
        </div>
      );
    }
  }
}

/**
 * The phone: the question of Start while a create of an earlier wizard
 * waits. The safe choice ("Do not start") takes the focus. The question
 * sends nothing, so it has no write and no `busy`.
 */
function AnotherRoomQuestion(props: {
  /** Design 12 (issue #632): the phone has no connection. */
  off: ActionsOff;
  returnFocus: RefObject<HTMLElement | null>;
  onYes: () => void;
  onNo: () => void;
}): JSX.Element {
  const id = useId();
  const no = useRef<HTMLButtonElement>(null);
  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-text`}
      initialFocus={no}
      returnFocus={[props.returnFocus]}
      busy={false}
      onClose={props.onNo}
    >
      <h2 id={`${id}-title`}>{CREATE_ANOTHER_QUESTION}</h2>
      <p id={`${id}-text`}>{CREATE_WAITING_TEXT}</p>
      <div className="room-actions-dialog-buttons">
        <button
          type="button"
          className="primary"
          disabled={props.off.off}
          aria-describedby={props.off.noteId}
          onClick={props.onYes}
        >
          Start another room
        </button>
        <button ref={no} type="button" onClick={props.onNo}>
          Do not start
        </button>
      </div>
      <ActionsOffNote state={props.off} />
    </Modal>
  );
}
