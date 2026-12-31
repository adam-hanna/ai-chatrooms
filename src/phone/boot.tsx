// The first screen of the phone build (docs/design-phone.md, sections 4.3 and
// 14). The phone build takes this module in place of `src/boot.tsx`. Issue
// 4.1: the shell of the phone (`shell/PhoneShell.tsx`) shows the screens that
// only the phone has (the computers, pairing, connecting, the lock) before
// the app.
//
// Issue 3.2: the back stack of the phone (`nav.ts`, section 14.1). It keeps
// one history entry for each page and dialog over the list of rooms, so that
// the back gesture of Android closes the top one.

import { type JSX, useEffect } from "react";
import { BackLayersContext } from "../features/roomSettings/Modal";
import { markInsets } from "./insets";
import { createBackStack } from "./nav";
import { PhoneShell } from "./shell/PhoneShell";
import "./phone.phone.css";
import "./shell/shell.phone.css";

// Before the first paint: who keeps the page clear of the system bars (insets.ts).
markInsets(document.documentElement, navigator.userAgent);

const backStack = createBackStack({ history: window.history, target: window });

export function Boot(): JSX.Element {
  useEffect(() => backStack.start(), []);
  return (
    <BackLayersContext.Provider value={backStack}>
      <PhoneShell />
    </BackLayersContext.Provider>
  );
}
