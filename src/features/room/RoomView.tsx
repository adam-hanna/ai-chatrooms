import {
  type JSX,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { ApprovalRuleView } from "../../bindings/ApprovalRuleView";
import type { DecisionDraft } from "../../bindings/DecisionDraft";
import type { ExportFormat } from "../../bindings/ExportFormat";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageDraft } from "../../bindings/MessageDraft";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewMember } from "../../bindings/NewMember";
import type { NewModerator } from "../../bindings/NewModerator";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import type { RoomAction } from "../../bindings/RoomAction";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { RoomPatch } from "../../bindings/RoomPatch";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { SessionOption } from "../../bindings/SessionOption";
import type { WorktreeStatus } from "../../bindings/WorktreeStatus";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { useDataRevision } from "../../state/dataSignals";
import { isRemoved } from "../../state/members";
import { eventsMissing, type RoomCache } from "../../state/reducer";
import type { RulesApi, SessionsApi } from "../agentForm/AgentForm";
import { AgentView } from "../agentView/AgentView";
import { agentViewApi } from "../agentView/api";
import type { AgentViewApi } from "../agentView/controller";
import { Composer } from "../composer/Composer";
import { MembersPanel, type ModeratorDialogProps } from "../members/MembersPanel";
import { PresetWarningBadge, ROOM_FULL_AUTO_WARNING } from "../members/PresetWarningBadge";
import type { PresetWarning } from "../members/presetWarning";
import { roomWarnings } from "../members/presetWarning";
import {
  FULL_AUTO_OFF_TIMING,
  FULL_AUTO_SWITCH_LABEL,
  FULL_AUTO_TIMING,
  FullAutoSwitch,
} from "../roomSettings/FullAutoSwitch";
import { RoomActions } from "../roomSettings/RoomActions";
import { RoomSettings } from "../roomSettings/RoomSettings";
import { SubPage, useSubPageHost } from "../roomSettings/subPage";
import { activeModerator, waitingCount, waitingCountText } from "../timeline/describe";
import { Timeline } from "../timeline/Timeline";
import {
  NOT_TRUSTED_EXPLAINED,
  NOT_TRUSTED_INDICATOR,
  RepoTrustPanel,
  TRUST_CHANGED,
  TRUST_UNKNOWN,
  TRUST_UNKNOWN_EXPLAINED,
} from "../trust/RepoTrust";
import { gateBanner, ModeratorBanner, NoModeratorBanner } from "./GateBanners";
import { RoomControls } from "./RoomControls";
import {
  CLOSE_PROPOSED_SIGN,
  CLOSE_PROPOSED_TEXT,
  hasOpenProposal,
  newMessagesText,
  pauseReasonText,
  roomStateLabel,
  unreadCount,
} from "./roomText";
import { BadgeHint, TapHint } from "./TapHint";
import "./room.css";
import "./room.phone.css";

/**
 * The paging props of `Timeline` (design 8.4). They are optional: a
 * `Timeline` that does not read them ignores them.
 */
export type TimelinePaging = {
  /** Reads the page before the oldest message. Rejects with a `CoreError`. */
  onLoadOlder?: () => Promise<void>;
  /** `true` when the core has messages older than the first one in `messages`. */
  hasOlder?: boolean;
};

/**
 * The M2 props of `Timeline` (docs/design-m2.md, section 11.5). `RoomView`
 * passes them with a spread, so that a `Timeline` that does not declare them
 * yet still builds.
 */
export type TimelineRoomProps = {
  events: RoomEventView[];
  room: RoomSummary;
  onDecide: (seq: number, decision: DecisionDraft) => Promise<void>;
  onContinue: (seq: number) => Promise<void>;
  onAnswerClose: (accept: boolean) => Promise<void>;
};

/** The M2 props of `MembersPanel` (docs/design-m2.md, section 11.5), passed with a spread. */
export type MembersRoomProps = {
  room: RoomSummary;
  /** `RoomView` reads it once with `inspect_repo`. `null` with no repository or before the answer. */
  repo: RepoInfo | null;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  worktreeStatus: (memberId: string) => Promise<WorktreeStatus>;
  onAddAgent: (member: NewMember) => Promise<void>;
  onRemove: (memberId: string) => Promise<void>;
  onDeleteWorktree: (memberId: string, force: boolean) => Promise<void>;
  onSaveTemplate: (name: string, replace: boolean) => Promise<void>;
  /** The names of the templates that exist: Save as template asks before it replaces one. */
  templateNames: readonly string[];
};

/**
 * The M3 props of `MembersPanel` (docs/design-m3.md, section 13.5), passed
 * with a spread. `defaults`, `sessions` and `rules` are for the agent form
 * of Add agent and of the Edit dialog (`AgentForm`, section 13.5): the panel
 * gives them to the form. A `MembersPanel` that does not declare them yet
 * still builds.
 */
export type MembersM3Props = {
  onCompact: (memberId: string, keep: string | null) => Promise<void>;
  onRestart: (memberId: string) => Promise<void>;
  onStopTurn: (memberId: string) => Promise<void>;
  onStartFresh: (memberId: string) => Promise<void>;
  /** `expectedPreset`: the preset that the Edit form loaded (phone issue 1.3). */
  onEdit: (
    memberId: string,
    settings: AgentSettings,
    expectedPreset: PermissionPreset,
  ) => Promise<void>;
  /** The Edit dialog: the current settings of an agent, with its prompt (`get_member_settings`). */
  readSettings: (memberId: string) => Promise<AgentSettings>;
  /** Shows the view "Agents" with this agent. */
  onOpenAgent: (memberId: string) => void;
  /** The defaults for new agents, or `undefined` before the first read (as `AgentForm` takes them). */
  defaults: AgentDefaults | undefined;
  /** The last read of the defaults failed: Add agent says that it uses the built-in defaults. */
  defaultsFailed: boolean;
  /** Add agent, "Existing session": the sessions of a provider. */
  sessions: SessionsApi;
  /** The Edit dialog: the "Always allow" rules of a member. */
  rules: RulesApi;
};

