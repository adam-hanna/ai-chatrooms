import {
  type JSX,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { MemberState } from "../../bindings/MemberState";
import type { MemberView } from "../../bindings/MemberView";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewMember } from "../../bindings/NewMember";
import type { NewModerator } from "../../bindings/NewModerator";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { WorktreeStatus } from "../../bindings/WorktreeStatus";
import { platform } from "../../core/platform";
import { isRemoved, memberOrder } from "../../state/members";
import type { MemberActivity } from "../../state/reducer";
import type { RulesApi, SessionsApi } from "../agentForm/AgentForm";
import { type PageGuard, PageGuardContext } from "../roomSettings/Modal";
import { SubPage, useSubPageHost } from "../roomSettings/subPage";
import { SaveTemplateDialog } from "../templates/SaveTemplateDialog";
import { AddAgent } from "./AddAgent";
import { AddModerator } from "./AddModerator";
import type { MemberM3Calls } from "./ContextControls";
import { EditAgent } from "./EditAgent";
import { canDeleteWorktree, DeleteWorktreeControl, FactRows, worktreeFacts } from "./MemberActions";
import { MemberCard } from "./MemberCard";
import { holdText, stateIsAnnounced, stateLabel, stateTone } from "./memberText";
import {
  badgeText,
  badgeWarning,
  FULL_AUTO_ENDING_NOTE,
  FULL_AUTO_ENDING_TEXT,
  FULL_AUTO_WARNING,
  UNKNOWN_PRESET_NOTE,
} from "./PresetWarningBadge";
import { ProviderList } from "./ProviderList";
import { memberWarning, roomWarnings } from "./presetWarning";
import "./members.phone.css";

/** The key of the sub page of the card of a member (the phone form). */
export function cardPageKey(memberId: string): string {
  return `member:${memberId}`;
}

import { useWorktreeStatus, type WorktreeRead } from "./useWorktreeStatus";
import "./members.css";

/**
 * The members panel (PRD 11.4, the parts of M1; design 8.4).
 *
 * `members` holds each member of the room, also the human, in the order of the
 * snapshot, also a removed member. A removed member shows as one row with the
 * text "removed", never as an active member (`isRemoved`). `providers` is the
 * last status of each provider: it is empty when the read failed, and the
 * cards then show the provider ID. `activity` holds the live text and tool of
 * the current turn of a member, by member ID. `onRetry` rejects with a
 * `CoreError`: the card shows its message near the Retry button.
 *
 * Layout: `RoomView` gives this component a slot that scrolls. This component
 * has no scroll code.
 *
 * M2 (docs/design-m2.md, 11.4 and 11.5) adds the moderator mark, the hold
 * of a held member, the branch and the commits ahead, Remove and Delete
 * worktree on a card, and the panel actions Add agent and Save as template.
 * `room` is the summary of the room. `repo` is the git state of its
 * repository, or `null`. `templateNames` holds the names of the templates
 * that exist, so that Save as template asks before it replaces one. Each
 * callback rejects with a `CoreError`, and the panel shows the message near
 * its control.
 *
 * M3 (docs/design-m3.md, sections 8, 10 and 13.4) adds the context meter of
 * each card and the card actions Stop turn, Compact, Restart with handoff,
 * Start fresh, Edit and Transcript (`ContextControls.tsx`). Each action
 * shows only with the capability of the provider and in the states where
 * the core takes it. Edit opens the agent form in edit mode (`EditAgent`;
 * from M5 in the agent dialog). `defaults` and `sessions` go to the form of Add agent,
 * `rules` to the form of Edit.
 *
 * M5 (docs/design-m5.md, sections 13.4 and 15.2): Add agent, Edit, Replace
 * and Add moderator open the agent dialog (a modal dialog, no inline form).
 * The cards show the basic data only, in the order of `memberOrder`: the
 * moderator, the other agents by join, the human, the removed members.
 *
 * The phone form (docs/design-phone.md, section 14.2, "Members panel"; phone
 * issue 3.3): a list. A tap on an agent opens its card as a page of the
 * shell (`SubPage`), with its actions and the full text of its safety badge.
 * The card keeps its state in this panel. With no shell (a test of the panel
 * alone) the desktop form shows.
 */
