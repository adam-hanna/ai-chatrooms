import type { JSX } from "react";
import { errorText } from "./core/coreText";
import type { CoreError } from "./core/errors";
import { RoomView } from "./features/room/RoomView";
import { SetupForm } from "./features/setup/SetupForm";
import type { CoreApi } from "./state/controller";
import { useCore } from "./state/useCore";

/**
 * The app shell. It shows the startup of the core, then the setup form when no
 * room exists, else the room (design 8.3: M1 shows one room).
 */
export function App(props: { api?: CoreApi }): JSX.Element {
  const { state, actions } = useCore(props.api);
  const appName = state.core.state === "ready" ? state.core.info.name : null;

  return (
    <div className="app">
      <header className="app-bar">
        <span className="app-name">{appName ?? " "}</span>
      </header>
      <main className="app-main">{renderMain()}</main>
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
    if (state.activeRoomId === null) {
      return (
        <SetupForm
          providers={state.providers}
          providersError={state.readErrors.providers}
          onCreate={actions.createRoom}
          onRefreshProviders={actions.refreshProviders}
        />
      );
    }
    const summary = state.rooms[state.activeRoomId];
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
      />
    );
  }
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
