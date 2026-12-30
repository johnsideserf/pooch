// What is worth a notification, and what you muted (spike 13). The words
// and the limits are in notify.ts; Rust shows them (`notify`).
//
// What you mute is nobody else's business: it is kept in this app's own
// settings (`prefs.notify`) and there is no call that sends it anywhere.

import { menuAt, type MenuAt } from '../components/ActionMenu.svelte';
import { messageLine } from './files';
import { api } from './api';
import { serious } from './checks';
import { deviceNotice } from './devices';
import { Flood, groupNotice, leadsTo, nextEnd, oneNotice, stillQuiet, until, withoutOver, type Hours, type Names, type Notice } from './notify';
import type { AppState } from './state.svelte';
import type { ApprovalInfo, NoticeLevel, MessageItem, NotifyPrefs, Person, ShowInNotices, TaskChangeInfo } from './types';

/** Is the window in front? (Notifications only go out when it isn't.) */
export function windowFocused(): boolean {
  return typeof document === 'undefined' || (document.hasFocus() && document.visibilityState !== 'hidden');
}

/** Messages that aren't confirmed yet, or whose thread isn't known yet:
 * at most this many are remembered. */
const MOST = 500;
/** The longest a timer can wait (ms). */
const LONGEST = 2 ** 31 - 1;

/** What an event was about, before it is decided whether it notifies. */
type Seen =
  | { what: 'message'; m: MessageItem }
  | { what: 'task'; by: Person; id: string }
  | { what: 'approval'; a: ApprovalInfo }
  | { what: 'review'; text: string };

/** Something that happened in a channel or thread (a review: in the
 * community, whose ID stands for both). */
interface Arrival {
  cid: string;
  chid: string;
  seen: Seen;
}

export class Notices {
  /** Moves when a timed choice ends, so what shows it is worked out again. */
  private turn = $state(0);
  /** The menu that is open: for a place, or for do not disturb (no ID). */
  menu = $state<{ cid: string; id: string | null; at: MenuAt } | null>(null);
  private timer: ReturnType<typeof setTimeout> | null = null;
  /** Pending messages (spike 8), by ID. */
  private unconfirmed = new Map<string, Arrival>();
  /** Things in a thread that wasn't told about yet. */
  private unplaced: Arrival[] = [];
  /** What came while a community was catching up. */
  private missed = new Map<string, Arrival[]>();
  private flood: Flood;
  /** Changes to your devices wait apart from the rest (spike 16): many
   * messages can't hold them back, nor they the messages. */
  private devicesFlood: Flood;

  constructor(private app: AppState) {
    this.flood = new Flood(
      (n) => `${n.community}/${this.app.home(n.community, n.channel)?.id ?? n.channel}`,
      (list) => this.show(list),
    );
    this.devicesFlood = new Flood(
      () => 'devices',
      (list) => this.showDevices(list),
    );
  }

  // ---- What you chose ----

  /** Opens the menu for a place (or, without `id`, do not disturb) where
   * someone right-clicked, or by the button they pressed; there, pressing
   * again closes it. */
  open(e: MouseEvent, cid: string, id: string | null, button = false) {
    if (button && this.isOpen(cid, id)) {
      this.menu = null;
      return;
    }
    // Someone who left keeps no choices here (spike 13).
    if (id !== null && this.app.out(cid)) return;
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const at = button ? { x: r.right, y: r.bottom, button: r } : menuAt(e);
    if (!at) return;
    e.preventDefault();
    this.menu = { cid, id, at };
  }

  isOpen(cid: string, id: string | null): boolean {
    return !!this.menu?.at.button && this.menu.cid === cid && this.menu.id === id;
  }

  close() {
    this.menu = null;
  }

  get prefs(): NotifyPrefs {
    return this.app.prefs.notify ?? {};
  }