/**
 * M5 (docs/design-m5.md, section 15.7): the props of the moderator dialog.
 * `RoomView` passes them. Replace and "Add moderator" call
 * `onSetModerator`. They are optional, so that a test that renders the panel
 * with no moderator still builds: with no `onSetModerator` the moderator card
 * has no Replace.
 */
export type ModeratorDialogProps = {
  /** Add moderator and Replace. */
  onSetModerator: (moderator: NewModerator) => Promise<void>;
  /** `RoomView` sets it from the banner button (issue 3.3). */
  addModeratorOpen: boolean;
  onAddModeratorClose: () => void;
};

export function MembersPanel(
  props: {
    members: MemberView[];
    providers: ProviderStatus[];
    activity: Record<string, MemberActivity>;
    onRetry: (memberId: string) => Promise<void>;
    room: RoomSummary;
    repo: RepoInfo | null;
    listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
    worktreeStatus: (memberId: string) => Promise<WorktreeStatus>;
    onAddAgent: (member: NewMember) => Promise<void>;
    onRemove: (memberId: string) => Promise<void>;
    onDeleteWorktree: (memberId: string, force: boolean) => Promise<void>;
    onSaveTemplate: (name: string, replace: boolean) => Promise<void>;
    templateNames: readonly string[];
    // M3 (docs/design-m3.md, section 13.5). Each call rejects with a
    // `CoreError`. An `undefined` call hides its action.
    onCompact?: ((memberId: string, keep: string | null) => Promise<void>) | undefined;
    onRestart?: ((memberId: string) => Promise<void>) | undefined;
    onStopTurn?: ((memberId: string) => Promise<void>) | undefined;
    onStartFresh?: ((memberId: string) => Promise<void>) | undefined;
    /** `expectedPreset`: the preset that the Edit form loaded (phone issue 1.3). */
    onEdit?:
      | ((
          memberId: string,
          settings: AgentSettings,
          expectedPreset: PermissionPreset,
        ) => Promise<void>)
      | undefined;
    /** The Edit dialog: the current settings of an agent, with its prompt (`get_member_settings`). */
    readSettings?: ((memberId: string) => Promise<AgentSettings>) | undefined;
    onOpenAgent?: ((memberId: string) => void) | undefined;
    /** The defaults for new agents, or `undefined` before the first read. */
    defaults?: AgentDefaults | undefined;
    /** The last read of the defaults failed. */
    defaultsFailed?: boolean | undefined;
    /** Add agent, "Existing session": the sessions of a provider. */
    sessions?: SessionsApi | undefined;
    /** The Edit dialog: the "Always allow" rules of a member. */
    rules?: RulesApi | undefined;
  } & Partial<ModeratorDialogProps>,
): JSX.Element {
  const { members, providers, activity, onRetry, room } = props;
  const headingId = useId();
  // The phone form: a list, and the card of one member as a page.
  const host = useSubPageHost();
  const phoneList = platform.form === "phone" && host !== null;
  const openCard = host?.openKey?.startsWith("member:") === true ? host.openKey : null;
  const { announcements, retry } = useStateAnnouncements(members, onRetry);
  const warnings = new Set(roomWarnings(members, room.fullAuto));
  const { reads, refresh } = useWorktreeStatus(members, props.worktreeStatus);
  const [open, setOpen] = useState<"none" | "add" | "template">("none");
  // The dialog of one member: Edit, or Replace of the moderator.
  const [memberDialog, setMemberDialog] = useState<{
    use: "edit" | "replace";
    id: string;
  } | null>(null);
  // The button that opened the dialog of a member: the focus goes back to it.
  const dialogOpener = useRef<HTMLElement | null>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const templateButton = useRef<HTMLButtonElement>(null);
  const roomClosed = room.state === "closed";
  // A removed card loses the focus of its Remove: move it to the heading.
  const heading = useRef<HTMLHeadingElement>(null);
  const focusHeading = useCallback(() => heading.current?.focus(), []);
  // A closed room takes no new agent (`add_member` needs `running` or `paused`).
  const showAdd = open === "add" && !roomClosed;
  // The member of the dialog. The dialog closes when the member is removed
  // or the room closes (`edit_member` and `set_moderator` need an active
  // member of a room that is not closed).
  const dialogMember =
    memberDialog === null ? undefined : members.find((item) => item.id === memberDialog.id);
  const canEdit = props.onEdit !== undefined && props.readSettings !== undefined;
  const dialogShown =
    memberDialog !== null &&
    dialogMember !== undefined &&
    !isRemoved(dialogMember) &&
    !roomClosed &&
    canEdit &&
    (memberDialog.use === "edit" ||
      (dialogMember.isModerator && props.onSetModerator !== undefined))
      ? { use: memberDialog.use, member: dialogMember }
      : null;
  /** Opens the dialog of a member, and keeps the button that opened it. */
  const openDialog = useCallback((use: "edit" | "replace", memberId: string) => {
    const member = latestMembers.current.find((item) => item.id === memberId);
    const label = `${use === "edit" ? "Edit" : "Replace"} ${member?.name ?? ""}`;
    // The phone: the card is in the page of the shell, outside this panel.
    const selector = `button[aria-label="${CSS.escape(label)}"]`;
    dialogOpener.current =
      root.current?.querySelector<HTMLElement>(selector) ??
      hostBody.current?.querySelector<HTMLElement>(selector) ??
      null;
    setMemberDialog({ use, id: memberId });
  }, []);
  const openEdit = useCallback((memberId: string) => openDialog("edit", memberId), [openDialog]);
  const openReplace = useCallback(
    (memberId: string) => openDialog("replace", memberId),
    [openDialog],
  );
  const latestMembers = useRef(members);
  latestMembers.current = members;
  const hostBody = useRef<HTMLElement | null>(null);
  hostBody.current = host?.body ?? null;
  // The phone: the page of a card goes when its member goes (removed, or
  // not in the room).
  useEffect(() => {
    if (host === null || openCard === null) return;
    const member = members.find((item) => cardPageKey(item.id) === openCard);
    if (member === undefined || isRemoved(member)) host.close(openCard);
  }, [host, openCard, members]);
  const root = useRef<HTMLDivElement>(null);
  // "Add moderator" (design-m5 13.5): only a room that is not closed and has
  // no active moderator. `RoomView` opens it (the banner, issue 3.3).
  const canAddModerator = !roomClosed && !room.hasModerator && props.onSetModerator !== undefined;
  const addModeratorShown = props.addModeratorOpen === true && canAddModerator;
  const { addModeratorOpen, onAddModeratorClose } = props;
  useEffect(() => {
    // The room got a moderator or closed while the state is open: close it.
    if (addModeratorOpen === true && !canAddModerator) onAddModeratorClose?.();
  }, [addModeratorOpen, canAddModerator, onAddModeratorClose]);
  const m3: MemberM3Calls = {
    onCompact: props.onCompact,
    onRestart: props.onRestart,
    onStopTurn: props.onStopTurn,
    onStartFresh: props.onStartFresh,
    // The phone: Transcript shows the view "Agents" of the room under the
    // page of the card, so the card page closes first.
    onOpenAgent:
      phoneList && props.onOpenAgent !== undefined
        ? (memberId: string) => {
            host?.close(cardPageKey(memberId));
            props.onOpenAgent?.(memberId);
          }
        : props.onOpenAgent,
    onOpenEdit: canEdit ? openEdit : undefined,
  };

  // After a close of the template part, the focus goes back to its button.
  // The dialogs give it back themselves (`Modal`).
  const back = useRef<RefObject<HTMLButtonElement | null> | null>(null);
  useEffect(() => {
    if (open === "none" && back.current !== null) {
      back.current.current?.focus();
      back.current = null;
    }
  }, [open]);

  function close(from: "add" | "template"): void {
    if (from === "template") back.current = templateButton;
    setOpen("none");
  }

  /** The card or the small row of one member. */
  function renderRow(member: MemberView): JSX.Element {
    return (
      <MemberRow
        member={member}
        // The same object from `providers` and `activity` at each
        // render, so that `memo` of the card works.
        provider={providers.find((status) => status.id === member.provider)}
        activity={activity[member.id]}
        onRetry={retry}
        roomFullAuto={room.fullAuto}
        // The moderator has its own turn limit (design-m5 6.2, 16).
        turnLimit={
          member.isModerator
            ? room.settings.moderatorTurnsPerHour
            : room.settings.turnsPerAgentPerHour
        }
        worktree={reads[member.id]}
        roomClosed={roomClosed}
        onRemove={props.onRemove}
        onDeleteWorktree={props.onDeleteWorktree}
        onWorktreeChanged={refresh}
        onFocusLost={focusHeading}
        waiting={member.isModerator ? room.waiting : undefined}
        onReplace={canEdit && props.onSetModerator !== undefined ? openReplace : undefined}
        {...m3}
      />
    );
  }

  return (
    <div className="members-panel" ref={root}>
      <section aria-labelledby={headingId}>
        <h2 id={headingId} ref={heading} tabIndex={-1}>
          Room members
        </h2>
        <div className="members-panel-actions">
          {!roomClosed && (
            <button
              type="button"
              ref={addButton}
              aria-haspopup="dialog"
              onClick={() => setOpen("add")}
            >
              Add agent
            </button>
          )}
          <button
            type="button"
            ref={templateButton}
            aria-expanded={open === "template"}
            onClick={() => setOpen(open === "template" ? "none" : "template")}
          >
            Save as template
          </button>
        </div>
        {showAdd && (
          <AddAgent
            room={room}
            members={members}
            providers={providers}
            repo={props.repo}
            listModels={props.listModels}
            onAddAgent={props.onAddAgent}
            onClose={() => close("add")}
            returnFocus={[addButton, heading]}
            defaults={props.defaults}
            defaultsFailed={props.defaultsFailed === true}
            sessions={props.sessions}
          />
        )}
        {dialogShown !== null && props.onEdit !== undefined && props.readSettings !== undefined && (
          // The phone: the dialog of a card holds the page of the card, not
          // the room page under it (review of PR #608, decision 4).
          <CardGuard
            guard={
              phoneList && host?.openKey === cardPageKey(dialogShown.member.id)
                ? host.guard
                : undefined
            }
          >
            <EditAgent
              // A new member or use starts a new dialog.
              key={`${dialogShown.use}-${dialogShown.member.id}`}
              use={dialogShown.use}
              member={dialogShown.member}
              members={members}
              providers={providers}
              repo={props.repo}
              roomHasModerator={room.hasModerator}
              roomFullAuto={room.fullAuto}
              listModels={props.listModels}
              defaults={props.defaults}
              rules={props.rules}
              readSettings={props.readSettings}
              onEdit={props.onEdit}
              onSetModerator={props.onSetModerator}
              onClose={() => setMemberDialog(null)}
              returnFocus={[dialogOpener, heading]}
            />
          </CardGuard>
        )}
        {addModeratorShown && props.onSetModerator !== undefined && (
          <AddModerator
            members={members}
            roomId={room.id}
            providers={providers}
            listModels={props.listModels}
            defaults={props.defaults}
            onSetModerator={props.onSetModerator}
            onClose={() => onAddModeratorClose?.()}
            // First the control that opened it (`AddModerator` keeps it);
            // after an add the banner is gone, so the heading.
            returnFocus={[heading]}
          />
        )}
        {open === "template" && (
          <SaveTemplateDialog
            initialName={room.name}
            existingNames={props.templateNames}
            onSave={props.onSaveTemplate}
            onClose={() => close("template")}
          />
        )}
        {warnings.size > 0 && (
          <div className="members-warning-note">
            {room.fullAuto && (
              <p>
                <strong>This room is on Full auto.</strong> Each agent runs on Full auto, also an
                agent that you add. The moderator stays on Ask.
              </p>
            )}
            {warnings.has("full_auto") && (
              <p>
                <strong>Full auto:</strong> {FULL_AUTO_WARNING}
              </p>
            )}
            {warnings.has("full_auto_ending") && (
              <p>
                <strong>{FULL_AUTO_ENDING_TEXT}:</strong> {FULL_AUTO_ENDING_NOTE}
              </p>
            )}
            {warnings.has("unknown") && (
              <p>
                <strong>Safety unknown:</strong> {UNKNOWN_PRESET_NOTE}
              </p>
            )}
          </div>
        )}
        {members.length === 0 ? (
          <p className="muted">This room has no members.</p>
        ) : (
          // WebKit removes the list role of a list with no bullets, so set it again.
          // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
          <ul className="members-list" role="list">
            {memberOrder(members).map((member) => (
              <li key={member.id}>
                {phoneList && host !== null && hasCard(member) ? (
                  <>
                    <PhoneMemberRow
                      member={member}
                      roomFullAuto={room.fullAuto}
                      turnLimit={
                        member.isModerator
                          ? room.settings.moderatorTurnsPerHour
                          : room.settings.turnsPerAgentPerHour
                      }
                      onOpen={() => host.open(cardPageKey(member.id), member.name)}
                    />
                    <SubPage pageKey={cardPageKey(member.id)}>
                      <CardWarning member={member} roomFullAuto={room.fullAuto} />
                      {renderRow(member)}
                    </SubPage>
                  </>
                ) : (
                  renderRow(member)
                )}
              </li>
            ))}
          </ul>
        )}
        {/* Polite, and only for the states that need the user. See
            `useStateAnnouncements`. */}
        <p className="members-sr-only" role="status">
          {announcements.map((item) => (
            <span key={item.key}>{item.text} </span>
          ))}
        </p>
      </section>
      <ProviderList providers={providers} />
    </div>
  );
}

