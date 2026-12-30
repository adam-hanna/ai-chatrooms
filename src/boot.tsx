// The first screen of the UI (docs/design-phone.md, section 4.3). The desktop
// shows the app at once. The phone build exchanges this module for
// `src/phone/boot.tsx` (the list is in `src/phone/modules.ts`).

import type { JSX } from "react";
import { App } from "./App";

export function Boot(): JSX.Element {
  return <App />;
}
