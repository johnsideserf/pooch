// Notifications (spike 13): the words in one, how long a mute lasts, and
// how many there may be. What is worth one is for notices.svelte.ts.
//
// The system shows a notification outside Pooch and may keep it, also
// after its message is deleted. So unless you ask for more it says who and
// where, never what: no text, no thread or task titles (those are often a
// message's first words), nothing of what an agent asks.

import { plural, timeOfDay } from './format';
import { plainText } from './markdown';
import type { NoticeLevel, NotifyPrefs, Person, Place, ShowInNotices } from './types';

export const HOUR = 3_600_000;

export const LEVELS: { level: NoticeLevel; name: string }[] = [
  { level: 'all', name: 'Everything' },
  { level: 'mentions', name: 'Mentions only' },
  { level: 'nothing', name: 'Nothing' },
];

/** How long to be quiet: hours, or 0 for until you turn it back on. */
export const DURATIONS = [1, 8, 0] as const;
export type Hours = (typeof DURATIONS)[number];

/** When being quiet for this long ends (0: when you say so). */
export function until(hours: Hours, now: number): number {
  return hours === 0 ? 0 : now + hours * HOUR;
}

/** Is it still quiet? An end further off than the longest choice means the
 * clock was set back: that must not keep you quiet for a year. */
export function stillQuiet(end: number | undefined, now: number): boolean {
  if (end === undefined) return false;
  return end === 0 || (end > now && end - now <= 8 * HOUR);
}

/** "until 14:05", or for do not disturb without an end "until you turn it
 * off". */
export function untilWords(end: number): string {
  return end === 0 ? 'until you turn it off' : `until ${timeOfDay(end)}`;
}

/** `prefs` without what is over; null if nothing was. */
export function withoutOver(p: NotifyPrefs, now: number): NotifyPrefs | null {
  let over = false;
  const muted: Record<string, Record<string, number>> = {};
  for (const [cid, places] of Object.entries(p.muted ?? {})) {
    const left = Object.entries(places).filter(([, end]) => stillQuiet(end, now));
    if (left.length < Object.keys(places).length) over = true;
    if (left.length) muted[cid] = Object.fromEntries(left);
  }
  const out: NotifyPrefs = { ...p, muted };
  if (p.dnd !== undefined && !stillQuiet(p.dnd, now)) {
    over = true;
    delete out.dnd;
  }
  return over ? out : null;
}

/** When the next timed choice ends, if one does. */
export function nextEnd(p: NotifyPrefs, now: number): number | null {
  const ends = [p.dnd, ...Object.values(p.muted ?? {}).flatMap((m) => Object.values(m))];
  const ahead = ends.filter((e): e is number => !!e && e > now);
  return ahead.length ? Math.min(...ahead) : null;
}

// ---- Words ----

export type What = 'dm' | 'mention' | 'reply' | 'message' | 'task' | 'approval' | 'review' | 'device';

/** One thing worth a notification. */
export interface Notice {
  what: What;
  community: string;
  /** The channel, DM or thread; for a review, the community. */
  channel: string;
  /** The message, or the request. */
  id: string | null;
  /** Who did it; nobody for a review. */
  by: Person | null;
  /** It mentions you (a DM may, too). */
  named: boolean;
  /** Who shares one limit: a person and their agents. */
  from: string;
  /** What someone wrote, for those who want it shown. */
  text: string;
  /** It came while this device was catching up. */
  away?: boolean;
}

/** The names to put in: worked out when it is shown, not before. */
export interface Names {
  who: string;
  /** "#general", or null for a DM. */
  channel: string | null;
  thread: boolean;
  community: string;
  /** What a mention in the text is shown as. */
  mention?: (token: string) => string | null;
}

/** What someone wrote, in a line: what a spoiler hides stays hidden, no
 * formatting marks, and "(link)" for a link. (Rust takes out what is left
 * of characters that hide or turn text, whatever comes from here.) */
export function noticeText(text: string, name?: (token: string) => string | null): string {
  const plain = text
    // Keep line breaks (marks end there) and the joiners emoji are made with.
    .replace(/(?![\n\u200C\u200D])[\p{Cc}\p{Cf}]/gu, (c) => (c === '\t' ? ' ' : ''))
    .replace(/\|\|[^]+?\|\|/g, '▒▒▒');
  return plainText(plain, { link: '(link)', name });
}

function doing(what: What, n: Names): string {
  const at = n.channel === null ? n.community : `${n.channel}, ${n.community}`;
  const inside = `${n.thread ? 'a thread in ' : ''}${n.channel === null && n.thread ? 'your conversation, ' : ''}${at}`;
  switch (what) {
    case 'dm':
      return n.thread ? `New reply in ${inside}` : `New direct message in ${n.community}`;
    case 'mention':
      return `Mentioned you in ${inside}`;
    case 'reply':
      return `New reply in ${inside}`;
    case 'message':
      return `New message in ${inside}`;
    case 'task':
      return `Gave you a task in ${at}`;
    case 'approval':
      return `Needs your answer in ${at}`;
    case 'review':
      return 'Needs your decision';
    case 'device':
      // (Has words of its own: deviceNotice in devices.ts.)
      return 'Your devices changed';
  }
}

/** One notification about one thing. The title is only ever a name, and
 * what someone wrote comes after the real place, so it can't pass for
 * either. */
export function oneNotice(n: Notice, names: Names, show: ShowInNotices): { title: string; body: string } {
  if (show === 'little') return { title: 'New message in Pooch', body: '' };
  const line = doing(n.what, names);
  const text = show === 'text' ? noticeText(n.text, names.mention) : '';
  return { title: n.what === 'review' ? names.community : names.who, body: text ? `${line}: ${text}` : line };
}

