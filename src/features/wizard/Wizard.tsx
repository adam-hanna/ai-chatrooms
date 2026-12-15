// The New room wizard (PRD F1; docs/design-m2.md, sections 10 and 11.5):
// three steps on one page. (1) The room, with the git state of its
// repository path, or a template to start from. (2) The agents, each with
// the agent form. (3) The guardrails, folded. Start calls `onCreate`.

import { type FormEvent, type JSX, useEffect, useId, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { TemplateSummary } from "../../bindings/TemplateSummary";
import { errorText, shortenHome, shortenHomePaths } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { AgentForm } from "../agentForm/AgentForm";
import { withModerator } from "../agentForm/context";
import { BUILT_IN_DEFAULTS, withPolicy } from "../members/agentSettings";
import { FULL_AUTO_WARNING, PresetWarningBadge } from "../members/PresetWarningBadge";
import { SETTINGS_LIMITS } from "../roomSettings/limits";
import { SaveTemplateDialog, templateNameKey } from "../templates/SaveTemplateDialog";
import { TemplateList } from "../templates/TemplateList";
import { RepoTrustPanel } from "../trust/RepoTrust";
import type { WizardApi } from "./api";
import {
  type AgentDraft,
  ALL_CHOSEN,
  checkDraft,
  chosenAfter,
  type DraftErrors,
  emptyAgent,
  emptyDraft,
  errorList,
  isAbsolutePath,
  MAX_AGENTS,
  NOTHING_CHOSEN,
  otherNames,
  SETTING_FIELDS,
  settingsDraft,
  templateAgent,
  type WizardDraft,
  withNewDefaults,
} from "./draft";
import "./wizard.css";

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
   * The defaults for new agents (docs/design-m3.md, section 12). `undefined`
   * before the first read: the wizard uses the built-in defaults.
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
};

/** The wizard starts with this count of agents (one review and fix pair). */
const START_AGENTS = 2;

/** The result of `inspect_repo` for one path. */
type RepoCheck =
  | { state: "checking"; path: string }
  | { state: "done"; path: string; info: RepoInfo; movedFrom: string | null }
  | { state: "failed"; path: string; error: CoreError };

/** The answer of one check of the repository path. `stale`: a newer check replaced it. */
type CheckOutcome = { state: "done"; info: RepoInfo } | { state: "failed" } | { state: "stale" };

/**
 * The draft after the git state of `target` came: a folder inside a
 * repository becomes the top-level folder (docs/design-m2.md, section 9,
 * "Repository path"), a base branch that the repository does not have goes,
 * and with no git repository no agent can have a worktree. With a git
 * repository, each worktree toggle that nobody set takes the default
 * (docs/design-m3.md, section 12).
 */
export function withRepoInfo(
  draft: WizardDraft,
  target: string,
  info: RepoInfo,
  defaults: AgentDefaults = BUILT_IN_DEFAULTS,
): WizardDraft {
  const top = info.isGit && info.toplevel !== null ? info.toplevel : target;
  return {
    ...draft,
    repoPath: draft.repoPath.trim() === target ? top : draft.repoPath,
    baseBranch:
      info.isGit && draft.baseBranch !== null && info.branches.includes(draft.baseBranch)
        ? draft.baseBranch
        : null,
    agents: draft.agents.map((item) => {
      const worktree = info.isGit
        ? item.chosen.worktree
          ? item.agent.worktree
          : defaults.worktree
        : false;
      return worktree === item.agent.worktree
        ? item
        : { ...item, agent: { ...item.agent, worktree } };
    }),
  };
}

/**
 * The draft after a failed check of the path: no base branch, and each
 * worktree toggle that only the default turned on goes off, because the app
 * does not know if the folder is a git repository.
 */
export function withoutGit(draft: WizardDraft): WizardDraft {
  return {
    ...draft,
    baseBranch: null,
    agents: draft.agents.map((item) =>
      !item.chosen.worktree && item.agent.worktree
        ? { ...item, agent: { ...item.agent, worktree: false } }
        : item,
    ),
  };
}

