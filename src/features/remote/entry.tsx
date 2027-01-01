// The settings group "Remote access" of the desktop (docs/design-phone.md,
// sections 4.3 and 9.1; phone issue 2.2). The phone build exchanges this
// module for `src/phone/features/remote/entry.tsx`, the settings group "This
// phone" (the list is in `src/phone/modules.ts`).

import type { JSX } from "react";
import { remoteApi } from "./api";
import { RemoteAccessGroup } from "./RemoteAccessGroup";

export function RemoteSettingsGroup(): JSX.Element | null {
  return <RemoteAccessGroup api={remoteApi} />;
}
