import { type JSX, useCallback, useMemo, useState } from "react";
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
import { RoomDeletedNotice } from "./features/roomSettings/RoomDeletedNotice";
import { SettingsPage, type SettingsPageProps } from "./features/settings/SettingsPage";
import { Sidebar } from "./features/sidebar/Sidebar";
import { type UpdateApi, updateApi } from "./features/update/api";
import { currentFacts, useRemoteOn } from "./features/update/facts";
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
  const remoteOn = useRemoteOn(platform.canRun(COMMANDS.getRemoteAccess));
  const updateFacts = useMemo(
    () => currentFacts(update, appName ?? "", remoteOn),
    [update, appName, remoteOn],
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

  function renderMain(): JSX.Element {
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
      return renderSettings();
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
            onCancel={actions.closeWizard}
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
      />
    );
  }

  function renderSettings(): JSX.Element {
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
          onClose={actions.closeSettings}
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
