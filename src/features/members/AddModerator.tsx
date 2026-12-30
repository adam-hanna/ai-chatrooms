// "Add moderator" (docs/design-m5.md, sections 13.4, 13.5 and 15.2): a room
// of an earlier version with no moderator gets one with `set_moderator`.
// `RoomView` opens the dialog from the button of its banner (issue 3.3), and
// the members panel shows it.

import { type JSX, type RefObject, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { MemberView } from "../../bindings/MemberView";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewModerator } from "../../bindings/NewModerator";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoleDefault } from "../../bindings/RoleDefault";
import { AgentDialog } from "../agentForm/AgentDialog";
import { otherPromptBytes } from "../agentForm/promptSize";
import { MODERATOR_ABOUT, MODERATOR_PROMPT, MODERATOR_ROLE } from "../agentForm/rolePresets";
import { moderatorForCreate, moderatorOf } from "../wizard/draft";
import { takenNames } from "./AddAgent";
import { BUILT_IN_DEFAULTS } from "./agentSettings";

/** The first name of a new moderator (`DEFAULT_MODERATOR_NAME` of the core). */
export const MODERATOR_NAME = "moderator";

/**
 * The first free name of `moderator`, `moderator-2`, `moderator-3`, … The
 * name of each member is unique in its room, also against a removed member
 * (section 13.4).
 */
export function firstFreeName(taken: readonly string[], base = MODERATOR_NAME): string {
  if (!taken.includes(base)) return base;
  for (let count = 2; ; count += 1) {
    const name = `${base}-${count}`;
    if (!taken.includes(name)) return name;
  }
}

/** The role default of `moderator` in the settings, or `undefined`. */
export function moderatorRoleDefault(defaults: AgentDefaults | undefined): RoleDefault | undefined {
  const roles = defaults?.roles;
  return roles !== undefined && Object.hasOwn(roles, MODERATOR_ROLE)
    ? roles[MODERATOR_ROLE]
    : undefined;
}

/**
 * The start value of the dialog: the first free name, the first usable
 * provider, the default of the CLI and the default prompt. The role default
 * of `moderator` applies when the form opens (`fillOnOpen`), with the rules
 * of a role default (docs/design-m4.md, section 9).
 */
export function newModerator(
  members: readonly MemberView[],
  providers: readonly ProviderStatus[],
): NewModerator {
  return {
    name: firstFreeName(takenNames(members)),
    settings: {
      provider: providers.find((status) => status.usable)?.id ?? "",
      model: null,
      effort: null,
      about: MODERATOR_ABOUT,
      prompt: MODERATOR_PROMPT,
      contextPolicy: null,
      compactThreshold: null,
    },
  };
}

export function AddModerator(props: {
  members: readonly MemberView[];
  /** The room: the key and the room of the notice of a late failure (the phone). */
  roomId?: string | undefined;
  providers: ProviderStatus[];
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  defaults: AgentDefaults | undefined;
  /** `set_moderator`. Rejects with a `CoreError`. */
  onSetModerator: (moderator: NewModerator) => Promise<void>;
  onClose: () => void;
  returnFocus: RefObject<HTMLElement | null>[];
}): JSX.Element {
  const [value, setValue] = useState<NewModerator>(() =>
    newModerator(props.members, props.providers),
  );
  const [fill] = useState(() => moderatorRoleDefault(props.defaults));
  // The control that had the focus at the open (the banner button of
  // `RoomView`), read before the dialog makes the page inert. After an add
  // the banner goes away: then the focus goes to the next target of
  // `returnFocus`.
  const opener = useRef<HTMLElement | null>(null);
  const [openerAtOpen] = useState(() => {
    const active = document.activeElement;
    return active instanceof HTMLElement && active !== document.body ? active : null;
  });
  opener.current = openerAtOpen;

  async function submit(close: () => void): Promise<void> {
    // The model as `null`, never "", and the policy and the threshold of the
    // user's defaults, explicitly: `None` gives the built-in defaults of the
    // core (review of PR #418, as the wizard does).
    await props.onSetModerator(moderatorForCreate(moderatorOf(value), props.defaults));
    close();
  }

  return (
    <AgentDialog
      kind="moderator"
      mode="add"
      title="Add moderator"
      value={value}
      providers={props.providers}
      defaults={props.defaults ?? BUILT_IN_DEFAULTS}
      listModels={props.listModels}
      roomPromptBytes={otherPromptBytes(props.members)}
      onChange={setValue}
      onSubmit={submit}
      onClose={props.onClose}
      item={
        props.roomId === undefined
          ? undefined
          : { key: `agent-dialog:moderator:${props.roomId}`, roomId: props.roomId }
      }
      returnFocus={[opener, ...props.returnFocus]}
      takenNames={takenNames(props.members)}
      fillOnOpen={fill}
      failurePrefix="The moderator was not added:"
    />
  );
}
