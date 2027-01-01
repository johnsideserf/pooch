// The window's state: open communities, their channels, members and
// messages, the outbox, what's been read, and which dialog is open.
//
// Everything here comes from the Rust side (api.ts) and its event stream;
// nothing here decides protocol questions. The app's own settings
// (theme, colours, read markers, drafts) live in `prefs` and are saved to
// desktop.json on this computer. Spike 7: your name is your signed
// profile in each community (everyone sees it), not a local setting.

import { tick } from 'svelte';
import { api, onEvent, toUiError } from './api';
import { newAttached, readIn, type Attached } from './attach';
import { findMentions, mentionToken } from './composer';
import type { Facts } from './connection';
import { newsTotal, NO_NEWS, noticeWords } from './devices';
import { MAX_FILES, messageLine } from './files';
import { aRole, canModerate, cleanUpWords, endedWords, linksWords } from './moderation';
import { Notices } from './notices.svelte';
import { REMIND_AFTER } from './recovery';
import { upsertEntry, type ViewMessage } from './outbox';
import { directory, NOBODY, showPerson, type Shown } from './people';
import { changeWords, threadUnread } from './threads';
import { NONE, newestTs, total, unreadOf, type Unread } from './unread';
import type {
  ApprovalInfo,
  BannedPerson,
  ChannelInfo,
  CleanUp,
  CodeInfo,
  CommunityInfo,
  ConnectionStatus,
  DeleteWindow,
  DeviceNews,
  DoctorFinding,
  EndedHow,
  FileInfo,
  FileLimits,
  FileProgress,
  ForYou,
  GivenRole,
  Hosting,
  MemberInfo,
  MessageItem,
  MessagePage,
  MessageRef,
  OnClose,
  OutboxEntry,
  PeopleLine,
  Person,
  Place,
  PoochEvent,
  Prefs,
  Presence,
  Review,
  Saved,
  SearchChannel,
  SearchPage,
  SearchQuery,
  Snapshot,
  TaskChangeInfo,
  TaskUpdate,
  ThreadInfo,
  UiError,
  UiEvent,
  PrivateDo,
  PrivateNotes,
} from './types';

/** Messages fetched per page. */
export const PAGE = 50;

/** Messages a moderator removes are put on screen together this often (ms):
 * a clean-up can remove thousands, one event each. */
const REMOVED_EVERY = 100;
/** How long to wait for an answer to "am I still out?" (ms). */
const CHECK_FOR = 20_000;

export interface ChannelMessages {
  items: MessageItem[];
  moreBefore: boolean;
  /** Newer ones exist (only when looking at old messages, `past`). */
  moreAfter: boolean;
  hidden: number;
  loaded: boolean;
  loading: boolean;
  /** For a thread (spike 12): the message it was started on, and what was
   * changed about its task, oldest first. */
  root: MessageItem | null;
  changes: TaskChangeInfo[];
  error: UiError | null;
  /** Agents' approval requests here, oldest first. */
  approvals: ApprovalInfo[];
}

/** When a connection was last there, as its status becomes `now`. */
function lastOnline(old: CommunityState | undefined, now: ConnectionStatus): number | null {
  if (now.state === 'online') return null;
  return old?.connection.state === 'online' ? Date.now() : (old?.lastOnline ?? null);
}

export interface CommunityState {
  info: CommunityInfo;
  me: MemberInfo;
  members: MemberInfo[];
  channels: ChannelInfo[];
  /** Every thread in the channels and DMs, by ID (spike 12). */
  threads: Record<string, ThreadInfo>;
  connection: ConnectionStatus;
  /** When it was last connected, since Pooch was opened (the core keeps no
   * such time); null while connected or if it hasn't been. */
  lastOnline: number | null;
  /** Not connected, or still getting what was missed (spike 13). */
  catchingUp: boolean;
  hosting: Hosting | null;
  /** Member IDs connected to this computer (when hosting here). */
  online: string[];
  /** Who's around, as the community's server says (members only). */
  presence: Record<string, Presence>;
  /** You chose "appear offline" here. */
  appearOffline: boolean;
  outbox: OutboxEntry[];
  messages: Record<string, ChannelMessages>;
  /** The quiet lines about people, by channel. Apart from the
   * messages, so nothing takes one for a message. */
  people: Record<string, PeopleLine[]>;
  warnings: DoctorFinding[];
  /** How far downloads are, by file ID (spike 9). */
  downloads: Record<string, FileProgress>;
  /** The limits on files and what they take (when hosting here). */
  storage: { limits: FileLimits; used: number } | null;
  /** You were removed or banned (spike 10). Stays set while Pooch asks
   * again or you use a new invite, until you're in. */
  ended: { how: EndedHow; message: string } | null;
  /** Asking whether you're still out. */
  checking: boolean;
  /** Who is banned, for moderators and up. */
  banned: BannedPerson[];
  /** People who removed or banned each other, for the owner to decide. */
  reviews: Review[];
  /** Banned people whose messages are being deleted from this device. */
  cleanUps: CleanUp[];
  /** What happened to your devices and you haven't answered (spike 16);
   * null until that is known. */
  devices: DeviceNews | null;
  /** Where you stand with your recovery code (spike 17); never the code
   * itself. Null until that is known. */
  code: CodeInfo | null;
  /** What happened to private messages that isn't in any conversation. */
  private: PrivateNotes | null;
}

/** What comes after the screen that shows a new code. */
export type AfterCode = 'invite' | 'changes' | null;

/** What a dialog about a person asks (spike 10). */
export type PersonAct = 'remove' | 'ban' | 'unban' | 'uphold';

export type Modal =
  | { kind: 'switcher' }
  | { kind: 'add-community' }
  | { kind: 'invite' }
  | { kind: 'connection' }
  | { kind: 'create-channel' }
  | { kind: 'channel-settings'; channel: string }
  | { kind: 'new-dm' }
  /** `at`: opened at its part about downloaded files. */
  | { kind: 'settings'; at?: 'downloaded' | 'about' }
  | { kind: 'licences' }
  | { kind: 'shortcuts' }
  | { kind: 'community-settings' }
  | {
      kind: 'confirm-delete';
      channel: string;
      target: MessageRef;
      text: string;
      files: number;
      /** Its author, when that's someone else (you're a moderator). */
      author?: Person;
    }
  /** The same in a private conversation, where there are two ways. */
  | { kind: 'delete-private'; channel: string; m: ViewMessage }
  | { kind: 'message-details'; m: ViewMessage }
  | { kind: 'private-notes' }
  | { kind: 'person'; act: PersonAct; member: string }
  | { kind: 'role'; member: string }
  | { kind: 'compare'; member: string }
  | { kind: 'links-off' }
  | { kind: 'moderation-log' }
  | { kind: 'picture'; message: MessageRef; file: FileInfo }
  | { kind: 'closing' }
  | { kind: 'on-close' }
  | { kind: 'start-thread'; channel: string; root: MessageRef; text: string }
  | { kind: 'assign'; thread: string }
  /** A change to your devices wasn't you: what to do. */
  | { kind: 'not-me'; community: string }
  /** Your recovery code, to save it. `why`: it is your first one, you just
   * used the one before, or you replaced it. */
  | { kind: 'save-code'; community: string; why: 'new' | 'recovered' | 'replaced'; then: AfterCode }
  | { kind: 'replace-code'; community: string }
  /** Getting back in with a code, on a device that knows the community. */
  | { kind: 'recover'; community: string }
  | { kind: 'my-changes'; community: string }
  /** Somebody else used your recovery code: what to do. */
  | { kind: 'code-used'; community: string }
  | null;

export interface Toast {
  id: number;
  text: string;
  tone: 'info' | 'error';
}

export interface ReplyTarget {
  channel: string;
  ref: MessageRef;
  author: Person;
  text: string;
}

/**
 * `obj[key]`, made first if missing. (Not `obj[key] ??= …`: on reactive
 * state that hands back the plain object, not the stored proxy, so later
 * writes through it would be lost.)
 */
export function ensure<T extends object, K extends keyof T>(obj: T, key: K, make: () => NonNullable<T[K]>): NonNullable<T[K]> {
  if (obj[key] === undefined || obj[key] === null) obj[key] = make();
  return obj[key] as NonNullable<T[K]>;
}

function emptyMessages(): ChannelMessages {
  return {
    items: [],
    moreBefore: false,
    moreAfter: false,
    hidden: 0,
    loaded: false,
    loading: false,
    root: null,
    changes: [],
    error: null,
    approvals: [],
  };
}

/** Gives the focus to the first of these that is there and takes it, or to
 * the message box. */
function focusFirst(...els: (HTMLElement | null | undefined)[]) {
  for (const el of [...els, document.getElementById('composer-input')]) {
    if (!el?.isConnected || el === document.body) continue;
    el.focus();
    // Something hidden doesn't take it.
    if (document.activeElement === el) return;
  }
}

export class AppState {
  screen = $state<'loading' | 'welcome' | 'main'>('loading');
  version = $state('');
  /** Pooch has an icon in the tray, so X may hide the window. */
  tray = $state(false);
  dataDir = $state('');
  prefs = $state<Prefs>({});
  communities = $state<Record<string, CommunityState>>({});
  order = $state<string[]>([]);
  current = $state<string | null>(null);
  channelOf = $state<Record<string, string>>({});
  modal = $state<Modal>(null);
  toasts = $state<Toast[]>([]);
  /** Read out by screen readers (a polite live region). */
  announcement = $state('');
  /** Per community and channel: replying to this message. */
  replies = $state<Record<string, ReplyTarget>>({});
  /** The message being edited inline (its key), per channel. */
  editing = $state<Record<string, string>>({});
  /** Files in the composer, per community and channel. */
  attached = $state<Record<string, Attached[]>>({});
  /** Files being saved now, by file ID. */
  saving = $state<Record<string, boolean>>({});
  /** Where files were saved, by file ID. */
  savedTo = $state<Record<string, Saved>>({});
  /** The search panel is open (spike 11). What was searched for lives in
   * the panel and is gone when it closes. */
  searching = $state(false);
  /** Asks the open search panel to take the focus. */
  searchFocus = $state(0);
  /** Per community: goes up when what a search finds may have changed. */
  changed = $state<Record<string, number>>({});
  /** Old messages someone went to, per community/channel, apart from the
   * newest ones until the two meet: unread counts stay right. */
  past = $state<Record<string, ChannelMessages>>({});
  /** The message to show and point out in its channel. */
  target = $state<{ k: string; id: string; n: number } | null>(null);
  /** Goes up when the list should go to the newest messages. */
  toNewest = $state(0);
  /** The thread open beside its channel, per community (spike 12). Only
   * one panel shows: a thread, else the list of threads, else the search,
   * else the members. A search stays where it was behind a thread. */
  threadOf = $state<Record<string, string>>({});
  /** The list of the channel's threads is open. */
  listing = $state(false);
  /** The channel's tasks are shown as a board, not its messages. */
  board = $state(false);
  /** Threads that were sent: their ID now, and the one they had before. */
  renamed = new Map<string, string>();
  /** A startup problem worth a full screen. */
  fatal = $state<UiError | null>(null);
  /** Notifications, and what you muted (spike 13). */
  readonly notices = new Notices(this);
  /** The "For you" list is open. */
  forYouOpen = $state(false);

