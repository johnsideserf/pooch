// Threads and tasks (spike 12): their words, their order in lists, and
// which are unread. What may be done is for the Rust side to say.

import { dueWords } from './due';
import { plural, sameDay, timeOfDay } from './format';
import { plainText } from './markdown';
import type { Person, TaskChangeInfo, ThreadInfo } from './types';
import { NONE, type Unread } from './unread';

/** The longest title (pooch-core MAX_TITLE_CHARS). */
export const MAX_TITLE = 100;
const SUGGESTED = 60;

/** The board's columns, in order. */
export const STATUSES = [
  { status: 'open', name: 'Open' },
  { status: 'in progress', name: 'In progress' },
  { status: 'blocked', name: 'Blocked' },
  { status: 'done', name: 'Done' },
] as const;

export function statusName(status: string): string {
  return STATUSES.find((s) => s.status === status)?.name ?? status;
}

/** A title to start from: the message's first line, cut between words. */
export function suggestTitle(text: string): string {
  // What a spoiler hides stays hidden.
  const line = text
    .replace(/\|\|[^]+?\|\|/g, '…')
    .split('\n')
    .map((l) => plainText(l).replace(/\s+/g, ' ').trim())
    .find(Boolean);
  if (!line) return '';
  const all = [...line];
  if (all.length <= SUGGESTED) return line;
  const cut = all.slice(0, SUGGESTED).join('');
  const space = cut.lastIndexOf(' ');
  return `${(space >= SUGGESTED / 2 ? cut.slice(0, space) : cut).trimEnd()}…`;
}

/** "3 replies". */
export function replyWords(n: number): string {
  return n === 0 ? 'No replies yet' : plural(n, 'reply', 'replies');
}

/** When something was, short: "14:05" today, else "5 Jan". */
export function shortWhen(ts: number, now: number = Date.now()): string {
  if (sameDay(ts, now)) return timeOfDay(ts);
  const year = new Date(ts).getFullYear() === new Date(now).getFullYear() ? undefined : 'numeric';
  return new Date(ts).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year });
}

/** Unread if someone else wrote in it after you last looked. In a DM all of
 * it is for you. */
export function threadUnread(t: ThreadInfo, readUpTo: number | undefined, dm: boolean): Unread {
  if (readUpTo === undefined || (t.others_ts ?? 0) <= readUpTo) return NONE;
  return { count: 1, mentions: dm || (t.mention_ts ?? 0) > readUpTo ? 1 : 0, more: false };
}

const WEEK = 7 * 86_400_000;

/** Threads where something happened this week, then the others. */
export function byActivity(list: ThreadInfo[], now: number = Date.now()): { active: ThreadInfo[]; older: ThreadInfo[] } {
  const sorted = [...list].sort((a, b) => b.active_ts - a.active_ts || a.id.localeCompare(b.id));
  const fresh = (t: ThreadInfo) => t.waiting || now - t.active_ts < WEEK;
  return { active: sorted.filter(fresh), older: sorted.filter((t) => !fresh(t)) };
}

/** The order in a column: what is due first, then the longest there. Done
 * ones: the latest first. */
export function boardOrder(status: string, list: ThreadInfo[]): ThreadInfo[] {
  return list
    .filter((t) => t.task?.status === status)
    .sort((a, b) => {
      if (status === 'done') return (b.task?.changed_ts ?? 0) - (a.task?.changed_ts ?? 0) || a.id.localeCompare(b.id);
      const due = (t: ThreadInfo) => t.task?.due ?? '9999-99-99';
      return due(a).localeCompare(due(b)) || a.ts - b.ts || a.id.localeCompare(b.id);
    });
}

/** Done this week is still of interest; the rest is folded away. */
export function isOldDone(t: ThreadInfo, now: number = Date.now()): boolean {
  return t.task?.status === 'done' && !t.task.waiting && now - t.task.changed_ts >= WEEK;
}

/** What a change to a task did, a short line for each thing: "Ana started
 * this", "Due Friday". */
export function changeWords(c: TaskChangeInfo, name: (p: Person) => string, now: number = Date.now()): string[] {
  const by = c.by.name === 'you' ? 'You' : name(c.by);
  const out: string[] = [];
  if (c.first) out.push(`${by} made this a task`);
  if (c.status === 'in progress') out.push(`${by} started this`);
  else if (c.status === 'blocked') out.push(`${by} marked this as blocked`);
  else if (c.status === 'done') out.push(`${by} marked this as done`);
  else if (c.status === 'open' && !c.first) out.push(`${by} moved this back to open`);
  if (c.assigned) {
    const to = c.assigned.to;
    if (!to) out.push(`${by} assigned this to nobody`);
    else if (to.id === c.by.id) out.push(`${by} took this on`);
    else out.push(`${by} assigned this to ${name(to)}`);
  }
  if (c.due) out.push(c.due.day ? `${by} set this as due ${dueWords(c.due.day, now)}` : `${by} removed the due date`);
  return out;
}
