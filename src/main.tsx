import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { Boot } from "./boot";
import { platform } from "./core/platform";
import "./styles.css";

const root = document.getElementById("root");
if (root === null) {
  throw new Error("index.html has no #root element");
}

// Each rule of the narrow layout starts with `[data-form="phone"]`
// (docs/design-phone.md, section 14.1).
document.documentElement.dataset.form = platform.form;

createRoot(root).render(
  <StrictMode>
    <Boot />
  </StrictMode>,
);
