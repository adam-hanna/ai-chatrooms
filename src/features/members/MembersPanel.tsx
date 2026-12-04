import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { MemberState } from "../../bindings/MemberState";
import type { MemberView } from "../../bindings/MemberView";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { isRemoved } from "../../state/members";
import type { MemberActivity } from "../../state/reducer";
import { FULL_AUTO_WARNING } from "../setup/FullAuto";
import { MemberCard } from "./MemberCard";
import { stateIsAnnounced, stateLabel } from "./memberText";
import { ProviderList } from "./ProviderList";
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
  const fullAuto = members.some(
    (member) =>
      member.kind === "agent" && !isRemoved(member) && member.permissionPreset === "full_auto",
  );

  return (
    <div className="members-panel">
      <section aria-labelledby={headingId}>
        <h2 id={headingId}>Room members</h2>
        {fullAuto && (
          <p className="members-full-auto-note">
            <strong>Full auto:</strong> {FULL_AUTO_WARNING}
          </p>
        )}
        {members.length === 0 ? (
          <p className="muted">This room has no members.</p>
        ) : (
          <ul className="members-list">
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
            `stateIsAnnounced`). */}
        <p className="members-sr-only" role="status">
          {announcement}
        </p>
      </section>
      <ProviderList providers={providers} />
    </div>
  );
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
  switch (member.kind) {
    case "agent":
      return (
        <MemberCard
          member={member}
          provider={props.provider}
          activity={props.activity}
          onRetry={props.onRetry}
        />
      );
    case "human":
      return <SmallRow name={member.name} note="you" />;
    case "external":
      // External members are deferred (PRD 6.5). Show the name only.
      return <SmallRow name={member.name} note="external member" />;
    default:
      return unknownKind(member.kind, member.name);
  }
}

/** A member kind that this version does not know: the name only. */
function unknownKind(_kind: never, name: string): JSX.Element {
  return <SmallRow name={name} note="member" />;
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
 * The text of the polite live region. It changes only when an agent goes to a
 * state that needs the user (`stateIsAnnounced`), not at the first render and
 * not when `running` and `idle` change at each turn.
 */
function useStateAnnouncement(members: MemberView[]): string {
  const previous = useRef<Map<string, MemberState> | null>(null);
  const [text, setText] = useState("");
  useEffect(() => {
    const before = previous.current;
    previous.current = new Map(members.map((member) => [member.id, member.state]));
    if (before === null) {
      return;
    }
    const changes: string[] = [];
    for (const member of members) {
      const old = before.get(member.id);
      if (
        member.kind === "agent" &&
        !isRemoved(member) &&
        old !== undefined &&
        old !== member.state &&
        stateIsAnnounced(member.state)
      ) {
        changes.push(`${member.name}: ${stateLabel(member.state)}.`);
      }
    }
    if (changes.length > 0) {
      setText(changes.join(" "));
    }
  }, [members]);
  return text;
}
