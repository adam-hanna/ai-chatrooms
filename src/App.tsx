import { type CoreStatus, useCoreStatus } from "./core/useCoreStatus";

export function App() {
  const status = useCoreStatus();
  return <main className="shell">{renderStatus(status)}</main>;
}

function renderStatus(status: CoreStatus) {
  switch (status.state) {
    case "starting":
      return <p role="status">Starting the core…</p>;
    case "ready":
      return (
        <>
          <h1>{status.info.name}</h1>
          <dl className="facts">
            <dt>Version</dt>
            <dd>{status.info.version}</dd>
            <dt>Database schema</dt>
            <dd>{status.info.schemaVersion}</dd>
          </dl>
        </>
      );
    case "failed":
      return (
        <div role="alert">
          <h1>The core did not start</h1>
          <p>{status.error.message}</p>
        </div>
      );
  }
}
