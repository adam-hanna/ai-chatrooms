// The first screen of the phone build (docs/design-phone.md, sections 4.3 and
// 14). The phone build takes this module in place of `src/boot.tsx`. Issue
// 4.1 adds the screens that only the phone has (the computers, pairing,
// connecting, the lock) before the app.

import type { JSX } from "react";
import { App } from "../App";
import "./phone.phone.css";

export function Boot(): JSX.Element {
  return <App />;
}
