// The window of the shown rows (docs/design-agent-view.md, section 4.4).
// Pure functions: no React and no DOM.
//
// Each text shows in full (#489), so a long turn has many megabytes of text.
// The view thus does not put each loaded row in the page. It shows whole rows
// from a start row to the newest one, and the start moves up when the reader
// comes near the top. A row is in the page in full, or it is not there.
//
// The part of the history that the window counts is a unit: the head of a
// turn (its title and its input), or one row of a turn.

import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { type Row, rowsOf, rowWeight } from "./turnRows";

/** The size of one step of the window, in characters. */
export const WINDOW_WEIGHT = 256 * 1024;

/** The cost of a unit with no text, in characters: at most 256 units in one step. */
export const UNIT_WEIGHT = 1024;

export type Unit = {
  key: string;
  turnId: string;
  weight: number;
};

/** The key of the head of a turn. */
export function headKey(turnId: string): string {
  return `${turnId}/head`;
}

/** The key of a row of a turn. */
export function rowKey(turnId: string, row: Pick<Row, "idx">): string {
  return `${turnId}/${row.idx}`;
}

/** Each unit of the turns, oldest first. */
export function unitsOf(turns: readonly TranscriptTurn[]): Unit[] {
  const units: Unit[] = [];
  for (const turn of turns) {
    units.push({
      key: headKey(turn.id),
      turnId: turn.id,
      weight: UNIT_WEIGHT + turn.input.length,
    });
    for (const row of rowsOf(turn.events)) {
      units.push({
        key: rowKey(turn.id, row),
        turnId: turn.id,
        weight: UNIT_WEIGHT + rowWeight(row),
      });
    }
  }
  return units;
}

/** The first unit of a step of `WINDOW_WEIGHT` that ends before `end`. It has one unit or more. */
export function stepBefore(units: readonly Unit[], end: number): number {
  let start = end;
  let weight = 0;
  while (start > 0) {
    const next = units[start - 1]?.weight ?? 0;
    if (start < end && weight + next > WINDOW_WEIGHT) break;
    start -= 1;
    weight += next;
  }
  return start;
}

/** The start of the window: the unit `key`, or one step before the end when it is not there. */
export function windowStart(units: readonly Unit[], key: string | null): number {
  const index = key === null ? -1 : units.findIndex((unit) => unit.key === key);
  return index >= 0 ? index : stepBefore(units, units.length);
}

/** Tells if the window from `start` has more than two steps: a view at the newest row then drops the oldest rows. */
export function isLargeWindow(units: readonly Unit[], start: number): boolean {
  let weight = 0;
  for (let index = start; index < units.length; index += 1) weight += units[index]?.weight ?? 0;
  return weight > 2 * WINDOW_WEIGHT;
}