  /** What had the focus before a panel opened. */
  private before: Partial<Record<'search' | 'thread' | 'list' | 'forYou', HTMLElement | null>> = {};
  private targets = 0;
  private attachKey = 0;
  /** Files are read in one at a time. */
  private readingIn: Promise<void> = Promise.resolve();
  /** Outbox items that are finished (delivered or discarded), per community. */
  private finished = new Map<string, Set<number>>();
  /** Channels that appeared while the app was running (all unread). */
  private freshChannels = new Set<string>();
  private toastId = 0;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private stop: (() => void) | null = null;
  /** Messages a moderator removed, not on screen yet, per community/channel. */
  private removed = new Map<string, Map<string, MessageItem>>();
  private removedTimer: ReturnType<typeof setTimeout> | null = null;

  /** Shows a dialog (or closes it, with null). */
  show(m: Modal) {
    this.modal = m;
  }

  // ---- Reading ----

  get community(): CommunityState | null {
    return this.current ? (this.communities[this.current] ?? null) : null;
  }

  get channelId(): string | null {
    return this.current ? (this.channelOf[this.current] ?? null) : null;
  }

  get channel(): ChannelInfo | null {
    const c = this.community;
    const id = this.channelId;
    if (!c || !id) return null;
    return c.channels.find((x) => x.id === id) ?? null;
  }

  /** The thread in the panel, if one is open. */
  get thread(): ThreadInfo | null {
    const id = this.current ? this.threadOf[this.current] : undefined;
    return (id && this.community?.threads[id]) || null;
  }

  /** The channel or DM something is in: a thread's, else itself. */
  home(cid: string, chid: string): ChannelInfo | null {
    const c = this.communities[cid];
    const id = c?.threads[chid]?.channel ?? chid;
    return c?.channels.find((x) => x.id === id) ?? null;
  }

  /** A channel, DM or thread, to write and read in. What you may do in a
   * thread is what you may do in its channel. */
  place(cid: string, chid: string): ChannelInfo | null {
    const t = this.communities[cid]?.threads[chid];
    const home = this.home(cid, chid);
    if (!t || !home) return home;
    return { ...home, id: t.id, kind: 'thread', label: t.title, name: t.title, topic: '', can_manage: false, parent: home.id };
  }

  /** Threads by the message they were started on. */
  private roots = $derived.by(() => {
    const by = new Map<string, ThreadInfo[]>();
    for (const [cid, c] of Object.entries(this.communities)) {
      for (const t of Object.values(c.threads)) {
        const k = `${cid}/${'id' in t.root ? t.root.id : `q${t.root.pending}`}`;
        by.set(k, [...(by.get(k) ?? []), t]);
      }
    }
    for (const list of by.values()) list.sort((a, b) => a.ts - b.ts || a.id.localeCompare(b.id));
    return by;
  });

  /** The threads started on a message, oldest first. */
  threadsOn(cid: string, m: { id: string | null; item: number | null }): ThreadInfo[] {
    const sent = (m.id && this.roots.get(`${cid}/${m.id}`)) || [];
    const waiting = (m.item !== null && this.roots.get(`${cid}/q${m.item}`)) || [];
    return [...sent, ...waiting];
  }

  /** The threads in a channel or DM. */
  threadsIn(cid: string, chid: string): ThreadInfo[] {
    return Object.values(this.communities[cid]?.threads ?? {}).filter((t) => t.channel === chid);
  }

  unreadThread(cid: string, t: ThreadInfo): Unread {
    const dm = this.home(cid, t.id)?.kind === 'dm';
    return threadUnread(t, this.prefs.read?.[cid]?.[t.id], dm);
  }

  /** The name you chose in a community (your signed profile: everyone
   * there sees it). */
  myName(cid: string): string {
    return this.communities[cid]?.me.profile_name ?? '';
  }

  /** Whether someone is around. */
  presenceOf(cid: string, id: string): Presence {
    return this.communities[cid]?.presence[id] ?? 'offline';
  }

  /** Were you removed or banned here? Then there's only reading. */
  out(cid: string): boolean {
    return !!this.communities[cid]?.ended;
  }

  /** What is known about a community's connection, for its words. */
  connectionFacts(cid: string): Facts | null {
    const c = this.communities[cid];
    if (!c) return null;
    const other = this.order
      .map((id) => this.communities[id])
      .find((o) => o && o !== c && !o.info.hosted_here && o.connection.state === 'online');
    return {
      status: c.connection,
      name: c.info.name,
      hostedHere: c.info.hosted_here,
      hosting: c.hosting,
      other: other?.info.name ?? null,
      last: c.lastOnline,
    };
  }

  /** May you see the banned list and the moderation log? */
  moderates(cid: string): boolean {
    return !this.out(cid) && canModerate(this.communities[cid]?.me);
  }

  /** An agent that stopped with the person who runs it. (Your own device
   * may not have been told of your removal in the log, only that you're
   * out, so your agents count too. If only this device was removed, you
   * aren't out, and they go on.) */
  stopped(cid: string, m: MemberInfo): boolean {
    const c = this.communities[cid];
    const out = !!c?.ended && c.ended.how !== 'device_removed' && c.ended.how !== 'recovered';
    return m.is_agent && (!!m.stopped || (out && m.agent_owner?.id === c?.me.person.id));
  }

  /** Each community's members, looked up by ID and by name. */
  private people = $derived(
    new Map(Object.entries(this.communities).map(([cid, c]) => [cid, directory(c.members, c.me)])),
  );

  /** How a person is shown in a community: every name, short ID and
   * avatar on screen comes from here. */
  who(cid: string, p: Person): Shown {
    return showPerson(p, this.people.get(cid) ?? NOBODY);
  }

  /** Their name in one line, with the ID when it's needed to tell them
   * apart: "Ana (member-3fa2c19b04d7e6a1)". */
  nameOf(cid: string, p: Person): string {
    const w = this.who(cid, p);
    return w.tag ? `${w.name} (${w.tag})` : w.name;
  }

  /** The others in a direct message: "Sam", "Sam and Ana". */
  withWhom(cid: string, ch: ChannelInfo): string {
    const all = ch.members.filter((p) => p.name !== 'you').map((p) => this.who(cid, p).name);
    return all.length > 1 ? `${all.slice(0, -1).join(', ')} and ${all[all.length - 1]}` : (all[0] ?? 'yourself');
  }

  /** Who a mention in a text is ("member-3fa2c1"), by their name. */
  mentioned(cid: string, token: string): string | null {
    const m = this.communities[cid]?.members.find((x) => mentionToken(x) === token);
    return m ? this.who(cid, m.person).name : null;
  }

  /** People's direct messages are private conversations. Off for now: then
   * everything is as it always was. */
  privately = $state(false);

  /** A private conversation, not a channel (or a DM with an agent). */
  private isPrivate(cid: string, chid: string): boolean {
    return !!this.communities[cid]?.channels.find((x) => x.id === chid)?.private;
  }

  /** Channels (open, then restricted) and DMs, in sidebar order. */
  channelsOf(cid: string): { channels: ChannelInfo[]; dms: ChannelInfo[] } {
    const c = this.communities[cid];
    if (!c) return { channels: [], dms: [] };
    const channels = c.channels.filter((x) => x.kind === 'open' || x.kind === 'restricted');
    const dms = c.channels
      .filter((x) => x.kind === 'dm')
      .sort((a, b) => newestTs(c.messages[b.id]?.items ?? []) - newestTs(c.messages[a.id]?.items ?? []));
    return { channels, dms };
  }

  /** Everything you can switch to in a community, in sidebar order. */
  navOrder(cid: string): ChannelInfo[] {
    const { channels, dms } = this.channelsOf(cid);
    return [...channels, ...dms];
  }

  unread(cid: string, chid: string): Unread {
    const c = this.communities[cid];
    const m = c?.messages[chid];
    const ch = c?.channels.find((x) => x.id === chid);
    if (!c || !m || !ch) return NONE;
    return unreadOf(m.items, this.prefs.read?.[cid]?.[chid], { dm: ch.kind === 'dm', moreBefore: m.moreBefore });
  }

  /** Added up without what you muted (spike 13): the rail and the window's
   * title are for what you want to hear of. */
  communityUnread(cid: string): Unread {
    const c = this.communities[cid];
    if (!c) return NONE;
    const loud = <T extends { id: string }>(list: T[]) => list.filter((x) => !this.notices.quiet(cid, x.id));
    const threads = loud(Object.values(c.threads)).map((t) => this.unreadThread(cid, t));
    return total([...loud(c.channels).map((ch) => this.unread(cid, ch.id)), ...threads]);
  }

  allUnread(): Unread {
    return total(this.order.map((cid) => this.communityUnread(cid)));
  }

  pendingFor(cid: string, chid: string): OutboxEntry[] {
    return this.communities[cid]?.outbox.filter((e) => e.channel === chid) ?? [];
  }

  /** What a channel's list shows: the newest messages, or old ones someone
   * went to. */
  shown(cid: string, chid: string): ChannelMessages | undefined {
    return this.past[`${cid}/${chid}`] ?? this.communities[cid]?.messages[chid];
  }

  /** Files added to messages that weren't sent, by community and channel. */
  unsent = $derived(
    Object.entries(this.attached)
      .filter(([k, list]) => list.length > 0 && !this.communities[k.split('/')[0]]?.ended)
      .map(([k, list]) => {
        const [cid, chid] = k.split('/');
        const c = this.communities[cid];
        const label = c?.channels.find((x) => x.id === chid)?.label ?? c?.threads[chid]?.title ?? '';
        return { files: list.length, place: this.order.length > 1 ? `${label} (${c?.info.name})` : label };
      }),
  );

  // ---- Starting ----

