/**
 * Holds back events while a read of the core runs ("listen first, then read").
 *
 * An event can arrive while a read runs. The read result can be older or newer
 * than the event. Each event carries a full value (a member, a room, a message
 * by `seq`), so the order "read result first, then each held event in order"
 * always ends on the newest value. The gate keeps that order: while a read
 * runs, it holds each event. When the last read ends, it gives them back.
 */
export class EventGate<E> {
  private reads = 0;
  private held: E[] = [];

  /** Gives the event back at once when no read runs. Else holds it and returns `false`. */
  pass(event: E): boolean {
    if (this.reads === 0) {
      return true;
    }
    this.held.push(event);
    return false;
  }

  /** A read starts. */
  open(): void {
    this.reads += 1;
  }

  /** A read ends. Returns the held events, in order, when no other read runs. */
  close(): E[] {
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