  private change(f: (p: NotifyPrefs) => void) {
    const p = JSON.parse(JSON.stringify(this.prefs)) as NotifyPrefs;
    f(p);
    for (const k of ['levels', 'muted'] as const) {
      const of = p[k] ?? {};
      for (const cid of Object.keys(of)) if (!Object.keys(of[cid]).length) delete of[cid];
      if (!Object.keys(of).length) delete p[k];
    }
    this.app.prefs.notify = p;
    this.app.savePrefs();
    this.arm();
  }

  /** Forgets what is over, and waits for the next that will be. */
  arm() {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    const now = Date.now();
    const left = withoutOver(this.prefs, now);
    this.turn += 1;
    if (left) {
      this.change((p) => {
        p.muted = left.muted;
        if (left.dnd === undefined) delete p.dnd;
      });
      return;
    }
    const next = nextEnd(this.prefs, now);
    if (next !== null) this.timer = setTimeout(() => this.arm(), Math.min(next - now, LONGEST));
  }

  stop() {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.flood.clear();
    this.devicesFlood.clear();
  }

  get showing(): ShowInNotices {
    return this.prefs.show ?? 'who';
  }

  setShowing(show: ShowInNotices) {
    this.change((p) => {
      if (show === 'who') delete p.show;
      else p.show = show;
    });
  }

  /** When do not disturb ends (0: when you say so); null if it's off. */
  get dnd(): number | null {
    void this.turn;
    const end = this.prefs.dnd;
    return end !== undefined && stillQuiet(end, Date.now()) ? end : null;
  }

  setDnd(hours: Hours | null) {
    this.change((p) => {
      if (hours === null) delete p.dnd;
      else p.dnd = until(hours, Date.now());
    });
  }

  /** What a place goes by when you didn't choose for it: a thread like its
   * channel (all of it if you're in it), a DM all of it, and a channel
   * like its community. `id` is the community's own for all of it. */
  private usual(cid: string, id: string): NoticeLevel {
    if (id === cid) return 'mentions';
    const c = this.app.communities[cid];
    const t = c?.threads[id];
    if (t) {
      const home = this.level(cid, t.channel);
      return home === 'mentions' && t.joined ? 'all' : home;
    }
    const whole = this.level(cid, cid);
    const dm = c?.channels.find((x) => x.id === id)?.kind === 'dm';
    return dm && whole === 'mentions' ? 'all' : whole;
  }

  level(cid: string, id: string): NoticeLevel {
    return this.prefs.levels?.[cid]?.[id] ?? this.usual(cid, id);
  }

  setLevel(cid: string, id: string, level: NoticeLevel) {
    this.change((p) => {
      const mine = ((p.levels ??= {})[cid] ??= {});
      if (level === this.usual(cid, id)) delete mine[id];
      else mine[id] = level;
    });
  }

  /** Is it muted, by itself or with the channel or community it is in?
   * Which of them, and until when. */
  muted(cid: string, id: string): { by: string; until: number } | null {
    void this.turn;
    const now = Date.now();
    const mine = this.prefs.muted?.[cid];
    if (!mine) return null;
    for (const by of [cid, this.app.communities[cid]?.threads[id]?.channel, id]) {
      if (by !== undefined && mine[by] !== undefined && stillQuiet(mine[by], now)) return { by, until: mine[by] };
    }
    return null;
  }

  mute(cid: string, id: string, hours: Hours) {
    this.change((p) => (((p.muted ??= {})[cid] ??= {})[id] = until(hours, Date.now())));
  }

  unmute(cid: string, id: string) {
    this.change((p) => {
      delete p.muted?.[cid]?.[id];
    });
  }

  /** Muted, or set to "Nothing": it looks quieter and isn't counted. */
  quiet(cid: string, id: string): boolean {
    return !!this.muted(cid, id) || this.level(cid, id) === 'nothing';
  }

  /** You looked at "For you" (where you left, nothing is kept). */
  looked(cid: string) {
    if (this.app.out(cid)) return;
    this.change((p) => ((p.seen ??= {})[cid] = Date.now()));
  }