/**
 * A request of the view "Agents" to put `@name` into the composer
 * ("Message this agent", docs/design-agent-view.md, section 3.1), passed to
 * `Composer` with a spread. `key` changes at each request. A `Composer` that
 * does not declare it yet ignores it.
 */
export type ComposerM3Props = { mention: { name: string; key: number } | null };

/**
 * The calls of one room (docs/design-m2.md, sections 11.1 and 11.5). The app
 * binds each one to the room. Each one rejects with a `CoreError`, and the
 * part that sent it shows the message near its control.
 */
export type RoomCalls = {
  setRoomState: (action: RoomAction) => Promise<void>;
  updateRoom: (patch: RoomPatch) => Promise<void>;
  /** #500: the room switch. `expected` is the value that the form loaded. Rejects with a `CoreError`. */
  setRoomFullAuto: (on: boolean, expected: boolean) => Promise<void>;
  decide: (seq: number, decision: DecisionDraft) => Promise<void>;
  continueMessage: (seq: number) => Promise<void>;
  answerClose: (accept: boolean) => Promise<void>;
  addAgent: (member: NewMember) => Promise<void>;
  removeMember: (memberId: string) => Promise<void>;
  deleteWorktree: (memberId: string, force: boolean) => Promise<void>;
  saveTemplate: (name: string, replace: boolean) => Promise<void>;
  inspectRepo: (path: string) => Promise<RepoInfo>;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  worktreeStatus: (memberId: string) => Promise<WorktreeStatus>;
  // M3 (docs/design-m3.md, sections 13.1 and 13.5).
  compactMember: (memberId: string, keep: string | null) => Promise<void>;
  restartMember: (memberId: string) => Promise<void>;
  stopTurn: (memberId: string) => Promise<void>;
  startFresh: (memberId: string) => Promise<void>;
  editMember: (
    memberId: string,
    settings: AgentSettings,
    expectedPreset: PermissionPreset,
  ) => Promise<void>;
  memberSettings: (memberId: string) => Promise<AgentSettings>;
  listSessions: (provider: string) => Promise<SessionOption[]>;
  describeSession: (provider: string, sessionId: string) => Promise<SessionOption>;
  listRules: (memberId: string) => Promise<ApprovalRuleView[]>;
  revokeRule: (ruleId: string) => Promise<void>;
  // M4 (docs/design-m4.md, sections 8.2, 8.3 and 14.3): the room actions.
  /** Exports the room. The core opens the save panel. `null`: the user cancelled. */
  exportRoom: (format: ExportFormat) => Promise<ExportReceipt | null>;
  /** Deletes the room. The core refuses a room that is not closed. */
  deleteRoom: () => Promise<void>;
  // Issue #370 (docs/design-m4.md, section 20.6): the trust of the settings
  // of the repository of the room, and of the folder of an adopted session.
  getRepoTrust: (path: string) => Promise<RepoTrustInfo>;
  setRepoTrust: (path: string, trusted: boolean) => Promise<RepoTrustInfo>;
  // M5 (docs/design-m5.md, section 15.7): Add moderator and Replace.
  setModerator: (moderator: NewModerator) => Promise<void>;
};

export type RoomViewProps = {
  summary: RoomSummary;
  room: RoomCache;
  providers: ProviderStatus[];
  /** The error of the last read of the missing messages, or `null`. */
  messagesError: CoreError | null;
  /** The error of the last read of the providers, or `null`. */
  providersError: CoreError | null;
  /**
   * The error of a read of the room or of the list of rooms while the room
   * shows (a resync), or `null`. Some changes can then be missing.
   */
  roomError: CoreError | null;
  /** Reads the page before the oldest cached message. */
  onLoadOlder: () => Promise<void>;
  /**
   * Gets `false` when the view "Agents" replaces the chat, and `true` when the
   * chat shows: at the start and when it comes back. The app marks messages
   * as read only while the chat shows (docs/design-m2.md, section 11.3).
   */
  onChatShown?: (roomId: string, shown: boolean) => void;
  onSend: (draft: MessageDraft) => Promise<unknown>;
  onRetry: (memberId: string) => Promise<void>;
  /** Does each failed read again. */
  onReload: () => Promise<void>;
  calls: RoomCalls;
  /** The names of the templates that exist (`list_templates`). None when it is not given. */
  templateNames?: readonly string[];
  // M3 (docs/design-m3.md, section 13.3).
  /** The defaults for new agents, or `null` (the default) before the first read. */
  agentDefaults?: AgentDefaults | null;
  /** The last read of the defaults failed. */
  agentDefaultsFailed?: boolean;
  /** The calls of the core that the view "Agents" makes. A test gives a fake. */
  agentApi?: AgentViewApi;
  /**
   * The phone form (docs/design-phone.md, section 14.2): the Back button of
   * the page of the room. The desktop has none.
   */
  onBack?: () => void;
  /**
   * The phone form: `false` while another page lies over the page of the
   * room. The page stays mounted, so the draft, the view and the place in
   * the timeline stay; the chat does not show, so the room is not marked
   * read. The desktop gives none (`true`).
   */
  shown?: boolean;
  /**
   * The phone form: the open approval requests of all rooms, for the line of
   * the header that stays in view on a phone on its side (section 14.2).
   */
  requests?: { count: number; onOpen: () => void };
};