  async init() {
    try {
      const info = await api.appInfo();
      this.version = info.version;
      this.tray = !!info.tray;
      this.privately = !!info.private_messages;
      this.dataDir = info.data_dir;
      this.prefs = info.prefs ?? {};
      const un = await onEvent((e) => this.handle(e));
      this.stop = un;
      const list = (await api.listCommunities()).filter((c) => c.member_here);
      this.notices.keepOnly(list.map((c) => c.id));
      this.notices.arm();
      if (list.length === 0) {
        this.screen = 'welcome';
        return;
      }
      const failed: unknown[] = [];
      await Promise.all(list.map((c) => this.open(c.id).catch((e) => failed.push(e))));
      // With none open this is all there is to see: not a passing note, and
      // not the first screen of someone new.
      if (this.order.length) for (const e of failed) this.error(e);
      else this.fatal = toUiError(failed[0]);
      for (const c of list) {
        if (c.hosted_here && this.prefs.hosting?.[c.id] !== false) void this.startHosting(c.id, true);
      }
      const last = this.prefs.last?.community;
      const first = last && this.communities[last] ? last : this.order[0];
      if (first) this.selectCommunity(first);
      this.screen = this.order.length ? 'main' : 'welcome';
    } catch (e) {
      this.fatal = toUiError(e);
      this.screen = 'welcome';
    }
  }

  /** Starts again after a problem that kept everything closed. */
  async startAgain() {
    this.stop?.();
    this.stop = null;
    this.fatal = null;
    this.screen = 'loading';
    await this.init();
  }

  dispose() {
    this.stop?.();
    this.notices.stop();
    // Send a save that is still waiting now, not later: closing within
    // 300 ms of a change must not lose it, and a late timer must not
    // write into whatever backend comes next (a test's fresh one).
    if (this.removedTimer) clearTimeout(this.removedTimer);
    this.removedTimer = null;
    for (const t of this.peopleTimers.values()) clearTimeout(t);
    this.peopleTimers.clear();
    if (this.saveTimer) {
      clearTimeout(this.saveTimer);
      this.saveTimer = null;
      void api.setPrefs($state.snapshot(this.prefs)).catch(() => {});
    }
  }

  private addSnapshot(s: Snapshot) {
    const id = s.info.id;
    const old = this.communities[id];
    this.communities[id] = {
      info: s.info,
      me: s.me,
      members: s.members,
      channels: s.channels,
      threads: old?.threads ?? {},
      connection: s.connection,
      lastOnline: lastOnline(old, s.connection),
      catchingUp: !!s.catching_up,
      hosting: old?.hosting ?? null,
      online: old?.online ?? [],
      presence:
        old?.presence ??
        Object.fromEntries(s.members.filter((m) => m.presence && m.presence !== 'offline').map((m) => [m.person.id, m.presence as Presence])),
      appearOffline: old?.appearOffline ?? false,
      outbox: old?.outbox ?? [],
      messages: old?.messages ?? {},
      people: old?.people ?? {},
      warnings: old?.warnings ?? [],
      downloads: old?.downloads ?? {},
      storage: old?.storage ?? null,
      ended: s.connection.state === 'online' ? null : (old?.ended ?? null),
      checking: old?.checking ?? false,
      banned: old?.banned ?? [],
      reviews: old?.reviews ?? [],
      cleanUps: old?.cleanUps ?? [],
      devices: old?.devices ?? null,
      code: old?.code ?? null,
      private: old?.private ?? null,
    };
    this.setConnection(id, s.connection);
    if (!this.order.includes(id)) this.order = [...this.order, id];
    // Channels you were taken out of while no event could say so.
    const here = new Set(s.channels.map((ch) => ch.id));
    for (const ch of old?.channels ?? []) if (!here.has(ch.id)) this.dropChannel(id, ch.id);
    if (this.current === id && !this.channel) this.selectCommunity(id);
  }

  /** How many events each community has had, also before it is known here. */
  private heard = new Map<string, number>();

  /** Looks at a community. An event that comes in meanwhile may be newer
   * than what was seen, and would be overwritten by it (or, for one not
   * known here yet, has nowhere to go): then it looks again. */
  private async lookAt(cid: string): Promise<Snapshot> {
    for (let looks = 1; ; looks++) {
      const heard = this.heard.get(cid);
      const s = await api.openCommunity(cid);
      // (Where something always happens, the next event tells.)
      if (this.heard.get(cid) === heard || looks === 5) return s;
    }
  }

  /** Opens a community and loads every channel's newest messages. */
  async open(cid: string) {
    const s = await this.lookAt(cid);
    this.addSnapshot(s);
    void this.refreshPresence(cid);
    void this.refreshModeration(cid);
    void this.refreshDevices(cid);
    void this.refreshCode(cid);
    if (this.privately) void this.refreshPrivate(cid);
    this.refreshPeople(cid);
    await Promise.all(s.channels.map((ch) => (ch.private ? this.freshen(cid, ch.id) : this.loadNewest(cid, ch.id))));
    await this.loadThreads(cid);
    // (An event that said so may have been lost.)
    if (this.communities[cid]?.catchingUp === false) this.notices.caughtUp(cid);
    // An open thread may have missed something too.
    const open = this.threadOf[cid];
    if (open && this.communities[cid]?.threads[open]) await this.loadNewest(cid, open);
  }

  private peopleTimers = new Map<string, ReturnType<typeof setTimeout>>();

  /** Gets the quiet lines about people anew, soon: one change can come as
   * many events. (A line can also go, when what it says turns out not to
   * count.) */
  private refreshPeople(cid: string) {
    if (this.peopleTimers.has(cid)) return;
    this.peopleTimers.set(
      cid,
      setTimeout(() => {
        this.peopleTimers.delete(cid);
        for (const ch of this.communities[cid]?.channels ?? []) if (ch.kind !== 'dm') void this.loadPeople(cid, ch.id);
      }, 50),
    );
  }

  private async loadPeople(cid: string, chid: string) {
    try {
      const lines = await api.peopleLines(cid, chid);
      const c = this.communities[cid];
      if (c) c.people[chid] = lines;
    } catch {
      // Only the lines are missing; the next change brings them.
    }
  }

  /** Counts what was said about who is here, to notice an answer that is
   * older than the last event. */
  private presenceHeard = new Map<string, number>();

  /** Who's around, and whether you appear offline. */
  async refreshPresence(cid: string) {
    try {
      const heard = this.presenceHeard.get(cid);
      const [here, hidden] = await Promise.all([api.presence(cid), api.appearsOffline(cid)]);
      const c = this.communities[cid];
      if (!c) return;
      if (this.presenceHeard.get(cid) === heard) c.presence = c.ended ? {} : Object.fromEntries(here.map((p) => [p.id, p.presence]));
      c.appearOffline = hidden;
    } catch {
      // No presence shown; events fill it in.
    }
  }

  /** Reloads a community after missed events. */
  async reload(cid: string) {
    try {
      await this.open(cid);
    } catch (e) {
      this.error(e);
    }
  }

  // ---- Your devices (spike 16) ----

  /** What happened to your devices there and still needs an answer. If you
   * were removed or banned, there is no account left to look after; if
   * only this device was removed, there is. */
  deviceNews(cid: string): DeviceNews | null {
    const c = this.communities[cid];
    if (!c?.devices || (c.ended && c.ended.how !== 'device_removed')) return null;
    return newsTotal(c.devices) ? c.devices : null;
  }

  /** The community whose notice is shown: one at a time, the one you're in
   * first. */
  get deviceNotice(): string | null {
    const all = this.current ? [this.current, ...this.order] : this.order;
    return all.find((cid) => this.deviceNews(cid)) ?? null;
  }

  private async refreshDevices(cid: string) {
    try {
      this.putDevices(cid, await api.deviceNews(cid), false);
    } catch (e) {
      this.error(e);
    }
  }

  /** `live`: it was said as it happened. What was already there when the
   * app started only shows in the window. */
  private putDevices(cid: string, news: DeviceNews, live: boolean) {
    const c = this.communities[cid];
    if (!c) return;
    const had = c.devices;
    // An answer to an older question.
    if (had && news.until < had.until) return;
    c.devices = news;
    if (!newsTotal(news) || !(had ? news.until > had.until : live)) return;
    this.announce(noticeWords(news, c.info.name));
    this.notices.devices(cid);
  }

  /** You know about what the notice said. */
  async answerDevices(cid: string) {
    const until = this.communities[cid]?.devices?.until ?? NO_NEWS.until;
    try {
      this.putDevices(cid, await api.answerDeviceNews(cid, until), false);
    } catch (e) {
      this.error(e);
      return;
    }
    await tick();
    focusFirst(document.querySelector<HTMLElement>('.device-notice button'));
  }

  // ---- Your recovery code (spike 17) ----

  async refreshCode(cid: string) {
    try {
      this.putCode(cid, await api.codeInfo(cid));
    } catch {
      // Nothing is said about it; the next change asks again.
    }
  }

  putCode(cid: string, code: CodeInfo) {
    const c = this.communities[cid];
    // An answer and an event can overtake each other: the newer one stays.
    if (c && code.turn >= (c.code?.turn ?? 0)) c.code = code;
  }

  /** The quiet line that a code still waits to be saved: until it is, and
   * not for some days after you said "Later". */
  codeReminder(cid: string): boolean {
    const c = this.communities[cid];
    if (!c?.code || c.ended || c.code.status !== 'waiting' || c.code.replacing) return false;
    return Date.now() - (this.prefs.codeLater?.[cid] ?? 0) >= REMIND_AFTER;
  }

  codeLater(cid: string) {
    ensure(this.prefs, 'codeLater', () => ({}))[cid] = Date.now();
    this.savePrefs();
  }

  /** Shows a new code to be saved, if there is one, unless something else
   * was opened meanwhile. */
  async offerCode(cid: string, why: 'new' | 'recovered', then: AfterCode) {
    await this.refreshCode(cid);
    if (this.modal || this.current !== cid) return;
    const status = this.communities[cid]?.code?.status;
    if (status === 'waiting' || status === 'on_its_way') this.show({ kind: 'save-code', community: cid, why, then });
    else this.afterCode(cid, then);
  }

  /** Goes on where the screen with the code came from. */
  afterCode(cid: string, then: AfterCode) {
    if (then === 'changes') this.show({ kind: 'my-changes', community: cid });
    else if (then === 'invite' && this.current === cid) this.show({ kind: 'invite' });
    else this.show(null);
  }

  /** You got back in with your code: this is your only device there now. */
  recovered(s: Snapshot) {
    const c = this.communities[s.info.id];
    if (c) {
      c.ended = null;
      c.devices = null;
      c.code = null;
    }
    // (A dialog opened since is left alone.)
    if (this.modal?.kind === 'recover' || this.modal?.kind === 'add-community') this.modal = null;
    this.adopt(s);
    void this.refreshDevices(s.info.id);
    void this.offerCode(s.info.id, 'recovered', 'changes');
  }

  // ---- Messages ----