/**
 * The phone: one row of the list of members. A tap opens the card of the
 * member as a page. The row says the state and the safety in words.
 */
function PhoneMemberRow(props: {
  member: MemberView;
  roomFullAuto: boolean;
  turnLimit: number | null;
  onOpen: () => void;
}): JSX.Element {
  const { member } = props;
  const warning = memberWarning(member, props.roomFullAuto);
  const state =
    member.state === "held" ? holdText(member.hold, props.turnLimit) : stateLabel(member.state);
  return (
    <button
      type="button"
      className={`members-phone-row members-phone-row-${stateTone(member.state)}`}
      onClick={props.onOpen}
    >
      <span className="members-phone-row-name members-untrusted" dir="auto">
        {member.name}
      </span>{" "}
      <span className="members-phone-row-facts">
        <span className="members-untrusted" dir="auto">
          {member.isModerator ? "Moderator" : member.role.length > 0 ? member.role : "Agent"}
        </span>
        {" · "}
        {state}
        {warning !== null && (
          <>
            {" · "}
            <strong className="members-phone-row-warning">{badgeText(warning)}</strong>
          </>
        )}
      </span>
    </button>
  );
}

/** The phone: the full text of the safety badge of a card, on its page (no hover). */
function CardWarning(props: { member: MemberView; roomFullAuto: boolean }): JSX.Element | null {
  const warning = memberWarning(props.member, props.roomFullAuto);
  if (warning === null) return null;
  return (
    <p className="members-warning-note members-card-warning">
      <strong>{badgeText(warning)}:</strong> {badgeWarning(warning)}
    </p>
  );
}