/**
 * The views in the middle of the room (docs/design-agent-view.md, section
 * 3.1). `members` only in the phone form, where the right column has no place
 * (docs/design-phone.md, section 14.2).
 */
type MiddleView = "chat" | "agents" | "members";

/** One fact of the chat on the button Chat: the words that show, and the full text. */
type ChatSign = { short: string; long: string };

const NO_NAMES: readonly string[] = [];

/**
 * One room (PRD 11): the chat (the timeline with the composer below it) or
 * the output of one agent in the centre, and the members on the right.
 *
 * The switch "Chat" and "Agents" is above the two views
 * (docs/design-agent-view.md, section 3.1). The views lie in the same place.
 * The one that does not show keeps its layout (`room.css`), so that it keeps
 * its scroll position, its filters and an unsent draft. The view "Agents"
 * starts when the human opens it the first time.
 *
 * The seams of `Timeline`, `Composer` and `MembersPanel` (design 8.4). This
 * component owns the layout, and each part fills its slot:
 *
 * - Timeline slot: a flex column box with a fixed height that does not
 *   scroll. The root element of `Timeline` fills it (`flex: 1 1 auto;
 *   min-height: 0`) and owns its scrolling (`overflow-y: auto`), for example
 *   with a ref to that root element.
 * - Composer slot: below the timeline, with the height of its content. It
 *   does not scroll.
 * - Members slot: a box with a fixed height that scrolls (`overflow-y: auto`).
 *   `MembersPanel` needs no scroll code.
 *
 * `Composer` gets the members that are not removed. `MembersPanel` gets each
 * member, also a removed one: it must not show a removed member as active
 * (`isRemoved` in `src/state/members.ts`).
 *
 * The props of the parts are their whole contract. No part reads a class
 * name or an element of this file.
 *
 * The header holds the room controls (Pause or Resume, Close, Reopen, Room
 * settings), the room actions (`RoomActions`, M4: Export and Delete room)
 * and the reason of a pause. Room settings opens `RoomSettings` below the
 * controls. `RoomActions` shows for each room state, also for a closed room. The app mounts one `RoomView` for each room (a `key`),
 * so a switch of the room starts each local state again.
 */
