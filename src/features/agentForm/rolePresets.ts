// The role presets of the agent form (PRD 11.6; docs/design-m2.md, section
// 10). A preset fills a default prompt and (issue #428) a default
// description. The role stays free text: the user can type a role that is
// not a preset.

export type RolePreset = {
  role: string;
  /** The default prompt. The agent gets it after the protocol card and the brief. */
  prompt: string;
  /**
   * The default description ("About this agent", issue #428): what the
   * other agents read of this agent, in the third person.
   */
  about: string;
};

/**
 * M5 (docs/design-m5.md, section 13.3): the default prompt of the moderator.
 * The one copy of the text: the preset of the role `moderator` and the default
 * moderator of the wizard (`DEFAULT_MODERATOR_PROMPT` of `wizard/draft.ts`)
 * use it.
 */
export const MODERATOR_PROMPT =
  "You are the moderator of this room. Keep the agents on the brief. Allow a message when it helps the work of its recipient. Redirect a message to the agent that owns the subject. Refuse a message that repeats, that is off the brief, or that only thanks. Do not write code yourself.";

/**
 * Issue #428: the default description of the moderator. The one copy of
 * the text: the preset of the role `moderator` and the default moderator of
 * the wizard and of Add moderator use it.
 */
export const MODERATOR_ABOUT =
  "Decides each message that an agent sends to another agent. Keeps the room on the brief. Does not write code.";

/** The presets, in the order of the select. */
export const ROLE_PRESETS: readonly RolePreset[] = [
  {
    role: "moderator",
    prompt: MODERATOR_PROMPT,
    about: MODERATOR_ABOUT,
  },
  {
    role: "implementer",
    prompt:
      "You are the implementer. Write the code for the task. Keep each change small, run the tests, and tell the room what you changed and why.",
    about:
      "Writes the code for each task in small changes. Runs the tests and reports each change.",
  },
  {
    role: "reviewer",
    prompt:
      "You are the reviewer. Read each change that the room sends you. Find bugs, missing tests and unclear code, and tell the author what to fix. Approve a change only when it is correct.",
    about:
      "Reviews each change for bugs, missing tests and unclear code. Approves a change only when it is correct.",
  },
  {
    role: "tester",
    prompt:
      "You are the tester. Write and run tests for each change. Tell the room which tests fail, with the steps that make them fail.",
    about: "Writes and runs tests for each change. Reports each failing test with its steps.",
  },
  {
    role: "researcher",
    prompt:
      "You are the researcher. Find the facts that the room needs: read the code, the documentation and the history. Give short answers with the sources.",
    about:
      "Finds facts in the code, the documentation and the history. Gives short answers with sources.",
  },
];

/** The role of the moderator (`MODERATOR_ROLE` of the core). */
export const MODERATOR_ROLE = "moderator";

/**
 * M5 (docs/design-m5.md, sections 13.3 and 15.2): the presets that the role
 * field of the agent form offers. The moderator has its own dialog, so an
 * agent cannot take the preset `moderator`. The settings page still lists
 * each preset of `ROLE_PRESETS`.
 */
export const AGENT_ROLE_PRESETS: readonly RolePreset[] = ROLE_PRESETS.filter(
  (preset) => preset.role !== MODERATOR_ROLE,
);

/** The preset of a role, or `undefined` for a free-text role. */
export function rolePreset(role: string): RolePreset | undefined {
  const key = role.trim().toLowerCase();
  return ROLE_PRESETS.find((preset) => preset.role === key);
}

/**
 * The preset of a role in the agent form, or `undefined` for a free-text
 * role. `moderator` is free text there (`AGENT_ROLE_PRESETS`).
 */
export function agentRolePreset(role: string): RolePreset | undefined {
  const key = role.trim().toLowerCase();
  return AGENT_ROLE_PRESETS.find((preset) => preset.role === key);
}

/** Tells if the prompt is empty or is the default prompt of a preset, so that a new preset can replace it. */
export function isDefaultPrompt(prompt: string): boolean {
  const text = prompt.trim();
  return text.length === 0 || ROLE_PRESETS.some((preset) => preset.prompt === text);
}

/**
 * Tells if the description is empty or is the default description of a
 * preset, so that a new preset can replace it (issue #428).
 */
export function isDefaultAbout(about: string): boolean {
  const text = about.trim();
  return text.length === 0 || ROLE_PRESETS.some((preset) => preset.about === text);
}

/**
 * The description after a change of the role in the agent form (issue
 * #428). A preset fills its default description when the user did not
 * write a description of their own.
 */
export function aboutForRole(role: string, about: string): string {
  const preset = agentRolePreset(role);
  if (preset === undefined || !isDefaultAbout(about)) {
    return about;
  }
  return preset.about;
}

/**
 * The prompt after a change of the role in the agent form. A preset fills
 * its default prompt when the user did not write a prompt of their own.
 */
export function promptForRole(role: string, prompt: string): string {
  const preset = agentRolePreset(role);
  if (preset === undefined || !isDefaultPrompt(prompt)) {
    return prompt;
  }
  return preset.prompt;
}