/** How a member shows in the list. */
type RowKind = "card" | "you" | "external";

function rowKind(member: MemberView): RowKind {
  switch (member.kind) {
    case "agent":
      return "card";
    case "human":
      return "you";
    case "external":
      // External members are deferred (PRD 6.5). Show the name only.
      return "external";
    default:
      return unknownKind(member.kind);
  }
}

/**
 * A member kind that this version does not know. The app can run it, so it
 * gets a full card with its state and its safety badge (`presetWarning`).
 */
function unknownKind(_kind: never): RowKind {
  return "card";
}

function MemberRow(
  props: {
    member: MemberView;
    provider: ProviderStatus | undefined;
    activity: MemberActivity | undefined;
    onRetry: (memberId: string) => Promise<boolean>;
    /** The room switch "Full auto for every agent" (#500). */
    roomFullAuto: boolean;
    turnLimit: number | null;
    worktree: WorktreeRead | undefined;
    roomClosed: boolean;
    onRemove: (memberId: string) => Promise<void>;
    onDeleteWorktree: (memberId: string, force: boolean) => Promise<void>;
    onWorktreeChanged: (memberId: string) => void;
    onFocusLost: () => void;
    waiting: number | undefined;
    onReplace: ((memberId: string) => void) | undefined;
  } & MemberM3Calls,
): JSX.Element {
  const { member } = props;
  if (isRemoved(member)) {
    return (
      <RemovedRow
        member={member}
        worktree={props.worktree}
        roomClosed={props.roomClosed}
        onDeleteWorktree={props.onDeleteWorktree}
        onWorktreeChanged={props.onWorktreeChanged}
      />
    );
  }
  switch (rowKind(member)) {
    case "card":
      return (
        <MemberCard
          member={member}
          provider={props.provider}
          activity={props.activity}
          onRetry={props.onRetry}
          roomFullAuto={props.roomFullAuto}
          turnLimit={props.turnLimit}
          worktree={props.worktree}
          roomClosed={props.roomClosed}
          // Only an agent can be removed (the hub refuses each other kind).
          // The moderator is replaced, never removed (design-m5 13.1).
          onRemove={member.kind === "agent" && !member.isModerator ? props.onRemove : undefined}
          waiting={props.waiting}
          onReplace={props.onReplace}
          onDeleteWorktree={props.onDeleteWorktree}
          onWorktreeChanged={props.onWorktreeChanged}
          onFocusLost={props.onFocusLost}
          onCompact={props.onCompact}
          onRestart={props.onRestart}
          onStopTurn={props.onStopTurn}
          onStartFresh={props.onStartFresh}
          onOpenAgent={props.onOpenAgent}
          onOpenEdit={props.onOpenEdit}
        />
      );
    case "you":
      return <SmallRow name={member.name} note="you" />;
    case "external":
      return <SmallRow name={member.name} note="external member" />;
  }
}