export function RoomView(props: RoomViewProps): JSX.Element {
  const { summary, room, onSend, calls } = props;
  const heading = useRef<HTMLHeadingElement>(null);
  const [localSettingsOpen, setSettingsOpen] = useState(false);
  // The phone form with the shell (phone issue 3.3; review of PR #608,
  // decision 3): the room settings are a sub page, not a part of the menu.
  const subPages = useSubPageHost();
  const settingsPage = platform.form === "phone" && subPages !== null;
  const settingsKey = `room-settings:${summary.id}`;
  const settingsOpen = settingsPage ? subPages.openKey === settingsKey : localSettingsOpen;
  // The phone form: the menu of the room actions is open.
  const [menuOpen, setMenuOpen] = useState(false);
  // M5 (docs/design-m5.md, sections 15.3 and 15.7): the Add moderator dialog
  // is open. The button of the banner opens it, and `MembersPanel` shows it.
  const [addModeratorOpen, setAddModeratorOpen] = useState(false);
  const addModeratorButton = useRef<HTMLButtonElement>(null);
  // `MembersPanel` can call it more than one time (also when the dialog
  // cannot show): each call only sets the state to closed.
  const onAddModeratorClose = useCallback(() => setAddModeratorOpen(false), []);
  // A closed room has no settings (`update_room` needs `running` or
  // `paused`). Close them, so that Reopen does not bring them back.
  const closeSubPage = subPages?.close;
  useEffect(() => {
    if (summary.state === "closed") {
      setSettingsOpen(false);
      closeSubPage?.(settingsKey);
    }
  }, [summary.state, closeSubPage, settingsKey]);
  const repo = useRepo(summary.repoPath, calls.inspectRepo);
  // Issue #370: the folders whose trust applies to the agents of the room:
  // the repository of the room, and the folder of each adopted session that
  // works elsewhere (an agent with a worktree uses the repository).
  const folders = useMemo(
    () => trustFolders(summary.repoPath, room.members),
    [summary.repoPath, room.members],
  );
  const trust = useTrust(folders, calls.getRepoTrust);
  // A folder with no root (it does not exist) is not trusted either
  // (docs/design-m4.md, section 20.2), so it also shows the indicator.
  const notTrusted = folders.some((folder) => {
    const info = trust.infos[folder.path];
    return info !== undefined && !info.trusted;
  });
  // Issue #444: a failed read shows its own text, not nothing.
  const trustUnknown = folders.some(
    (folder) => trust.infos[folder.path] === undefined && trust.failed[folder.path] === true,
  );
  // Each member, also a removed one, for the members panel (it shows a
  // removed member as removed). The composer gets only the members that can
  // get a message.
  const members = useMemo(() => Object.values(room.members), [room.members]);
  const activeMembers = useMemo(() => members.filter((member) => !isRemoved(member)), [members]);
  // The safety badges of the room. The rule fails closed: an agent with no
  // preset or an unknown preset shows "Safety unknown" (`roomWarnings`, the
  // same rule as the member cards).
  // #500: with the room switch on, the badge of the switch takes the place
  // of the badge "Full auto" of the agents: it says the same, and more.
  const fullAuto = summary.fullAuto;
  // The agents that the switch changes: each active agent but the moderator.
  const switchedAgents = useMemo(
    () =>
      activeMembers
        .filter((member) => member.kind === "agent" && !member.isModerator)
        .map((member) => member.name),
    [activeMembers],
  );
  const warnings = useMemo(() => {
    const found = roomWarnings(members, fullAuto);
    return fullAuto ? found.filter((warning) => warning !== "full_auto") : found;
  }, [members, fullAuto]);
  // The first `seq` is 1 and the log has no gap, so a first cached `seq`
  // above 1 means that older messages exist.
  const paging: TimelinePaging = {
    onLoadOlder: props.onLoadOlder,
    // Older messages, or room events of the cached messages (docs/design-m2.md, 11.3).
    hasOlder: (room.messages[0]?.seq ?? 1) > 1 || eventsMissing(room),
  };
  const send = useCallback(
    async (draft: MessageDraft) => {
      await onSend(draft);
    },
    [onSend],
  );

  // The room replaces the wizard or another room. Move the focus to its heading.
  useEffect(() => {
    heading.current?.focus();
  }, []);

  const timelineRoom: TimelineRoomProps = {
    events: room.events,
    room: summary,
    onDecide: calls.decide,
    onContinue: calls.continueMessage,
    onAnswerClose: calls.answerClose,
  };
  const membersRoom: MembersRoomProps = {
    room: summary,
    repo,
    listModels: calls.listModels,
    worktreeStatus: calls.worktreeStatus,
    onAddAgent: calls.addAgent,
    onRemove: calls.removeMember,
    onDeleteWorktree: calls.deleteWorktree,
    onSaveTemplate: calls.saveTemplate,
    templateNames: props.templateNames ?? NO_NAMES,
  };
  const membersM5: ModeratorDialogProps = {
    onSetModerator: calls.setModerator,
    addModeratorOpen,
    onAddModeratorClose,
  };
  const moderator = useMemo(() => activeModerator(room.members), [room.members]);
  const banner = gateBanner(summary, moderator);
  useGateFocus(addModeratorOpen, banner, addModeratorButton, heading);
  const sessions = useMemo<MembersM3Props["sessions"]>(
    () => ({
      // The sessions of the provider in the folder of this room.
      listSessions: (_roomId, provider) => calls.listSessions(provider),
      describeSession: calls.describeSession,
      // Issue #370: the switch for a session in another folder.
      trust: { getRepoTrust: calls.getRepoTrust, setRepoTrust: calls.setRepoTrust },
    }),
    [calls],
  );
  const rules = useMemo<MembersM3Props["rules"]>(
    () => ({ listRules: calls.listRules, revokeRule: calls.revokeRule }),
    [calls],
  );
  const [middle, setMiddle] = useState<MiddleView>("chat");
  const [agentsOpened, setAgentsOpened] = useState(false);
  const [agentId, setAgentId] = useState<string | null>(null);
  const [agentFocus, setAgentFocus] = useState(0);
  const showAgents = useCallback(() => {
    setMiddle("agents");
    setAgentsOpened(true);
  }, []);
  const onOpenAgent = useCallback(
    (memberId: string) => {
      setAgentId(memberId);
      showAgents();
      setAgentFocus((key) => key + 1);
    },
    [showAgents],
  );
  const membersM3: MembersM3Props = {
    onCompact: calls.compactMember,
    onRestart: calls.restartMember,
    onStopTurn: calls.stopTurn,
    onStartFresh: calls.startFresh,
    onEdit: calls.editMember,
    readSettings: calls.memberSettings,
    onOpenAgent,
    defaults: props.agentDefaults ?? undefined,
    defaultsFailed: props.agentDefaultsFailed === true,
    sessions,
    rules,
  };
  // "Message this agent": the chat shows, and the composer gets `@name`.
  const [mention, setMention] = useState<ComposerM3Props["mention"]>(null);
  const composerM3: ComposerM3Props = { mention };
  const onMessage = useCallback((name: string) => {
    setMiddle("chat");
    setMention((current) => ({ name, key: (current?.key ?? 0) + 1 }));
  }, []);
  // While Agents shows, the button Chat says what the human does not see in
  // the timeline: the new messages, the messages that wait for a decision,
  // and an open close proposal. The core sends no desktop notice while the
  // window has the focus, so this button is the only sign.
  const { onChatShown } = props;
  const pageShown = props.shown !== false;
  useEffect(() => {
    onChatShown?.(summary.id, pageShown && middle === "chat");
  }, [middle, onChatShown, summary.id, pageShown]);
  const waiting = waitingCount(summary);
  const signs: ChatSign[] = [];
  if (middle !== "chat") {
    const unread = unreadCount(summary);
    if (unread > 0) signs.push({ short: `${unread} new`, long: newMessagesText(unread) });
    if (waiting > 0) signs.push({ short: `${waiting} waiting`, long: waitingCountText(waiting) });
    if (hasOpenProposal(summary)) {
      signs.push({ short: CLOSE_PROPOSED_SIGN, long: CLOSE_PROPOSED_TEXT });
    }
  }
  const pauseReason = summary.state === "paused" ? pauseReasonText(summary.pauseReason) : null;
  // A closed room has no settings: `update_room` needs `running` or `paused`.
  const showSettings = settingsOpen && summary.state !== "closed";

  const closeSettings = () => {
    if (settingsPage) subPages.close(settingsKey);
    else setSettingsOpen(false);
  };
  const settingsContent = showSettings && (
    <section className="room-settings-slot" aria-label="Room settings">
      <RoomSettings room={summary} onSave={calls.updateRoom} onClose={closeSettings} />
      {/* #500: its own command, apart from the save of the form. */}
      <section className="room-full-auto" aria-label={FULL_AUTO_SWITCH_LABEL}>
        <FullAutoSwitch
          on={summary.fullAuto}
          agentNames={switchedAgents}
          timing={FULL_AUTO_TIMING}
          offTiming={FULL_AUTO_OFF_TIMING}
          onChange={calls.setRoomFullAuto}
          writeItem={{
            key: `full-auto:${summary.id}`,
            what: `Full auto of the room ${summary.name} was not changed`,
            roomId: summary.id,
          }}
        />
      </section>
      {folders.map((folder) => (
        <RepoTrustPanel
          key={folder.path}
          path={folder.path}
          title={folder.title}
          api={calls}
          existing={true}
          onChange={trust.update}
          version={trust.version}
        />
      ))}
    </section>
  );
  const roomControls = (
    <RoomControls
      room={summary}
      settingsOpen={showSettings}
      onAction={calls.setRoomState}
      onToggleSettings={() => {
        if (!settingsPage) setSettingsOpen((open) => !open);
        else if (settingsOpen) subPages.close(settingsKey);
        else subPages.open(settingsKey, "Room settings");
      }}
    />
  );
  const roomActions = (
    // M4: Export and Delete room (Delete only for a closed room).
    <RoomActions
      room={summary}
      members={members}
      onExport={calls.exportRoom}
      onDelete={calls.deleteRoom}
    />
  );
  const brief = summary.brief.length > 0 && (
    // A long brief scrolls in a box of some lines, so that it cannot
    // take the height of the timeline. The box takes the focus, so that
    // the keyboard can scroll it (WCAG 2.1.1).
    // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus.
    <section className="room-brief" aria-label="Brief" tabIndex={0}>
      {summary.brief}
    </section>
  );
  const notices = (
    <>
      {props.roomError !== null && (
        <div className="notice notice-error" role="alert">
          <span>
            The room could not be read again, so some changes can be missing:{" "}
            {errorText(props.roomError)}
          </span>{" "}
          <button type="button" onClick={() => void props.onReload()}>
            Read again
          </button>
        </div>
      )}
      {room.stale && props.messagesError === null && (
        <p className="notice" role="status">
          Reading the missing messages…
        </p>
      )}
      {props.messagesError !== null && (
        <div className="notice notice-error" role="alert">
          <span>Some messages could not be read: {errorText(props.messagesError)}</span>{" "}
          <button type="button" onClick={() => void props.onReload()}>
            Read again
          </button>
        </div>
      )}
      {banner === "no_moderator" && (
        <NoModeratorBanner buttonRef={addModeratorButton} onAdd={() => setAddModeratorOpen(true)} />
      )}
      {banner === "cannot_run" && moderator !== null && (
        <ModeratorBanner
          moderator={moderator}
          waiting={summary.waiting}
          turnLimit={summary.settings.moderatorTurnsPerHour}
          onRetry={props.onRetry}
        />
      )}
    </>
  );
  const chatView = (
    <div className="room-view" hidden={middle !== "chat"}>
      <div className="room-timeline-slot">
        <Timeline
          messages={room.messages}
          members={room.members}
          active={pageShown && middle === "chat"}
          {...paging}
          {...timelineRoom}
        />
      </div>
      <div className="room-composer">
        {/* PRD F7: a paused room keeps the messages queued, so only a closed room refuses a post. */}
        <Composer
          members={activeMembers}
          disabled={summary.state === "closed"}
          roomRunning={summary.state === "running"}
          roomId={summary.id}
          onSend={send}
          {...composerM3}
        />
      </div>
    </div>
  );
  const agentsView = agentsOpened && (
    <div className="room-view" hidden={middle !== "agents"}>
      <AgentView
        members={members}
        active={pageShown && middle === "agents"}
        selected={agentId}
        onSelect={setAgentId}
        focusKey={agentFocus}
        api={props.agentApi ?? agentViewApi}
        onMessage={onMessage}
        onStopTurn={calls.stopTurn}
      />
    </div>
  );
  const membersContent = (
    <>
      {props.providersError !== null && (
        <div className="notice notice-error" role="alert">
          <span>The providers could not be read: {errorText(props.providersError)}</span>{" "}
          <button type="button" onClick={() => void props.onReload()}>
            Try again
          </button>
        </div>
      )}
      <MembersPanel
        members={members}
        providers={props.providers}
        activity={room.activity}
        onRetry={props.onRetry}
        {...membersRoom}
        {...membersM3}
        {...membersM5}
      />
    </>
  );

  if (platform.form === "phone") {
    return (
      <PhoneRoom
        summary={summary}
        heading={heading}
        onBack={props.onBack}
        requests={props.requests}
        middle={middle}
        onMiddle={(view) => (view === "agents" ? showAgents() : setMiddle(view))}
        signs={signs}
        pauseReason={pauseReason}
        warnings={warnings}
        notTrusted={notTrusted}
        trustUnknown={trustUnknown}
        trustChanged={trust.changed}
        switchedAgents={switchedAgents}
        onFullAutoOff={() => calls.setRoomFullAuto(false, true)}
        menuOpen={menuOpen}
        onMenu={setMenuOpen}
        menu={
          <>
            {roomControls}
            {roomActions}
            <p className="room-cost">
              Moderator turns: {summary.moderatorTurns}. {moderatorTurnsTitle(summary.turnsUsed)}
            </p>
            {brief}
            {settingsPage ? (
              <SubPage pageKey={settingsKey}>{settingsContent}</SubPage>
            ) : (
              settingsContent
            )}
          </>
        }
        notices={notices}
        chatView={chatView}
        agentsView={agentsView}
        membersContent={membersContent}
      />
    );
  }

  return (
    <div className="room">
      <header className="room-header">
        <h1 ref={heading} tabIndex={-1}>
          {summary.name}
        </h1>
        <span className={`badge room-state room-state-${summary.state}`}>
          {roomStateLabel(summary)}
        </span>
        {pauseReason !== null && <span className="room-pause-reason">{pauseReason}</span>}
        {/* M5 (design-m5 15.5): the cost of the gate. */}
        {/* The title is for the pointer; a screen reader reads the hidden
            text once, and not the title of the visible part. */}
        <span className="room-cost">
          <span aria-hidden="true" title={moderatorTurnsTitle(summary.turnsUsed)}>
            Moderator turns: {summary.moderatorTurns}
          </span>
          <span className="room-sr-only">
            Moderator turns: {summary.moderatorTurns}. {moderatorTurnsTitle(summary.turnsUsed)}
          </span>
        </span>
        {fullAuto && <PresetWarningBadge warning="room" />}
        {warnings.map((warning) => (
          <PresetWarningBadge key={warning} warning={warning} />
        ))}
        {notTrusted && (
          // Quiet, not a warning badge: "not trusted" is the safe default.
          <span className="repo-trust-indicator" title={NOT_TRUSTED_EXPLAINED}>
            {NOT_TRUSTED_INDICATOR}
            <span className="repo-trust-hidden">. {NOT_TRUSTED_EXPLAINED}</span>
          </span>
        )}
        {trustUnknown && (
          <span className="repo-trust-indicator" title={TRUST_UNKNOWN_EXPLAINED}>
            {TRUST_UNKNOWN}
            <span className="repo-trust-hidden">. {TRUST_UNKNOWN_EXPLAINED}</span>
          </span>
        )}
        {trust.changed && (
          // A running agent keeps the rule of its start.
          <span className="repo-trust-indicator" role="status">
            {TRUST_CHANGED}
          </span>
        )}
        {roomControls}
        {/* M4: Export and Delete room (Delete only for a closed room). It
            shows nothing until issue 4.3 builds it. */}
        {roomActions}
        {brief}
        {settingsContent}
      </header>
      <section className="room-timeline" aria-label={middle === "chat" ? "Timeline" : "Agents"}>
        {notices}
        {/* biome-ignore lint/a11y/useSemanticElements: two buttons of one switch, not fields of a form. */}
        <div className="room-switch" role="group" aria-label="View">
          <button type="button" aria-pressed={middle === "chat"} onClick={() => setMiddle("chat")}>
            Chat
            {/* The timeline shows these facts itself. */}
            {signs.map((sign) => (
              <span key={sign.short} className="room-switch-sign" title={sign.long}>
                <span aria-hidden="true"> · {sign.short}</span>
                <span className="room-sr-only">, {sign.long}</span>
              </span>
            ))}
          </button>
          <button type="button" aria-pressed={middle === "agents"} onClick={showAgents}>
            Agents
          </button>
          {/* The live region of the timeline is hidden with the chat. */}
          <span className="room-sr-only" aria-live="polite">
            {signs.length > 0 && `Chat: ${signs.map((sign) => sign.long).join(", ")}`}
          </span>
        </div>
        <div className="room-views">
          {chatView}
          {agentsView}
        </div>
      </section>
      <aside className="room-members" aria-label="Members">
        {membersContent}
      </aside>
    </div>
  );
}

