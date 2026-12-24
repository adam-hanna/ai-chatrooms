import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { WindowRoot } from "./features/agentWindow/WindowRoot";
import "./styles.css";

/**
 * The label of this window (#459, docs/design-agent-view.md, section 3.1).
 * It reads the metadata that Tauri puts into the page and calls no command.
 * Outside Tauri (a plain browser) there is no metadata: the page is the
 * main window, as before.
 */
function ownLabel(): string {
  try {
    return getCurrentWebviewWindow().label;
  } catch {
    return "main";
  }
}

const root = document.getElementById("root");
if (root === null) {
  throw new Error("index.html has no #root element");
}

createRoot(root).render(
  <StrictMode>
    <WindowRoot label={ownLabel()} />
  </StrictMode>,
);