  /** Forgets what you chose for a channel or thread that is gone, or for a
   * whole community you left (without `id`). */
  forget(cid: string, id?: string) {
    this.unplaced = this.unplaced.filter((a) => a.cid !== cid || (id !== undefined && a.chid !== id));
    this.flood.drop((n) => n.community === cid && (id === undefined || n.channel === id));
    if (id === undefined) this.missed.delete(cid);
    const p = this.prefs;
    const has = (of?: Record<string, Record<string, unknown>>) => (id === undefined ? of?.[cid] : of?.[cid]?.[id]) !== undefined;
    if (!has(p.levels) && !has(p.muted) && (id !== undefined || p.seen?.[cid] === undefined)) return;
    this.change((now) => {
      if (id === undefined) delete now.seen?.[cid];
      for (const of of [now.levels, now.muted]) {
        if (id === undefined) delete of?.[cid];
        else delete of?.[cid]?.[id];
      }
    });
  }

  /** Forgets communities that aren't on this computer any more. */
  keepOnly(cids: string[]) {
    const known = new Set([this.prefs.levels, this.prefs.muted, this.prefs.seen].flatMap((of) => Object.keys(of ?? {})));
    for (const cid of known) if (!cids.includes(cid)) this.forget(cid);
  }

  /** A thread that was sent has its own ID now. */
  rename(cid: string, was: string, id: string) {
    const p = this.prefs;
    if (p.levels?.[cid]?.[was] === undefined && p.muted?.[cid]?.[was] === undefined) return;
    this.change((now) => {
      for (const of of [now.levels?.[cid], now.muted?.[cid]] as (Record<string, unknown> | undefined)[]) {
        if (!of || of[was] === undefined) continue;
        of[id] ??= of[was];
        delete of[was];
      }
    });
  }

  // ---- What happens ----

  /** Someone wrote something. */
  message(cid: string, chid: string, m: MessageItem) {
    if (m.mine || m.deleted) return;
    // Not confirmed yet: it may still turn out not to count. It notifies
    // once it does.
    if (m.pending) {
      this.unconfirmed.set(m.id, { cid, chid, seen: { what: 'message', m } });
      if (this.unconfirmed.size > MOST) this.unconfirmed.delete([...this.unconfirmed.keys()][0]);
      return;
    }
    this.arrived({ cid, chid, seen: { what: 'message', m } });
  }

  /** A message changed: it was edited or deleted, or it is settled. */
  changed(cid: string, chid: string, m: MessageItem) {
    const waited = this.unconfirmed.get(m.id);
    if (waited && !m.pending) {
      this.unconfirmed.delete(m.id);
      this.message(cid, chid, m);
      return;
    }
    const about = (a: Arrival) => a.seen.what === 'message' && a.seen.m.id === m.id;
    const again = (list: Arrival[]) =>
      list.filter((a) => !about(a) || !m.deleted).map((a) => (about(a) ? { ...a, seen: { what: 'message' as const, m } } : a));
    this.unplaced = again(this.unplaced);
    const missed = this.missed.get(cid);
    if (missed) this.missed.set(cid, again(missed));
    // What waits to be shown is shown as it was first written, or not.
    this.flood.drop((n) => n.id === m.id && (m.deleted || m.edited));
  }

  /** A task was changed. Only being given one by someone else notifies. */
  task(cid: string, thread: string, x: TaskChangeInfo) {
    if (!x.assigned) return;
    // Whoever had it before: that isn't news any more.
    this.unplaced = this.unplaced.filter((a) => a.chid !== thread || a.seen.what !== 'task');
    const missed = this.missed.get(cid);
    if (missed) this.missed.set(cid, missed.filter((a) => a.chid !== thread || a.seen.what !== 'task'));
    this.flood.drop((n) => n.what === 'task' && n.channel === thread);
    const me = this.app.communities[cid]?.me.person.id;
    if (x.assigned.to?.id !== me || x.by.id === me) return;
    this.arrived({ cid, chid: thread, seen: { what: 'task', by: x.by, id: x.id } });
  }