/** The title of the cost line (design-m5 15.5). */
export function moderatorTurnsTitle(turnsUsed: number): string {
  return `Of ${turnsUsed} turns in this room. The count of moderator turns starts with moderated rooms.`;
}

/**
 * The focus after the Add moderator dialog (design-m5 15.7). The dialog
 * gives the focus back to the control that had it at the open. In WebKit a
 * click does not focus a button, so after the close the focus goes to the
 * banner button when it still exists. When a banner goes away (the room got
 * its moderator, or a Retry of the moderator worked) while the focus was in
 * it, the focus goes to the room heading, a target that still exists.
 */
function useGateFocus(
  open: boolean,
  banner: ReturnType<typeof gateBanner>,
  button: RefObject<HTMLButtonElement | null>,
  heading: RefObject<HTMLHeadingElement | null>,
): void {
  const wasOpen = useRef(open);
  useEffect(() => {
    const closed = wasOpen.current && !open;
    wasOpen.current = open;
    if (!closed) {
      return;
    }
    const target = button.current;
    if (target?.isConnected === true) {
      target.focus();
    } else if (focusLost()) {
      heading.current?.focus();
    }
  }, [open, button, heading]);
  const shown = useRef(banner);
  useEffect(() => {
    const gone = shown.current !== null && shown.current !== banner;
    shown.current = banner;
    if (gone && !open && focusLost()) {
      heading.current?.focus();
    }
  }, [banner, open, heading]);
}