/** The provider of a new agent: a usable provider, a different one for each row where possible. */
function defaultProvider(providers: readonly ProviderStatus[], index: number): string {
  const usable = providers.filter((status) => status.usable);
  return usable[index % Math.max(usable.length, 1)]?.id ?? "";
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
    ...emptyDraft(),
    ...(props.roomDefaults != null ? { settings: settingsDraft(props.roomDefaults) } : {}),
    agents: Array.from({ length: START_AGENTS }, (_, index) => ({
      key: newKey(),
      agent: emptyAgent(defaultProvider(providers, index), defaults),
      open: true,
      chosen: NOTHING_CHOSEN,
    })),
  }));
  const [repoCheck, setRepoCheck] = useState<RepoCheck | null>(null);
  const repoRequest = useRef(0);
  // The check that runs, so that Start waits for it and does not start a second one.
  const running = useRef<{ target: string; promise: Promise<CheckOutcome> } | null>(null);
  const saveButton = useRef<HTMLButtonElement>(null);
  // After the first Start or Save as template, the errors follow each change.
  // `template`: the checks of a template, which may have no room name.
  const [checked, setChecked] = useState<false | "room" | "template">(false);
  const [guardrailsOpen, setGuardrailsOpen] = useState(false);
  // `start` and `save`: Start or Save as template waits for the check of the
  // path, then for the core. The form is locked.
  const [busy, setBusy] = useState<null | "start" | "save">(null);
  const submitting = busy !== null;
  const [submitError, setSubmitError] = useState<CoreError | null>(null);
  const [templateNote, setTemplateNote] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  // The changes of the template list in this wizard: a saved template and a
  // deleted template. They win over the props for the life of the wizard,
  // because the controller does not have to read the list again.
  const [savedTemplates, setSavedTemplates] = useState<TemplateSummary[]>([]);
  const [deletedTemplates, setDeletedTemplates] = useState<string[]>([]);
  const summaryRef = useRef<HTMLElement>(null);
  const templatesRef = useRef<HTMLHeadingElement>(null);
  const [focusSummary, setFocusSummary] = useState(0);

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

  // The git state applies only to the path that it was read for.
  const repoPath = draft.repoPath.trim();
  const repo = repoCheck?.state === "done" && repoCheck.path === repoPath ? repoCheck.info : null;
  const hasGit = useRef(false);
  hasGit.current = repo?.isGit === true;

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
      agents: current.agents.map((item) => withNewDefaults(item, stored, hasGit.current)),
    }));
  }, [stored]);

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

  const result = checkDraft(draft, providers, repo, checked === "template");
  const errors: DraftErrors = checked !== false ? result.errors : { settings: {}, agent: {} };

  function inspect(path: string): Promise<CheckOutcome> {
    const target = path.trim();
    if (target.length === 0) return Promise.resolve({ state: "failed" });
    if (running.current?.target === target) return running.current.promise;
    repoRequest.current += 1;
    const mine = repoRequest.current;
    setRepoCheck({ state: "checking", path: target });
    const promise = api.inspectRepo(target).then(
      (info): CheckOutcome => {
        if (repoRequest.current !== mine) return { state: "stale" };
        running.current = null;
        const top = info.isGit && info.toplevel !== null ? info.toplevel : target;
        setRepoCheck({ state: "done", path: top, info, movedFrom: top !== target ? target : null });
        setDraft((current) => withRepoInfo(current, target, info, defaults));
        return { state: "done", info };
      },
      (reason: unknown): CheckOutcome => {
        if (repoRequest.current !== mine) return { state: "stale" };
        running.current = null;
        setRepoCheck({ state: "failed", path: target, error: toCoreError(reason) });
        // A base branch that no check confirmed does not go to the core.
        setDraft(withoutGit);
        return { state: "failed" };
      },
    );
    running.current = { target, promise };
    return promise;
  }

  /**
   * The draft and the git state for Start and Save as template. When the
   * current path has no check yet, or its check runs, it waits for that check,
   * so that the core never gets a path or a base branch that the wizard did
   * not check. `null`: the user changed the path while the check ran.
   */
  async function checkedDraft(): Promise<{ draft: WizardDraft; repo: RepoInfo | null } | null> {
    const target = draft.repoPath.trim();
    const done = repoCheck !== null && repoCheck.state !== "checking" && repoCheck.path === target;
    if (target.length === 0 || !isAbsolutePath(target) || done) {
      return { draft, repo };
    }
    const outcome = await inspect(target);
    switch (outcome.state) {
      case "stale":
        return null;
      case "failed":
        return { draft: withoutGit(draft), repo: null };
      case "done":
        return { draft: withRepoInfo(draft, target, outcome.info, defaults), repo: outcome.info };
    }
  }

  function updateAgent(key: number, next: NewAgent): void {
    setDraft((current) => ({
      ...current,
      agents: current.agents.map((item) => {
        if (item.key === key) {
          const chosen = chosenAfter(item.chosen, item.agent, next, defaults);
          return { ...item, agent: next, chosen };
        }
        // At most one moderator: the role moves to the agent that takes it.
        if (next.isModerator && item.agent.isModerator) {
          return { ...item, agent: withModerator(item.agent, false, defaults) };
        }
        return item;
      }),
    }));
  }

  function addAgent(): void {
    const key = newKey();
    setDraft((current) => ({
      ...current,
      agents: [
        ...current.agents.map((item) => ({ ...item, open: false })),
        {
          key,
          agent: emptyAgent(
            defaultProvider(providers, current.agents.length),
            defaults,
            repo?.isGit === true,
          ),
          open: true,
          chosen: NOTHING_CHOSEN,
        },
      ],
    }));
  }

  function setOpen(key: number, open: boolean): void {
    setDraft((current) => ({
      ...current,
      agents: current.agents.map((item) => (item.key === key ? { ...item, open } : item)),
    }));
  }

  function removeAgent(key: number): void {
    setDraft((current) => ({
      ...current,
      agents: current.agents.filter((item) => item.key !== key),
    }));
  }

  /** Shows each error: opens the agents and the guardrails with an error, and moves the focus to the list. */
  function showErrors(found: DraftErrors, mode: "room" | "template"): void {
    setChecked(mode);
    setDraft((current) => ({
      ...current,
      agents: current.agents.map((item) =>
        found.agent[item.key] !== undefined && !item.open ? { ...item, open: true } : item,
      ),
    }));
    if (Object.keys(found.settings).length > 0) setGuardrailsOpen(true);
    setFocusSummary((count) => count + 1);
  }

  async function applyTemplate(templateId: string): Promise<void> {
    const template = await api.getTemplate(templateId);
    const spec = template.spec;
    guardrailsChosen.current = true;
    setDraft({
      name: spec.name,
      brief: spec.brief,
      repoPath: spec.repoPath,
      baseBranch: spec.baseBranch,
      settings: settingsDraft(spec.settings),
      agents: spec.agents.map((agent) => ({
        key: newKey(),
        agent: templateAgent(agent, defaults),
        open: false,
        chosen: ALL_CHOSEN,
      })),
    });
    setChecked(false);
    setSubmitError(null);
    setTemplateNote(
      `The form has the values of the template "${template.name}". Change them as you need.`,
    );
    setRepoCheck(null);
    inspect(spec.repoPath);
  }

  async function deleteTemplate(templateId: string): Promise<void> {
    await api.deleteTemplate(templateId);
    setDeletedTemplates((current) => [...current, templateId]);
  }

  async function saveTemplate(name: string, replace: boolean): Promise<void> {
    const found = checkDraft(draft, providers, repo, true);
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
    if (busy !== null) return;
    setBusy("save");
    const prepared = await checkedDraft();
    setBusy(null);
    if (prepared === null) return;
    const found = checkDraft(prepared.draft, providers, prepared.repo, true);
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

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (busy !== null) return;
    setSubmitError(null);
    setBusy("start");
    const prepared = await checkedDraft();
    if (prepared === null) {
      setBusy(null);
      return;
    }
    const found = checkDraft(prepared.draft, providers, prepared.repo);
    if (found.spec === null) {
      setBusy(null);
      showErrors(found.errors, "room");
      return;
    }
    setChecked("room");
    try {
      // The policy of the role comes from the defaults (section 12).
      await props.onCreate({
        ...found.spec,
        agents: found.spec.agents.map((agent) => withPolicy(agent, defaults)),
      });
      // The app shows the room. The wizard goes away.
    } catch (reason: unknown) {
      setSubmitError(toCoreError(reason));
      setBusy(null);
    }
  }

  const list = checked !== false ? errorList(draft, errors) : [];
  const moderatorCount = draft.agents.filter((item) => item.agent.isModerator).length;
  const fullAuto = draft.agents.filter((item) => item.agent.permissionPreset === "full_auto");

  return (
    <div className="wizard">
      <form noValidate aria-labelledby={`${id}-title`} onSubmit={submit}>
        <h1 id={`${id}-title`}>New room</h1>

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
          <section className="wizard-card" aria-labelledby={`${id}-templates-title`}>
            <h2 id={`${id}-templates-title`} ref={templatesRef} tabIndex={-1}>
              Start from a template
            </h2>
            <TemplateList templates={templates} onUse={applyTemplate} onDelete={deleteTemplate} />
            {templateNote !== null && (
              <p className="hint" role="status">
                {templateNote}
              </p>
            )}
          </section>

          <section className="wizard-card" aria-labelledby={`${id}-room-title`}>
            <h2 id={`${id}-room-title`}>1. Room</h2>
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
                    // A base branch belongs to the repository of the old path.
                    setDraft((current) =>
                      current.repoPath.trim() === value.trim()
                        ? { ...current, repoPath: value }
                        : { ...current, repoPath: value, baseBranch: null },
                    );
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
              </div>
            </div>
            {/* Issue #370: after a check, the trust of the settings of the
                repository (docs/design-m4.md, section 20.6). */}
            {repoCheck?.state === "done" && repoCheck.path === repoPath && (
              <div className="wizard-field">
                <RepoTrustPanel path={repoCheck.path} api={api} existing={false} />
              </div>
            )}
            {repo?.isGit === true && (
              <div className="wizard-field">
                <label htmlFor={`${id}-base-branch`}>Base branch</label>
                <select
                  id={`${id}-base-branch`}
                  value={draft.baseBranch ?? ""}
                  aria-describedby={`${id}-base-branch-hint`}
                  onChange={(event) => {
                    const value = event.target.value;
                    setDraft((current) => ({
                      ...current,
                      baseBranch: value === "" ? null : value,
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

          <section className="wizard-card" aria-labelledby={`${id}-agents-title`}>
            <h2 id={`${id}-agents-title`}>2. Agents</h2>
            {stored === undefined && (
              <p className="wizard-warning" role="note">
                The app has not read the saved defaults for new agents. The agents start with Edit
                in worktree. They take the saved defaults when the app reads them.
              </p>
            )}
            <p className="hint">
              {moderatorCount === 0
                ? "No agent is the moderator. Each message goes to the agents that it names."
                : "One agent is the moderator."}
            </p>
            <ol className="wizard-agents">
              {draft.agents.map((item, index) => (
                <AgentRow
                  key={item.key}
                  item={item}
                  index={index}
                  draft={draft}
                  providers={providers}
                  repo={repo}
                  showErrors={checked !== false}
                  hasError={errors.agent[item.key] !== undefined}
                  listModels={api.listModels}
                  defaults={defaults}
                  onChange={(next) => updateAgent(item.key, next)}
                  onOpen={(open) => setOpen(item.key, open)}
                  onRemove={() => removeAgent(item.key)}
                />
              ))}
            </ol>
            <button
              type="button"
              disabled={draft.agents.length >= MAX_AGENTS}
              aria-describedby={errors.agents !== undefined ? `${id}-agents-error` : undefined}
              onClick={addAgent}
            >
              Add agent
            </button>
            {draft.agents.length >= MAX_AGENTS && (
              <p className="hint">A room has at most {MAX_AGENTS} agents.</p>
            )}
            {errors.agents !== undefined && (
              <p className="field-error" id={`${id}-agents-error`}>
                {errors.agents}
              </p>
            )}
          </section>

          <section className="wizard-card" aria-labelledby={`${id}-guardrails-title`}>
            <h2 id={`${id}-guardrails-title`}>3. Guardrails</h2>
            <details
              open={guardrailsOpen}
              onToggle={(event) => setGuardrailsOpen(event.currentTarget.open)}
            >
              <summary>Change the guardrails</summary>
              <p className="hint">
                {roomDefaults !== null
                  ? "The values come from Settings, Defaults for new rooms."
                  : "The app has not read the defaults for new rooms, so these are the built-in values."}{" "}
                Change them for this room here, or later in the room settings.
              </p>
              <div className="wizard-grid">
                {SETTING_FIELDS.map((field) => {
                  const error = errors.settings[field.key];
                  const range = SETTINGS_LIMITS[field.key];
                  const fieldId = `${id}-setting-${field.key}`;
                  return (
                    <div className="wizard-field" key={field.key}>
                      <label htmlFor={fieldId}>{field.label}</label>
                      <input
                        id={fieldId}
                        // Text, not a number field: a number field gives an
                        // empty value for a typo ("5oo"), and an empty turn
                        // budget means "off". The check refuses the text.
                        type="text"
                        inputMode="numeric"
                        autoComplete="off"
                        value={draft.settings[field.key]}
                        aria-invalid={error !== undefined}
                        aria-describedby={`${fieldId}-hint${error !== undefined ? ` ${fieldId}-error` : ""}`}
                        onChange={(event) => {
                          const value = event.target.value;
                          guardrailsChosen.current = true;
                          setDraft((current) => ({
                            ...current,
                            settings: { ...current.settings, [field.key]: value },
                          }));
                        }}
                      />
                      <p className="hint" id={`${fieldId}-hint`}>
                        {field.hint} {range.min} to {range.max}.
                      </p>
                      {error !== undefined && (
                        <p className="field-error" id={`${fieldId}-error`}>
                          {error}
                        </p>
                      )}
                    </div>
                  );
                })}
              </div>
            </details>
          </section>
        </fieldset>

        {fullAuto.length > 0 && (
          <aside className="wizard-warning wizard-full-auto" aria-label="Full auto warning">
            <p>
              <PresetWarningBadge warning="full_auto" />{" "}
              <strong>
                {fullAuto.length === draft.agents.length
                  ? "Each agent runs on Full auto."
                  : `${fullAuto.length} of ${draft.agents.length} agents run on Full auto.`}
              </strong>
            </p>
            <p>{FULL_AUTO_WARNING}</p>
          </aside>
        )}

        <div className="wizard-actions">
          {submitError !== null && (
            <div className="wizard-submit-error" role="alert">
              {submitError.kind === "invalid"
                ? "The core refused the room: "
                : "The room was not created: "}
              {errorText(submitError)}
            </div>
          )}
          <div className="wizard-buttons">
            <button type="button" onClick={props.onCancel} disabled={submitting}>
              Cancel
            </button>
            <button
              type="button"
              ref={saveButton}
              onClick={() => void openSave()}
              disabled={submitting || saving}
            >
              {busy === "save" ? "Checking the folder…" : "Save as template"}
            </button>
            <button type="submit" className="primary" disabled={submitting}>
              {busy === "start" ? "Starting…" : "Start"}
            </button>
          </div>
        </div>
      </form>
      {saving && (
        <SaveTemplateDialog
          initialName={draft.name.trim()}
          existingNames={templates.map((template) => template.name)}
          onSave={saveTemplate}
          onClose={closeSave}
        />
      )}
    </div>
  );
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

function AgentRow(props: {
  item: AgentDraft;
  index: number;
  draft: WizardDraft;
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  showErrors: boolean;
  hasError: boolean;
  listModels: WizardApi["listModels"];
  defaults: AgentDefaults;
  onChange: (agent: NewAgent) => void;
  onOpen: (open: boolean) => void;
  onRemove: () => void;
}): JSX.Element {
  const { item, draft } = props;
  const { agent } = item;
  const id = useId();
  const label = `Agent ${props.index + 1}`;
  const provider = props.providers.find((status) => status.id === agent.provider);
  const roomHasModerator = draft.agents.some(
    (other) => other.key !== item.key && other.agent.isModerator,
  );
  const parts = [
    agent.role.trim(),
    provider?.displayName ?? agent.provider,
    agent.isModerator ? "moderator" : "",
    agent.worktree ? "own worktree" : "",
  ].filter((part) => part.length > 0);
  return (
    <li className="wizard-agent" aria-labelledby={`${id}-title`}>
      <div className="wizard-agent-header">
        <h3 id={`${id}-title`} className="wizard-agent-title">
          {label}:{" "}
          <span className="wizard-untrusted">
            {agent.name.length > 0 ? agent.name : "(no name)"}
          </span>
          {parts.length > 0 && <span className="muted"> ({parts.join(", ")})</span>}
          {props.hasError && <span className="field-error"> Has errors</span>}
        </h3>
        {agent.permissionPreset === "full_auto" && <PresetWarningBadge warning="full_auto" />}
        <div className="wizard-agent-actions">
          <button
            type="button"
            aria-expanded={item.open}
            aria-controls={`${id}-form`}
            aria-label={`${item.open ? "Done with" : "Edit"} ${label.toLowerCase()}`}
            onClick={() => props.onOpen(!item.open)}
          >
            {item.open ? "Done" : "Edit"}
          </button>
          <button
            type="button"
            aria-label={`Remove ${label.toLowerCase()}`}
            onClick={props.onRemove}
          >
            Remove
          </button>
        </div>
      </div>
      {item.open && (
        <div id={`${id}-form`}>
          <AgentForm
            value={agent}
            providers={props.providers}
            repo={props.repo}
            roomHasModerator={roomHasModerator}
            listModels={props.listModels}
            mode="new"
            defaults={props.defaults}
            onChange={props.onChange}
            takenNames={otherNames(draft, item.key)}
            showErrors={props.showErrors}
          />
        </div>
      )}
    </li>
  );
}
