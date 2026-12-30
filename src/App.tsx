import { type JSX, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { AgentDefaults } from "./bindings/AgentDefaults";
import type { MemberView } from "./bindings/MemberView";
import type { NewRoom } from "./bindings/NewRoom";
import type { RoomSettings } from "./bindings/RoomSettings";
import { COMMANDS } from "./core/commands";
import { errorText } from "./core/coreText";
import type { CoreError } from "./core/errors";
import { platform } from "./core/platform";
import type { AgentViewApi } from "./features/agentView/controller";
import { ApprovalsTray } from "./features/approvals/ApprovalsTray";
import { type RoomCalls, RoomView } from "./features/room/RoomView";
import { useBackLayer } from "./features/roomSettings/Modal";
import { RoomDeletedNotice } from "./features/roomSettings/RoomDeletedNotice";
import { SettingsPage, type SettingsPageProps } from "./features/settings/SettingsPage";
import { Sidebar } from "./features/sidebar/Sidebar";
import { type UpdateApi, updateApi } from "./features/update/api";
import { currentFacts } from "./features/update/facts";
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
  const updateFacts = useMemo(() => currentFacts(update, appName ?? ""), [update, appName]);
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
        createRoom={createRoom}
        templateNames={templateNames}
        renderMain={renderMain}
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
            onCreate={createRoom}
            onCancel={phone?.onBack ?? actions.closeWizard}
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
        {...(phone === undefined ? {} : { onBack: phone.onBack })}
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
type PhoneMain = { onBack: () => void };

/**
 * The pages of the phone over the list of rooms (docs/design-phone.md,
 * section 14.2). `main` is the page of `state.view`: a room, the wizard or
 * the settings. `approvals` is the page of the approvals tray.
 */
export type PhonePage = "main" | "approvals";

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
 */
function PhoneShell(props: {
  state: UiState;
  actions: CoreActions;
  appName: string | null;
  findMember: (memberId: string) => MemberView | null;
  wizardStart: WizardStart;
  onOpenWizard: (start: WizardStart) => void;
  createRoom: (spec: NewRoom) => Promise<void>;
  templateNames: readonly string[];
  renderMain: (phone: PhoneMain) => JSX.Element;
}): JSX.Element {
  const { state, actions } = props;
  const [pages, setPages] = useState<PhonePage[]>([]);
  const top = pages.at(-1) ?? null;
  const mainOpen = pages.includes("main");
  // The room that the page of a room shows. Another room in the state (a
  // delete moved the state to the next room) closes the page.
  const shownRoom = useRef<string | null>(null);
  const view = useRef(state.view);
  view.current = state.view;

  const closePage = useCallback(
    (page: PhonePage) => {
      if (page === "main") {
        if (view.current === "wizard") actions.closeWizard();
        if (view.current === "settings") actions.closeSettings();
        shownRoom.current = null;
      }
      setPages((current) => {
        const index = current.lastIndexOf(page);
        return index === -1 ? current : current.slice(0, index);
      });
    },
    [actions],
  );
  const openPage = useCallback((page: PhonePage) => {
    setPages((current) => [...current.filter((item) => item !== page), page]);
  }, []);
  const openRoom = useCallback(
    (roomId: string) => {
      actions.selectRoom(roomId);
      shownRoom.current = roomId;
      openPage("main");
    },
    [actions, openPage],
  );
  const openWizard = useCallback(
    (start: WizardStart) => {
      shownRoom.current = null;
      props.onOpenWizard(start);
      openPage("main");
    },
    [props.onOpenWizard, openPage],
  );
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
      shownRoom.current = null;
      setPages([]);
    }
  }, [mainOpen, state.view, activeRoomId, state.roomDeleted]);

  // The controller marks the active room as read only while its chat shows.
  // The list of rooms does not show it (docs/design-phone.md, section 11.2).
  const roomShows = mainOpen && top === "main" && state.view === "room";
  useEffect(() => {
    if (!roomShows && activeRoomId !== null) actions.setChatShown(activeRoomId, false);
  }, [roomShows, activeRoomId, actions]);

  const count = state.approvals.length;
  const approvalsBar =
    state.core.state === "ready" && count > 0 && top !== "approvals" ? (
      <button type="button" className="phone-approvals-bar" onClick={() => openPage("approvals")}>
        {count === 1 ? "1 approval waits" : `${count} approvals wait`}
        <span className="phone-approvals-bar-open"> · Open</span>
      </button>
    ) : null;
  const notices = (
    <>
      <Notice
        what="The open approval requests could not be read"
        error={state.readErrors.approvals}
        onRetry={actions.reload}
      />
      <RoomDeletedNotice deleted={state.roomDeleted} onDismiss={actions.dismissRoomDeleted} />
    </>
  );

  return (
    <div className={roomShows ? "app phone-app phone-app-room" : "app phone-app"}>
      {pages.map((page) => (
        <PageLayer key={page} onClose={() => closePage(page)} />
      ))}
      {notices}
      {approvalsBar}
      {top === null && renderList()}
      {top === "main" && renderMainPage()}
      {top === "approvals" && renderApprovals()}
    </div>
  );

  function renderList(): JSX.Element {
    const ready = state.core.state === "ready" && state.roomsLoaded;
    return (
      <div className="phone-page phone-list">
        <header className="app-bar phone-bar">
          <h1 className="app-name phone-title">{props.appName ?? " "}</h1>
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
          <main className="app-main">{props.renderMain({ onBack: () => undefined })}</main>
        )}
      </div>
    );
  }

  function renderMainPage(): JSX.Element {
    const back = () => closePage("main");
    const room = state.view === "room";
    return (
      <div className="phone-page">
        {!room && (
          <PageBar title={state.view === "wizard" ? "New room" : "Settings"} onBack={back} />
        )}
        <main className="app-main phone-main">{props.renderMain({ onBack: back })}</main>
      </div>
    );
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
            onAnswer={actions.answerApproval}
          />
        </main>
      </div>
    );
  }
}

/** One page of the phone over the list of rooms: a layer of the back stack. */
function PageLayer(props: { onClose: () => void }): null {
  useBackLayer(true, () => {
    props.onClose();
    return true;
  });
  return null;
}

/** The bar at the top of a page of the phone: Back and the title. */
function PageBar(props: { title: string; onBack: () => void }): JSX.Element {
  return (
    <header className="app-bar phone-bar">
      <button type="button" className="phone-back" onClick={props.onBack}>
        Back
      </button>
      <h1 className="phone-title">{props.title}</h1>
    </header>
  );
}