/** No element has the focus: the one that had it left the page. */
function focusLost(): boolean {
  const active = document.activeElement;
  return active === null || active === document.body;
}

/** One folder whose trust applies to agents of the room (issue #370). */
type TrustFolder = { path: string; title: string };

/**
 * The repository of the room, then the folder of each active adopted session
 * with no worktree that works in another folder, each one time.
 */
export function trustFolders(
  repoPath: string | null,
  members: Record<string, MemberView>,
): TrustFolder[] {
  const folders: TrustFolder[] = [];
  if (repoPath !== null) {
    folders.push({ path: repoPath, title: "Settings of the repository" });
  }
  const others = new Map<string, string[]>();
  for (const member of Object.values(members)) {
    if (isRemoved(member) || !member.adopted || member.worktreePath !== null) continue;
    if (member.cwd === null || member.cwd === repoPath) continue;
    others.set(member.cwd, [...(others.get(member.cwd) ?? []), member.name]);
  }
  for (const [path, names] of [...others].sort(([a], [b]) => a.localeCompare(b))) {
    folders.push({ path, title: `Settings of the folder of ${names.sort().join(", ")}` });
  }
  return folders;
}

/**
 * The trust of each folder, read with `get_repo_trust` when the list of
 * folders changes. `update` takes the state that a panel gave. A change in
 * one panel also sets each other folder with the same root, and `version`
 * makes each panel read again (review P2-6: a repository and a session in
 * its subfolder share one record). `changed` is `true` after a change in
 * this view. A failed read sets `failed` for the folder (issue #444): the
 * header then shows "Repository trust unknown", and Room settings shows the
 * error. The core logs the failure. A later state of the folder (a read of
 * a panel, or a change) clears it.
 */
