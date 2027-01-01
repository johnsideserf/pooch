// The message list's rows: consecutive messages
// from the same person within a few minutes share one header; a reply
// always starts a new group; a divider marks each new day, and a "New"
// line marks where unread messages start. Messages a moderator removed are
// one quiet line, however many there are in a row (spike 10).

import { dayLabel, sameDay } from './format';
import type { ViewMessage } from './outbox';

/** Messages this close together (and by the same person) are grouped. */
export const GROUP_MS = 7 * 60_000;

export type Row =
  | { kind: 'day'; key: string; label: string; ts: number }
  | { kind: 'new'; key: string }
  | { kind: 'msg'; key: string; m: ViewMessage; head: boolean }
  | { kind: 'removed'; key: string; m: ViewMessage; ts: number; count: number };

export interface RowOptions {
  /** Messages after this time (not yours) are new. */
  readUpTo?: number | null;
  /** "Now", for day labels. */
  now?: number;
}

/** Does `m` continue the group `prev` started? */
export function continues(prev: ViewMessage | undefined, m: ViewMessage): boolean {
  if (!prev) return false;
  if (prev.author.id !== m.author.id) return false;
  if (prev.removedBy) return false;
  if (m.replyTo) return false;
  if (m.flagged !== prev.flagged) return false;
  if (!sameDay(prev.ts, m.ts)) return false;
  return Math.abs(m.ts - prev.ts) <= GROUP_MS;
}

export function buildRows(messages: ViewMessage[], opts: RowOptions = {}): Row[] {
  const rows: Row[] = [];
  const now = opts.now ?? Date.now();
  let prev: ViewMessage | undefined;
  let newShown = false;
  for (const m of messages) {
    let breakGroup = false;
    if (!prev || !sameDay(prev.ts, m.ts)) {
      rows.push({ kind: 'day', key: `day-${m.key}`, label: dayLabel(m.ts, now), ts: m.ts });
      breakGroup = true;
    }
    if (
      !newShown &&
      opts.readUpTo !== undefined &&
      opts.readUpTo !== null &&
      !m.mine &&
      !m.removedBy &&
      (m.mark?.arrived ?? m.ts) > opts.readUpTo
    ) {
      rows.push({ kind: 'new', key: `new-${m.key}` });
      newShown = true;
      breakGroup = true;
    }
    if (m.removedBy) {
      const last = rows[rows.length - 1];
      if (last?.kind === 'removed' && last.m.author.id === m.author.id) {
        last.count += 1;
        last.ts = m.ts;
      } else {
        rows.push({ kind: 'removed', key: m.key, m, ts: m.ts, count: 1 });
      }
      prev = m;
      continue;
    }
    rows.push({ kind: 'msg', key: m.key, m, head: breakGroup || !continues(prev, m) });
    prev = m;
  }
  return rows;
}
