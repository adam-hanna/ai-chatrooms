// The settings group "Remote access" of the desktop (docs/design-phone.md,
// sections 4.3 and 9.1). Issue 2.2 fills it. The phone build exchanges this
// module for `src/phone/features/remote/entry.tsx`, the settings group "This
// phone" (the list is in `src/phone/modules.ts`).

import type { JSX } from "react";

export function RemoteSettingsGroup(): JSX.Element | null {
  return null;
}
