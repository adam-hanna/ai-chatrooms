/**
 * Holds back events while a read of the core runs ("listen first, then read").
 *
 * An event can arrive while a read runs. The read result can be older or newer
 * than the event. Each event carries a full value (a member, a room, a message
 * by `seq`), so the order "read result first, then each held event in order"
 * always ends on the newest value. The gate keeps that order: while a read
 * runs, it holds each event. When the last read ends, it gives them back.
 *
 * Two reads of one part can overlap (for example a re-read of messages and a
 * second room snapshot). An event that arrived before a snapshot read was sent
 * is older than that snapshot: the snapshot already holds its change. When the
 * snapshot is applied, `drop` removes such held events, so that they cannot go
 * back to an old value after the newer snapshot. Each event gets a number in
 * the order of arrival, and `mark` gives the number of the next event.
 */
export class EventGate<E> {
  private reads = 0;
  private count = 0;
  private held: { index: number; event: E }[] = [];

  /** Gives the event back at once when no read runs. Else holds it and returns `false`. */
  pass(event: E): boolean {
    const index = this.count;
    this.count += 1;
    if (this.reads === 0) {
      return true;
    }
    this.held.push({ index, event });
    return false;
  }

  /** A read starts. */
  open(): void {
    this.reads += 1;
  }

  /** The number of the next event. Take it just before a read is sent. */
  mark(): number {
    return this.count;
  }

  /** Removes the held events that arrived before `mark` and that `covered` accepts. */
  drop(mark: number, covered: (event: E) => boolean): void {
    this.held = this.held.filter((item) => item.index >= mark || !covered(item.event));
  }

  /** A read ends. Returns the held events, in order, when no other read runs. */
  close(): E[] {
    return this.closeWithIndex().map((item) => item.event);
  }

  /** As `close`, with the number of each event. */
  closeWithIndex(): { index: number; event: E }[] {
    this.reads = Math.max(0, this.reads - 1);
    if (this.reads > 0) {
      return [];
    }
    const held = this.held;
    this.held = [];
    return held;
  }

  get reading(): boolean {
    return this.reads > 0;
  }
}
