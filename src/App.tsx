import { type JSX, useCallback, useMemo, useState } from "react";
import type { NewRoom } from "./bindings/NewRoom";
import { errorText } from "./core/coreText";
import type { CoreError } from "./core/errors";
import { type RoomCalls, RoomView } from "./features/room/RoomView";
import { Sidebar } from "./features/sidebar/Sidebar";
import { Wizard, type WizardProps } from "./features/wizard/Wizard";
import type { CoreActions, CoreApi } from "./state/controller";
import { useCore } from "./state/useCore";
import "./App.css";

/**
 * The app shell (docs/design-m2.md, sections 11.3 and 11.4). It shows the
 * startup of the core, then the rooms sidebar and, next to it, the active
 * room or the New room wizard.
 */
export function App(props: { api?: CoreApi }): JSX.Element {
  const { state, actions } = useCore(props.api);
  const appName = state.core.state === "ready" ? state.core.info.name : null;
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

  return (
    <div className="app">
      <header className="app-bar">
        <span className="app-name">{appName ?? " "}</span>
      </header>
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
          </div>
        )}
        <main className="app-main">{renderMain()}</main>
      </div>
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
    if (state.view === "wizard") {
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
        onSend={actions.postMessage}
        onRetry={actions.retryMember}
        onReload={actions.reload}
        calls={calls}
        templateNames={templateNames}
      />
    );
  }
}

/** The first screen of the wizard (`initialView`, docs/design-m2.md 11.5). */
type WizardStart = NonNullable<WizardProps["initialView"]>;

/** The calls of the room `roomId` (docs/design-m2.md, 11.5). */
function roomCalls(actions: CoreActions, roomId: string): RoomCalls {
  return {
    setRoomState: (action) => actions.setRoomState(roomId, action),
    updateRoom: (patch) => actions.updateRoom(roomId, patch),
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