  /** An agent asks something you can answer. */
  approval(cid: string, chid: string, a: ApprovalInfo) {
    this.arrived({ cid, chid, seen: { what: 'approval', a } });
  }

  /** It was answered, or it's too late. */
  answered(cid: string, id: string) {
    const other = (x: Arrival) => x.seen.what !== 'approval' || x.seen.a.id !== id;
    this.unplaced = this.unplaced.filter(other);
    const missed = this.missed.get(cid);
    if (missed) this.missed.set(cid, missed.filter(other));
    this.flood.drop((n) => n.id === id);
  }

  /** People removed or banned each other, and you decide. */
  review(cid: string, text: string) {
    this.arrived({ cid, chid: cid, seen: { what: 'review', text } });
  }

  /** These still need deciding; the others don't any more. */
  undecided(cid: string, left: string[]) {
    const missed = this.missed.get(cid);
    if (missed) this.missed.set(cid, missed.filter((a) => a.seen.what !== 'review' || left.includes(a.seen.text)));
    this.flood.drop((n) => n.community === cid && n.what === 'review' && !left.includes(n.text));
  }

  /** A thread is known now: what happened in it can be placed. */
  placed(cid: string, chid: string) {
    const now = this.unplaced.filter((a) => a.cid === cid && a.chid === chid);
    if (!now.length) return;
    this.unplaced = this.unplaced.filter((a) => !now.includes(a));
    for (const a of now) this.arrived(a);
  }

  /** Everything that was missed is here: one notification for all of it. */
  caughtUp(cid: string) {
    const list = this.missed.get(cid) ?? [];
    this.missed.delete(cid);
    if (windowFocused()) return;
    const worth = list.map((a) => this.notice(a)).filter((n): n is Notice => !!n && this.wanted(n));
    this.flood.add(worth.map((n) => ({ ...n, away: true })));
  }

  /** A device was added to your account or removed from it (spike 16).
   *
   * This gets through mutes, "Nothing" and do not disturb, on purpose: they
   * are about conversations, this is about who can read them as you, and
   * waiting costs something, because whoever holds one of your devices can
   * remove the others. It is rare, and only somebody with one of your
   * devices can cause it. What it says still follows the setting, and all
   * that happens within a few seconds, and then within half a minute and
   * more, is one notification. */
  devices(cid: string) {
    if (windowFocused()) return;
    const about = { community: cid, channel: cid, id: null, by: null };
    this.devicesFlood.add([{ ...about, what: 'device', named: false, from: 'devices', text: '', away: true }]);
  }

  /** Says how things are now, not how they were when it was held back. */
  private showDevices(all: Notice[]): boolean {
    if (windowFocused()) return false;
    const list = [...new Set(all.map((n) => n.community))].flatMap((cid) => {
      const news = this.app.deviceNews(cid);
      return news ? [{ cid, community: this.app.communities[cid].info.name, news }] : [];
    });
    if (!list.length) return false;
    const { title, body } = deviceNotice(list, this.showing);
    const community = list.length === 1 ? list[0].cid : null;
    void api.notify(title, body, { community, channel: null, message: null }).catch(() => undefined);
    return true;
  }

  /** You're looking at the window. */
  looking() {
    this.flood.clear();
    // The notice in the window stays until it is answered.
    this.devicesFlood.clear();
    this.missed.clear();
    this.unplaced = [];
    // A timer doesn't run while the computer sleeps.
    this.arm();
  }

