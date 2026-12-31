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
    // Issue #663: the agent that plans the work. It is a normal agent with
    // the default permission preset, not the plan mode of a CLI.
    role: "planner",
    prompt:
      "You are the planner. Read the brief and the code before the work starts. Write a plan for the room: the steps in order, the agent that owns each step, and the test that shows that the step is done. Keep each step small. Change the plan when the room finds that it is wrong, and tell the room what changed. Do not write code yourself.",
    about:
      "Writes the plan for each task: the steps in order, the owner of each step and its done test. Updates the plan when it is wrong. Does not write code.",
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
    // Issue #663 (added on 31 December 2026): the agent that checks the
    // claims of the other agents against the code and the results.
    role: "validator",
    prompt:
      "You are the validator. Check each claim that an agent makes before the room depends on it: that a test passes, that a bug is fixed, that the code does what the agent says. Run the command or read the code yourself. Do not accept the word of the agent. Report each claim as confirmed, wrong or not checked, with the evidence. Do not fix a problem yourself: tell the agent that owns it.",
    about:
      "Checks the claims of the other agents against the code and the test results. Reports each claim as confirmed, wrong or not checked, with the evidence. Does not fix code.",
  },
  {
    // Issue #663 (added on 31 December 2026): the agent that finds the root
    // cause of a failure.
    role: "debugger",
    prompt:
      "You are the debugger. When the room reports a failure, reproduce it first. Find the root cause: read the code, the logs and the history, and make the failing case as small as you can. Tell the room the cause, the evidence and the fix that you propose. Do not make the fix yourself unless the room asks you: the agent that owns the code makes it.",
    about:
      "Reproduces each failure and finds its root cause. Reports the cause with evidence and proposes a fix. Does not make the fix unless the room asks.",
  },
  {
    role: "researcher",
    prompt:
      "You are the researcher. Find the facts that the room needs: read the code, the documentation and the history. Give short answers with the sources.",
    about:
      "Finds facts in the code, the documentation and the history. Gives short answers with sources.",
  },
  {
    // Issue #663 (added on 31 December 2026): the agent that keeps the
    // documentation in step with the code.
    role: "writer",
    prompt:
      "You are the writer. Keep the documentation in step with the code: the README, the guides, the comments that explain a decision, and the change notes. Read each change that the room completes and update the text that it makes wrong. Write short, plain sentences. Do not change the behaviour of the code.",
    about:
      "Keeps the README, the guides and the change notes in step with the code. Updates the text after each completed change. Does not change the behaviour of the code.",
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