/**
 * A removed member: one small row, and its worktree with Delete worktree
 * (the worktree stays on disk after a remove, PRD F2).
 */
function RemovedRow(props: {
  member: MemberView;
  worktree: WorktreeRead | undefined;
  roomClosed: boolean;
  onDeleteWorktree: (memberId: string, force: boolean) => Promise<void>;
  onWorktreeChanged: (memberId: string) => void;
}): JSX.Element {
  const { member } = props;
  const facts = worktreeFacts(member, props.worktree);
  const row = <SmallRow name={member.name} note="removed" />;
  if (facts.length === 0) {
    return row;
  }
  return (
    <div className="members-removed">
      {row}
      <dl className="member-facts">
        <FactRows facts={facts} />
      </dl>
      {canDeleteWorktree(member, props.roomClosed, props.worktree) && (
        <DeleteWorktreeControl
          member={member}
          read={props.worktree}
          onDeleteWorktree={props.onDeleteWorktree}
          onDone={props.onWorktreeChanged}
        />
      )}
    </div>
  );
}

/** One small row with no state: the human, a removed member. */
function SmallRow(props: { name: string; note: string }): JSX.Element {
  return (
    <p className="members-row">
      <span className="members-row-name members-untrusted" dir="auto">
        {props.name}
      </span>{" "}
      <span className="muted">({props.note})</span>
    </p>
  );
}

