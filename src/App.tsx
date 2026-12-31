import {
  type JSX,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { AgentDefaults } from "./bindings/AgentDefaults";
import type { ApprovalAnswer } from "./bindings/ApprovalAnswer";
import type { MemberView } from "./bindings/MemberView";
import type { NewRoom } from "./bindings/NewRoom";
import type { RoomSettings } from "./bindings/RoomSettings";
import type { RoomSnapshot } from "./bindings/RoomSnapshot";
import { COMMANDS } from "./core/commands";
import { errorText } from "./core/coreText";
import { type CoreError, toCoreError } from "./core/errors";
import { platform } from "./core/platform";
import type { AgentViewApi } from "./features/agentView/controller";
import { ApprovalsTray } from "./features/approvals/ApprovalsTray";
import { createHeldSends, HeldSendsContext } from "./features/composer/heldSends";
import { approvalsWaitText, type RoomCalls, RoomView } from "./features/room/RoomView";
import { type PageGuard, PageGuardContext, useBackLayer } from "./features/roomSettings/Modal";
import { type LateFailure, LateFailureContext } from "./features/roomSettings/pageWrite";
import { RoomDeletedNotice } from "./features/roomSettings/RoomDeletedNotice";
import { SubPageContext, type SubPageHost } from "./features/roomSettings/subPage";
import { SettingsPage, type SettingsPageProps } from "./features/settings/SettingsPage";
import { Sidebar } from "./features/sidebar/Sidebar";
import { type UpdateApi, updateApi } from "./features/update/api";
import { currentFacts, useRemoteState } from "./features/update/facts";
import { UpdateDialog } from "./features/update/UpdateDialog";
import {
  UpdateCover,
  UpdateResultLine,
  UpdateSidebarLine,
  useUpdateDialog,
} from "./features/update/UpdateParts";
import { Wizard, type WizardProps } from "./features/wizard/Wizard";
import type { CoreActions, CoreApi } from "./state/controller";
import type { UiState } from "./state/reducer";
import { RoomInFrontContext } from "./state/roomInFront";
import { useCore } from "./state/useCore";
import "./App.css";
import "./App.phone.css";

/**
 * The app shell (docs/design-m2.md, sections 11.3 and 11.4). It shows the
 * startup of the core, then the rooms sidebar and, next to it, the active
 * room, the New room wizard or the settings page.
 *
 * M3 (docs/design-m3.md, section 13.4): the header holds the approvals tray
 * (the open requests of each room) and the Settings button.
 *
 * The updater (docs/design-updater.md, section 9.1): the line at the bottom
 * of the sidebar, the dialog "Update", the line after a restart, the group
 * "Updates" of the settings, and the page that covers the window during
 * `Installing` and in `Broken`. Only the desktop window shows them: each
 * update command is desktop only (section 4.2).
 *
 * The phone form (docs/design-phone.md, section 14; phone issue 3.2) shows
 * one page at a time: `PhoneShell`.
 */
export function App(props: {
  api?: CoreApi;
  agentApi?: AgentViewApi;
  updateApi?: UpdateApi;
}): JSX.Element {
  const { state, actions } = useCore(props.api);
  const appName = state.core.state === "ready" ? state.core.info.name : null;
  const update = platform.canRun(COMMANDS.getUpdateStatus) ? (state.update ?? null) : null;
  const updateCalls = props.updateApi ?? updateApi;
  const updateDialog = useUpdateDialog(update);
  // The state of remote access for the dialog "Update" (design-updater 7.6).
  const remote = useRemoteState(platform.canRun(COMMANDS.getRemoteAccess));
  const updateFacts = useMemo(
    () => currentFacts(update, appName ?? "", remote),
    [update, appName, remote],
  );
  const roomId = state.activeRoomId;
  const calls = useMemo(
    () => (roomId === null ? null : roomCalls(actions, roomId)),
    [actions, roomId],
  );
  const rooms = useMemo(() => Object.values(state.rooms), [state.rooms]);
  const templateNames = useMemo(
    () => state.templates.map((template) => template.name),
    [state.templates],
  );
  const createRoom = useCallback(
    async (spec: NewRoom) => {
      await actions.createRoom(spec);
    },
    [actions],
  );
  // The phone: the room shows only when `show` says so at the answer.
  const createRoomShown = useCallback(
    (spec: NewRoom, show: () => boolean) => actions.createRoom(spec, { show }),
    [actions],
  );
  const showSidebar = state.core.state === "ready" && state.roomsLoaded;
  // The core sends the names with each request. The members of the active
  // room are the second source of the tray.
  const roomMembers = state.room?.members;
  const findMember = useCallback(
    (memberId: string): MemberView | null => roomMembers?.[memberId] ?? null,
    [roomMembers],
  );
  const settingsOpen = state.view === "settings";
  // The first screen of the wizard: the room form, or the template list of
  // the Templates button (docs/design-m2.md, 11.5). A UI choice of the shell.
  const [wizardStart, setWizardStart] = useState<WizardStart>("room");
  const openWizard = useCallback(
    (initialView: WizardStart) => {
      setWizardStart(initialView);
      actions.openWizard();
    },
    [actions],
  );

  if (platform.form === "phone") {
    return (
      <PhoneShell
        state={state}
        actions={actions}
        appName={appName}
        findMember={findMember}
        wizardStart={wizardStart}
        onOpenWizard={openWizard}
        createRoom={createRoomShown}
        templateNames={templateNames}
        renderMain={renderMain}
        roomRenders={rendersRoomView(state)}
      />
    );
  }

  if (update !== null && (update.phase.kind === "installing" || update.phase.kind === "broken")) {
    // The page covers the window; no other part, and no error of another
    // command, shows (section 9.2).
    return (
      <div className="app">
        <UpdateCover status={update} api={updateCalls} />
      </div>
    );
  }

  return (
    <div className="app">
      <header className="app-bar">
        <span className="app-name">{appName ?? " "}</span>
        {state.core.state === "ready" && (
          <div className="app-bar-actions">
            <ApprovalsTray
              approvals={state.approvals}
              rooms={state.rooms}
              members={findMember}
              providers={state.providers}
              onAnswer={actions.answerApproval}
            />
            <button
              type="button"
              aria-pressed={settingsOpen}
              onClick={settingsOpen ? actions.closeSettings : actions.openSettings}
            >
              Settings
            </button>
          </div>
        )}
      </header>
      <Notice
        what="The open approval requests could not be read"
        error={state.readErrors.approvals}
        onRetry={actions.reload}
      />
      <UpdateResultLine status={update} api={updateCalls} onOpen={updateDialog.show} />
      <RoomDeletedNotice deleted={state.roomDeleted} onDismiss={actions.dismissRoomDeleted} />
      <div className="app-body">
        {showSidebar && (
          <div className="app-sidebar">
            <Sidebar
              rooms={rooms}
              activeRoomId={state.view === "room" ? roomId : null}
              onSelect={actions.selectRoom}
              onNewRoom={() => openWizard("room")}
              onTemplates={() => openWizard("templates")}
            />
            {/* Outside the list of rooms, so that it stays in view (section 9.1). */}
            <UpdateSidebarLine status={update} onOpen={updateDialog.show} />
          </div>
        )}
        <main className="app-main">{renderMain()}</main>
      </div>
      {updateDialog.open && update !== null && (
        <UpdateDialog
          status={update}
          facts={updateFacts}
          api={updateCalls}
          returnFocus={[updateDialog.opener]}
          onClose={updateDialog.close}
        />
      )}
    </div>
  );

  function renderMain(phone?: PhoneMain): JSX.Element {
    if (state.core.state === "starting") {
      return <Status text="Starting the core…" />;
    }
    if (state.core.state === "failed") {
      return (
        <div className="panel" role="alert">
          <h1>The core did not start</h1>
          <p>{errorText(state.core.error)}</p>
        </div>
      );
    }
    if (!state.roomsLoaded) {
      return state.readErrors.rooms === null ? (
        <Status text="Reading the rooms…" />
      ) : (
        <ReadFailed
          what="The rooms could not be read."
          error={state.readErrors.rooms}
          onRetry={actions.reload}
        />
      );
    }
    if (state.view === "settings") {
      return renderSettings(phone);
    }
    if (state.view === "wizard") {
      // The defaults for the agent forms of the wizard (docs/design-m3.md,
      // section 12), passed with a spread: a `Wizard` that does not declare
      // them yet still builds. M4: the defaults for new rooms
      // (docs/design-m4.md, section 9), which issue 5.1 uses.
      const wizardM3: { defaults: AgentDefaults | undefined; roomDefaults: RoomSettings | null } = {
        defaults: state.agentDefaults ?? undefined,
        roomDefaults: state.roomDefaults,
      };
      return (
        <div className="app-wizard">
          <Notice
            what="The providers could not be read"
            error={state.readErrors.providers}
            onRetry={actions.reload}
          />
          <Notice
            what="The templates could not be read"
            error={state.readErrors.templates}
            onRetry={actions.reload}
          />
          <Wizard
            // A new first screen starts the wizard again.
            key={wizardStart}
            initialView={wizardStart}
            providers={state.providers}
            templates={state.templates}
            api={actions.wizardApi}
            onCreate={phone?.onCreate ?? createRoom}
            onCancel={phone?.onBack ?? actions.closeWizard}
            createWaiting={phone?.createWaiting ?? false}
            {...wizardM3}
          />
        </div>
      );
    }
    if (roomId === null || calls === null) {
      return (
        <div className="panel">
          <h1>No room yet</h1>
          <p>Make a room and put agents in it.</p>
          <button type="button" onClick={() => openWizard("room")}>
            New room
          </button>
        </div>
      );
    }
    const summary = state.rooms[roomId];
    if (state.room === null || summary === undefined) {
      return state.readErrors.room === null ? (
        <Status text="Reading the room…" />
      ) : (
        <ReadFailed
          what="The room could not be read."
          error={state.readErrors.room}
          onRetry={actions.reload}
        />
      );
    }
    return (
      <RoomView
        // One view for each room: a switch starts its local state again.
        key={roomId}
        summary={summary}
        room={state.room}
        providers={state.providers}
        messagesError={state.readErrors.messages}
        providersError={state.readErrors.providers}
        roomError={state.readErrors.room ?? state.readErrors.rooms}
        onLoadOlder={actions.loadOlder}
        onChatShown={actions.setChatShown}
        onSend={actions.postMessage}
        onRetry={actions.retryMember}
        onReload={actions.reload}
        calls={calls}
        templateNames={templateNames}
        agentDefaults={state.agentDefaults}
        agentDefaultsFailed={state.readErrors.agentDefaults !== null}
        {...(props.agentApi === undefined ? {} : { agentApi: props.agentApi })}
        {...(phone === undefined
          ? {}
          : { onBack: phone.onBack, shown: phone.shown, requests: phone.requests })}
      />
    );
  }

  function renderSettings(phone?: PhoneMain): JSX.Element {
    if (state.agentDefaults === null) {
      return state.readErrors.agentDefaults === null ? (
        <Status text="Reading the settings…" />
      ) : (
        <ReadFailed
          what="The settings could not be read."
          error={state.readErrors.agentDefaults}
          onRetry={actions.reload}
        />
      );
    }
    return (
      <div className="app-settings">
        <Notice
          what="The settings could not be read again"
          error={state.readErrors.agentDefaults}
          onRetry={actions.reload}
        />
        <SettingsPage
          defaults={state.agentDefaults}
          onSave={actions.saveAgentDefaults}
          onClose={phone?.onBack ?? actions.closeSettings}
          providers={state.providers}
          loadModels={(provider) => actions.listModels(provider, false)}
          {...settingsGroups(state, actions)}
          updatesGroup={
            update === null
              ? null
              : {
                  status: update,
                  onSetAutoCheck: updateCalls.setUpdateSettings,
                  onCheck: updateCalls.checkForUpdate,
                  onOpen: updateDialog.show,
                }
          }
        />
      </div>
    );
  }
}

/**
 * The props of the M4 settings groups (docs/design-m4.md, section 14.3). A
 * group whose value the core did not give yet gets `null`, and does not show.
 * A group whose read failed shows the error (`groupErrors`), and Try again
 * reads each failed part again.
 */
function settingsGroups(
  state: UiState,
  actions: CoreActions,
): Pick<
  SettingsPageProps,
  | "providersGroup"
  | "roomDefaultsGroup"
  | "notificationsGroup"
  | "dataGroup"
  | "groupErrors"
  | "onRetryRead"
> {
  const providerSettings = state.providerSettings;
  const errors = state.settingsErrors;
  return {
    groupErrors: {
      providersGroup: errors.providerSettings,
      roomDefaultsGroup: errors.roomDefaults,
      notificationsGroup: errors.notificationSettings,
      dataGroup: errors.dataInfo,
    },
    onRetryRead: actions.reload,
    providersGroup:
      providerSettings === null
        ? null
        : {
            statuses: state.providers,
            settings: providerSettings,
            // Issue 5.1: the controller builds the map of a key change from
            // a read at the time of the send, never from this render.
            change: state.providerChange,
            settingsReadFailed: errors.providerSettings !== null,
            onCheckAgain: actions.refreshProviders,
            onChooseCli: actions.chooseCliPath,
            onClearCli: actions.clearCliPath,
            onSetApiKeyFallback: actions.setApiKeyFallback,
            onDismissResult: actions.dismissProviderResult,
          },
    roomDefaultsGroup:
      state.roomDefaults === null
        ? null
        : { defaults: state.roomDefaults, onSave: actions.saveRoomDefaults },
    notificationsGroup:
      state.notificationSettings === null
        ? null
        : {
            settings: state.notificationSettings,
            onSave: actions.saveNotificationSettings,
            onTest: actions.sendTestNotification,
          },
    dataGroup:
      state.dataInfo === null
        ? null
        : {
            info: state.dataInfo,
            rooms: Object.values(state.rooms),
            onReveal: actions.revealDataDir,
            onExport: actions.exportRoom,
            onDeleteCopies: actions.deleteDatabaseCopies,
          },
  };
}

/** The first screen of the wizard (`initialView`, docs/design-m2.md 11.5). */
type WizardStart = NonNullable<WizardProps["initialView"]>;

/** The calls of the room `roomId` (docs/design-m2.md, 11.5). */
function roomCalls(actions: CoreActions, roomId: string): RoomCalls {
  return {
    setRoomState: (action) => actions.setRoomState(roomId, action),
    updateRoom: (patch) => actions.updateRoom(roomId, patch),
    setRoomFullAuto: (on, expected) => actions.setRoomFullAuto(roomId, on, expected),
    decide: (seq, decision) => actions.decideMessage(roomId, seq, decision),
    continueMessage: (seq) => actions.continueMessage(roomId, seq),
    answerClose: (accept) => actions.answerClose(roomId, accept),
    addAgent: (member) => actions.addMember(roomId, member),
    removeMember: (memberId) => actions.removeMember(memberId),
    deleteWorktree: (memberId, force) => actions.deleteWorktree(memberId, force),
    saveTemplate: (name, replace) => actions.saveRoomTemplate(roomId, name, replace),
    inspectRepo: (path) => actions.inspectRepo(path),
    listModels: (provider, refresh) => actions.listModels(provider, refresh),
    worktreeStatus: (memberId) => actions.worktreeStatus(memberId),
    compactMember: (memberId, keep) => actions.compactMember(memberId, keep),
    restartMember: (memberId) => actions.restartMember(memberId),
    stopTurn: (memberId) => actions.stopTurn(memberId),
    startFresh: (memberId) => actions.startFresh(memberId),
    editMember: (memberId, settings, expectedPreset) =>
      actions.editMember(memberId, settings, expectedPreset),
    memberSettings: (memberId) => actions.getMemberSettings(memberId),
    listSessions: (provider) => actions.listSessions(roomId, provider),
    describeSession: (provider, sessionId) => actions.describeSession(provider, sessionId),
    listRules: (memberId) => actions.listApprovalRules(memberId),
    revokeRule: (ruleId) => actions.revokeApprovalRule(ruleId),
    // M4 (docs/design-m4.md, sections 8.2 and 8.3).
    exportRoom: (format) => actions.exportRoom(roomId, format),
    deleteRoom: () => actions.deleteRoom(roomId),
    // Issue #370 (docs/design-m4.md, section 20.6).
    getRepoTrust: (path) => actions.getRepoTrust(path),
    setRepoTrust: (path, trusted) => actions.setRepoTrust(path, trusted),
    // M5 (docs/design-m5.md, section 15.7).
    setModerator: (moderator) => actions.setModerator(roomId, moderator),
  };
}

function Status(props: { text: string }): JSX.Element {
  return (
    <p className="panel" role="status">
      {props.text}
    </p>
  );
}

function ReadFailed(props: {
  what: string;
  error: CoreError;
  onRetry: () => Promise<void>;
}): JSX.Element {
  return (
    <div className="panel" role="alert">
      <h1>{props.what}</h1>
      <p>{errorText(props.error)}</p>
      <button type="button" onClick={() => void props.onRetry()}>
        Try again
      </button>
    </div>
  );
}

/** A failed read above the wizard, with a control that reads again. */
function Notice(props: {
  what: string;
  error: CoreError | null;
  onRetry: () => Promise<void>;
}): JSX.Element | null {
  if (props.error === null) {
    return null;
  }
  return (
    <div className="notice notice-error" role="alert">
      <span>
        {props.what}: {errorText(props.error)}
      </span>{" "}
      <button type="button" onClick={() => void props.onRetry()}>
        Try again
      </button>
    </div>
  );
}

/** What the main part of the app needs in the phone form: the Back of its page. */
/**
 * `renderMain` gives the `RoomView` of the active room: the core is ready,
 * and the rooms and the room are read. The page bar of the phone gives Back
 * in each other state (the room has its own Back).
 */
export function rendersRoomView(state: UiState): boolean {
  const roomId = state.activeRoomId;
  return (
    state.core.state === "ready" &&
    state.roomsLoaded &&
    state.view === "room" &&
    roomId !== null &&
    state.room !== null &&
    state.rooms[roomId] !== undefined
  );
}

/** The phone: the Back of the page, if the page shows, and the open requests (`RoomView`). */
type PhoneMain = {
  onBack: () => void;
  shown: boolean;
  requests: { count: number; onOpen: () => void };
  /** The wizard: the create of the shell (it shows the room only from the wizard that sent it). */
  onCreate?: (spec: NewRoom) => Promise<void>;
  /** The wizard: a create of an earlier wizard still waits. */
  createWaiting?: boolean;
};

/**
 * The pages of the phone over the list of rooms (docs/design-phone.md,
 * section 14.2). `main` is the page of `state.view`: a room, the wizard or
 * the settings. `sub` is a page that a component of `main` opens (phone issue
 * 3.3, `SubPageHost`): the card of an agent, or one settings group.
 * `approvals` is the page of the approvals tray.
 */
export type PhonePage = "main" | "sub" | "approvals";

/** The pages whose writes have a time limit: Back waits for them and says why. */
const PAGES_THAT_WAIT: readonly PhonePage[] = ["main", "sub"];

/** A notice of the phone shell after a late write; `made`: a room that a create made. */
type ShellNotice = LateFailure & { made?: boolean };

/**
 * The phone form of the shell (docs/design-phone.md, section 14; phone issue
 * 3.2). One page at a time: the list of rooms is the first page, and each
 * other page lies over it. The pages are a stack. Each one is a layer of the
 * back stack (`useBackLayer`), so the back gesture of the phone closes the
 * top page, and the Back button of a page does the same.
 *
 * - The list of rooms (`Sidebar`), with New room, Templates, Settings, and
 *   the approvals of all rooms as a bar at the top.
 * - A room (`RoomView` in its phone form, with a Back button).
 * - The wizard and the settings, each with a Back button.
 * - The approvals tray as a page.
 *
 * The page of a room goes back to the list when the room goes: another
 * screen deleted it (`roomDeleted`), or this screen deleted it.
 *
 * A page under another page stays mounted (`PageSlot`): its draft, its view,
 * its open filters and its scroll place stay. It is `inert` and not visible,
 * and the room under the approvals page is not marked read (`shown`).
 *
 * Back never traps the user (`usePageBusy`, design 14.1). The page of a
 * room refuses Back while the composer sends (at most `SEND_TIME_LIMIT_MS`),
 * and the shell then shows why. The approvals page leaves at once while an
 * answer is in flight, and stays mounted, not visible, until the answer
 * ends: the row stays "Sending the answer…", and a failure that comes while
 * the page does not show goes to a notice of the shell. The layer of each
 * page (`PageLayer`) comes before the pages in the tree (the rule of
 * `useBackLayer`). After Back, the focus goes to the control that opened the
 * page, else to the heading of the page that shows.
 *
 * On a phone on its side, the page of a room is its own scroller
 * (App.phone.css): a page under it never adds to its height.
 */
function PhoneShell(props: {
  state: UiState;
  actions: CoreActions;
  appName: string | null;
  findMember: (memberId: string) => MemberView | null;
  wizardStart: WizardStart;
  onOpenWizard: (start: WizardStart) => void;
  createRoom: (spec: NewRoom, show: () => boolean) => Promise<RoomSnapshot>;
  templateNames: readonly string[];
  renderMain: (phone: PhoneMain) => JSX.Element;
  /** `renderMain` gives a `RoomView`: it has its own Back. */
  roomRenders: boolean;
}): JSX.Element {
  const { state, actions } = props;
  // The guard of each page: the writes that run in it. A change renders again.
  const [, setGuardChanges] = useState(0);
  const [guards] = useState(() => {
    const changed = () => setGuardChanges((count) => count + 1);
    return {
      main: createPageGuard(changed),
      sub: createPageGuard(changed),
      approvals: createPageGuard(changed),
    };
  });
  const [pages, setPages] = useState<PhonePage[]>([]);
  const top = pages.at(-1) ?? null;
  const topNow = useRef(top);
  topNow.current = top;
  const mainOpen = pages.includes("main");
  const subOpen = pages.includes("sub");
  // The sub page (phone issue 3.3): its key, its title and the element of its body.
  const [sub, setSub] = useState<{ key: string; title: string } | null>(null);
  const [subBody, setSubBody] = useState<HTMLElement | null>(null);
  // The text after a refused Back (a write with a time limit runs in the page).
  const [refused, setRefused] = useState<{ page: PhonePage; text: string } | null>(null);
  const refusedBusy = refused !== null && guards[refused.page].busy();
  useEffect(() => {
    if (!refusedBusy) setRefused(null);
  }, [refusedBusy]);
  // The failed answers that came while the approvals page did not show, one
  // for each request. A notice goes when its request leaves the list.
  const [answerFailures, setAnswerFailures] = useState<{ id: string; text: string }[]>([]);
  const approvalsNow = useRef(state.approvals);
  approvalsNow.current = state.approvals;
  useEffect(() => {
    const open = new Set(state.approvals.map((approval) => approval.id));
    setAnswerFailures((current) => {
      const next = current.filter((failure) => open.has(failure.id));
      return next.length === current.length ? current : next;
    });
  }, [state.approvals]);
  // The notices of the writes that ended after their form went (review of
  // PR #608, P1-A and decision 1): a room that a wizard made after the user
  // left it, and each failed write. One notice for each item. A notice goes
  // with its own OK or Open, when a new write of its item starts, and when
  // its room goes. A notice "the room was made" also goes when its room
  // opens from the list.
  const [lateNotices, setLateNotices] = useState<ShellNotice[]>([]);
  const addLateNotice = useCallback((notice: ShellNotice) => {
    setLateNotices((current) => [...current.filter((item) => item.key !== notice.key), notice]);
  }, []);
  const dropLateNotices = useCallback((drop: (notice: ShellNotice) => boolean) => {
    setLateNotices((current) => {
      const next = current.filter((notice) => !drop(notice));
      return next.length === current.length ? current : next;
    });
  }, []);
  // `pnpm dev:phone` only (the mode `PHONE_BROWSER_MODE` of
  // `src/phone/modules.ts`; the desktop build must not import that folder):
  // a hook that puts invented notices in the shell, for the screenshots of
  // many notices. Vite writes the mode as a constant, so each other build
  // drops this code.
  useEffect(() => {
    if (import.meta.env.MODE !== "phone-browser") return;
    const dev = window as { __aichatroomsDevNotice?: ((notice: ShellNotice) => void) | undefined };
    dev.__aichatroomsDevNotice = addLateNotice;
    return () => {
      dev.__aichatroomsDevNotice = undefined;
    };
  }, [addLateNotice]);
  // The number of the last write of each item that succeeded. A failure of
  // an older write gives no notice: it would say the opposite of the later
  // write (for example "not removed" for an agent that is gone).
  const successes = useRef(new Map<string, number>());
  const lateFailures = useMemo(
    () => ({
      report(notice: LateFailure) {
        const done = successes.current.get(notice.key);
        if (done !== undefined && (notice.started ?? 0) < done) return;
        addLateNotice(notice);
      },
      clear: (key: string) => dropLateNotices((notice) => notice.key === key),
      succeeded(key: string, started: number) {
        if ((successes.current.get(key) ?? 0) < started) successes.current.set(key, started);
        dropLateNotices((notice) => notice.key === key && (notice.started ?? 0) < started);
      },
    }),
    [addLateNotice, dropLateNotices],
  );
  useEffect(() => {
    dropLateNotices((notice) => notice.roomId !== null && state.rooms[notice.roomId] === undefined);
  }, [state.rooms, dropLateNotices]);
  // The sends of the composer that outlive the page of their room (issue
  // #632, review of PR #635, P2-2): a late failure gives a notice that names
  // the room, and the text comes back in the composer of the room.
  const roomsNow = useRef(state.rooms);
  roomsNow.current = state.rooms;
  const [heldSends] = useState(() =>
    createHeldSends((roomId, outcome) => {
      const name = roomsNow.current[roomId]?.name ?? "a room";
      addLateNotice({
        key: `send:${roomId}`,
        text:
          outcome.kind === "failed"
            ? `The message in "${name}" was not sent: ${outcome.error} The text is back in the composer of the room.`
            : `The message in "${name}" can be in the room or not: ${outcome.error}`,
        roomId,
      });
    }),
  );
  // The control that opened each page, for the focus after Back.
  const openers = useRef<Partial<Record<PhonePage, HTMLElement>>>({});
  const closed = useRef<PhonePage | null>(null);
  const slots = useRef(new Map<PhonePage | "list", HTMLDivElement>());
  // The room that the page of a room shows. Another room in the state (a
  // delete moved the state to the next room) closes the page.
  const shownRoom = useRef<string | null>(null);
  const view = useRef(state.view);
  view.current = state.view;
  const pagesNow = useRef(pages);
  pagesNow.current = pages;
  // Each open of the wizard has its own number: a create shows its room only
  // when the wizard that sent it is still the page (review of PR #608, P1-A).
  const wizardOpen = useRef(0);
  const [waitingCreates, setWaitingCreates] = useState<number[]>([]);

  const closePage = useCallback(
    (page: PhonePage): boolean => {
      // A write with a time limit runs in the page (a send of the room, a
      // save of a form: at most 30 s): it stays, and says why. The approvals
      // page leaves at once (its answer has no time limit).
      const guard = guards[page];
      if (PAGES_THAT_WAIT.includes(page) && guard.busy()) {
        setRefused({ page, text: guard.reason() ?? "" });
        return false;
      }
      closed.current = page;
      if (page === "main") {
        if (view.current === "wizard") actions.closeWizard();
        if (view.current === "settings") actions.closeSettings();
        shownRoom.current = null;
      }
      setPages((current) => {
        const index = current.lastIndexOf(page);
        return index === -1 ? current : current.slice(0, index);
      });
      return true;
    },
    [actions, guards],
  );
  // The sub page goes with the page under it (a slice of the stack above).
  useEffect(() => {
    if (!subOpen) setSub(null);
  }, [subOpen]);
  const openPage = useCallback((page: PhonePage) => {
    const opener = document.activeElement;
    if (opener instanceof HTMLElement && opener !== document.body) openers.current[page] = opener;
    else delete openers.current[page];
    setPages((current) => [...current.filter((item) => item !== page), page]);
  }, []);

  // After Back: the focus goes to the control that opened the closed page,
  // if it shows, else to the heading of the page that shows now. Not to the
  // body, where a screen reader starts again at the top. A close always
  // changes the top page (only the top page closes).
  useLayoutEffect(() => {
    const page = closed.current;
    if (page === null) {
      // A page opened. When the focus is lost (on the body, or in the page
      // under it), it goes to the heading of the page. A page that stays
      // mounted (the approvals page while an answer runs) does not mount
      // again, so it cannot move the focus itself (review of PR #594).
      const active = document.activeElement;
      if (
        top !== null &&
        (active === null || active === document.body || active.closest("[inert]") !== null)
      ) {
        slots.current.get(top)?.querySelector<HTMLElement>("h1")?.focus();
      }
      return;
    }
    closed.current = null;
    const opener = openers.current[page];
    delete openers.current[page];
    if (opener?.isConnected === true && opener.closest("[inert]") === null) {
      opener.focus();
      if (document.activeElement === opener) return;
    }
    slots.current
      .get(top ?? "list")
      ?.querySelector<HTMLElement>("h1")
      ?.focus();
  }, [top]);
  // A room that opens (from the list or from a notice) takes away only the
  // notice "the room was made": that notice is done. A failure notice of the
  // room stays until its own OK or Open, a new write of its item or the end
  // of its room (review of PR #608, P3 2).
  const openRoom = useCallback(
    (roomId: string) => {
      dropLateNotices((notice) => notice.made === true && notice.roomId === roomId);
      actions.selectRoom(roomId);
      shownRoom.current = roomId;
      openPage("main");
    },
    [actions, openPage, dropLateNotices],
  );
  const openWizard = useCallback(
    (start: WizardStart) => {
      shownRoom.current = null;
      wizardOpen.current += 1;
      props.onOpenWizard(start);
      openPage("main");
    },
    [props.onOpenWizard, openPage],
  );
  // The create of a wizard. It has no time limit (design 7.4), and the user
  // can leave the wizard after 30 s (`usePageWrite`). The room then does not
  // take the page that shows: a notice names it, with Open. A failure after
  // the user left also goes to a notice.
  const { createRoom: create } = props;
  const createFromWizard = useCallback(
    async (spec: NewRoom) => {
      const sender = wizardOpen.current;
      const stillOpen = () =>
        wizardOpen.current === sender &&
        view.current === "wizard" &&
        pagesNow.current.includes("main");
      setWaitingCreates((current) => [...current, sender]);
      try {
        let shown = true;
        const snapshot = await create(spec, () => {
          shown = stillOpen();
          return shown;
        });
        if (!shown) {
          addLateNotice({
            key: `made:${snapshot.room.id}`,
            text: `The room ${snapshot.room.name} was made.`,
            roomId: snapshot.room.id,
            made: true,
          });
        }
      } catch (reason: unknown) {
        if (!stillOpen()) {
          addLateNotice({
            key: `create:${sender}`,
            text: `The room ${spec.name} was not made: ${errorText(toCoreError(reason))}`,
            roomId: null,
          });
        }
        throw reason;
      } finally {
        setWaitingCreates((current) => {
          const index = current.indexOf(sender);
          return index === -1 ? current : [...current.slice(0, index), ...current.slice(index + 1)];
        });
      }
    },
    [create, addLateNotice],
  );
  const createWaiting = waitingCreates.some((sender) => sender !== wizardOpen.current);
  const openSettings = useCallback(() => {
    shownRoom.current = null;
    actions.openSettings();
    openPage("main");
  }, [actions, openPage]);

  // The page of a room follows its room. A room that the wizard made becomes
  // the room of the page. Another room means that the shown one went.
  const activeRoomId = state.activeRoomId;
  useEffect(() => {
    if (!mainOpen || state.view !== "room") return;
    if (shownRoom.current === null) {
      shownRoom.current = activeRoomId;
    } else if (shownRoom.current !== activeRoomId || state.roomDeleted !== null) {
      // Only the page of the room goes, with its sub page (the card of an
      // agent of the room): an approvals page over it stays.
      shownRoom.current = null;
      setPages((current) => current.filter((page) => page !== "main" && page !== "sub"));
    }
  }, [mainOpen, state.view, activeRoomId, state.roomDeleted]);

  // A delete of the last room turns the view of the room page to the wizard
  // (the reducer). The phone closes the page and shows the empty list, with
  // the notice of the delete (review of PR #608, decision 2). The view stays
  // "wizard" under the list, as after the first list with no room: a change
  // of the view would take the notice away.
  useEffect(() => {
    if (mainOpen && state.view === "wizard" && shownRoom.current !== null) {
      shownRoom.current = null;
      setPages((current) => current.filter((page) => page !== "main" && page !== "sub"));
    }
  }, [mainOpen, state.view]);

  const subKey = useRef<string | null>(null);
  subKey.current = sub?.key ?? null;
  // The view of the page under the sub page. A sub page belongs to it: when
  // the page under it shows another view or another room (a delete of the
  // last room gives the wizard), the sub page goes. Only the view of a room
  // has a room: a room that becomes active under Settings (a late create with
  // no room before it) does not close a settings group (review of PR #608, P2-C).
  const ownerNow = state.view === "room" ? `room:${state.activeRoomId ?? ""}` : state.view;
  const owner = useRef(ownerNow);
  owner.current = ownerNow;
  const [subOwner, setSubOwner] = useState<string | null>(null);
  useEffect(() => {
    if (subOpen && subOwner !== null && subOwner !== ownerNow) {
      setPages((current) => current.filter((page) => page !== "sub"));
    }
  }, [subOpen, subOwner, ownerNow]);
  const subHost = useMemo<SubPageHost>(
    () => ({
      open(key, title) {
        setSub({ key, title });
        setSubOwner(owner.current);
        openPage("sub");
      },
      close(key) {
        if (subKey.current !== key) return;
        closed.current = "sub";
        setPages((current) => current.filter((page) => page !== "sub"));
      },
      openKey: sub?.key ?? null,
      shown: top === "sub",
      body: subBody,
      guard: guards.sub,
    }),
    [openPage, sub, top, subBody, guards],
  );
  // The controller marks the active room as read only while its chat shows.
  // The list of rooms does not show it (docs/design-phone.md, section 11.2).
  const roomShows = mainOpen && top === "main" && state.view === "room";
  // On its side, a room page with its `RoomView` has the count in its own
  // line, so the bar goes. A room that is read or failed keeps the bar.
  const roomPage = roomShows && props.roomRenders;
  useEffect(() => {
    if (!roomShows && activeRoomId !== null) actions.setChatShown(activeRoomId, false);
  }, [roomShows, activeRoomId, actions]);
  // The phone app tells the computer the room in front (phone design 6.3).
  // A room page (its chat or its view "Agents") is the room in front.
  const tellRoomInFront = useContext(RoomInFrontContext);
  const roomInFront = roomShows ? activeRoomId : null;
  const roomInFrontName = roomInFront === null ? null : (state.rooms[roomInFront]?.name ?? null);
  useEffect(() => {
    tellRoomInFront?.(roomInFront, roomInFrontName);
  }, [tellRoomInFront, roomInFront, roomInFrontName]);

  const count = state.approvals.length;
  const openApprovals = useCallback(() => {
    setAnswerFailures([]);
    openPage("approvals");
  }, [openPage]);
  // The answer goes on after Back. Its failure shows on the page that shows
  // then: the tray when it shows, else a notice of the shell.
  const answer = useCallback(
    async (approvalId: string, value: ApprovalAnswer) => {
      try {
        await actions.answerApproval(approvalId, value);
      } catch (reason: unknown) {
        // The controller read the list again before it gave the error: a
        // request that left needs no answer, so it gets no notice.
        const request = approvalsNow.current.find((item) => item.id === approvalId);
        if (topNow.current !== "approvals" && request !== undefined) {
          const agent =
            request.memberName ?? props.findMember(request.memberId)?.name ?? "an agent";
          const room = request.roomName ?? state.rooms[request.roomId]?.name ?? "a room";
          const text = `The answer to ${agent} in ${room} was not sent: ${errorText(toCoreError(reason))}`;
          setAnswerFailures((current) => [
            ...current.filter((failure) => failure.id !== approvalId),
            { id: approvalId, text },
          ]);
        }
        throw reason;
      }
    },
    [actions, props.findMember, state.rooms],
  );
  // The count of all rooms for the line of a room (the same words as the bar).
  const requests = useMemo(() => ({ count, onOpen: openApprovals }), [count, openApprovals]);
  // The tray stays mounted while an answer is in flight, also after Back.
  const approvalsMounted = pages.includes("approvals") || guards.approvals.busy();
  const approvalsBar =
    state.core.state === "ready" && count > 0 && top !== "approvals" ? (
      <button type="button" className="phone-approvals-bar" onClick={openApprovals}>
        {approvalsWaitText(count)}
        <span className="phone-approvals-bar-open"> · Open</span>
      </button>
    ) : null;
  // The notices of the shell are in one box with a height limit and its own
  // scroll: many notices never cover the page (review of PR #608, P3 1). The
  // reason of a refused Back is outside the box, so that it always shows.
  const notices = (
    <>
      {refused !== null && refusedBusy && (
        <p className="notice phone-busy" role="status">
          {refused.text}
        </p>
      )}
      <div className="phone-notices">
        <Notice
          what="The open approval requests could not be read"
          error={state.readErrors.approvals}
          onRetry={actions.reload}
        />
        <RoomDeletedNotice deleted={state.roomDeleted} onDismiss={actions.dismissRoomDeleted} />
        {answerFailures.map((failure) => (
          <div key={failure.id} className="notice notice-error" role="alert">
            <span>{failure.text}</span>{" "}
            <button type="button" onClick={openApprovals}>
              Open
            </button>{" "}
            <button
              type="button"
              onClick={() =>
                setAnswerFailures((current) => current.filter((item) => item.id !== failure.id))
              }
            >
              OK
            </button>
          </div>
        ))}
        {lateNotices.map((notice) => (
          <div
            key={notice.key}
            className={notice.made === true ? "notice" : "notice notice-error"}
            role={notice.made === true ? "status" : "alert"}
          >
            <span>{notice.text}</span>{" "}
            {notice.roomId !== null && state.rooms[notice.roomId] !== undefined && (
              <>
                <button
                  type="button"
                  onClick={() => {
                    dropLateNotices((item) => item.key === notice.key);
                    if (notice.roomId !== null) openRoom(notice.roomId);
                  }}
                >
                  Open
                </button>{" "}
              </>
            )}
            <button
              type="button"
              onClick={() => dropLateNotices((item) => item.key === notice.key)}
            >
              OK
            </button>
          </div>
        ))}
      </div>
    </>
  );

  const slotRef = (page: PhonePage | "list") => (element: HTMLDivElement | null) => {
    if (element === null) slots.current.delete(page);
    else slots.current.set(page, element);
  };

  return (
    <SubPageContext.Provider value={subHost}>
      <LateFailureContext.Provider value={lateFailures}>
        <HeldSendsContext.Provider value={heldSends}>
          <div className={roomPage ? "app phone-app phone-app-room" : "app phone-app"}>
            {/* The layers come before the pages (the rule of `useBackLayer`). */}
            {pages.map((page) => (
              <PageLayer key={page} onClose={() => closePage(page)} />
            ))}
            {notices}
            {approvalsBar}
            <PageSlot shown={top === null} slotRef={slotRef("list")}>
              {renderList()}
            </PageSlot>
            {mainOpen && (
              <PageSlot
                shown={top === "main"}
                guard={guards.main}
                room={props.roomRenders && state.view === "room"}
                page={state.view === "wizard" || state.view === "settings"}
                slotRef={slotRef("main")}
              >
                {renderMainPage()}
              </PageSlot>
            )}
            {subOpen && (
              <PageSlot shown={top === "sub"} guard={guards.sub} page slotRef={slotRef("sub")}>
                <div className="phone-page">
                  <PageBar title={sub?.title ?? ""} onBack={() => closePage("sub")} />
                  <main className="app-main phone-main phone-sub" ref={setSubBody} />
                </div>
              </PageSlot>
            )}
            {approvalsMounted && (
              <PageSlot
                shown={top === "approvals"}
                guard={guards.approvals}
                slotRef={slotRef("approvals")}
              >
                {renderApprovals()}
              </PageSlot>
            )}
          </div>
        </HeldSendsContext.Provider>
      </LateFailureContext.Provider>
    </SubPageContext.Provider>
  );

  function renderList(): JSX.Element {
    const ready = state.core.state === "ready" && state.roomsLoaded;
    return (
      <div className="phone-page phone-list">
        <header className="app-bar phone-bar">
          <h1 className="app-name phone-title" tabIndex={-1}>
            {props.appName ?? " "}
          </h1>
          {state.core.state === "ready" && (
            <button type="button" onClick={openSettings}>
              Settings
            </button>
          )}
        </header>
        {ready ? (
          <div className="phone-list-body">
            <Sidebar
              rooms={Object.values(state.rooms)}
              activeRoomId={null}
              onSelect={openRoom}
              onNewRoom={() => openWizard("room")}
              onTemplates={() => openWizard("templates")}
            />
          </div>
        ) : (
          <main className="app-main">
            {props.renderMain({
              onBack: () => undefined,
              shown: top === null,
              requests,
            })}
          </main>
        )}
      </div>
    );
  }

  function renderMainPage(): JSX.Element {
    const back = () => {
      closePage("main");
    };
    // A room page has the Back of `RoomView`. While the room is read, after a
    // failed read and while the core starts, `RoomView` does not render: the
    // page bar gives Back.
    return (
      <div className="phone-page">
        {!props.roomRenders && <PageBar title={mainTitle()} onBack={back} />}
        <main className="app-main phone-main">
          {props.renderMain({
            onBack: back,
            shown: top === "main",
            requests,
            onCreate: createFromWizard,
            createWaiting,
          })}
        </main>
      </div>
    );
  }

  function mainTitle(): string {
    if (state.view === "wizard") return "New room";
    if (state.view === "settings") return "Settings";
    const id = state.activeRoomId;
    return (id === null ? undefined : state.rooms[id]?.name) ?? "Room";
  }

  function renderApprovals(): JSX.Element {
    return (
      <div className="phone-page">
        <PageBar title="Approvals" onBack={() => closePage("approvals")} />
        <main className="app-main phone-main">
          <ApprovalsTray
            approvals={state.approvals}
            rooms={state.rooms}
            members={props.findMember}
            providers={state.providers}
            onAnswer={answer}
          />
        </main>
      </div>
    );
  }
}

/**
 * One page of the phone over the list of rooms: a layer of the back stack.
 * `onClose` gives `false` when the page stays (a write runs in it).
 */
function PageLayer(props: { onClose: () => boolean }): null {
  useBackLayer(true, () => props.onClose());
  return null;
}

/**
 * The guard of one page (`usePageBusy`): the writes that run in it, each with
 * its reason. `changed` runs when a write starts or ends.
 */
function createPageGuard(
  changed: () => void,
): PageGuard & { busy(): boolean; reason(): string | null } {
  const writes = new Map<number, string>();
  let next = 0;
  return {
    hold(reason) {
      const id = next;
      next += 1;
      writes.set(id, reason);
      changed();
      return () => {
        if (writes.delete(id)) changed();
      };
    },
    busy: () => writes.size > 0,
    reason: () => writes.values().next().value ?? null,
  };
}

/**
 * One page of the stack. A page under another page stays mounted, so that
 * the state that the user made stays (a draft, a view, a scroll place). It
 * is `inert` (no focus, no screen reader) and not visible (App.phone.css).
 */
function PageSlot(props: {
  shown: boolean;
  guard?: PageGuard;
  /** The slot holds a `RoomView`: on a phone on its side it scrolls as a whole (App.phone.css). */
  room?: boolean;
  /** The slot holds a page of forms: on a phone on its side it scrolls as a whole too (phone issue 3.3). */
  page?: boolean;
  slotRef: (element: HTMLDivElement | null) => void;
  children: ReactNode;
}): JSX.Element {
  const classes = ["phone-slot"];
  if (props.room === true) classes.push("phone-slot-room");
  if (props.page === true) classes.push("phone-slot-page");
  if (!props.shown) classes.push("phone-slot-under");
  return (
    <PageGuardContext.Provider value={props.guard ?? null}>
      <div ref={props.slotRef} className={classes.join(" ")} inert={!props.shown}>
        {props.children}
      </div>
    </PageGuardContext.Provider>
  );
}

/** The bar at the top of a page of the phone: Back and the title. */
function PageBar(props: { title: string; onBack: () => void }): JSX.Element {
  return (
    <header className="app-bar phone-bar">
      <button type="button" className="phone-back" onClick={props.onBack}>
        Back
      </button>
      <h1 className="phone-title" tabIndex={-1}>
        {props.title}
      </h1>
    </header>
  );
}
