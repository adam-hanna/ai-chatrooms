// The tap form of a hover text (docs/design-phone.md, section 14.1). A phone
// has no hover, so a text that the desktop gives only in a `title` needs a
// control: a tap shows the text below, and a second tap hides it.

import { type JSX, type ReactNode, useId, useState } from "react";
import {
  type BadgeKind,
  FULL_AUTO_ENDING_WARNING,
  FULL_AUTO_WARNING,
  PresetWarningBadge,
  ROOM_FULL_AUTO_WARNING,
  UNKNOWN_PRESET_WARNING,
} from "../members/PresetWarningBadge";

/**
 * A button with the short words (`label`), and the whole text (`text`) below
 * it after a tap. It renders two siblings, so that the text can take its own
 * line in a row that wraps (`tap-hint-text`). A screen reader gets the state
 * from `aria-expanded`.
 */
export function TapHint(props: {
  label: ReactNode;
  text: string;
  /** One more class of the button. */
  className?: string;
}): JSX.Element {
  const [open, setOpen] = useState(false);
  const id = useId();
  return (
    <>
      <button
        type="button"
        className={props.className === undefined ? "tap-hint" : `tap-hint ${props.className}`}
        aria-expanded={open}
        aria-controls={id}
        onClick={() => setOpen((value) => !value)}
      >
        {props.label}
      </button>
      <p id={id} className="tap-hint-text" hidden={!open}>
        {props.text}
      </p>
    </>
  );
}

/** The whole text of each safety badge: the `title` of the badge on the desktop. */
export const BADGE_TEXTS: Record<BadgeKind, string> = {
  full_auto: FULL_AUTO_WARNING,
  full_auto_ending: FULL_AUTO_ENDING_WARNING,
  unknown: UNKNOWN_PRESET_WARNING,
  room: ROOM_FULL_AUTO_WARNING,
};

/** The safety badge with the tap form of its warning (the room header, the timeline). */
export function BadgeHint(props: { warning: BadgeKind }): JSX.Element {
  return (
    <TapHint
      className="badge-hint"
      label={<PresetWarningBadge warning={props.warning} />}
      text={BADGE_TEXTS[props.warning]}
    />
  );
}
