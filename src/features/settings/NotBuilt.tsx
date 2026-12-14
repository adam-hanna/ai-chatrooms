// One settings group that a later issue builds (docs/design-m4.md, section
// 9): its heading and a short text. Issue 5.1 replaces each use.

import type { JSX } from "react";

export function NotBuiltGroup(props: { title: string }): JSX.Element {
  return (
    <fieldset className="settings-group">
      <legend>{props.title}</legend>
      <p className="hint">Not built yet.</p>
    </fieldset>
  );
}
