// Times, days and counts in plain words, in the user's own locale.

const DAY_MS = 86_400_000;

/** Local midnight of the day `ts` falls on. */
export function dayStart(ts: number): number {
  const d = new Date(ts);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** True if two times fall on the same local day. */
export function sameDay(a: number, b: number): boolean {
  return dayStart(a) === dayStart(b);
}

/** "14:05" (or the locale's form). */
export function timeOfDay(ts: number): string {
  return new Date(ts).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
}

/** The day divider's words: "Today", "Yesterday", or a full date. */
export function dayLabel(ts: number, now: number = Date.now()): string {
  const diff = Math.round((dayStart(now) - dayStart(ts)) / DAY_MS);
  if (diff === 0) return 'Today';
  if (diff === 1) return 'Yesterday';
  return new Date(ts).toLocaleDateString(undefined, {
    weekday: 'long',
    year: 'numeric',
    month: 'long',
    day: 'numeric',
  });
}

/** What a message header shows: "Today at 14:05", "Yesterday at …", or a date. */
export function stamp(ts: number, now: number = Date.now()): string {
  const diff = Math.round((dayStart(now) - dayStart(ts)) / DAY_MS);
  if (diff === 0) return `Today at ${timeOfDay(ts)}`;
  if (diff === 1) return `Yesterday at ${timeOfDay(ts)}`;
  return `${new Date(ts).toLocaleDateString()} ${timeOfDay(ts)}`;
}

/** The full time, for a tooltip. */
export function fullTime(ts: number): string {
  return new Date(ts).toLocaleString(undefined, {
    weekday: 'long',
    year: 'numeric',
    month: 'long',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

/** A deadline, short: "9:43 PM", with the day when it isn't today: "Tue,
 * Dec 22, 9:43 PM" (or the locale's form). */
export function shortTime(ts: number, now: number = Date.now()): string {
  const time = { hour: 'numeric', minute: '2-digit' } as const;
  if (sameDay(ts, now)) return new Date(ts).toLocaleTimeString(undefined, time);
  return new Date(ts).toLocaleString(undefined, { weekday: 'short', month: 'short', day: 'numeric', ...time });
}

/** "1 person", "3 people". */
export function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** An invite's limits in plain words. */
export function inviteLimits(days: number, uses: number | null): string {
  const time = days === 1 ? 'for 1 day' : `for ${days} days`;
  const who = uses === null ? 'any number of people' : uses === 1 ? '1 person' : `${uses} people`;
  return `Works ${time}, for ${who}.`;
}

/** A badge count: 1–99, then "99+". */
export function badge(n: number): string {
  return n > 99 ? '99+' : String(n);
}