  async loadNewest(cid: string, chid: string) {
    const c = this.communities[cid];
    if (!c) return;
    const m = ensure(c.messages, chid, emptyMessages);
    m.loading = true;
    try {
      const page = await api.messages(cid, chid, null, PAGE);
      const cm = this.communities[cid].messages[chid];
      cm.items = page.messages;
      cm.moreBefore = page.more_before;
      cm.hidden = page.hidden;
      cm.root = page.root ?? null;
      cm.changes = page.changes ?? [];
      cm.approvals = page.approvals ?? [];
      cm.loaded = true;
      cm.error = null;
      if (page.thread) this.putThread(cid, page.thread);
      const done = this.finished.get(cid);
      const others = this.communities[cid].outbox.filter((e) => e.channel !== chid);
      this.communities[cid].outbox = [...others, ...page.pending.filter((e) => !done?.has(e.item))];
      this.firstSight(cid, chid, page.messages);
      this.joinPast(cid, chid);
    } catch (e) {
      const cm = this.communities[cid]?.messages[chid];
      if (cm) cm.error = toUiError(e);
    } finally {
      const cm = this.communities[cid]?.messages[chid];
      if (cm) cm.loading = false;
    }
  }

  // ---- Private conversations ----
  //
  // An event only says where something happened; what it is, the window then
  // gets anew. So it doesn't matter if events come late, twice or in another
  // order: what is shown is always one answer, whole.

  private freshening = new Map<string, { again: boolean; done: Promise<void> }>();
  /** Messages an event spoke of that nobody was told of yet, and those
   * somebody was. */
  private news = new Map<string, Set<string>>();
  private told = new Set<string>();

  private freshen(cid: string, chid: string): Promise<void> {
    const k = `${cid}/${chid}`;
    const going = this.freshening.get(k);
    if (going) {
      going.again = true;
      return going.done;
    }
    const run = { again: false, done: Promise.resolve() };
    this.freshening.set(k, run);
    run.done = (async () => {
      try {
        do {
          run.again = false;
          await this.freshenOnce(cid, chid);
        } while (run.again);
      } finally {
        this.freshening.delete(k);
      }
      this.tellNews(cid, chid);
    })();
    return run.done;
  }

  private async freshenOnce(cid: string, chid: string) {
    const c = this.communities[cid];
    if (!c) return;
    const cm = ensure(c.messages, chid, emptyMessages);
    const first = !cm.loaded;
    try {
      const page = await api.messages(cid, chid, null, Math.min(200, Math.max(PAGE, cm.items.length)));
      const now = this.communities[cid]?.messages[chid];
      if (!now) return;
      // Older ones that were loaded stay above it.
      const at = now.items.findIndex((x) => x.id === page.messages[0]?.id);
      if (at > 0) {
        now.items = [...now.items.slice(0, at), ...page.messages];
      } else {
        now.items = page.messages;
        now.moreBefore = page.more_before;
      }
      now.loaded = true;
      now.error = null;
      const all = this.communities[cid];
      all.outbox = [...all.outbox.filter((e) => e.channel !== chid), ...page.pending];
      const ch = all.channels.findIndex((x) => x.id === chid);
      if (ch >= 0) all.channels[ch] = page.channel;
      if (first) this.firstSight(cid, chid, page.messages);
      // Old ones that somebody went to show what was changed as well.
      const past = this.past[`${cid}/${chid}`];
      if (past) {
        const by = new Map(now.items.map((m) => [m.id, m]));
        past.items = past.items.map((m) => by.get(m.id) ?? m);
        this.joinPast(cid, chid);
      }
    } catch (e) {
      const now = this.communities[cid]?.messages[chid];
      if (now && !now.loaded) now.error = toUiError(e);
    }
  }

  /** Says what came, once, as it reads now. */
  private tellNews(cid: string, chid: string) {
    const k = `${cid}/${chid}`;
    const ids = this.news.get(k);
    this.news.delete(k);
    const items = this.communities[cid]?.messages[chid]?.items ?? [];
    for (const m of items) {
      if (!ids?.has(m.id) || m.deleted || this.told.has(m.id)) continue;
      this.told.add(m.id);
      this.onNewMessage(cid, chid, m);
    }
  }

  async refreshPrivate(cid: string) {
    try {
      const notes = await api.privateNotes(cid);
      const c = this.communities[cid];
      if (c) c.private = notes;
    } catch {
      // The next event about it brings it.
    }
  }

