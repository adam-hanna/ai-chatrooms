// The filters of the timeline (PRD 11.2): by member and by kind. They are
// local state of the timeline (docs/design-m2.md, 11.3), not of the store.

import { type JSX, useId, useRef, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageKind } from "../../bindings/MessageKind";
import { isRemoved } from "../../state/members";
import { Modal } from "../roomSettings/Modal";
import { isFiltered, KIND_LABELS, NO_FILTER, type TimelineFilter } from "./describe";

const KINDS = Object.keys(KIND_LABELS).filter((value): value is MessageKind =>
  Object.hasOwn(KIND_LABELS, value),
);

/** The value of the kind select for the room events. */
const EVENTS = "events";

export function Filters(props: {
  members: Record<string, MemberView>;
  filter: TimelineFilter;
  onChange: (filter: TimelineFilter) => void;
}): JSX.Element {
  const { members, filter, onChange } = props;
  const id = useId();
  const list = Object.values(members);
  return (
    <fieldset className="timeline-filters">
      <legend className="timeline-sr-only">Filters</legend>
      <label htmlFor={`${id}-member`}>Member</label>
      <select
        id={`${id}-member`}
        value={filter.member ?? ""}
        onChange={(event) => {
          const value = event.target.value;
          onChange({ ...filter, member: value === "" ? null : value });
        }}
      >
        <option value="">All members</option>
        {list.map((member) => (
          <option key={member.id} value={member.id}>
            {member.kind === "human" ? "You" : member.name}
            {isRemoved(member) ? " (removed)" : ""}
          </option>
        ))}
        {filter.member !== null && members[filter.member] === undefined && (
          <option value={filter.member}>unknown member</option>
        )}
      </select>
      <label htmlFor={`${id}-kind`}>Kind</label>
      <select
        id={`${id}-kind`}
        value={filter.kind ?? ""}
        onChange={(event) => {
          const value = event.target.value;
          const kind = value === EVENTS ? EVENTS : (KINDS.find((item) => item === value) ?? null);
          onChange({ ...filter, kind });
        }}
      >
        <option value="">All kinds</option>
        {KINDS.map((kind) => (
          <option key={kind} value={kind}>
            {KIND_LABELS[kind]}
          </option>
        ))}
        <option value={EVENTS}>Room events</option>
      </select>
      {isFiltered(filter) && (
        <button type="button" onClick={() => onChange(NO_FILTER)}>
          Clear filters
        </button>
      )}
    </fieldset>
  );
}

/**
 * The phone form of the filters (docs/design-phone.md, section 14.2,
 * "Timeline"): a button over the timeline that opens the same filters as a
 * sheet. The button says when a filter is on, and Clear filters stays next
 * to it.
 */
export function PhoneFilters(props: {
  members: Record<string, MemberView>;
  filter: TimelineFilter;
  onChange: (filter: TimelineFilter) => void;
}): JSX.Element {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const done = useRef<HTMLButtonElement>(null);
  const titleId = useId();
  const on = isFiltered(props.filter);
  return (
    <div className={on ? "timeline-filter-bar timeline-filter-bar-on" : "timeline-filter-bar"}>
      <button ref={button} type="button" aria-haspopup="dialog" onClick={() => setOpen(true)}>
        {on ? "Filters: on" : "Filters"}
      </button>
      {on && (
        <button type="button" onClick={() => props.onChange(NO_FILTER)}>
          Clear filters
        </button>
      )}
      {open && (
        <Modal
          titleId={titleId}
          initialFocus={done}
          returnFocus={[button]}
          busy={false}
          onClose={() => setOpen(false)}
        >
          <h2 id={titleId}>Filters</h2>
          <Filters members={props.members} filter={props.filter} onChange={props.onChange} />
          <div className="timeline-filter-done">
            <button ref={done} type="button" className="primary" onClick={() => setOpen(false)}>
              Done
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