/** One notification about several things: how many and where, never what. */
export function groupNotice(list: Notice[], names: (n: Notice) => Names, show: ShowInNotices): { title: string; body: string } {
  if (show === 'little') return { title: 'New messages in Pooch', body: '' };
  const talk = list.every((n) => ['dm', 'mention', 'reply', 'message'].includes(n.what));
  const away = list.every((n) => n.away);
  const count = talk ? plural(list.length, 'new message', 'new messages') : `${plural(list.length, 'new thing', 'new things')} for you`;
  const title = away ? `${count} while you were away` : count;
  const all = list.map(names);
  const communities = [...new Set(list.map((n) => n.community))];
  const places = new Set(all.map((n) => `${n.community}/${n.channel ?? `@${n.who}`}`));
  if (communities.length > 1) return { title, body: `In ${plural(communities.length, 'community', 'communities')}` };
  const [first] = all;
  if (places.size > 1 || list.some((n) => n.what === 'review')) return { title, body: `In ${first.community}` };
  if (first.channel !== null) return { title, body: `In ${first.channel}, ${first.community}` };
  return { title, body: `From ${first.who} in ${first.community}` };
}

/** Where a click on it leads. For several things in one place, the first
 * of them; for several places, no further than what they share. */
export function leadsTo(list: Notice[]): Place {
  const [first] = list;
  const same = (k: 'community' | 'channel') => list.every((n) => n[k] === first[k]);
  if (!same('community')) return { community: null, channel: null, message: null };
  if (!same('channel') || first.what === 'review') return { community: first.community, channel: null, message: null };
  const message = first.what === 'task' || first.what === 'approval' ? null : first.id;
  return { community: first.community, channel: first.channel, message };
}

// ---- Not too many ----

/** The shortest wait before another one from the same person or place. */
export const GAP = 30_000;
/** The longest: it doubles while they keep coming. */
export const MAX_GAP = 5 * 60_000;
/** This many a minute from everyone together; then those wait too. */
export const A_MINUTE = 4;
/** Communities that catch up around the same time share one. */
export const SETTLE = 3_000;

interface Gate {
  last: number;
  step: number;
  next: number;
}

const shut = (g: Gate | undefined, now: number) => !!g && g.next > now && g.next - now <= MAX_GAP;

function after(g: Gate | undefined, now: number): Gate {
  const again = !!g?.step && now - g.last <= 2 * g.step;
  const step = again ? Math.min(2 * g.step, MAX_GAP) : GAP;
  return { last: now, step, next: now + step };
}

/**
 * Lets the first notification through at once and gathers what follows:
 * the next one about the same place, or from the same person (their agents
 * count as them), comes after 30 seconds and says how many there were;
 * then after 1, 2, 4 and at most 5 minutes while it goes on. However many
 * people do it, everything together is held back after 4 in a minute.
 */
export class Flood {
  private waiting: Notice[] = [];
  private gates = new Map<string, Gate>();
  private all: Gate | undefined;
  private recent: number[] = [];
  private timer: ReturnType<typeof setTimeout> | null = null;

  /** `place` names what counts as one place; `show` shows one notification
   * about these, and says whether it did. */
  constructor(
    private place: (n: Notice) => string,
    private show: (list: Notice[]) => boolean,
  ) {}

  add(list: Notice[]) {
    if (!list.length) return;
    const now = Date.now();
    if (list.some((n) => n.away)) {
      const g = this.gates.get('away');
      if (!shut(g, now)) this.gates.set('away', { last: g?.last ?? 0, step: g?.step ?? 0, next: now + SETTLE });
    }
    this.waiting = this.waiting.concat(list);
    this.run();
  }

  /** Forgets those waiting that this is true for. */
  drop(which: (n: Notice) => boolean) {
    this.waiting = this.waiting.filter((n) => !which(n));
  }

  /** You're looking: nothing has to be told any more. */
  clear() {
    this.waiting = [];
    this.stop();
  }

  stop() {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }

  private keys(n: Notice): string[] {
    return n.away ? ['away'] : [`at ${this.place(n)}`, `by ${n.from}`];
  }

  private run() {
    this.stop();
    const now = Date.now();
    const free = (n: Notice) => this.keys(n).every((k) => !shut(this.gates.get(k), now));
    const held = shut(this.all, now);
    const ready = held ? [] : this.waiting.filter(free);
    if (ready.length) {
      this.waiting = this.waiting.filter((n) => !free(n));
      if (this.show(ready)) this.shown(ready, now);
    }
    if (!this.waiting.length) return;
    const opens = (g: Gate | undefined) => (shut(g, now) ? (g?.next ?? 0) : 0);
    const first = this.waiting.reduce((at, n) => Math.min(at, Math.max(...this.keys(n).map((k) => opens(this.gates.get(k))))), Infinity);
    this.timer = setTimeout(() => this.run(), Math.max(1, first - now, opens(this.all) - now));
  }

  private shown(list: Notice[], now: number) {
    for (const [k, g] of this.gates) if (now - g.last > 2 * MAX_GAP && !shut(g, now)) this.gates.delete(k);
    for (const k of new Set(list.flatMap((n) => this.keys(n)))) this.gates.set(k, after(this.gates.get(k), now));
    this.recent = [...this.recent.filter((t) => now - t < 60_000 && t <= now), now];
    const busy = !!this.all && now - this.all.last <= 2 * this.all.step;
    if (this.recent.length >= A_MINUTE || busy) this.all = after(this.all, now);
  }
}
