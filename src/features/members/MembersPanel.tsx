import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { MemberState } from "../../bindings/MemberState";
import type { MemberView } from "../../bindings/MemberView";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { isRemoved } from "../../state/members";
import type { MemberActivity } from "../../state/reducer";
import { FULL_AUTO_WARNING } from "../setup/FullAuto";
import { MemberCard } from "./MemberCard";
import { stateIsAnnounced, stateLabel } from "./memberText";
import { UNKNOWN_PRESET_NOTE } from "./PresetWarningBadge";
import { ProviderList } from "./ProviderList";
import { presetWarning } from "./presetWarning";
import "./members.css";

/**
 * The members panel (PRD 11.4, the parts of M1; design 8.4).
 *
 * `members` holds each member of the room, also the human, in the order of the
 * snapshot, also a removed member. A removed member shows as one row with the
 * text "removed", never as an active member (`isRemoved`). `providers` is the
 * last status of each provider: it is empty when the read failed, and the
 * cards then show the provider ID. `activity` holds the live text and tool of
 * the current turn of a member, by member ID. `onRetry` rejects with a
 * `CoreError`: the card shows its message near the Retry button.
 *
 * Layout: `RoomView` gives this component a slot that scrolls. This component
 * has no scroll code.
 *
 * M1 has no context meter, no card action except Retry, and no panel action.
 */
export function MembersPanel(props: {
  members: MemberView[];
  providers: ProviderStatus[];
  activity: Record<string, MemberActivity>;
  onRetry: (memberId: string) => Promise<void>;
}): JSX.Element {
  const { members, providers, activity, onRetry } = props;
  const headingId = useId();
  const announcement = useStateAnnouncement(members);
  const warnings = new Set(
    members.map((member) =>
      isRemoved(member) ? null : presetWarning(member.permissionPreset, member.kind),
    ),
  );

  return (
    <div className="members-panel">
      <section aria-labelledby={headingId}>
        <h2 id={headingId}>Room members</h2>
        {(warnings.has("full_auto") || warnings.has("unknown")) && (
          <div className="members-warning-note">
            {warnings.has("full_auto") && (
              <p>
                <strong>Full auto:</strong> {FULL_AUTO_WARNING}
              </p>
            )}
            {warnings.has("unknown") && (
              <p>
                <strong>Safety unknown:</strong> {UNKNOWN_PRESET_NOTE}
              </p>
            )}
          </div>
        )}
        {members.length === 0 ? (
          <p className="muted">This room has no members.</p>
        ) : (
          // WebKit removes the list role of a list with no bullets, so set it again.
          // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
          <ul className="members-list" role="list">
            {members.map((member) => (
              <li key={member.id}>
                <MemberRow
                  member={member}
                  // The same object from `providers` and `activity` at each
                  // render, so that `memo` of the card works.
                  provider={providers.find((status) => status.id === member.provider)}
                  activity={activity[member.id]}
                  onRetry={onRetry}
                />
              </li>
            ))}
          </ul>
        )}
        {/* Polite, and only for the states that need the user (see
            `stateIsAnnounced`). A new element for each announcement, so
            that the same text is announced again (a second error). */}
        <p className="members-sr-only" role="status">
          {announcement.text.length > 0 && (
            <span key={announcement.count}>{announcement.text}</span>
          )}
        </p>
      </section>
      <ProviderList providers={providers} />
    </div>
  );
}

/** How a member shows in the list. */
type RowKind = "card" | "you" | "external";

function rowKind(member: MemberView): RowKind {
  switch (member.kind) {
    case "agent":
      return "card";
    case "human":
      return "you";
    case "external":
      // External members are deferred (PRD 6.5). Show the name only.
      return "external";
    default:
      return unknownKind(member.kind);
  }
}

/**
 * A member kind that this version does not know. The app can run it, so it
 * gets a full card with its state and its safety badge (`presetWarning`).
 */
function unknownKind(_kind: never): RowKind {
  return "card";
}

function MemberRow(props: {
  member: MemberView;
  provider: ProviderStatus | undefined;
  activity: MemberActivity | undefined;
  onRetry: (memberId: string) => Promise<void>;
}): JSX.Element {
  const { member } = props;
  if (isRemoved(member)) {
    return <SmallRow name={member.name} note="removed" />;
  }
  switch (rowKind(member)) {
    case "card":
      return (
        <MemberCard
          member={member}
          provider={props.provider}
          activity={props.activity}
          onRetry={props.onRetry}
        />
      );
    case "you":
      return <SmallRow name={member.name} note="you" />;
    case "external":
      return <SmallRow name={member.name} note="external member" />;
  }
}

/** One small row with no state: the human, a removed member. */
function SmallRow(props: { name: string; note: string }): JSX.Element {
  return (
    <p className="members-row">
      <span className="members-row-name members-untrusted" dir="auto">
        {props.name}
      </span>{" "}
      <span className="muted">({props.note})</span>
    </p>
  );
}

/**
 * The text of the polite live region. It changes only when a member with a
 * card goes to a state that needs the user (`stateIsAnnounced`), not at the
 * first render, not for a member with no earlier state, and not when
 * `running` and `idle` change at each turn. `count` changes at each
 * announcement. The text is cleared when no member is in such a state.
 */
function useStateAnnouncement(members: MemberView[]): { count: number; text: string } {
  const previous = useRef<Map<string, MemberState> | null>(null);
  const [announcement, setAnnouncement] = useState({ count: 0, text: "" });
  useEffect(() => {
    const before = previous.current;
    previous.current = new Map(members.map((member) => [member.id, member.state]));
    if (before === null) {
      return;
    }
    const watched = members.filter((member) => !isRemoved(member) && rowKind(member) === "card");
    const changes: string[] = [];
    for (const member of watched) {
      const old = before.get(member.id);
      if (old !== undefined && old !== member.state && stateIsAnnounced(member.state)) {
        changes.push(`${member.name}: ${stateLabel(member.state)}.`);
      }
    }
    if (changes.length > 0) {
      setAnnouncement((last) => ({ count: last.count + 1, text: changes.join(" ") }));
    } else if (!watched.some((member) => stateIsAnnounced(member.state))) {
      setAnnouncement((last) => (last.text.length === 0 ? last : { ...last, text: "" }));
    }
  }, [members]);
  return announcement;
}