function useTrust(
  folders: TrustFolder[],
  getRepoTrust: (path: string) => Promise<RepoTrustInfo>,
): {
  infos: Record<string, RepoTrustInfo>;
  failed: Record<string, true>;
  update: (info: RepoTrustInfo, changed: boolean) => void;
  version: number;
  changed: boolean;
} {
  const [infos, setInfos] = useState<Record<string, RepoTrustInfo>>({});
  const [failed, setFailed] = useState<Record<string, true>>({});
  const [version, setVersion] = useState(0);
  const [changed, setChanged] = useState(false);
  // The last known trust of each folder, for the answer of a read.
  const known = useRef(infos);
  known.current = infos;
  const read = useRef(getRepoTrust);
  read.current = getRepoTrust;
  const key = folders.map((folder) => folder.path).join("\u0000");
  // Phone issue 1.3 (docs/design-phone.md, section 11.2): another screen can
  // change the trust (`data://changed` with `repo_trust`), and a resync can
  // follow a lost event. A new count reads each folder again. A read that
  // gives another trust than the known one is a change of another screen:
  // the header says that it applies at the next start of each agent.
  const changes = useDataRevision("repo_trust");
  // biome-ignore lint/correctness/useExhaustiveDependencies: `key` names the folders, `changes` counts the changes of the trust; `read` is the latest call.
  useEffect(() => {
    let current = true;
    for (const folder of folders) {
      read.current(folder.path).then(
        (info) => {
          if (!current) return;
          const before = known.current[folder.path];
          if (before !== undefined && before.trusted !== info.trusted) setChanged(true);
          setInfos((known) => ({ ...known, [folder.path]: info }));
          setFailed((known) => without(known, folder.path));
        },
        () => {
          if (current) setFailed((known) => ({ ...known, [folder.path]: true }));
        },
      );
    }
    return () => {
      current = false;
    };
  }, [key, changes]);
  const update = useCallback((info: RepoTrustInfo, change: boolean) => {
    setInfos((known) => {
      const next = { ...known, [info.path]: info };
      if (change && info.root !== null) {
        for (const [path, other] of Object.entries(known)) {
          if (other.root === info.root) next[path] = { ...other, trusted: info.trusted };
        }
      }
      return next;
    });
    setFailed((known) => without(known, info.path));
    if (change) {
      setChanged(true);
      setVersion((value) => value + 1);
    }
  }, []);
  return { infos, failed, update, version, changed };
}

/** `known` with no entry for `path`, or `known` itself when it has none. */
function without(known: Record<string, true>, path: string): Record<string, true> {
  if (known[path] === undefined) return known;
  return Object.fromEntries(Object.entries(known).filter(([key]) => key !== path)) as Record<
    string,
    true
  >;
}

/**
 * The git state of the repository of the room, read once with
 * `inspect_repo` (docs/design-m2.md, 11.5). `null` with no repository, until
 * the answer, and when the read fails: the members panel then offers no
 * worktree.
 */
function useRepo(
  repoPath: string | null,
  inspectRepo: (path: string) => Promise<RepoInfo>,
): RepoInfo | null {
  const [repo, setRepo] = useState<RepoInfo | null>(null);
  // The latest function, so that a new function object does not read again.
  const inspect = useRef(inspectRepo);
  inspect.current = inspectRepo;
  useEffect(() => {
    setRepo(null);
    if (repoPath === null) {
      return;
    }
    let current = true;
    inspect.current(repoPath).then(
      (info) => {
        if (current) {
          setRepo(info);
        }
      },
      () => undefined,
    );
    return () => {
      current = false;
    };
  }, [repoPath]);
  return repo;
}

/** The label of each view of the switch in the phone form. */
const VIEW_LABELS: Record<MiddleView, string> = {
  chat: "Chat",
  agents: "Agents",
  members: "Members",
};

/**
 * The phone form of a room (docs/design-phone.md, section 14.2; phone issue
 * 3.2): a full page. The header has Back, the name, the state, and "Full
 * auto" when the room switch is on (section 16.3); the room actions go into
 * a menu. The switch under the header has three buttons: Chat, Agents and
 * Members. Each view lies in the same place, as on the desktop. Each text
 * that the desktop gives on hover has a tap form (section 14.1).
 */