/** One announcement of the live region: a member that went to a state that needs the user. */
type Announcement = { key: number; id: string; state: MemberState; text: string };

/** A Retry of a member, from the click until the first new value of the member decides. */
type RetryMark = { replied: boolean; errorAgain: boolean };

/**
 * The polite live region (design 8.4). It announces a member with a card that
 * goes to a state that needs the user (`stateIsAnnounced`). It is silent at
 * the first render, for a member with no earlier value, and when `running`
 * and `idle` change at each turn.
 *
 * - Each announcement is a new element, so the same text is announced again
 *   (a second error).
 * - After a Retry, a new value of the member that is still in `error` is
 *   announced again, also when `starting` and `error` arrive in one render.
 *   A change of the member while the call runs (for example its pending
 *   count) can then give one more announcement of a state that the card
 *   also shows.
 * - The region keeps only the announcements that are still true: when a
 *   member leaves the state, its element goes away. A screen reader does not
 *   announce a removal.
 *
 * Returns the announcements and the Retry function for the cards.
 */
function useStateAnnouncements(
  members: MemberView[],
  onRetry: (memberId: string) => Promise<void>,
): { announcements: Announcement[]; retry: (memberId: string) => Promise<boolean> } {
  const previous = useRef<Map<string, MemberView> | null>(null);
  const marks = useRef(new Map<string, RetryMark>());
  const nextKey = useRef(0);
  const latest = useRef(members);
  const [announcements, setAnnouncements] = useState<Announcement[]>([]);

  useLayoutEffect(() => {
    latest.current = members;
  }, [members]);

  const announce = useCallback((said: MemberView[]) => {
    setAnnouncements((last) => {
      const now = new Map(latest.current.map((member) => [member.id, member]));
      const kept = last.filter(
        (item) =>
          !said.some((member) => member.id === item.id) && now.get(item.id)?.state === item.state,
      );
      const added = said.map((member) => {
        nextKey.current += 1;
        return {
          key: nextKey.current,
          id: member.id,
          state: member.state,
          text: `${member.name}: ${stateLabel(member.state)}.`,
        };
      });
      return added.length === 0 && kept.length === last.length ? last : [...kept, ...added];
    });
  }, []);

  const retry = useCallback(
    async (memberId: string) => {
      marks.current.set(memberId, { replied: false, errorAgain: false });
      try {
        await onRetry(memberId);
      } catch (reason: unknown) {
        // The card shows the error of the call itself (`role="alert"`).
        marks.current.delete(memberId);
        throw reason;
      }
      const mark = marks.current.get(memberId);
      if (mark === undefined) {
        return false;
      }
      const member = latest.current.find((item) => item.id === memberId);
      if (mark.errorAgain && member?.state === "error" && hasCard(member)) {
        // The member went to `error` again before the reply: the result has
        // come. The card then does not wait for another value.
        marks.current.delete(memberId);
        announce([member]);
        return true;
      }
      mark.replied = true;
      return false;
    },
    [onRetry, announce],
  );

  // A layout effect, so that the marks change in the commit that shows the
  // new value: a Retry reply can run between that commit and the passive
  // effects (a separate task), and it must see the mark.
  useLayoutEffect(() => {
    const before = previous.current;
    previous.current = new Map(members.map((member) => [member.id, member]));
    if (before === null) {
      return;
    }
    const said: MemberView[] = [];
    for (const member of members) {
      const old = before.get(member.id);
      if (!hasCard(member) || old === undefined || old === member) {
        continue;
      }
      const mark = marks.current.get(member.id);
      let again = false;
      if (mark !== undefined) {
        if (member.state !== "error") {
          marks.current.delete(member.id);
        } else if (mark.replied) {
          marks.current.delete(member.id);
          again = true;
        } else {
          mark.errorAgain = true;
        }
      }
      if (stateIsAnnounced(member.state) && (old.state !== member.state || again)) {
        said.push(member);
      }
    }
    announce(said);
  }, [members, announce]);

  return { announcements, retry };
}

/** A member that is not removed and has a card. */
function hasCard(member: MemberView): boolean {
  return !isRemoved(member) && rowKind(member) === "card";
}

/** Gives its children the guard of the card page, when there is one. */
function CardGuard(props: {
  guard: PageGuard | null | undefined;
  children: ReactNode;
}): JSX.Element {
  if (props.guard === undefined) return <>{props.children}</>;
  return (
    <PageGuardContext.Provider value={props.guard}>{props.children}</PageGuardContext.Provider>
  );
}
