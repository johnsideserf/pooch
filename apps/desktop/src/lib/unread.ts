// Unread counts. The core keeps no read state, so the app does, on this
// computer: for each channel, the time of the last message you've seen.
// A channel seen for the first time counts as read up to its newest
// message (joining doesn't make the whole history "unread").

import { cameAt } from './outbox';
import type { MessageItem } from './types';

export interface Unread {
  /** Messages from others after your last read one. */
  count: number;
  /** Of those, how many ask for you: mentions, or any DM message. */
  mentions: number;
  /** There may be more than counted (older pages weren't loaded). */
  more: boolean;
}

export const NONE: Unread = { count: 0, mentions: 0, more: false };

/** The newest message time in a list (0 if empty). */
export function newestTs(messages: Pick<MessageItem, 'ts' | 'private'>[]): number {
  let t = 0;
  for (const m of messages) t = Math.max(t, cameAt(m));
  return t;
}

export function unreadOf(
  messages: MessageItem[],
  readUpTo: number | undefined,
  opts: { dm: boolean; moreBefore: boolean },
): Unread {
  if (readUpTo === undefined) return NONE;
  let count = 0;
  let mentions = 0;
  for (const m of messages) {
    // A pending one may still turn out not to count (spike 8).
    if (m.mine || m.deleted || m.pending || cameAt(m) <= readUpTo) continue;
    count++;
    if (opts.dm || m.mentions_you) mentions++;
  }
  const oldest = messages[0];
  const more = count > 0 && opts.moreBefore && !!oldest && cameAt(oldest) > readUpTo;
  return { count, mentions, more };
}

/** Adds up a community's (or everything's) unread counts. */
export function total(us: Unread[]): Unread {
  return us.reduce(
    (a, u) => ({ count: a.count + u.count, mentions: a.mentions + u.mentions, more: a.more || u.more }),
    NONE,
  );
}

/** The window title: "(3) Pooch" for mentions, "• Pooch" for other unread. */
export function windowTitle(all: Unread, place?: string): string {
  const base = place ? `Pooch | ${place}` : 'Pooch';
  if (all.mentions > 0) return `(${all.mentions > 99 ? '99+' : all.mentions}) ${base}`;
  if (all.count > 0) return `• ${base}`;
  return base;
}