  /** Does what only private conversations have. */
  async privateDo(cid: string, what: PrivateDo): Promise<boolean> {
    try {
      await api.privateDo(cid, what);
      if ('channel' in what && what.channel) await this.freshen(cid, what.channel);
      else await this.refreshPrivate(cid);
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  /** Infinite scroll: the page before the oldest loaded message. */
  async loadOlder(cid: string, chid: string): Promise<boolean> {
    const m = this.shown(cid, chid);
    if (!m || m.loading || !m.moreBefore || m.items.length === 0) return false;
    m.loading = true;
    try {
      const page = await api.messages(cid, chid, m.items[0].id, PAGE);
      const cm = this.shown(cid, chid);
      if (cm !== m) return false;
      const have = new Set(cm.items.map((x) => x.id));
      cm.items = [...page.messages.filter((x) => !have.has(x.id)), ...cm.items];
      cm.moreBefore = page.more_before;
      return page.messages.length > 0;
    } catch (e) {
      this.error(e);
      return false;
    } finally {
      m.loading = false;
    }
  }

  // ---- Going to an old message (spike 11) ----

  /** Shows a message in its place, wherever it is, and points it out. */
  async goTo(cid: string, place: SearchChannel, id: string): Promise<boolean> {
    const c = this.communities[cid];
    if (!c) return false;
    const k = `${cid}/${place.id}`;
    const has = (m?: ChannelMessages) => m?.loaded && m.items.some((x) => x.id === id && !x.deleted);
    let page: MessagePage | null = null;
    if (!has(c.messages[place.id]) && !has(this.past[k])) {
      try {
        page = await api.messagesNear(cid, place.id, id, false, PAGE);
      } catch (e) {
        if (!/not_found$/.test(toUiError(e).code)) {
          this.error(e);
          return false;
        }
      }
      if (!page?.messages.some((x) => x.id === id && !x.deleted)) {
        this.toast("That message isn't here any more.");
        return false;
      }
    }
    if (place.parent && !c.threads[place.id]) await this.loadThreads(cid, [place.parent]);
    if (place.parent && !c.threads[place.id]) {
      this.toast("That thread isn't here any more.");
      return false;
    }
    const before = this.past[k];
    delete this.past[k];
    this.target = { k, id, n: ++this.targets };
    if (place.parent) this.openThread(cid, place.id);
    else this.selectChannel(cid, place.id);
    if (page) {
      this.past[k] = {
        ...emptyMessages(),
        items: page.messages,
        moreBefore: page.more_before,
        moreAfter: !!page.more_after,
        hidden: page.hidden,
        root: page.root ?? null,
        changes: page.changes ?? [],
        approvals: page.approvals ?? [],
        loaded: true,
      };
      this.joinPast(cid, place.id);
    } else if (before && !has(c.messages[place.id])) {
      this.past[k] = before;
    }
    return true;
  }

  /** Scrolling down from old messages: the page after the last one. */
  async loadNewer(cid: string, chid: string) {
    const m = this.past[`${cid}/${chid}`];
    if (!m || m.loading || !m.moreAfter || !m.items.length) return;
    m.loading = true;
    try {
      const page = await api.messagesNear(cid, chid, m.items[m.items.length - 1].id, true, PAGE);
      if (this.past[`${cid}/${chid}`] !== m) return;
      const have = new Set(m.items.map((x) => x.id));
      m.items.push(...page.messages.filter((x) => !have.has(x.id)));
      m.moreAfter = !!page.more_after;
      this.joinPast(cid, chid);
    } catch (e) {
      this.error(e);
    } finally {
      m.loading = false;
    }
  }

  /** Once old messages reach the newest ones, they are one list again. */
  private joinPast(cid: string, chid: string) {
    const k = `${cid}/${chid}`;
    const old = this.past[k];
    const live = this.communities[cid]?.messages[chid];
    if (!old || !live?.loaded) return;
    const have = new Set(live.items.map((x) => x.id));
    if (old.moreAfter && !old.items.some((x) => have.has(x.id))) return;
    live.items = [...old.items.filter((x) => !have.has(x.id)), ...live.items];
    live.moreBefore = old.moreBefore;
    delete this.past[k];
  }

  /** Back to the newest messages. */
  leavePast(cid: string, chid: string) {
    if (!this.past[`${cid}/${chid}`]) return;
    delete this.past[`${cid}/${chid}`];
    this.toNewest += 1;
  }

  // ---- For you (spike 13) ----

  /** What is for you, from this computer. */
  forYou(cid: string, limit: number): Promise<ForYou[]> {
    return api.forYou(cid, limit);
  }

  /** When you last looked at the list. */
  forYouSeen(cid: string): number {
    return this.prefs.notify?.seen?.[cid] ?? 0;
  }

  sawForYou(cid: string) {
    this.notices.looked(cid);
  }

  openForYou() {
    this.closeThread(false);
    this.closeList(false);
    if (!this.forYouOpen) this.before.forYou = document.activeElement as HTMLElement | null;
    this.closeSearch(false);
    this.forYouOpen = true;
  }

  closeForYou(refocus = true) {
    if (!this.forYouOpen) return;
    this.forYouOpen = false;
    const back = this.before.forYou;
    delete this.before.forYou;
    if (refocus) focusFirst(back);
  }

  /** Opens the search panel, or goes back to its box. */
  openSearch() {
    this.closeForYou(false);
    this.closeThread(false);
    this.closeList(false);
    if (!this.searching) this.before.search = document.activeElement as HTMLElement | null;
    this.searching = true;
    this.searchFocus += 1;
  }

  /** Closes it; the focus goes back where it was, if that's still there. */
  closeSearch(refocus = true) {
    this.searching = false;
    const back = this.before.search;
    delete this.before.search;
    if (refocus) focusFirst(back);
  }

  // ---- Threads and tasks (spike 12) ----

  /** The threads of these channels (all, if not said), as they are now. */
  async loadThreads(cid: string, chids?: string[]) {
    const ids = chids ?? this.communities[cid]?.channels.map((x) => x.id) ?? [];
    await Promise.all(
      ids.filter((chid) => !this.isPrivate(cid, chid)).map(async (chid) => {
        try {
          const list = await api.threads(cid, chid);
          const c = this.communities[cid];
          if (!c) return;
          const now = new Set(list.map((t) => t.id));
          for (const t of this.threadsIn(cid, chid)) if (!now.has(t.id)) delete c.threads[t.id];
          for (const t of list) this.putThread(cid, t);
        } catch (e) {
          this.error(e);
        }
      }),
    );
  }

  /** A thread as it is now. One seen for the first time counts as read as
   * far as its channel was. */
  private putThread(cid: string, t: ThreadInfo) {
    const c = this.communities[cid];
    if (!c) return;
    if (t.was && t.was !== t.id) this.renameThread(cid, t.was, t.id);
    c.threads[t.id] = t;
    this.notices.placed(cid, t.id);
    const mine = ensure(ensure(this.prefs, 'read', () => ({})), cid, () => ({}));
    if (mine[t.id] === undefined) {
      mine[t.id] = mine[t.channel] ?? t.others_ts ?? 0;
      this.savePrefs();
    }
  }

  /** A thread that was waiting has been sent and has its own ID now:
   * everything kept under the old one goes with it. */
  private renameThread(cid: string, was: string, id: string) {
    const c = this.communities[cid];
    if (!c?.threads[was]) return;
    this.renamed.set(id, was);
    const move = <T>(of: Record<string, T> | undefined, from: string, to: string) => {
      if (!of || of[from] === undefined) return;
      of[to] ??= of[from];
      delete of[from];
    };
    move(c.messages, was, id);
    move(this.prefs.read?.[cid], was, id);
    move(this.prefs.drafts?.[cid], was, id);
    this.notices.rename(cid, was, id);
    for (const of of [this.attached, this.replies, this.editing, this.past]) {
      move(of as Record<string, unknown>, `${cid}/${was}`, `${cid}/${id}`);
    }
    c.outbox = c.outbox.map((e) => (e.channel === was ? { ...e, channel: id } : e));
    c.threads[id] = { ...c.threads[was], id };
    if (this.threadOf[cid] === was) this.threadOf[cid] = id;
    delete c.threads[was];
    this.savePrefs();
  }

  private dropThread(cid: string, id: string) {
    const c = this.communities[cid];
    if (!c?.threads[id]) return;
    if (this.threadOf[cid] === id) {
      if (this.current === cid) this.closeThread();
      else delete this.threadOf[cid];
    }
    delete c.threads[id];
    delete c.messages[id];
    this.notices.forget(cid, id);
  }

  /** You're not in a channel any more: it goes, and so does everything that
   * was in it, or its threads would go on being counted as unread. */
  private dropChannel(cid: string, chid: string) {
    const c = this.communities[cid];
    if (!c) return;
    for (const t of this.threadsIn(cid, chid)) this.dropThread(cid, t.id);
    // (A private one is gone only if none can be opened: the sidebar says so.)
    const secret = this.isPrivate(cid, chid);
    c.channels = c.channels.filter((x) => x.id !== chid);
    this.notices.forget(cid, chid);
    delete this.past[`${cid}/${chid}`];
    if (this.channelOf[cid] !== chid) return;
    const first = this.navOrder(cid)[0];
    if (this.current !== cid) {
      delete this.channelOf[cid];
      return;
    }
    if (first) this.selectChannel(cid, first.id);
    if (!secret) this.toast('You were taken out of that channel.', 'info');
  }

  /** Opens a thread beside its channel (over it in a narrow window). */
  openThread(cid: string, id: string) {
    const t = this.communities[cid]?.threads[id];
    if (!t) return;
    const from = document.activeElement as HTMLElement | null;
    const again = !!this.thread;
    if (this.current !== cid || this.channelOf[cid] !== t.channel) this.selectChannel(cid, t.channel);
    if (this.listing) this.before.thread = this.before.list;
    else if (!again) this.before.thread = from;
    this.listing = false;
    this.leavePast(cid, id);
    this.threadOf[cid] = id;
    const m = this.communities[cid].messages[id];
    if (!m || (!m.loaded && !m.loading)) void this.loadNewest(cid, id);
  }

  /** The message box of a channel or thread, for `getElementById`. */
  boxId(cid: string, chid: string): string {
    return this.communities[cid]?.threads[chid] ? 'thread-input' : 'composer-input';
  }

  /** Something other than the members is beside the messages. */
  get panel(): boolean {
    return !!this.thread || this.listing || this.searching || this.forYouOpen;
  }

  /** The members, in place of whatever panel is open; or away with them. */
  toggleMembers() {
    if (this.panel) {
      this.closeThread(false);
      this.closeList(false);
      this.closeSearch(false);
      this.closeForYou(false);
      this.prefs.hideMembers = false;
    } else {
      this.prefs.hideMembers = !this.prefs.hideMembers;
    }
    this.savePrefs();
  }

  /** Closes it; the focus goes back where it was, or to the message it was
   * started on. */
  closeThread(refocus = true) {
    const t = this.thread;
    if (!this.current || !t) return;
    delete this.threadOf[this.current];
    const root = 'id' in t.root ? t.root.id : `q${t.root.pending}`;
    const back = this.before.thread;
    delete this.before.thread;
    if (!refocus) return;
    // What it covered is there again only after this.
    void tick().then(() => focusFirst(back, document.querySelector<HTMLElement>(`li.msg[data-key="${CSS.escape(root)}"]`)));
  }

  /** The list of the channel's threads. */
  openList() {
    this.closeThread(false);
    if (!this.listing) this.before.list = document.activeElement as HTMLElement | null;
    this.listing = true;
  }

  closeList(refocus = true) {
    if (!this.listing) return;
    this.listing = false;
    const back = this.before.list;
    delete this.before.list;
    if (refocus) focusFirst(back);
  }

  /** Starts a thread on a message and opens it. Says what went wrong, for
   * the dialog that asked. */
  async startThread(cid: string, chid: string, root: MessageRef, title: string): Promise<UiError | null> {
    try {
      const s = await api.startThread(cid, chid, root, title);
      this.putThread(cid, s.thread);
      this.applyEntry(cid, s.entry);
      this.modal = null;
      // The dialog gives the focus back first.
      await tick();
      this.openThread(cid, s.thread.id);
      return null;
    } catch (e) {
      return toUiError(e);
    }
  }

  /** Makes a thread a task, or changes its task. */
  async updateTask(cid: string, id: string, change: TaskUpdate): Promise<boolean> {
    try {
      this.applyEntry(cid, await api.updateTask(cid, id, change));
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  /** Who a task in a thread can be given to. */
  readers(cid: string, id: string): Promise<MemberInfo[]> {
    return api.readers(cid, id);
  }

  /** Searches on this computer. Nothing about it is kept or sent. */
  search(cid: string, q: SearchQuery): Promise<SearchPage> {
    return api.search(cid, q);
  }

  private firstSight(cid: string, chid: string, items: MessageItem[]) {
    const mine = ensure(ensure(this.prefs, 'read', () => ({})), cid, () => ({}));
    if (mine[chid] === undefined) {
      mine[chid] = this.freshChannels.has(`${cid}/${chid}`) ? 0 : newestTs(items);
      this.savePrefs();
    }
  }

  /** Marks a channel read up to its newest message. */
  markRead(cid: string, chid: string) {
    if (this.past[`${cid}/${chid}`]) return;
    const items = this.communities[cid]?.messages[chid]?.items;
    if (!items) return;
    const newest = Math.max(newestTs(items), this.communities[cid]?.threads[chid]?.others_ts ?? 0);
    const mine = ensure(ensure(this.prefs, 'read', () => ({})), cid, () => ({}));
    if ((mine[chid] ?? -1) < newest) {
      mine[chid] = newest;
      this.savePrefs();
    }
  }

  // ---- Choosing ----

  selectCommunity(cid: string) {
    if (!this.communities[cid]) return;
    if (this.current !== cid) {
      this.listing = false;
      this.board = false;
    }
    this.current = cid;
    if (!this.channelOf[cid] || !this.channel) {
      const saved = this.prefs.last?.channels?.[cid];
      const list = this.navOrder(cid);
      const pick = list.find((c) => c.id === saved) ?? list.find((c) => c.label === '#general') ?? list[0];
      if (pick) this.channelOf[cid] = pick.id;
    }
    this.rememberPlace();
  }

  selectChannel(cid: string, chid: string) {
    if (!this.communities[cid]) return;
    this.leavePast(cid, chid);
    // Its thread, list and board were the other channel's.
    delete this.threadOf[cid];
    this.listing = false;
    this.board = false;
    this.current = cid;
    this.channelOf[cid] = chid;
    const m = this.communities[cid].messages[chid];
    if (!m || (!m.loaded && !m.loading)) void this.loadNewest(cid, chid);
    this.rememberPlace();
  }

  private rememberPlace() {
    const last = ensure(this.prefs, 'last', () => ({}));
    last.community = this.current ?? undefined;
    const chans = ensure(last, 'channels', () => ({}));
    if (this.current && this.channelOf[this.current]) chans[this.current] = this.channelOf[this.current];
    this.savePrefs();
  }

  /** Alt+Up / Alt+Down. */
  moveChannel(delta: number) {
    const cid = this.current;
    if (!cid) return;
    const list = this.navOrder(cid);
    if (!list.length) return;
    const at = list.findIndex((c) => c.id === this.channelId);
    const next = list[(Math.max(at, 0) + delta + list.length) % list.length];
    this.selectChannel(cid, next.id);
  }

  /** Alt+Shift+Up / Alt+Shift+Down: the next channel with unread messages. */
  moveUnread(delta: number) {
    const cid = this.current;
    if (!cid) return;
    const list = this.navOrder(cid);
    const at = Math.max(
      list.findIndex((c) => c.id === this.channelId),
      0,
    );
    for (let i = 1; i <= list.length; i++) {
      const next = list[(at + delta * i + list.length * i) % list.length];
      if (this.unread(cid, next.id).count > 0 && !this.notices.quiet(cid, next.id)) {
        this.selectChannel(cid, next.id);
        return;
      }
    }
  }

  /** Ctrl+Alt+Up / Ctrl+Alt+Down. */
  moveCommunity(delta: number) {
    if (!this.order.length) return;
    const at = this.current ? this.order.indexOf(this.current) : 0;
    this.selectCommunity(this.order[(Math.max(at, 0) + delta + this.order.length) % this.order.length]);
  }

  // ---- Writing ----

  async send(cid: string, chid: string, text: string): Promise<boolean> {
    const c = this.communities[cid];
    const k = `${cid}/${chid}`;
    const files = [...(this.attached[k] ?? [])];
    if (!c || (!text.trim() && !files.length)) return false;
    const reply = this.replies[k];
    try {
      const message = {
        text,
        reply_to: reply?.ref ?? null,
        mentions: findMentions(text, c.members),
      };
      const e = files.length
        ? await api.postFiles(
            cid,
            chid,
            message,
            files.map((f) => ({ attach: f.handle ?? '', keep_original: f.keepOriginal, alt: f.alt.trim() || null })),
          )
        : await api.post(cid, chid, message);
      const sent = new Set(files.map((f) => f.key));
      const rest = (this.attached[k] ?? []).filter((f) => !sent.has(f.key));
      if (rest.length) this.attached[k] = rest;
      else delete this.attached[k];
      void this.applied(cid, chid, e);
      delete this.replies[`${cid}/${chid}`];
      this.leavePast(cid, chid);
      this.markRead(cid, chid);
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  // ---- Files (spike 9) ----

  /** Adds files to the message being written in a channel. */
  attach(cid: string, chid: string, files: File[]) {
    if (this.isPrivate(cid, chid)) {
      this.toast("Files can't go into a private conversation yet. Send the text alone, or use a channel for the file.", 'error');
      return;
    }
    const k = `${cid}/${chid}`;
    const list = ensure(this.attached, k, () => []);
    const room = Math.max(0, MAX_FILES - list.length);
    if (files.length > room) {
      this.toast(`A message can have at most ${MAX_FILES} files. Send the rest in another message.`, 'error');
    }
    for (const f of files.slice(0, room)) {
      const a = newAttached(++this.attachKey, f);
      list.push(a);
      this.readAttached(cid, k, a.key);
    }
    if (!list.length) delete this.attached[k];
  }

  private readAttached(cid: string, k: string, key: number) {
    const get = () => this.attached[k]?.find((a) => a.key === key);
    this.readingIn = this.readingIn.then(async () => {
      const file = get()?.file;
      if (!file) return;
      try {
        const r = await readIn(cid, file, (done) => {
          const a = get();
          if (a) a.done = done;
          return !!a;
        });
        const a = get();
        if (!r || !a) return;
        a.handle = r.handle;
        a.check = r.check;
        a.name = r.check.name;
        a.preview = r.preview;
        a.state = 'ready';
        this.announce(`${a.name} is ready to send.${r.check.warning ? ` ${r.check.warning}` : ''}`);
      } catch (e) {
        const a = get();
        if (!a) return;
        a.error = toUiError(e);
        a.state = 'failed';
        this.announce(`${a.name}: ${a.error.message}`);
      }
    });
  }

  /** Tries a file that couldn't be read again. */
  retryAttached(cid: string, chid: string, key: number) {
    const k = `${cid}/${chid}`;
    const a = this.attached[k]?.find((x) => x.key === key);
    if (a?.state !== 'failed') return;
    a.state = 'reading';
    a.done = 0;
    a.error = null;
    this.readAttached(cid, k, key);
  }

  /** Takes a file out of the message being written. */
  removeAttached(cid: string, chid: string, key: number) {
    const k = `${cid}/${chid}`;
    const a = this.attached[k]?.find((x) => x.key === key);
    if (!a) return;
    // One still being read notices it is gone and lets go by itself.
    if (a.handle) void api.attachRemove(a.handle).catch(() => undefined);
    this.attached[k] = this.attached[k].filter((x) => x.key !== key);
    if (!this.attached[k].length) delete this.attached[k];
    this.announce(`${a.name} removed.`);
  }

  /** Saves a file into Downloads (getting it first if it isn't here). */
  async saveFile(cid: string, message: MessageRef, f: FileInfo) {
    if (this.saving[f.id]) return;
    this.saving[f.id] = true;
    delete this.savedTo[f.id];
    try {
      const s = await api.saveFile(cid, message, f.index);
      this.savedTo[f.id] = s;
      this.announce(`Saved as ${s.name} in ${s.folder}.`);
    } catch (e) {
      if (toUiError(e).code !== 'file.stopped') this.error(e);
    } finally {
      delete this.saving[f.id];
      const c = this.communities[cid];
      if (c) delete c.downloads[f.id];
    }
  }

  /** Stops a download; what has arrived is kept. */
  async stopFile(cid: string, message: MessageRef, f: FileInfo) {
    try {
      await api.stopFile(cid, message, f.index);
    } catch (e) {
      this.error(e);
    }
  }

  /** Lets an agent open files, or stops it. */
  async setAgentFiles(cid: string, id: string, allowed: boolean) {
    try {
      this.putMember(cid, await api.setAgentFiles(cid, id, allowed));
    } catch (e) {
      this.error(e);
    }
  }

  /** Changes a hosted community's limits on files. */
  async setFileLimits(cid: string, limits: FileLimits): Promise<boolean> {
    try {
      await api.setFileLimits(cid, limits.max_file, limits.max_total);
      await this.refreshOnline(cid);
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  async edit(cid: string, chid: string, target: MessageRef, text: string): Promise<boolean> {
    try {
      await this.applied(cid, chid, await api.edit(cid, chid, target, text));
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  async remove(cid: string, chid: string, target: MessageRef) {
    try {
      await this.applied(cid, chid, await api.deleteMessage(cid, chid, target));
    } catch (e) {
      this.error(e);
    }
  }

  async react(cid: string, chid: string, target: MessageRef, emoji: string, on: boolean) {
    try {
      await this.applied(cid, chid, await api.react(cid, chid, target, emoji, on));
    } catch (e) {
      this.error(e);
    }
  }

  async retry(cid: string, item: number) {
    try {
      await api.retry(cid, item);
      const at = this.communities[cid]?.outbox.find((x) => x.item === item)?.channel;
      if (at && this.isPrivate(cid, at)) await this.freshen(cid, at);
    } catch (e) {
      this.error(e);
    }
  }

  async discard(cid: string, item: number) {
    try {
      await api.discard(cid, item);
      const at = this.communities[cid]?.outbox.find((x) => x.item === item)?.channel;
      if (at && this.isPrivate(cid, at)) await this.freshen(cid, at);
      else this.finish(cid, item);
    } catch (e) {
      this.error(e);
    }
  }

  private finish(cid: string, item: number) {
    let s = this.finished.get(cid);
    if (!s) this.finished.set(cid, (s = new Set()));
    s.add(item);
    const c = this.communities[cid];
    if (c) c.outbox = c.outbox.filter((e) => e.item !== item);
  }

  private async applied(cid: string, chid: string, e: OutboxEntry) {
    if (this.isPrivate(cid, chid)) await this.freshen(cid, chid);
    else this.applyEntry(cid, e);
  }

  /** A command's answer about an outbox item; events stay in charge. */
  private applyEntry(cid: string, e: OutboxEntry) {
    const c = this.communities[cid];
    if (!c || this.finished.get(cid)?.has(e.item)) return;
    if (c.outbox.some((x) => x.item === e.item)) return;
    if (e.status.state === 'discarded' || e.status.state === 'delivered') {
      this.finish(cid, e.item);
      return;
    }
    c.outbox = upsertEntry(c.outbox, e);
  }

  setReply(cid: string, chid: string, r: ReplyTarget | null) {
    const k = `${cid}/${chid}`;
    if (r) this.replies[k] = r;
    else delete this.replies[k];
  }

  draft(cid: string, chid: string): string {
    return this.prefs.drafts?.[cid]?.[chid] ?? '';
  }

  setDraft(cid: string, chid: string, text: string) {
    const mine = ensure(ensure(this.prefs, 'drafts', () => ({})), cid, () => ({}));
    if (text) mine[chid] = text;
    else delete mine[chid];
    this.savePrefs();
  }

  // ---- Community actions ----

  /** Opens (or finds) a DM with these people and switches to it. */
  async openDm(cid: string, people: string[]): Promise<boolean> {
    try {
      const dm = await api.openDm(cid, people);
      this.addChannel(cid, dm);
      this.selectChannel(cid, dm.id);
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  /** A channel a command just made or changed (its event may follow). */
  addChannel(cid: string, ch: ChannelInfo) {
    const c = this.communities[cid];
    if (!c) return;
    const at = c.channels.findIndex((x) => x.id === ch.id);
    if (at >= 0) {
      c.channels[at] = ch;
    } else {
      c.channels.push(ch);
      void (ch.private ? this.freshen(cid, ch.id) : this.loadNewest(cid, ch.id));
    }
  }

  async startHosting(cid: string, quiet = false) {
    // Said at once: it can take 10 s (the router is asked first).
    const at = this.communities[cid];
    if (at?.hosting?.starting) return;
    if (at && !at.hosting?.running) at.hosting = { running: false, starting: true, reach: null, problem: null };
    try {
      const h = await api.startHosting(cid);
      const c = this.communities[cid];
      if (c) c.hosting = h;
      if (this.prefs.hosting) delete this.prefs.hosting[cid];
      this.savePrefs();
      void this.refreshOnline(cid);
    } catch (e) {
      const c = this.communities[cid];
      if (c) c.hosting = { running: false, reach: null, problem: toUiError(e) };
      if (!quiet) this.error(e);
    }
  }

  async stopHosting(cid: string) {
    try {
      const h = await api.stopHosting(cid);
      // (It can't be stopped halfway through starting.)
      if (h.starting) return;
      // The event has said so already. This answer comes after it, and
      // hosting may have been started again since.
      const c = this.communities[cid];
      if (c) c.online = [];
      ensure(this.prefs, 'hosting', () => ({}))[cid] = false;
      this.savePrefs();
    } catch (e) {
      void this.refreshOnline(cid);
      this.error(e);
    }
  }

  /** Communities this computer is hosting now, by name. */
  hostedNow(): string[] {
    return this.order
      .map((id) => this.communities[id])
      .filter((c) => c?.hosting?.running || c?.hosting?.starting)
      .map((c) => c.info.name);
  }

  /** What X does from now on, without doing it. */
  setOnClose(choice: OnClose) {
    this.prefs.onClose = choice;
    this.savePrefs();
  }

  /** The answer to the first X: remembered, then done. */
  async chooseOnClose(choice: OnClose) {
    this.setOnClose(choice);
    this.show(null);
    try {
      // At once: the save above waits a moment, and Pooch may be gone.
      await api.setPrefs($state.snapshot(this.prefs));
      if (choice === 'keep') await api.hideWindow();
      else if (this.unsent.length) this.show({ kind: 'closing' });
      else await api.closeWindow();
    } catch (e) {
      this.error(e);
    }
  }

  async refreshOnline(cid: string) {
    const c = this.communities[cid];
    if (!c?.info.hosted_here) return;
    const asked = c.hosting;
    try {
      const st = await api.hostingStatus(cid);
      const cc = this.communities[cid];
      // (Hosting may have started or stopped since: then this is old.)
      if (cc && cc.hosting === asked) {
        cc.online = st.online;
        cc.hosting = st.hosting;
        cc.storage = st.file_limits ? { limits: st.file_limits, used: st.files_used } : null;
      }
    } catch {
      // The member list just shows no presence.
    }
  }

  async setOffline(cid: string, offline: boolean) {
    try {
      await api.setOffline(cid, offline);
    } catch (e) {
      this.error(e);
    }
  }

  /** After starting or joining: add it and choose it. (Your name went
   * with the create or join, as your signed profile.) */
  adopt(s: Snapshot, look?: { color?: string; emoji?: string }) {
    this.addSnapshot(s);
    const id = s.info.id;
    if (look) ensure(this.prefs, 'looks', () => ({}))[id] = look;
    this.savePrefs();
    void this.refreshPresence(id);
    void this.refreshModeration(id);
    void this.refreshCode(id);
    void Promise.all(s.channels.map((ch) => this.loadNewest(id, ch.id))).then(() => this.loadThreads(id));
    this.selectCommunity(id);
    this.screen = 'main';
    // `s` can be minutes old ("… is ready" waits for a click), and what
    // happened since had nowhere to go.
    if (this.heard.has(id)) void this.reload(id);
  }

  // ---- People and agents (spike 7) ----

  /** A member the Rust side just returned. */
  private putMember(cid: string, m: MemberInfo) {
    const c = this.communities[cid];
    if (!c) return;
    const at = c.members.findIndex((x) => x.person.id === m.person.id);
    if (at >= 0) c.members[at] = m;
    else c.members.push(m);
    if (m.is_you) c.me = m;
  }

  /** Sets your name (and avatar) here; everyone in the community sees it. */
  async setProfile(cid: string, name: string, avatar: string | null): Promise<boolean> {
    try {
      this.putMember(cid, await api.setProfile(cid, name, avatar));
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  /** Your private nickname for someone (only on this computer). */
  async setNickname(cid: string, id: string, nickname: string | null): Promise<boolean> {
    try {
      this.putMember(cid, await api.setNickname(cid, id, nickname));
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  /** Whether the numbers you compared with someone matched; null forgets it.
   * Only on this computer, and what changes for others comes as events. */
  async setCheck(cid: string, id: string, matched: boolean | null): Promise<boolean> {
    try {
      this.putMember(cid, await api.setCheck(cid, id, matched));
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  async setAppearOffline(cid: string, hidden: boolean) {
    try {
      await api.setAppearOffline(cid, hidden);
      const c = this.communities[cid];
      if (c) c.appearOffline = hidden;
    } catch (e) {
      this.error(e);
    }
  }

  /** The window's inactivity timer: idle or back, everywhere. */
  async setIdle(idle: boolean) {
    try {
      await api.setIdle(idle);
    } catch {
      // Presence is best effort.
    }
  }

  async setTopic(cid: string, chid: string, topic: string): Promise<boolean> {
    try {
      this.addChannel(cid, await api.setTopic(cid, chid, topic));
      return true;
    } catch (e) {
      this.error(e);
      return false;
    }
  }

  async pauseAgent(cid: string, id: string, paused: boolean) {
    try {
      this.putMember(cid, await api.pauseAgent(cid, id, paused));
      this.toast(paused ? 'Paused. It can still read, but not post.' : 'Running again.');
    } catch (e) {
      this.error(e);
    }
  }

  async muteAgent(cid: string, id: string, muted: boolean) {
    try {
      this.putMember(cid, await api.muteAgent(cid, id, muted));
      this.toast(muted ? 'Muted everywhere in this community.' : 'Unmuted.');
    } catch (e) {
      this.error(e);
    }
  }

  async answerApproval(cid: string, chid: string, id: string, approve: boolean) {
    try {
      this.applyEntry(cid, await api.answerApproval(cid, chid, id, approve));
      this.announce(approve ? 'Approved.' : 'Denied.');
    } catch (e) {
      this.error(e);
    }
  }

  // ---- Keeping order (spike 10) ----

  /** The banned list, what waits for the owner, and clean-ups going on. */
  async refreshModeration(cid: string) {
    const mod = this.moderates(cid);
    try {
      const [banned, reviews, cleanUps] = await Promise.all([
        mod ? api.banned(cid) : [],
        api.reviews(cid),
        mod ? api.cleanUps(cid) : [],
      ]);
      const c = this.communities[cid];
      if (!c) return;
      c.banned = banned;
      c.reviews = reviews;
      c.cleanUps = cleanUps;
    } catch {
      // Not shown; the next change asks again.
    }
  }

  /** Does something about a person. Returns what went wrong, for the
   * dialog that asked. */
  private async moderate(cid: string, act: () => Promise<MemberInfo>, words: (name: string, m: MemberInfo) => string) {
    try {
      const m = await act();
      this.putMember(cid, m);
      this.toast(words(this.nameOf(cid, m.person), m));
      void this.refreshModeration(cid);
      return null;
    } catch (e) {
      return toUiError(e);
    }
  }

  /** What to add while the server can't be asked about the links yet. */
  private linksLater(cid: string, linksOff: boolean): string {
    const later = linksOff && this.communities[cid]?.connection.state !== 'online';
    return later ? ` ${linksWords({ state: 'waiting' })}` : '';
  }

  removeMember(cid: string, id: string, linksOff: boolean): Promise<UiError | null> {
    return this.moderate(
      cid,
      () => api.removeMember(cid, id, linksOff),
      (name) => `Removed ${name}.${this.linksLater(cid, linksOff)}`,
    );
  }

  banMember(cid: string, id: string, del: DeleteWindow | null, linksOff: boolean): Promise<UiError | null> {
    return this.moderate(
      cid,
      () => api.banMember(cid, id, del, linksOff),
      (name) => `Banned ${name}.${this.linksLater(cid, linksOff)}`,
    );
  }

  unbanMember(cid: string, id: string): Promise<UiError | null> {
    return this.moderate(
      cid,
      () => api.unbanMember(cid, id),
      (name) => `Lifted the ban on ${name}.`,
    );
  }

  setRole(cid: string, id: string, role: GivenRole): Promise<UiError | null> {
    return this.moderate(
      cid,
      () => api.setRole(cid, id, role),
      (name, m) => `${name} is now ${aRole(m.role)}.`,
    );
  }

  /** The owner's answer about someone in a review. */
  decideReview(cid: string, id: string, uphold: boolean): Promise<UiError | null> {
    return this.moderate(
      cid,
      () => api.decideReview(cid, id, uphold),
      (name, m) => (!uphold ? `${name} stays.` : m.banned ? `${name} is banned.` : `${name} is removed.`),
    );
  }

  /** Turns off every open invite link; the server's answer is an event. */
  async turnOffLinks(cid: string): Promise<UiError | null> {
    try {
      await api.turnOffLinks(cid);
      const later = this.linksLater(cid, true).trim();
      if (later) this.toast(later);
      return null;
    } catch (e) {
      return toUiError(e);
    }
  }

  /** Stops deleting a banned person's messages. */
  async stopCleanUp(cid: string, id: string) {
    try {
      await api.stopCleanUp(cid, id);
    } catch (e) {
      this.error(e);
    }
  }

  private onCleanUp(cid: string, now: CleanUp) {
    const c = this.communities[cid];
    const at = c.cleanUps.findIndex((x) => x.who.id === now.who.id);
    if (now.state === 'working') {
      if (at >= 0) c.cleanUps[at] = now;
      else c.cleanUps.push(now);
      return;
    }
    if (at >= 0) c.cleanUps.splice(at, 1);
    const words = cleanUpWords(now, this.nameOf(cid, now.who));
    if (words) this.toast(words);
  }

  private setConnection(cid: string, status: ConnectionStatus) {
    const c = this.communities[cid];
    if (!c) return;
    const was = c.ended;
    c.lastOnline = lastOnline(c, status);
    c.connection = status;
    if (status.state !== 'online') c.catchingUp = true;
    if (status.state === 'ended') {
      c.ended = { how: status.how, message: status.message };
      // You left: what you muted there goes too (spike 13).
      this.notices.forget(cid);
      c.presence = {};
      c.online = [];
      c.banned = [];
      c.cleanUps = [];
      if (was?.how !== status.how) this.announce(`${endedWords(status.how, c.info.name).title}.`);
    } else if (status.state === 'online' && was) {
      c.ended = null;
      void this.reload(cid);
    }
  }

  /** Asks once whether you're still out. */
  async checkAgain(cid: string) {
    const c = this.communities[cid];
    if (!c?.ended || c.checking) return;
    const how = c.ended.how;
    c.checking = true;
    try {
      await api.checkAgain(cid);
      // One attempt is made; it ends in one of these two either way.
      for (const until = Date.now() + CHECK_FOR; Date.now() < until; ) {
        await new Promise((r) => setTimeout(r, 250));
        const s = await api.connection(cid);
        if (s.state !== 'online' && s.state !== 'ended') continue;
        this.setConnection(cid, s);
        if (s.state === 'ended' && s.how === how) this.toast('Nothing has changed.');
        break;
      }
    } catch (e) {
      this.error(e);
    } finally {
      const now = this.communities[cid];
      if (now) now.checking = false;
    }
  }

  /** Comes back with a new invite link after a removal. */
  async rejoin(cid: string, link: string): Promise<UiError | null> {
    try {
      const s = await api.rejoin(cid, link);
      const c = this.communities[cid];
      if (c) c.ended = null;
      this.adopt(s);
      this.toast(`You're back in ${s.info.name}.`);
      return null;
    } catch (e) {
      return toUiError(e);
    }
  }

  /** Puts messages a moderator removed on screen, all together. */
  private showRemoved() {
    if (this.removedTimer) clearTimeout(this.removedTimer);
    this.removedTimer = null;
    for (const [k, gone] of this.removed) {
      const [cid, chid] = k.split('/');
      const cm = this.communities[cid]?.messages[chid];
      for (const list of [cm, this.past[k]]) {
        if (list?.loaded) list.items = list.items.map((x) => gone.get(x.id) ?? x);
      }
    }
    this.removed.clear();
  }

  private upsertApproval(cid: string, chid: string, a: ApprovalInfo) {
    const cm = this.communities[cid]?.messages[chid];
    if (!cm?.loaded) return;
    const at = cm.approvals.findIndex((x) => x.id === a.id);
    if (at >= 0) cm.approvals[at] = a;
    else cm.approvals.push(a);
  }

  // ---- Events ----

  handle(e: UiEvent) {
    switch (e.kind) {
      case 'hosting': {
        const c = this.communities[e.community];
        if (c) c.hosting = e.hosting;
        if (e.hosting.running) void this.refreshOnline(e.community);
        return;
      }
      case 'resync':
        void this.reload(e.community);
        return;
      case 'closing':
        // Saying so again tells Rust that the question is on screen.
        void api.setUnsent(true).catch(() => undefined);
        this.show({ kind: 'closing' });
        return;
      case 'ask_close':
        // Nothing to keep running for before there is a community.
        if (this.screen !== 'main' || !this.current) {
          void api.closeWindow().catch((x) => this.error(x));
          return;
        }
        // (As above: this tells Rust that the question is on screen.)
        void api.setUnsent(this.unsent.length > 0).catch(() => undefined);
        this.show({ kind: 'on-close' });
        return;
      case 'open':
        void this.openPlace(e.place);
        return;
      case 'community':
        this.onEvent(e.community, e.event);
    }
  }

  /** Shows what a notification was about (spike 13), as far as it is still
   * there: the message, else its channel or thread, else the community. */
  async openPlace({ community: cid, channel, message }: Place) {
    if (!cid || !this.communities[cid] || this.screen !== 'main') return;
    if (this.modal?.kind !== 'closing' && this.modal?.kind !== 'on-close') this.modal = null;
    const home = channel ? this.home(cid, channel) : null;
    if (!home || !channel) {
      this.selectCommunity(cid);
      return;
    }
    const t = this.communities[cid].threads[channel];
    const place = { id: channel, label: t?.title ?? home.label, parent: t ? home.id : null };
    // (If the message is gone, that is said, and its channel opens.)
    if (message && (await this.goTo(cid, place, message))) return;
    if (t) this.openThread(cid, channel);
    else this.selectChannel(cid, channel);
  }

  private upsertMessage(cid: string, chid: string, m: MessageItem, append: boolean) {
    const c = this.communities[cid];
    const cm = c?.messages[chid];
    const old = this.past[`${cid}/${chid}`];
    const was = old?.items.findIndex((x) => x.id === m.id) ?? -1;
    if (old && was >= 0) old.items[was] = m;
    if (!cm || !cm.loaded) return false;
    const at = cm.items.findIndex((x) => x.id === m.id);
    if (at >= 0) cm.items[at] = m;
    else if (append) cm.items.push(m);
    else return false;
    return true;
  }

  /** An event about a private conversation. True: that is all there is to
   * do about it. */
  private onPrivate(cid: string, ev: PoochEvent): boolean {
    const look = (chid: string) => {
      if (!this.isPrivate(cid, chid)) return false;
      void this.freshen(cid, chid);
      return true;
    };
    switch (ev.type) {
      case 'message': {
        if (!this.isPrivate(cid, ev.channel)) return false;
        const k = `${cid}/${ev.channel}`;
        this.news.set(k, (this.news.get(k) ?? new Set()).add(ev.message.id));
        return look(ev.channel);
      }
      case 'edited':
      case 'reaction':
        if (!this.isPrivate(cid, ev.channel)) return false;
        this.notices.changed(cid, ev.channel, ev.message);
        return look(ev.channel);
      case 'outbox': {
        const s = ev.item.status;
        const ours = look(ev.item.channel);
        if (ours && s.state === 'not_sent' && ev.item.kind === 'message') this.announce(`A message wasn't sent: ${s.reason}`);
        return ours;
      }
      case 'private_changed':
        for (const chid of ev.channels) look(chid);
        return true;
      case 'private_notes':
        void this.refreshPrivate(cid);
        return true;
      default:
        return false;
    }
  }

  private onEvent(cid: string, ev: PoochEvent) {
    this.heard.set(cid, (this.heard.get(cid) ?? 0) + 1);
    const c = this.communities[cid];
    if (!c) return;
    if (this.privately && this.onPrivate(cid, ev)) return;
    if (!['file', 'presence', 'connection', 'reaction'].includes(ev.type)) this.changed[cid] = (this.changed[cid] ?? 0) + 1;
    if (['member_changed', 'channel_changed', 'reviews', 'caught_up'].includes(ev.type)) this.refreshPeople(cid);
    switch (ev.type) {
      case 'message': {
        if (c.messages[ev.channel]?.loaded) {
          this.upsertMessage(cid, ev.channel, ev.message, true);
        } else if (!c.threads[ev.channel]) {
          void this.loadNewest(cid, ev.channel);
        }
        this.onNewMessage(cid, ev.channel, ev.message);
        return;
      }
      case 'edited':
      case 'reaction':
        this.notices.changed(cid, ev.channel, ev.message);
        // It may have threads, which show it on top.
        for (const m of Object.values(c.messages)) if (m.root?.id === ev.message.id) m.root = ev.message;
        if (ev.message.deleted && ev.message.removed_by) {
          const k = `${cid}/${ev.channel}`;
          const gone = this.removed.get(k) ?? new Map<string, MessageItem>();
          this.removed.set(k, gone.set(ev.message.id, ev.message));
          this.removedTimer ??= setTimeout(() => this.showRemoved(), REMOVED_EVERY);
          return;
        }
        this.upsertMessage(cid, ev.channel, ev.message, false);
        return;
      case 'thread':
        this.putThread(cid, ev.thread);
        return;
      case 'task_change': {
        const cm = c.messages[ev.thread];
        this.notices.task(cid, ev.thread, ev.change);
        if (cm?.loaded && !cm.changes.some((x) => x.id === ev.change.id)) cm.changes.push(ev.change);
        if (this.current === cid && this.threadOf[cid] === ev.thread && ev.change.by.name !== 'you') {
          this.announce(changeWords(ev.change, (p) => this.nameOf(cid, p)).join('. '));
        }
        return;
      }
      case 'unlocked':
        void this.loadNewest(cid, ev.channel);
        void this.loadThreads(cid, [ev.channel]);
        if (this.threadOf[cid] && c.threads[this.threadOf[cid]]?.channel === ev.channel) void this.loadNewest(cid, this.threadOf[cid]);
        return;
      case 'member_changed': {
        const old = c.members.find((m) => m.person.id === ev.member.person.id);
        const bans = !!old?.banned !== !!ev.member.banned;
        const role = !!old && ev.member.is_you && old.role !== ev.member.role;
        this.putMember(cid, ev.member);
        if (role && ev.member.role !== 'removed' && old.role !== 'removed' && !c.ended) {
          this.toast(`You're now ${aRole(ev.member.role)} in ${c.info.name}.`);
        }
        // What counts in a thread can change with who is here.
        if (!!old && (old.role === 'removed') !== (ev.member.role === 'removed')) void this.loadThreads(cid);
        if (role || (bans && this.moderates(cid))) void this.refreshModeration(cid);
        return;
      }
      case 'channel_changed': {
        const at = c.channels.findIndex((x) => x.id === ev.channel.id);
        if (at >= 0) {
          c.channels[at] = ev.channel;
          if (ev.channel.private) void this.freshen(cid, ev.channel.id);
        } else {
          this.freshChannels.add(`${cid}/${ev.channel.id}`);
          c.channels.push(ev.channel);
          // Someone who just joined can be here before the channels are.
          if (this.current === cid && !this.channel) this.selectCommunity(cid);
          if (ev.channel.private) return void this.freshen(cid, ev.channel.id);
          void this.loadNewest(cid, ev.channel.id).then(() => this.loadThreads(cid, [ev.channel.id]));
        }
        return;
      }
      case 'channel_gone':
        this.dropChannel(cid, ev.channel);
        return;
      case 'outbox': {
        const s = ev.item.status.state;
        // What it removed shows before it stops waiting, so nothing flashes.
        if (ev.item.kind === 'delete') this.showRemoved();
        if (s === 'discarded' && ev.item.thread) this.dropThread(cid, ev.item.thread);
        if (s === 'discarded' || s === 'delivered') this.finish(cid, ev.item.item);
        else if (!this.finished.get(cid)?.has(ev.item.item)) c.outbox = upsertEntry(c.outbox, ev.item);
        if (s === 'not_sent' && ev.item.kind === 'message') {
          this.announce(`A message wasn't sent: ${ev.item.status.state === 'not_sent' ? ev.item.status.reason : ''}`);
        }
        return;
      }
      case 'connection':
        this.setConnection(cid, ev.status);
        return;
      case 'caught_up':
        c.catchingUp = false;
        this.notices.caughtUp(cid);
        if (c.code?.status === 'on_its_way') void this.refreshCode(cid);
        return;
      case 'device_news':
        this.putDevices(cid, ev.news, true);
        return;
      case 'code': {
        const was = c.code?.replacing?.state;
        const now = ev.code.replacing?.state;
        this.putCode(cid, ev.code);
        // (The dialog says it itself, if it is still open.)
        if (was !== 'waiting' || now === 'waiting' || this.modal?.kind === 'replace-code') return;
        if (now === 'refused') this.toast(`${c.info.name} didn't take your new recovery code. Settings says what to do.`, 'error');
        else this.toast(`${c.info.name} has your new recovery code, and the old one doesn't work any more. Save the new one in Settings.`);
        return;
      }
      case 'doctor_warning': {
        if (!c.warnings.some((w) => w.code === ev.finding.code)) c.warnings.push(ev.finding);
        if (ev.finding.level === 'problem') this.toast(ev.finding.message, 'error');
        return;
      }
      case 'presence':
        this.presenceHeard.set(cid, (this.presenceHeard.get(cid) ?? 0) + 1);
        c.presence = c.ended ? {} : Object.fromEntries(ev.here.map((p) => [p.id, p.presence]));
        return;
      case 'reviews': {
        const known = new Set(c.reviews.map((r) => r.text));
        c.reviews = ev.reviews;
        this.notices.undecided(cid, ev.reviews.filter((r) => r.you_decide).map((r) => r.text));
        for (const r of ev.reviews) {
          if (known.has(r.text) || !r.you_decide) continue;
          this.announce(r.text);
          this.notices.review(cid, r.text);
        }
        return;
      }
      case 'links_off': {
        const words = linksWords(ev.links);
        if (words) this.toast(words, ev.links.state === 'refused' ? 'error' : 'info');
        return;
      }
      case 'clean_up':
        this.onCleanUp(cid, ev.clean_up);
        return;
      case 'file':
        c.downloads[ev.id] = ev.progress;
        return;
      case 'approval': {
        const known = c.messages[ev.channel]?.approvals.some((a) => a.id === ev.approval.id);
        this.upsertApproval(cid, ev.channel, ev.approval);
        const a = ev.approval;
        if (a.status.state !== 'pending') this.notices.answered(cid, a.id);
        if (!known && a.you_can_answer && a.status.state === 'pending') {
          const who = this.nameOf(cid, a.agent);
          this.announce(`${who} asks for approval: ${a.summary}`);
          this.notices.approval(cid, ev.channel, a);
        }
        return;
      }
    }
  }

  private onNewMessage(cid: string, chid: string, m: MessageItem) {
    if (m.mine) return;
    const here = this.current === cid && (this.communities[cid].threads[chid] ? this.threadOf[cid] === chid : this.channelId === chid);
    if (here) this.announce(`${this.nameOf(cid, m.author)}: ${messageLine(m)}`);
    this.notices.message(cid, chid, m);
  }

  // ---- Small things ----

  announce(text: string) {
    // Re-set so the same words are read again.
    this.announcement = '';
    queueMicrotask(() => (this.announcement = text.slice(0, 300)));
  }

  toast(text: string, tone: 'info' | 'error' = 'info') {
    const id = ++this.toastId;
    this.toasts = [...this.toasts, { id, text, tone }];
    setTimeout(() => (this.toasts = this.toasts.filter((t) => t.id !== id)), tone === 'error' || text.length > 80 ? 8000 : 4000);
  }

  error(e: unknown) {
    const u = toUiError(e);
    this.toast(u.action ? `${u.message} ${u.action}` : u.message, 'error');
  }

  savePrefs() {
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      void api.setPrefs($state.snapshot(this.prefs)).catch((e) => this.error(e));
    }, 300);
  }

  setTheme(theme: 'dark' | 'light' | 'system') {
    this.prefs.theme = theme;
    this.savePrefs();
  }
}

export const app = new AppState();
