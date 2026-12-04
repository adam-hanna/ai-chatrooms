import { type JSX, useCallback, useId, useLayoutEffect, useRef, useState } from "react";
import type { MemberState } from "../../bindings/MemberState";
import type { MemberView } from "../../bindings/MemberView";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { isRemoved } from "../../state/members";
import type { MemberActivity } from "../../state/reducer";
import { MemberCard } from "./MemberCard";
import { stateIsAnnounced, stateLabel } from "./memberText";
import { FULL_AUTO_WARNING, UNKNOWN_PRESET_NOTE } from "./PresetWarningBadge";
import { ProviderList } from "./ProviderList";
import { roomWarnings } from "./presetWarning";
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
  const { announcements, retry } = useStateAnnouncements(members, onRetry);
  const warnings = new Set(roomWarnings(members));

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
                  onRetry={retry}
                />
              </li>
            ))}
          </ul>
        )}
        {/* Polite, and only for the states that need the user. See
            `useStateAnnouncements`. */}
        <p className="members-sr-only" role="status">
          {announcements.map((item) => (
            <span key={item.key}>{item.text} </span>
          ))}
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
  onRetry: (memberId: string) => Promise<boolean>;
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

/** One announcement of the live region: a member that went to a state that needs the user. */
type Announcement = { key: number; id: string; state: MemberState; text: string };

/** A Retry of a member, from the click until the first new value of the member decides. */
type RetryMark = { replied: boolean; errorAgain: boolean };

/**
 * The polite live region (design 8.4). It announces a member with a card that
 * goes to a state that needs the user (`stateIsAnnounced`). It is silent at
 * the first render, for a member with no earlier value, and when `running`
 * and `idle` change at each turn.
 *
 * - Each announcement is a new element, so the same text is announced again
 *   (a second error).
 * - After a Retry, a new value of the member that is still in `error` is
 *   announced again, also when `starting` and `error` arrive in one render.
 *   A change of the member while the call runs (for example its pending
 *   count) can then give one more announcement of a state that the card
 *   also shows.
 * - The region keeps only the announcements that are still true: when a
 *   member leaves the state, its element goes away. A screen reader does not
 *   announce a removal.
 *
 * Returns the announcements and the Retry function for the cards.
 */
function useStateAnnouncements(
  members: MemberView[],
  onRetry: (memberId: string) => Promise<void>,
): { announcements: Announcement[]; retry: (memberId: string) => Promise<boolean> } {
  const previous = useRef<Map<string, MemberView> | null>(null);
  const marks = useRef(new Map<string, RetryMark>());
  const nextKey = useRef(0);
  const latest = useRef(members);
  const [announcements, setAnnouncements] = useState<Announcement[]>([]);

  useLayoutEffect(() => {
    latest.current = members;
  }, [members]);

  const announce = useCallback((said: MemberView[]) => {
    setAnnouncements((last) => {
      const now = new Map(latest.current.map((member) => [member.id, member]));
      const kept = last.filter(
        (item) =>
          !said.some((member) => member.id === item.id) && now.get(item.id)?.state === item.state,
      );
      const added = said.map((member) => {
        nextKey.current += 1;
        return {
          key: nextKey.current,
          id: member.id,
          state: member.state,
          text: `${member.name}: ${stateLabel(member.state)}.`,
        };
      });
      return added.length === 0 && kept.length === last.length ? last : [...kept, ...added];
    });
  }, []);

  const retry = useCallback(
    async (memberId: string) => {
      marks.current.set(memberId, { replied: false, errorAgain: false });
      try {
        await onRetry(memberId);
      } catch (reason: unknown) {
        // The card shows the error of the call itself (`role="alert"`).
        marks.current.delete(memberId);
        throw reason;
      }
      const mark = marks.current.get(memberId);
      if (mark === undefined) {
        return false;
      }
      const member = latest.current.find((item) => item.id === memberId);
      if (mark.errorAgain && member?.state === "error" && hasCard(member)) {
        // The member went to `error` again before the reply: the result has
        // come. The card then does not wait for another value.
        marks.current.delete(memberId);
        announce([member]);
        return true;
      }
      mark.replied = true;
      return false;
    },
    [onRetry, announce],
  );

  // A layout effect, so that the marks change in the commit that shows the
  // new value: a Retry reply can run between that commit and the passive
  // effects (a separate task), and it must see the mark.
  useLayoutEffect(() => {
    const before = previous.current;
    previous.current = new Map(members.map((member) => [member.id, member]));
    if (before === null) {
      return;
    }
    const said: MemberView[] = [];
    for (const member of members) {
      const old = before.get(member.id);
      if (!hasCard(member) || old === undefined || old === member) {
        continue;
      }
      const mark = marks.current.get(member.id);
      let again = false;
      if (mark !== undefined) {
        if (member.state !== "error") {
          marks.current.delete(member.id);
        } else if (mark.replied) {
          marks.current.delete(member.id);
          again = true;
        } else {
          mark.errorAgain = true;
        }
      }
      if (stateIsAnnounced(member.state) && (old.state !== member.state || again)) {
        said.push(member);
      }
    }
    announce(said);
  }, [members, announce]);

  return { announcements, retry };
}

/** A member that is not removed and has a card. */
function hasCard(member: MemberView): boolean {
  return !isRemoved(member) && rowKind(member) === "card";
}
