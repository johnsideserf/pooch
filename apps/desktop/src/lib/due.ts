// Due dates (spike 12): a day like "2027-01-05", without a time or a time
// zone. The Rust side sends those three numbers and they are shown as they
// are: "5 January" is 5 January for everybody. `Date` is only used to put
// them in the reader's language, at noon of their own calendar day, so no
// time zone or clock change can move it to the day before or after.

import type { TaskInfo } from './types';

/** The day's noon here, for formatting only. Null if it isn't a date. */
export function dateOf(day: string): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]), 12);
  return d.getMonth() === Number(m[2]) - 1 && d.getDate() === Number(m[3]) ? d : null;
}

/** Today on the reader's own calendar, in the same form. */
export function today(now: number = Date.now()): string {
  const d = new Date(now);
  const two = (n: number) => String(n).padStart(2, '0');
  return `${String(d.getFullYear()).padStart(4, '0')}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}

/** How many days from today: 0 today, -1 yesterday. */
function away(d: Date, now: number): number {
  const n = new Date(now);
  // Whole days between the two dates, whatever the clocks did meanwhile.
  return Math.round((Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) - Date.UTC(n.getFullYear(), n.getMonth(), n.getDate())) / 86_400_000);
}

/** "today", "tomorrow", "Friday" within a week, else "5 Jan" (with the year
 * when it isn't this one), in the reader's language and order. */
export function dueWords(day: string, now: number = Date.now()): string {
  const d = dateOf(day);
  if (!d) return day;
  const n = away(d, now);
  if (n === 0) return 'today';
  if (n === 1) return 'tomorrow';
  if (n === -1) return 'yesterday';
  if (n > 1 && n < 7) return d.toLocaleDateString(undefined, { weekday: 'long' });
  const year = d.getFullYear() === new Date(now).getFullYear() ? undefined : 'numeric';
  return d.toLocaleDateString(undefined, { day: 'numeric', month: 'short', year });
}

/** The whole date, for a tooltip. */
export function fullDay(day: string): string {
  const d = dateOf(day);
  return d ? d.toLocaleDateString(undefined, { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' }) : day;
}

/** Its day is over where the reader is, and it isn't done. */
export function overdue(t: Pick<TaskInfo, 'status' | 'due'>, now: number = Date.now()): boolean {
  return !!t.due && t.status !== 'done' && !!dateOf(t.due) && t.due < today(now);
}
