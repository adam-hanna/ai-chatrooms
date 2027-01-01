// The settings group "This phone" (docs/design-phone.md, section 4.3). The
// phone build takes this module in place of `src/features/remote/entry.tsx`.
// Phone issue 4.1 fills it (`src/phone/shell/ThisPhone.tsx`).

import type { JSX } from "react";
import { ThisPhoneGroup } from "../../shell/ThisPhone";

export function RemoteSettingsGroup(): JSX.Element | null {
  return <ThisPhoneGroup />;
}