function PhoneRoom(props: {
  summary: RoomSummary;
  heading: RefObject<HTMLHeadingElement | null>;
  onBack: (() => void) | undefined;
  requests: { count: number; onOpen: () => void } | undefined;
  middle: MiddleView;
  onMiddle: (view: MiddleView) => void;
  signs: ChatSign[];
  pauseReason: string | null;
  warnings: NonNullable<PresetWarning>[];
  notTrusted: boolean;
  trustUnknown: boolean;
  trustChanged: boolean;
  switchedAgents: readonly string[];
  onFullAutoOff: () => Promise<void>;
  menuOpen: boolean;
  onMenu: (open: boolean) => void;
  menu: ReactNode;
  notices: ReactNode;
  chatView: ReactNode;
  agentsView: ReactNode;
  membersContent: ReactNode;
}): JSX.Element {
  const { summary, middle } = props;
  const menuId = useId();
  return (
    <div className="room room-phone">
      <header className="room-header">
        <div className="room-phone-top">
          {props.onBack !== undefined && (
            <button type="button" className="room-phone-back" onClick={props.onBack}>
              Back
            </button>
          )}
          <h1 ref={props.heading} tabIndex={-1}>
            {summary.name}
          </h1>
          {/*
           * A phone on its side: this line stays in view (room.phone.css), so
           * it has the signs too. The CSS shows them only there. "Full auto"
           * here is a plain text, not a control: the facts row below has its
           * tap form (design 16.3), also for a screen reader.
           */}
          {summary.fullAuto && (
            <span className="room-phone-side-sign room-phone-side-full-auto" aria-hidden="true">
              Full auto
            </span>
          )}
          {props.requests !== undefined && props.requests.count > 0 && (
            <button
              type="button"
              className="room-phone-side-sign room-phone-requests"
              onClick={props.requests.onOpen}
            >
              {approvalsWaitText(props.requests.count)}
            </button>
          )}
          <button
            type="button"
            className="room-phone-menu-button"
            aria-expanded={props.menuOpen}
            aria-controls={menuId}
            onClick={() => props.onMenu(!props.menuOpen)}
          >
            Menu
          </button>
        </div>
        <div className="room-phone-facts">
          <span className={`badge room-state room-state-${summary.state}`}>
            {roomStateLabel(summary)}
          </span>
          {props.pauseReason !== null && (
            <span className="room-pause-reason">{props.pauseReason}</span>
          )}
          {summary.fullAuto && (
            <FullAutoSign agentNames={props.switchedAgents} onOff={props.onFullAutoOff} />
          )}
          {props.warnings.map((warning) => (
            <BadgeHint key={warning} warning={warning} />
          ))}
          {props.notTrusted && (
            <TapHint
              className="repo-trust-indicator"
              label={NOT_TRUSTED_INDICATOR}
              text={NOT_TRUSTED_EXPLAINED}
            />
          )}
          {props.trustUnknown && (
            <TapHint
              className="repo-trust-indicator"
              label={TRUST_UNKNOWN}
              text={TRUST_UNKNOWN_EXPLAINED}
            />
          )}
          {props.trustChanged && (
            <span className="repo-trust-indicator" role="status">
              {TRUST_CHANGED}
            </span>
          )}
        </div>
        {/* biome-ignore lint/a11y/useSemanticElements: a box of controls that a button shows, not a landmark. */}
        <div
          id={menuId}
          className="room-phone-menu"
          role="group"
          aria-label="Room menu"
          hidden={!props.menuOpen}
        >
          {props.menu}
        </div>
      </header>
      <section className="room-timeline" aria-label={VIEW_LABELS[middle]}>
        {props.notices}
        {/* biome-ignore lint/a11y/useSemanticElements: the buttons of one switch, not fields of a form. */}
        <div className="room-switch" role="group" aria-label="View">
          {(["chat", "agents", "members"] as const).map((view) => (
            <button
              key={view}
              type="button"
              aria-pressed={middle === view}
              onClick={() => props.onMiddle(view)}
            >
              {VIEW_LABELS[view]}
            </button>
          ))}
        </div>
        {props.signs.length > 0 && (
          // The tap form of the signs of the button Chat: the whole text.
          <p className="room-phone-signs" aria-live="polite">
            Chat: {props.signs.map((sign) => sign.long).join(", ")}
          </p>
        )}
        <div className="room-views">
          {props.chatView}
          {props.agentsView}
          <section
            className="room-view room-phone-members"
            aria-label="Members"
            hidden={middle !== "members"}
          >
            {props.membersContent}
          </section>
        </div>
      </section>
    </div>
  );
}

/**
 * "Full auto" in the header of a room with the room switch on (#500;
 * docs/design-phone.md, section 16.3): the words, not only a colour. A tap
 * opens the text, the names of the agents and "Turn off". Off needs no
 * second question.
 */
function FullAutoSign(props: {
  agentNames: readonly string[];
  onOff: () => Promise<void>;
}): JSX.Element {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const id = useId();
  async function off(): Promise<void> {
    setBusy(true);
    setError(null);
    try {
      await props.onOff();
    } catch (reason: unknown) {
      setError(errorText(toCoreError(reason)));
    } finally {
      setBusy(false);
    }
  }
  return (
    <>
      <button
        type="button"
        className="badge badge-warning room-phone-full-auto"
        aria-expanded={open}
        aria-controls={id}
        onClick={() => setOpen((value) => !value)}
      >
        Full auto<span className="room-sr-only"> for every agent</span>
      </button>
      <div id={id} className="room-phone-full-auto-text" hidden={!open}>
        <p>{ROOM_FULL_AUTO_WARNING}</p>
        <p>
          {props.agentNames.length === 0
            ? "No agent is in this room yet."
            : `Agents on Full auto: ${props.agentNames.join(", ")}.`}
        </p>
        <button type="button" disabled={busy} onClick={() => void off()}>
          Turn off
        </button>
        {error !== null && (
          <p className="field-error" role="alert">
            Full auto did not turn off: {error}
          </p>
        )}
      </div>
    </>
  );
}

/**
 * The count of the open approval requests of all rooms, in words: the bar of
 * the phone and the line of a room on a phone on its side say the same.
 */
export function approvalsWaitText(count: number): string {
  return count === 1 ? "1 approval waits (all rooms)" : `${count} approvals wait (all rooms)`;
}