  private arrived(a: Arrival) {
    const c = this.app.communities[a.cid];
    if (!c || c.ended || windowFocused()) return;
    if (c.catchingUp) {
      const missed = this.missed.get(a.cid);
      if (missed) missed.push(a);
      else this.missed.set(a.cid, [a]);
      return;
    }
    if (a.seen.what !== 'review' && !this.app.home(a.cid, a.chid)) {
      this.unplaced = [...this.unplaced, a].slice(-MOST);
      return;
    }
    const n = this.notice(a);
    if (n && this.wanted(n)) this.flood.add([n]);
  }

  /** What it would say. */
  private notice({ cid, chid, seen }: Arrival): Notice | null {
    const c = this.app.communities[cid];
    if (!c) return null;
    if (seen.what === 'review') {
      return { what: 'review', community: cid, channel: cid, id: null, by: null, named: false, from: `${cid}/review`, text: seen.text };
    }
    if (!this.app.home(cid, chid)) return null;
    const about = { community: cid, channel: chid };
    if (seen.what === 'approval') {
      const { id, agent, summary } = seen.a;
      return { ...about, what: 'approval', id, by: agent, named: false, from: this.sharing(cid, agent), text: summary };
    }
    if (seen.what === 'task') {
      const { id, by } = seen;
      return { ...about, what: 'task', id, by, named: false, from: this.sharing(cid, by), text: c.threads[chid]?.title ?? '' };
    }
    const m = seen.m;
    const dm = this.app.home(cid, chid)?.kind === 'dm';
    const what = dm ? 'dm' : m.mentions_you ? 'mention' : c.threads[chid] ? 'reply' : 'message';
    return { ...about, what, id: m.id, by: m.author, named: m.mentions_you, from: this.sharing(cid, m.author), text: messageLine(m) };
  }

  /** Agents share the limit of whoever runs them. */
  private sharing(cid: string, p: Person): string {
    const m = this.app.communities[cid]?.members.find((x) => x.person.id === p.id);
    return `${cid}/${m?.agent_owner?.id ?? p.id}`;
  }

  /** Did you ask for this kind of thing, here, now? */
  private wanted(n: Notice): boolean {
    const c = this.app.communities[n.community];
    if (!c || c.ended || this.dnd !== null || this.muted(n.community, n.channel)) return false;
    const by = n.by && c.members.find((m) => m.person.id === n.by?.id);
    if (by && (by.role === 'removed' || by.banned)) return false;
    switch (this.level(n.community, n.channel)) {
      case 'nothing':
        return false;
      case 'all':
        return true;
      case 'mentions':
        return n.named || ['mention', 'task', 'approval', 'review'].includes(n.what);
    }
  }

  /** Whose name goes on it. The system may keep what it shows, so it says
   * that a name is a lookalike, but not whom you checked (spike 14). First,
   * because a long name is cut off at the end. */
  private who(n: Notice): string {
    if (!n.by) return '';
    const name = this.app.nameOf(n.community, n.by);
    const w = this.app.who(n.community, n.by);
    if (!serious(w.caution)) return name;
    return `Careful, ${w.caution?.kind === 'differs' ? 'check who this is' : w.caution?.kind === 'misleading' ? 'misleading name' : 'lookalike'}: ${name}`;
  }

  private names(n: Notice): Names {
    const home = this.app.home(n.community, n.channel);
    return {
      who: this.who(n),
      channel: !home || home.kind === 'dm' ? null : home.label,
      thread: !!this.app.communities[n.community]?.threads[n.channel],
      community: this.app.communities[n.community]?.info.name ?? '',
      mention: (token) => this.app.mentioned(n.community, token),
    };
  }

  /** Shows one notification about these, as far as they still matter. */
  private show(all: Notice[]): boolean {
    const list = windowFocused() ? [] : all.filter((n) => this.wanted(n));
    if (!list.length) return false;
    const { title, body } =
      list.length === 1 && !list[0].away ? oneNotice(list[0], this.names(list[0]), this.showing) : groupNotice(list, (n) => this.names(n), this.showing);
    void api.notify(title, body, leadsTo(list)).catch(() => undefined);
    return true;
  }
}
