// The transcript drawer of one agent (PRD 11.4; docs/design-m3.md, section
// 13.5). Wave 0 (#270) gives the props. Issue #282 builds the drawer.

import type { JSX } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import type { MemberActivity } from "../../state/reducer";

export type TranscriptDrawerProps = {
  member: MemberView;
  /** The turns that the drawer read, the oldest first. */
  turns: TranscriptTurn[];
  /** `true`: the first turn of the member is in `turns`. */
  fromStart: boolean;
  /** The live activity of the member, or `null`. */
  activity: MemberActivity | null;
  onLoadOlder: () => Promise<void>;
  /** Puts `@name` into the composer. */
  onMessage: (name: string) => void;
  onClose: () => void;
};

/** The stub of wave 0: the name of the member and a Close button. */
export function TranscriptDrawer(props: TranscriptDrawerProps): JSX.Element {
  return (
    <aside className="transcript-drawer" aria-label={`Transcript of ${props.member.name}`}>
      <p>The transcript is not built yet.</p>
      <button type="button" onClick={props.onClose}>
        Close
      </button>
    </aside>
  );
}
