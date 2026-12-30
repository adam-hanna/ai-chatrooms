// The line of a write after its time limit on the phone (`usePageWrite`,
// phone issue 3.3). The desktop never shows it.

import type { JSX } from "react";
import { PAGE_WRITE_LATE_TEXT } from "./pageWrite";

export function LateLine(props: { late: boolean }): JSX.Element | null {
  return props.late ? (
    <p className="hint" role="status">
      {PAGE_WRITE_LATE_TEXT}
    </p>
  ) : null;
}
