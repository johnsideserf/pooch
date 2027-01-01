// A pretend Rust side, for `pnpm dev:mock`, Playwright and component
// tests. It answers the same commands (src-tauri/src/commands.rs) with
// the same shapes and sends the same events, from an in-memory model.
// It is never part of the real app: main.ts loads it only in mock mode.
//
// Hooks for tests (window.__poochMock): take the network down or up,
// make waiting posts run out of time, have someone else post, have an
// agent ask for approval, and have someone come online, join, change
// their name or be banned.
//
// Spike 7: names follow the Rust rules in a simplified way (chosen name,
// else key name; a longer ID after it if somebody else's looks the same).
// Spike 14: who looks like whom (lookalikes.ts) and the badges (badge.ts)
// are worked out as in pooch-auth, against the same examples.
//
// Spike 9: files are handed over in slices, checked, uploaded and saved
// in steps, so tests can stop anywhere (`holdUploads`, `holdDownloads`,
// `uploadTo`, `failUploads`). Nothing is saved for real.
//
// Spike 10: who may do what follows the Rust rules (moderators and up, not
// above your own role; never the owner or yourself). Hooks: `yourRole`,
// `personRole`, `youAre` (removed or banned, or back), `moderatorRemoves`,
// `quarrel` (a mutual ban or removal), `posts` (many messages at once) and
// `holdCleanUps`. An invite link with "old" in it was made before you were
// removed.
//
// Spike 11: search (search.ts), downloaded files kept here, and closing the
// window. Hooks: `closing` (someone presses the window's close button),
// `edits`, `gaps` (messages that can't be read or haven't arrived) and
// `searches` (how many there were).
//
// Spike 12: threads and tasks (threads.ts). Hooks: `threads` (a few, with
// tasks), `threadBy` and `taskBy` (somebody else starts one or changes its
// task) and `manyThreads`; `incoming` also takes a thread's title as the
// channel.
//
// Spike 16: your devices. Hooks: `devicesAdded` and `deviceGone` (another
// device of yours adds or removes some).
//
// Spike 17: recovery codes (recovery.ts). The first community's is saved
// already; one you start or join has one waiting. `lost()` is a community
// that this computer doesn't know, to get back into: its address and code
// are in `lostSheet()`. Hooks: `unreachable`, `recoverFails`, `dropAnswer`,
// `holdReplacing` with `settleReplacing`, `ownerUnsaved`, `codeUsed`
// (somebody used your code elsewhere) and `deviceLeaving`. `calls` never
// has a code in it.

import { sizeWords } from '../files';
import { alike, misleading } from '../lookalikes';
import { cleanCode } from '../recovery';
import { badgeOf } from './badge';
import { bytesOf, checkOf, fileInfo, numbered, type Handed } from './files';
import { change, newCode, parseCode, sheetOf, thiefChanges, type MockChange, type MockCode } from './recovery';
import { search } from './search';
import { changeInfo, checkTask, checkTitle, setOf, threadInfo, type MockThread } from './threads';
import type {
  ApprovalInfo,
  AttachedFile,
  BannedPerson,
  Caution,
  ChannelInfo,
  CleanUp,
  CodeInfo,
  CodeSheet,
  CommunityInfo,
  ConnectionStatus,
  DeleteWindow,
  DeviceInfo,
  DeviceNews,
  DeviceNewsItem,
  DeviceRef,
  DoctorFinding,
  EndedHow,
  FileInfo,
  FileLimits,
  GivenRole,
  Hosting,
  KeptFiles,
  LinksOff,
  MemberInfo,
  MessageItem,
  MessagePage,
  MessageRef,
  ModLogEntry,
  ModOffers,
  NewMessage,
  OutboxEntry,
  OutboxKind,
  PeopleWhat,
  Person,
  Place,
  ForYou,
  Prefs,
  Presence,
  PrivateDo,
  PrivateInfo,
  PrivateMark,
  PrivateNotes,
  DeleteHere,
  Recovering,
  Review,
  Role,
  Saved,
  SearchQuery,
  Snapshot,
  StartedThread,
  TaskUpdate,
  ThreadInfo,
  UiError,
  UiEvent,
} from '../types';

export type Emit = (e: UiEvent) => void;

/** The order in which the window hears of what happened: as it happened,
 * everything twice, late, each bunch backwards, or all mixed up. */
export type Muddle = 'straight' | 'twice' | 'late' | 'backwards' | 'shuffled';

interface Community {
  info: CommunityInfo;
  me: MemberInfo;
  members: MemberInfo[];
  channels: ChannelInfo[];
  messages: Map<string, MessageItem[]>;
  /** Threads (spike 12), by ID; what's said in them is in `messages`. */
  threads: Map<string, MockThread>;
  outbox: OutboxEntry[];
  /** What each queued item does when it goes out. */
  actions: Map<number, () => void>;
  connection: ConnectionStatus;
  hosting: Hosting;
  online: string[];
  history: boolean;
  /** Who's around (members' view, from the server). */
  presence: Map<string, Presence>;
  appearOffline: boolean;
  /** Approval requests by channel. */
  approvals: Map<string, ApprovalInfo[]>;
  limits: FileLimits;
  /** The moderation log, newest first. */
  log: ModLogEntry[];
  /** For the quiet lines; `channel` is null for the main one. */
  happened: {
    id: string;
    ts: number;
    channel: string | null;
    what: PeopleWhat;
    who: string;
    by: string | null;
    signed_by?: string;
    void?: boolean;
  }[];
  /** Who banned someone, and when, by the banned person's ID. */
  bans: Map<string, { by: string; ts: number }>;
  /** Removals and bans waiting for the owner. */
  quarrels: { by: string; target: string; remove: boolean }[];
  /** Messages still to delete, by the banned person's ID. */
  cleanUps: Map<string, { left: { chid: string; id: string }[]; done: number }>;
  /** Invite links that still work. */
  openLinks: number;
  links: LinksOff;
  /** The most downloaded files may take on this computer. */
  keep: number;
  /** Your devices, first to last, and what happened to them that you
   * haven't answered (spike 16), with its turn. */
  devices: DeviceInfo[];
  deviceNews: { turn: number; item: DeviceNewsItem }[];
  deviceTurn: number;
  /** Your recovery code here, and what your devices changed (spike 17). */
  recovery: MockCode;
  changes: MockChange[];
}

const RANK: Record<Role, number> = { owner: 3, admin: 2, mod: 1, member: 0, removed: 0 };

const ENDED: Record<EndedHow, string> = {
  removed: "You've been removed from this community. You can come back if someone there sends you a new invite link.",
  banned: "You've been banned from this community.",
  agent_stopped: "This agent has stopped: the person who runs it isn't in the community any more.",
  device_removed: "This device was removed from your account in this community. It gets nothing new, and it can't be added again.",
  recovered: "Your recovery code was used in this community, so this device isn't on your account there any more.",
};

/** Files for a pretend message: a name, and whatever else matters. */
export type PretendFile = Partial<FileInfo> & Pick<FileInfo, 'name'>;

const MB = 1024 * 1024;

const MINUTE = 60_000;

/** The name someone chose, or their owner gave them (agents); null if they
 * have neither. */
function plainName(m: MemberInfo): string | null {
  const name = m.is_agent ? /\((.+)\)$/.exec(m.person.key_name ?? '')?.[1] : m.profile_name;
  return name || null;
}

const same = (a: string | null | undefined, b: string | null | undefined) => !!a && !!b && alike(a, b);

const DAY = 86_400_000;

function fail(code: string, message: string, action = ''): UiError {
  return { code, message, action };
}

let seed = 0x2f6e2b1;
/** A fake 64-hex ID, the same sequence every run (xorshift32). */
function hexId(prefix: string): string {
  let out = prefix;
  while (out.length < 64) {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    out += (seed >>> 0).toString(16).padStart(8, '0');
  }
  return out.slice(0, 64);
}

/** The short form people see: the first six hex digits after the prefix. */
function short(id: string): string {
  return id.slice(2, 8);
}

/** One of your devices, by the start of its key. (Not from `hexId`, which
 * would change every ID after it.) */
function device(start: string, name: string | null, more: Partial<DeviceInfo> = {}): DeviceInfo {
  const none = { this_one: false, added_ts: null, added_by: null, learned_ts: null, new: false };
  return { key: start.padEnd(64, '0'), id: `device-${start}`, name, ...none, ...more };
}

/** How many changes to your devices are described; the rest are counted. */
const NEWS_SHOWN = 5;

export class MockBackend {
  communities = new Map<string, Community>();
  order: string[] = [];
  prefs: Prefs = {};
  online = true;
  notifications: { title: string; body: string; to: Place }[] = [];
  /** Every command the window called, in order (for tests). */
  calls: { cmd: string; args: Record<string, unknown> }[] = [];
  /** People's direct messages are private conversations. */
  privately = false;
  muddle: Muddle = 'straight';
  /** So many of the next writes find the disk full. */
  failWrites = 0;
  /** Why the next private message isn't sent after all. */
  private wontGo: string | null = null;
  private privateNotes: PrivateNotes = { lines: [], trouble: null };
  /** Events that haven't arrived yet. */
  private underway = 0;
  private bunch: (() => void)[] = [];
  /** Coming back online stays at "getting what was missed" while this is
   * on (spike 13); `caughtUp` ends it. */
  holdCatchUp = false;
  /** Hosting that starts stays "starting" while this is set. */
  holdHosting = false;
  titles: string[] = [];
  /** Milliseconds before a message "goes out" when online. */
  delay = 150;
  /** Files being attached, by handle. */
  handed = new Map<string, Handed>();
  /** What was posted with files, in order (for tests). */
  posted: AttachedFile[][] = [];
  /** Names in the pretend Downloads folder. */
  downloads: string[] = [];
  /** Uploads or downloads stay where they are while this is on. */
  holdUploads = false;
  holdDownloads = false;
  private uploading = new Set<number>();
  /** Files of messages that aren't confirmed yet, by message ID. */
  private heldFiles = new Map<string, FileInfo[]>();
  /** Downloads going on, by file ID: how to stop one. */
  private fetching = new Map<string, () => void>();
  /** How many searches there were, never what for. */
  searches = 0;
  /** What searches say is missing. */
  gaps = { unreadable: 0, missing: false };
  /** Whether closing the window asks first, as the window last said. */
  unsent = false;
  /** The window was closed. */
  closed = false;
  /** There is an icon in the tray (`?tray`; not on Linux). */
  tray = false;
  /** The window is hidden, and Pooch goes on. */
  hidden = false;
  /** Clean-ups stay where they are while this is on. */
  holdCleanUps = false;
  /** Nobody answers while a code is being used. */
  unreachable = false;
  /** What the server says to whoever uses a code, instead of looking. */
  recoverFails: UiError | null = null;
  /** The line drops while the code is being used: before the community had
   * it, or after, so that only the answer is lost. Once. */
  dropAnswer: 'before' | 'after' | null = null;
  /** Replacing a code stays at waiting while this is on. */
  holdReplacing = false;
  /** Another community's owner hasn't saved their code. */
  ownerUnsaved = false;
  private elsewhere: Community | null = null;
  private codeTurn = 0;
  /** The community doesn't hear that the owner saved the code, until
   * `codeHeard`. */
  holdHeard = false;
  private codes = 0;
  private asked: Community | null = null;
  private askedTurn = 0;
  /** A recovery whose answer got lost. */
  private lostAnswer: Community | null = null;
  private item = 1;
  private msg = 1;
  private emit: Emit;

  constructor(emit: Emit) {
    this.emit = emit;
  }

  // ---- Model helpers ----

  private c(id: unknown): Community {
    const c = typeof id === 'string' ? this.communities.get(id) : undefined;
    if (!c) throw fail('app.not_open', "That community isn't open.", 'Choose it again from the list.');
    return c;
  }

  private ch(c: Community, id: unknown): ChannelInfo {
    const ch = c.channels.find((x) => x.id === id);
    if (!ch) throw fail('input.not_found', "That channel doesn't exist any more.", '');
    return ch;
  }

  /** A channel, or a thread (by the ID it has or had) as one. */
  private place(c: Community, id: unknown): ChannelInfo {
    const t = [...c.threads.values()].find((x) => x.id === id || x.was === id);
    if (!t) return this.ch(c, id);
    const home = this.ch(c, t.channel);
    return { ...home, id: t.id, kind: 'thread', label: `"${t.title}" in ${home.label}`, name: t.title, topic: '', can_manage: false, parent: home.id };
  }

  private places(c: Community): ChannelInfo[] {
    return [...c.channels, ...[...c.threads.keys()].map((id) => this.place(c, id))];
  }

  // ---- Threads and tasks (spike 12) ----

  private byId(c: Community): (id: string) => Person {
    return (id) => this.person(this.member(c, id), c.me);
  }

  private thread(c: Community, t: MockThread): ThreadInfo {
    const waiting = c.outbox
      .filter((e) => e.kind === 'task' && e.channel === t.id && e.status.state === 'sending')
      .map((e) => ({ ts: e.queued_at, set: setOf(e) }));
    return threadInfo(t, c.messages.get(t.id) ?? [], waiting, c.me.person.id, this.byId(c));
  }

  private threadChanged(c: Community, id: string) {
    const t = c.threads.get(id);
    if (t) this.send(c, { type: 'thread', thread: this.thread(c, t) });
  }

  private startThread(c: Community, chid: string, root: MessageRef, title: unknown): StartedThread {
    const ch = this.ch(c, chid);
    if (c.connection.state === 'ended') throw fail('member.removed', c.connection.message, '');
    const good = checkTitle(title);
    if (typeof good !== 'string') throw fail(...good);
    const t: MockThread = { id: hexId('00'), was: null, channel: ch.id, root, title: good, by: c.me.person.id, ts: Date.now(), waiting: true, changes: [] };
    c.threads.set(t.id, t);
    c.messages.set(t.id, []);
    const e = this.entry(c, ch.id, 'thread', good, root, null);
    e.thread = t.id;
    c.actions.set(e.item, () => {
      // Its own ID comes with being sent, and what's in it goes along.
      const was = t.id;
      const id = this.resolve(c, root);
      t.id = hexId('d8');
      t.was = was;
      t.waiting = false;
      if (id) t.root = { id };
      c.threads.delete(was);
      c.threads.set(t.id, t);
      c.messages.set(t.id, c.messages.get(was) ?? []);
      c.messages.delete(was);
      for (const x of c.outbox) if (x.channel === was) x.channel = t.id;
      this.threadChanged(c, t.id);
      e.thread = t.id;
      e.status = { state: 'delivered', message_id: t.id };
      this.send(c, { type: 'outbox', item: e });
    });
    this.send(c, { type: 'outbox', item: e });
    this.flush(c);
    return JSON.parse(JSON.stringify({ thread: this.thread(c, t), entry: e }));
  }

  private readers(c: Community, chid: unknown): MemberInfo[] {
    const place = this.place(c, chid);
    const home = this.ch(c, place.parent ?? place.id);
    return c.members.filter((m) => m.role !== 'removed' && (home.kind === 'open' || home.members.some((p) => p.id === m.person.id)));
  }

  private updateTask(c: Community, id: unknown, set: TaskUpdate): OutboxEntry {
    const place = this.place(c, id);
    const t = c.threads.get(place.id);
    if (!t) throw fail('input.not_found', "That thread isn't here any more.", '');
    if (c.connection.state === 'ended') throw fail('member.removed', c.connection.message, '');
    const bad = checkTask(set, !!this.thread(c, t).task, this.readers(c, t.id));
    if (bad) throw fail(...bad);
    const e = this.entry(c, t.id, 'task', JSON.stringify(set), null, null);
    c.actions.set(e.item, () => {
      e.status = { state: 'delivered', message_id: '' };
      this.applyTask(c, t, c.me, set);
      this.send(c, { type: 'outbox', item: e });
    });
    this.send(c, { type: 'outbox', item: e });
    this.threadChanged(c, t.id);
    this.flush(c);
    return JSON.parse(JSON.stringify(e));
  }

  private applyTask(c: Community, t: MockThread, by: MemberInfo, set: TaskUpdate, ts = Date.now()) {
    t.changes.push({ id: hexId('7a'), by: by.person.id, ts, set });
    this.send(c, { type: 'task_change', thread: t.id, change: changeInfo(t, t.changes.length - 1, this.byId(c)) });
    this.threadChanged(c, t.id);
  }

  private person(m: MemberInfo, me: MemberInfo): Person {
    const key_name = m.person.key_name ?? m.handle;
    const long_id = `${key_name.split('-')[0]}-${m.person.id.slice(0, 16)}`;
    const base = { id: m.person.id, key_name, long_id, badge: badgeOf(m.person.id), is_agent: m.is_agent };
    if (m.person.id === me.person.id) return { ...base, name: 'you' };
    return { ...base, name: m.nickname ?? m.handle };
  }

  /** A member's mention token: their key name's first word. */
  private token(m: MemberInfo): string {
    return (m.person.key_name ?? m.handle).split(' ')[0];
  }

  /** Why to be careful about someone, as pooch-core's faces.rs decides it. */
  private cautionFor(c: Community, m: MemberInfo): Caution | null {
    if (m.is_you) return null;
    if (m.check) return m.check.matched ? null : { kind: 'differs', name: null };
    if (m.nickname) return null;
    const name = plainName(m);
    const like = (o: MemberInfo) =>
      o !== m && m.agent_owner?.id !== o.person.id && (same(name, plainName(o)) || same(name, o.nickname));
    const about = (kind: Caution['kind'], o: MemberInfo): Caution => ({ kind, name: o.nickname ?? plainName(o) });
    const rank = RANK[m.role];
    const checked = c.members.find((o) => o.check?.matched && like(o));
    if (checked) return about('like_checked', checked);
    if (like(c.me) && rank <= RANK[c.me.role]) return about('like_you', c.me);
    const owner = c.members.find((o) => o.role === 'owner' && like(o));
    if (owner) return about('like_owner', owner);
    const admin = c.members.find((o) => o.role === 'admin' && like(o));
    if (admin && rank < RANK.admin) return about('like_admin', admin);
    return name && misleading(name) ? { kind: 'misleading', name: null } : null;
  }

  /** Recomputes everyone's shown names after a profile, a nickname or a
   * comparison changes. As on the Rust side, someone is a lookalike if a
   * current member's or agent's name (or your nickname for one) looks like
   * theirs; agents aren't (but `flag` can). */
  private rename(c: Community) {
    const here = c.members.filter((m) => m.role !== 'removed');
    for (const m of c.members) {
      const key = m.person.key_name ?? m.handle;
      const others = here.filter((o) => o !== m);
      const twin = others.some((o) => same(plainName(o), plainName(m)));
      const nick = others.some((o) => same(o.nickname, plainName(m)) || same(o.nickname, m.nickname) || same(plainName(o), m.nickname));
      if (!m.is_agent) m.lookalike = twin || nick;
      const long = this.person(m, c.me).long_id ?? key;
      m.handle = m.profile_name ? (twin ? `${m.profile_name} (${long})` : m.profile_name) : twin ? key.replace(/^\S+/, long) : key;
      m.person = this.person(m, c.me);
    }
    for (const m of c.members) m.caution = this.cautionFor(c, m);
    for (const ch of c.channels) {
      ch.members = ch.members.map((p) => {
        const m = c.members.find((x) => x.person.id === p.id);
        return m ? this.person(m, c.me) : p;
      });
    }
  }

  /** Someone changed: tells the window about them, and about everyone else
   * for whom something changed because of it. */
  private memberChanged(c: Community, who: MemberInfo) {
    const said = (m: MemberInfo) => JSON.stringify([m.lookalike, m.handle, m.caution]);
    const before = new Map(c.members.map((m) => [m, said(m)]));
    this.rename(c);
    this.powers(c);
    this.send(c, { type: 'member_changed', member: who });
    for (const m of c.members) {
      if (m !== who && said(m) !== before.get(m)) this.send(c, { type: 'member_changed', member: m });
    }
  }

  private newMember(role: MemberInfo['role'], agent?: { name: string; owner: Person }): MemberInfo {
    const id = hexId(agent ? 'a9' : role === 'owner' ? 'f0' : 'c4');
    const kind = agent ? 'agent' : role === 'owner' ? 'owner' : 'member';
    const handle = `${kind}-${short(id)}${agent ? ` (${agent.name})` : ''}`;
    return {
      person: { id, name: handle, key_name: handle, badge: badgeOf(id), is_agent: !!agent },
      role,
      is_agent: !!agent,
      agent_owner: agent?.owner ?? null,
      is_you: false,
      handle,
      profile_name: null,
      avatar: null,
      nickname: null,
      lookalike: false,
      presence: 'offline',
      paused: false,
      muted: false,
      can_pause: false,
      can_mute: false,
      files: agent ? { owner: false, admins: false } : null,
      can_set_files: false,
      banned: false,
      stopped: false,
      can: { remove: false, ban: false, unban: false, roles: [] },
    };
  }

  /** Sets flags that depend on who "you" are. */
  private powers(c: Community) {
    const admin = c.me.role === 'owner' || c.me.role === 'admin';
    for (const m of c.members) {
      m.can_pause = m.is_agent && m.agent_owner?.id === c.me.person.id;
      m.can_mute = m.is_agent && admin;
      m.can_set_files = m.can_pause || m.can_mute;
      m.presence = c.presence.get(m.person.id) ?? 'offline';
      m.stopped = m.is_agent && m.role !== 'removed' && c.members.some((o) => o.person.id === m.agent_owner?.id && o.role === 'removed');
      m.can = this.offers(c, m);
    }
    for (const ch of c.channels) {
      const channel = ch.kind === 'open' || ch.kind === 'restricted';
      ch.can_manage = admin && channel;
      ch.can_moderate = this.isMod(c) && channel;
    }
  }

  private isMod(c: Community): boolean {
    return c.connection.state !== 'ended' && RANK[c.me.role] >= RANK.mod;
  }

  /** What you may do about someone (spike 10), as pooch-core's `offers`. */
  private offers(c: Community, m: MemberInfo): ModOffers {
    const waiting = c.quarrels.some((q) => q.target === m.person.id);
    if (!this.isMod(c) || m === c.me || m.role === 'owner' || RANK[m.role] > RANK[c.me.role] || waiting) {
      return { remove: false, ban: false, unban: false, roles: [] };
    }
    const here = m.role !== 'removed';
    const roles: GivenRole[] = here && !m.is_agent && RANK[c.me.role] >= RANK.admin ? ['member', 'mod', 'admin'] : [];
    return { remove: here, ban: !m.banned, unban: !!m.banned, roles: roles.filter((r) => r !== m.role) };
  }

  private presenceList(c: Community) {
    return [...c.presence.entries()].filter(([, p]) => p !== 'offline').map(([id, presence]) => ({ id, presence }));
  }

  private sendPresence(c: Community) {
    this.powers(c);
    this.send(c, { type: 'presence', here: this.presenceList(c) });
  }

  private member(c: Community, id: unknown): MemberInfo {
    const m = c.members.find((x) => x.person.id === id);
    if (!m) throw fail('input.not_found', "That person isn't a member any more.", '');
    return m;
  }

  private admin(c: Community) {
    if (c.me.role !== 'owner' && c.me.role !== 'admin') {
      throw fail('auth.not_allowed', 'Only admins can do that.', 'Ask an admin of this community.');
    }
  }

  private newCommunity(name: string, hostedHere: boolean, history = true, yourName: string | null = null): Community {
    const id = hexId('b7');
    const me = this.newMember(hostedHere ? 'owner' : 'member');
    me.is_you = true;
    me.person = { ...me.person, name: 'you' };
    me.profile_name = yourName;
    if (yourName) me.handle = yourName;
    const c: Community = {
      info: { id, name, hosted_here: hostedHere, member_here: true },
      me,
      members: [me],
      channels: [],
      messages: new Map(),
      threads: new Map(),
      outbox: [],
      actions: new Map(),
      connection: { state: 'online' },
      hosting: hostedHere
        ? {
            running: true,
            reach: {
              case: 'router_opened',
              summary: 'Your router opened a port for Pooch, so friends can join from anywhere.',
              outside_can_join: true,
            },
            problem: null,
          }
        : { running: false, reach: null, problem: null },
      online: [me.person.id],
      history,
      presence: new Map([[me.person.id, 'online']]),
      appearOffline: false,
      approvals: new Map(),
      limits: { max_file: 100 * MB, max_total: 10 * 1024 * MB },
      log: [],
      happened: [],
      bans: new Map(),
      quarrels: [],
      cleanUps: new Map(),
      openLinks: 1,
      links: { state: 'none' },
      keep: 2048 * MB,
      devices: [device('41c09b', 'desktop app', { this_one: true })],
      deviceNews: [],
      deviceTurn: 0,
      recovery: newCode(this.codes++),
      changes: [],
    };
    this.communities.set(id, c);
    this.order.push(id);
    this.addChannel(c, 'general', 'open', []);
    this.powers(c);
    return c;
  }

  private addChannel(c: Community, name: string, kind: ChannelInfo['kind'], members: MemberInfo[]): ChannelInfo {
    const id = hexId('d2');
    const people = kind === 'open' ? [] : [c.me, ...members].map((m) => this.person(m, c.me));
    const ch: ChannelInfo = {
      id,
      kind,
      label: kind === 'dm' ? people.filter((p) => p.name !== 'you').map((p) => p.name).join(', ') : `#${name}`,
      name,
      topic: '',
      members: people,
      keys_ready: true,
      can_manage: (c.me.role === 'owner' || c.me.role === 'admin') && (kind === 'open' || kind === 'restricted'),
      can_moderate: this.isMod(c) && (kind === 'open' || kind === 'restricted'),
    };
    if (kind === 'dm' && this.goesPrivate(c, people.map((p) => p.id))) {
      // (The core's names for them have the @.)
      ch.label = people.filter((p) => p.name !== 'you').map((p) => `@${p.name}`).join(', ');
      ch.private = { cant_write: null, notes: [], missing: null };
    }
    c.channels.push(ch);
    c.messages.set(id, []);
    return ch;
  }

  private addMessage(c: Community, chid: string, author: MemberInfo, text: string, ts: number, extra: Partial<MessageItem> = {}): MessageItem {
    const m: MessageItem = {
      id: (this.msg++).toString(16).padStart(8, '0') + hexId('e1').slice(0, 56),
      author: this.person(author, c.me),
      ts,
      text,
      edited: false,
      deleted: false,
      flagged: false,
      pending: false,
      reply_to: null,
      mentions: [],
      mentions_you: false,
      reactions: [],
      mine: author.person.id === c.me.person.id,
      trust: this.trust(c, author),
      ...extra,
    };
    const tokens = [...text.matchAll(/@((?:member|owner|agent)-[0-9a-f]{6})/g)].map((x) => x[1]);
    m.mentions = c.members.filter((x) => tokens.includes(this.token(x))).map((x) => this.person(x, c.me));
    m.mentions_you = !m.mine && tokens.includes(this.token(c.me));
    if (c.channels.find((x) => x.id === chid)?.private) {
      m.trust = [];
      m.private = this.mark(m.mine, { arrived: extra.ts === undefined ? ts : Date.now(), ...extra.private });
    }
    c.messages.get(chid)?.push(m);
    return m;
  }

  /** How your agents treat a message by `author` (you: verified owner;
   * admins: may ask; anyone else: untrusted). */
  private trust(c: Community, author: MemberInfo) {
    if (author.is_agent) return [];
    return c.members
      .filter((m) => m.is_agent && m.agent_owner?.id === c.me.person.id)
      .map((agent) => {
        const tag =
          author.person.id === c.me.person.id
            ? ('owner_verified' as const)
            : author.role === 'admin' || author.role === 'owner'
              ? ('delegated_ask' as const)
              : ('untrusted' as const);
        const words = { owner_verified: 'owner (verified)', delegated_ask: 'delegated: ask', untrusted: 'untrusted' }[tag];
        return { agent: this.person(agent, c.me), tag, words };
      });
  }

  /** An agent asks for approval in `chid`. */
  private ask(c: Community, chid: string, agent: MemberInfo, summary: string, ts: number, minutes = 30): ApprovalInfo {
    const owner = agent.agent_owner ? c.members.find((m) => m.person.id === agent.agent_owner?.id) : undefined;
    const a: ApprovalInfo = {
      id: hexId('71'),
      agent: this.person(agent, c.me),
      summary,
      action_hash: hexId('78'),
      approvers: owner ? [this.person(owner, c.me)] : [],
      admins_too: false,
      ts,
      expires_at: ts + minutes * MINUTE,
      status: { state: 'pending' },
      you_can_answer: owner?.person.id === c.me.person.id,
    };
    const list = c.approvals.get(chid) ?? [];
    list.push(a);
    c.approvals.set(chid, list);
    return a;
  }

  private snapshot(c: Community): Snapshot {
    this.powers(c);
    return {
      info: { ...c.info },
      me: c.me,
      members: c.members,
      channels: this.seen(c),
      connection: c.connection,
      catching_up: c.connection.state !== 'online' || this.holdCatchUp,
    };
  }

  private send(c: Community, ev: Extract<UiEvent, { kind: 'community' }>['event']) {
    const copy = JSON.parse(JSON.stringify(ev));
    const go = () => this.emit({ kind: 'community', community: c.info.id, event: copy });
    const mixed = ['message', 'edited', 'reaction', 'outbox', 'channel_changed', 'private_changed', 'private_notes'].includes(ev.type);
    if (this.muddle === 'straight' || !mixed) {
      queueMicrotask(go);
      return;
    }
    const later = this.later.bind(this);
    switch (this.muddle) {
      case 'twice':
        queueMicrotask(go);
        later(go, 25);
        return;
      case 'late':
        later(go, 60);
        return;
      case 'backwards':
        this.bunch.push(go);
        if (this.bunch.length > 1) return;
        later(() => {
          const all = this.bunch.reverse();
          this.bunch = [];
          for (const f of all) f();
        }, 30);
        return;
      case 'shuffled':
        later(go, (this.calls.length * 37 + this.underway * 53) % 80);
    }
  }

  private later(f: () => void, ms: number) {
    this.underway++;
    setTimeout(() => {
      this.underway--;
      f();
    }, ms);
  }

  /** Waits until every event has arrived. */
  async quiet() {
    do await new Promise((r) => setTimeout(r, 40));
    while (this.underway > 0);
  }

  // ---- Private conversations ----

  /** Nobody in it is an agent. */
  private goesPrivate(c: Community, people: string[]): boolean {
    return this.privately && !c.members.some((m) => m.is_agent && people.includes(m.person.id));
  }

  private privateInfo(c: Community, ch: ChannelInfo): PrivateInfo {
    const others = ch.members.filter((p) => p.id !== c.me.person.id).map((p) => c.members.find((m) => m.person.id === p.id)!);
    const gone = others.filter((m) => m.role === 'removed').map((m) => this.person(m, c.me).name);
    const names = gone.length > 1 ? `${gone.slice(0, -1).join(', ')} and ${gone[gone.length - 1]}` : (gone[0] ?? '');
    const info: PrivateInfo = { cant_write: null, notes: [], missing: ch.private?.missing ?? null };
    if (gone.length === others.length) {
      info.cant_write =
        others.length > 1
          ? "Nobody else here is in this community any more, so you can't write."
          : `${names} isn't in this community any more, so you can't write here.`;
    } else if (gone.length) {
      info.notes.push(gone.length > 1 ? `${names} aren't in this community any more and get nothing.` : `${names} isn't in this community any more and gets nothing.`);
    }
    if (!info.cant_write) for (const name of this.notYet) info.notes.push(`Your messages wait until ${name} opens Pooch.`);
    return info;
  }

  /** People (by name) who have to open Pooch first. */
  notYet: string[] = [];

  /** Somebody came, went or is back: what the conversations say. */
  privateChanged(c: Community = this.c(this.order[0])) {
    for (const ch of c.channels) {
      if (!ch.private) continue;
      const now = this.privateInfo(c, ch);
      if (JSON.stringify(now) === JSON.stringify(ch.private)) continue;
      ch.private = now;
      this.send(c, { type: 'channel_changed', channel: ch });
    }
  }

  private mark(mine: boolean, over: Partial<PrivateMark> = {}): PrivateMark {
    return { taken_back: false, arrived: Date.now(), state: mine ? { state: 'sent' } : null, change: null, note: null, warning: null, details: [], ...over };
  }

  private whole(c: Community, id: string): { ch: ChannelInfo; m: MessageItem } {
    for (const ch of c.channels) {
      const m = c.messages.get(ch.id)?.find((x) => x.id === id);
      if (m) return { ch, m };
    }
    throw fail('not_found', "There's no such message here.", '');
  }

  /** Its author (by the message's ID) changes it, or takes it back. */
  theyChange(id: string, text: string) {
    const c = this.c(this.order[0]);
    const { ch, m } = this.whole(c, id);
    Object.assign(m, { text, edited: true });
    this.send(c, { type: 'edited', channel: ch.id, message: m });
  }

  theyDelete(id: string) {
    const c = this.c(this.order[0]);
    const { ch, m } = this.whole(c, id);
    Object.assign(m, { text: '', deleted: true });
    if (m.private) m.private.taken_back = true;
    this.send(c, { type: 'edited', channel: ch.id, message: m });
  }

  /** What a message (by ID) carries from now on. */
  marked(id: string, over: Partial<PrivateMark>, text?: string) {
    const c = this.c(this.order[0]);
    const { ch, m } = this.whole(c, id);
    m.private = this.mark(m.mine, { ...m.private, ...over });
    if (text !== undefined) m.text = text;
    this.send(c, { type: 'edited', channel: ch.id, message: m });
  }

  missing(chid: string, words: string | null) {
    const c = this.c(this.order[0]);
    const ch = this.ch(c, chid);
    if (ch.private) ch.private = { ...ch.private, missing: words };
    this.send(c, { type: 'channel_changed', channel: ch });
  }

  banBy(id: string) {
    const c = this.c(this.order[0]);
    this.putOut(c, this.member(c, id), true, c.me);
  }

  unbanBy(id: string) {
    const c = this.c(this.order[0]);
    const m = this.member(c, id);
    Object.assign(m, { role: 'member', banned: false });
    this.memberChanged(c, m);
    this.privateChanged(c);
  }

  /** The next private message is taken, and then not sent after all. */
  sendFails(why: string) {
    this.wontGo = why;
  }

  privateNews(notes: PrivateNotes) {
    this.privateNotes = notes;
    this.send(this.c(this.order[0]), { type: 'private_notes', notes });
  }

  /** The private messages on this device can't be read any more. */
  damage() {
    const c = this.c(this.order[0]);
    this.privateNews({
      lines: [],
      trouble: {
        message: 'The private messages on this device are damaged. Nothing was deleted.',
        action:
          "If you have a copy of Pooch's folder from today, put it back. Otherwise start anew: Pooch keeps what can still be read, and the damaged files stay beside it.",
        can_start_anew: true,
      },
    });
    for (const ch of c.channels) if (ch.private) this.send(c, { type: 'channel_gone', channel: ch.id });
  }

  /** The conversations the window may see. */
  private seen(c: Community): ChannelInfo[] {
    return this.privateNotes.trouble ? c.channels.filter((ch) => !ch.private) : c.channels;
  }

  private privateDo(c: Community, what: PrivateDo) {
    if (what.do === 'start_anew') {
      this.privateNews({ lines: [], trouble: null });
      for (const ch of c.channels) if (ch.private) this.send(c, { type: 'channel_changed', channel: ch });
      return;
    }
    if (what.do === 'read') {
      if (what.channel) this.missing(what.channel, null);
      else this.privateNews({ ...this.privateNotes, lines: [] });
      return;
    }
    const { ch, m } = this.whole(c, what.message);
    const p = m.private ?? this.mark(m.mine);
    if (what.do === 'delete_here') Object.assign(m, { text: '', deleted: true });
    if (what.do === 'drop_change') m.private = { ...p, change: null };
    if (what.do === 'retry') m.private = { ...p, state: m.mine ? { state: 'sent' } : null, change: null };
    this.send(c, { type: 'edited', channel: ch.id, message: m });
  }

  /** Somebody new, by name. */
  somebodyJoins(name: string) {
    const c = this.c(this.order[0]);
    const m = this.newMember('member');
    m.profile_name = name;
    c.members.push(m);
    this.rename(c);
    this.memberChanged(c, m);
    return m;
  }

  // ---- Seed data, for screenshots and tests ----

  seed(opts: { long?: boolean } = {}) {
    const now = Date.now();
    const pack = this.newCommunity('Pack', true);
    const sam = this.newMember('admin');
    const ana = this.newMember('member');
    const kit = this.newMember('member');
    const helper = this.newMember('member', { name: 'helper', owner: { id: pack.me.person.id, name: 'you' } });
    pack.members.push(sam, ana, kit, helper);
    pack.online.push(sam.person.id, helper.person.id);
    // Spike 7: chosen names (Kit picked one that looks like Ana's, in
    // Cyrillic), and who's around.
    pack.me.profile_name = 'Jo';
    sam.profile_name = 'Sam';
    sam.avatar = '🐻';
    ana.profile_name = 'Ana';
    kit.profile_name = 'Аna';
    this.rename(pack);
    pack.presence.set(sam.person.id, 'online');
    pack.presence.set(helper.person.id, 'online');
    pack.presence.set(ana.person.id, 'idle');
    const general = pack.channels[0];
    general.topic = 'Anything goes. Be kind.';
    const games = this.addChannel(pack, 'games', 'open', []);
    games.topic = 'Friday game night';
    const plans = this.addChannel(pack, 'plans', 'restricted', [sam]);
    const dm = this.addChannel(pack, '', 'dm', [sam]);

    const y = now - DAY;
    this.addMessage(pack, general.id, sam, 'Morning all! Who is around this weekend?', y - 90 * MINUTE);
    this.addMessage(pack, general.id, ana, "I am, but only Saturday.", y - 80 * MINUTE);
    this.addMessage(pack, general.id, ana, 'Sunday is family day 🙂', y - 79 * MINUTE);
    const q = this.addMessage(pack, general.id, pack.me, 'Same here. Shall we do **board games** at mine?', y - 60 * MINUTE);
    q.reactions = [
      { emoji: '👍', by: [this.person(sam, pack.me), this.person(ana, pack.me)], mine: false },
      { emoji: '🎲', by: [this.person(pack.me, pack.me)], mine: true },
    ];
    this.addMessage(pack, general.id, sam, 'Yes! I can bring snacks.', now - 50 * MINUTE, { reply_to: q.id });
    this.addMessage(
      pack,
      general.id,
      helper,
      'I made a list of the games you mentioned:\n> Carcassonne, Azul, Codenames\nWant me to add it to `#plans`?',
      now - 30 * MINUTE,
    );
    this.ask(pack, general.id, helper, 'Post the game list to #plans and pin it', now - 29 * MINUTE, 120);
    this.addMessage(pack, general.id, kit,`Count me in @${this.token(pack.me)} — what time?`, now - 12 * MINUTE);
    const e = this.addMessage(pack, general.id, sam, 'Around 6 works for me. Directions: https://example.org/map', now - 10 * MINUTE);
    e.edited = true;
    if (opts.long) {
      // A long history, for scrolling back (three pages and a bit).
      for (let i = 1; i <= 130; i++) {
        this.addMessage(pack, games.id, i % 3 ? sam : ana, `Old message ${i}`, now - 10 * DAY + i * 20 * MINUTE);
      }
    }
    this.addMessage(pack, games.id, ana, 'New expansion is out ||it has dragons||', now - 3 * DAY);
    this.addMessage(pack, plans.id, sam, 'Surprise for Ana: cake on Saturday?', now - 2 * DAY);
    this.addMessage(pack, dm.id, sam, 'Do you still have my copy of Azul?', now - 5 * MINUTE);
    if (this.privately) {
      const all = this.addChannel(pack, '', 'dm', [sam, ana]);
      this.addMessage(pack, all.id, ana, 'Kit turns 30 on Saturday. Cake?', now - 3 * 60 * MINUTE);
      this.addMessage(pack, all.id, pack.me, 'Yes! I can bake one.', now - 170 * MINUTE);
      const bot = this.addChannel(pack, '', 'dm', [helper]);
      this.addMessage(pack, bot.id, helper, 'I put the game list into #plans.', now - 26 * 60 * MINUTE);
    }

    const club = this.newCommunity('Book club', false);
    club.me.role = 'member';
    const host = this.newMember('owner');
    club.members.push(host);
    host.profile_name = 'Rae';
    this.rename(club);
    club.presence.set(host.person.id, 'online');
    for (const ch of club.channels) ch.can_manage = false;
    club.hosting = { running: false, reach: null, problem: null };
    this.addMessage(club, club.channels[0].id, host, `@${this.token(club.me)} it's your turn to pick the next book!`, now - 20 * MINUTE);

    this.powers(pack);
    this.powers(club);
    // Linked from this computer, in both.
    for (const c of [pack, club]) {
      c.devices.push(device('9be27a', 'laptop', { added_ts: now - 40 * DAY, added_by: 'device-41c09b' }));
      c.recovery.status = 'saved';
      c.changes = [change('added device-9be27a', 'device-41c09b', now - 40 * DAY, 'Which devices are yours')];
    }

    // Read up to an hour ago, so there's something new.
    this.prefs = {
      read: {
        [pack.info.id]: {
          [general.id]: now - 40 * MINUTE,
          [games.id]: now,
          [plans.id]: now,
          [dm.id]: now - 60 * MINUTE,
        },
        [club.info.id]: { [club.channels[0].id]: now - DAY },
      },
      last:{ community: pack.info.id, channels: { [pack.info.id]: general.id } },
    };
  }

  // ---- Commands ----

  async handle(cmd: string, a: Record<string, unknown>): Promise<unknown> {
    // What the real side must never write down either.
    const secret = ['code', 'old', 'answers'].filter((k) => k in a);
    this.calls.push({ cmd, args: secret.length ? { ...a, ...Object.fromEntries(secret.map((k) => [k, '(a code)'])) } : a });
    switch (cmd) {
      case 'app_info':
        return { version: '0.1.0', data_dir: '/home/you/.local/share/pooch', prefs: this.prefs, tray: this.tray, private_messages: this.privately };
      case 'get_prefs':
        return this.prefs;
      case 'set_prefs':
        this.prefs = JSON.parse(JSON.stringify(a.value ?? {}));
        return null;
      case 'list_communities':
        return this.order.map((id) => ({ ...this.c(id).info }));
      case 'open_community':
        return this.snapshot(this.c(a.community));
      case 'create_community': {
        const name = String(a.name ?? '').trim();
        if (!name) throw fail('app.bad_name', 'Give your community a name.', '');
        if (name.length > 48) throw fail('app.bad_name', 'That name is too long. Keep it under 48 characters.', '');
        const yourName = this.checkName(a.yourName);
        const c = this.newCommunity(name, true, !!a.history, yourName);
        return { community: this.snapshot(c), hosting: c.hosting };
      }
      case 'join_community': {
        const link = String(a.link ?? '').replace(/\s+/g, '');
        if (!link) throw fail('app.no_link', 'Paste the invite link you were sent.', '');
        if (!/^(https:\/\/)?pooch\.chat\/join#[A-Za-z0-9_-]{8,}$/.test(link)) {
          throw fail('invite.damaged', "That invite link isn't complete.", 'Copy the whole link again and paste it here.');
        }
        const yourName = this.checkName(a.yourName);
        await new Promise((r) => setTimeout(r, this.delay));
        const c = this.newCommunity('Climbing crew', false, true, yourName);
        const host = this.newMember('owner');
        c.members.push(host);
        c.presence.set(host.person.id, 'online');
        for (const ch of c.channels) ch.can_manage = false;
        c.hosting = { running: false, reach: null, problem: null };
        this.addMessage(c, c.channels[0].id, host, 'Welcome! 🧗', Date.now() - 5 * MINUTE);
        return this.snapshot(c);
      }
      case 'start_hosting': {
        const c = this.c(a.community);
        if (!c.info.hosted_here) throw fail('app.not_host', "This community isn't hosted on this computer.", '');
        // Your own app connects when its server is up.
        c.hosting = { running: false, starting: true, reach: null, problem: null };
        this.emit({ kind: 'hosting', community: c.info.id, hosting: c.hosting });
        while (this.holdHosting) await new Promise((r) => setTimeout(r, 20));
        c.hosting = {
          running: true,
          reach: {
            case: 'router_opened',
            summary: 'Your router opened a port for Pooch, so friends can join from anywhere.',
            outside_can_join: true,
          },
          problem: null,
        };
        this.emit({ kind: 'hosting', community: c.info.id, hosting: c.hosting });
        if (this.online && c.connection.state !== 'online') this.connect(c, { state: 'online' });
        this.flush(c);
        return c.hosting;
      }
      case 'stop_hosting': {
        const c = this.c(a.community);
        c.hosting = { running: false, reach: null, problem: null };
        this.emit({ kind: 'hosting', community: c.info.id, hosting: c.hosting });
        if (c.connection.state === 'online') this.connect(c, { state: 'offline' });
        return c.hosting;
      }
      case 'hosting_status': {
        const c = this.c(a.community);
        return {
          hosting: c.hosting,
          online: c.hosting.running ? c.online : [],
          open_invites: 0,
          file_limits: c.hosting.running ? { ...c.limits } : null,
          files_used: c.hosting.running ? this.used(c) : 0,
        };
      }
      case 'members':
        return this.c(a.community).members;
      case 'channels':
        return this.seen(this.c(a.community));
      case 'private_notes':
        return this.privateNotes;
      case 'private_ask': {
        const { m } = this.whole(this.c(a.community), String(a.message));
        return (m.private?.state?.state === 'sending' ? 'on_its_way' : 'only_here') satisfies DeleteHere;
      }
      case 'private_do':
        this.privateDo(this.c(a.community), a.what as PrivateDo);
        return null;
      case 'connection':
        return this.c(a.community).connection;
      case 'messages':
        return this.page(this.c(a.community), a.channel, a.before as string | null, Number(a.limit ?? 50));
      case 'messages_near':
        return this.page(this.c(a.community), a.channel, null, Number(a.limit ?? 50), { id: String(a.message), after: !!a.after });
      case 'search': {
        const c = this.c(a.community);
        this.searches += 1;
        return search({ ...c, channels: this.places(c) }, a.query as SearchQuery, (m) => this.person(m, c.me), this.gaps);
      }
      case 'my_devices':
        return this.c(a.community).devices;
      case 'device_news':
        return this.newsOf(this.c(a.community));
      case 'answer_device_news': {
        const c = this.c(a.community);
        const seen = c.deviceNews.filter((n) => n.turn <= Number(a.until));
        c.deviceNews = c.deviceNews.filter((n) => !seen.includes(n));
        for (const d of c.devices) if (seen.some((n) => n.item.device.id === d.id)) d.new = false;
        return this.newsOf(c);
      }
      case 'for_you': {
        const c = this.c(a.community);
        const me = c.me.person.id;
        const out: ForYou[] = [];
        for (const p of this.places(c)) {
          const channel = { id: p.id, label: p.parent ? this.ch(c, p.parent).label : p.label, parent: p.parent ?? null };
          const t = c.threads.get(p.id);
          const info = t && this.thread(c, t);
          for (const m of c.messages.get(p.id) ?? []) {
            if (m.mine || m.deleted || m.pending || !(m.mentions_you || info?.joined)) continue;
            out.push({ kind: m.mentions_you ? 'mention' : 'reply', channel, message: m.id, by: m.author, ts: m.ts, text: m.text });
          }
          const k = info?.task;
          if (info && k?.assignee?.id === me && k.assigned_by && k.assigned_by.id !== me) {
            out.push({ kind: 'task', channel, message: null, by: k.assigned_by, ts: k.assigned_ts ?? 0, text: info.title });
          }
          for (const x of c.approvals.get(p.id) ?? []) {
            if (x.status.state !== 'pending' || !x.you_can_answer) continue;
            out.push({ kind: 'approval', channel, message: null, by: x.agent, ts: x.ts, text: x.summary });
          }
        }
        return out.sort((x, y) => y.ts - x.ts).slice(0, Number(a.limit));
      }
      case 'threads': {
        const c = this.c(a.community);
        const ch = this.ch(c, a.channel);
        return [...c.threads.values()].filter((t) => t.channel === ch.id).map((t) => this.thread(c, t));
      }
      case 'start_thread':
        return this.startThread(this.c(a.community), String(a.channel), a.root as MessageRef, a.title);
      case 'update_task':
        return this.updateTask(this.c(a.community), a.thread, (a.change ?? {}) as TaskUpdate);
      case 'readers':
        return this.readers(this.c(a.community), a.channel);
      case 'kept_files':
        return this.kept(this.c(a.community));
      case 'set_kept_limit': {
        const c = this.c(a.community);
        c.keep = Number(a.limit);
        this.letGo(c, c.keep);
        return this.kept(c);
      }
      case 'clear_files': {
        const c = this.c(a.community);
        this.letGo(c, 0);
        return this.kept(c);
      }
      case 'set_unsent':
        this.unsent = !!a.unsent;
        return null;
      case 'close_window':
        this.closed = true;
        return null;
      case 'hide_window':
        this.hidden = this.tray;
        return this.tray;
      case 'post':
        return this.post(this.c(a.community), String(a.channel), a.message as NewMessage);
      case 'edit':
        return this.change(this.c(a.community), String(a.channel), 'edit', a.target as MessageRef, String(a.text ?? ''));
      case 'delete_message':
        return this.change(this.c(a.community), String(a.channel), 'delete', a.target as MessageRef, null);
      case 'react':
        return this.change(this.c(a.community), String(a.channel), 'reaction', a.target as MessageRef, String(a.emoji), !!a.on);
      case 'outbox':
        return this.c(a.community).outbox;
      case 'retry': {
        const c = this.c(a.community);
        const e = c.outbox.find((x) => x.item === a.item);
        if (!e) throw fail('input.not_found', "That isn't waiting to be sent any more.", '');
        // A thread and what was written in it go together.
        for (const x of c.outbox.filter((x) => x === e || (!!e.thread && x.channel === e.thread))) {
          x.status = { state: 'sending', waiting: this.online ? 'sending now' : 'waiting to connect' };
          this.send(c, { type: 'outbox', item: x });
        }
        this.flush(c);
        return null;
      }
      case 'discard': {
        const c = this.c(a.community);
        const e = c.outbox.find((x) => x.item === a.item);
        if (!e) throw fail('input.not_found', "That isn't waiting to be sent any more.", '');
        const gone = c.outbox.filter((x) => x === e || (!!e.thread && x.channel === e.thread));
        c.outbox = c.outbox.filter((x) => !gone.includes(x));
        if (e.thread) c.threads.delete(e.thread);
        for (const x of gone) {
          x.status = { state: 'discarded' };
          c.actions.delete(x.item);
          this.send(c, { type: 'outbox', item: x });
        }
        if (e.kind === 'task') this.threadChanged(c, e.channel);
        return null;
      }
      case 'create_channel': {
        const c = this.c(a.community);
        const name = String(a.name ?? '').trim().replace(/^#/, '').toLowerCase().replace(/\s+/g, '-');
        if (!name) throw fail('input.cannot', 'Give the channel a name.', '');
        if (c.channels.some((x) => x.name === name)) throw fail('input.cannot', `There's already a #${name}.`, 'Pick another name.');
        const ch = this.addChannel(c, name, a.restricted ? 'restricted' : 'open', []);
        this.send(c, { type: 'channel_changed', channel: ch });
        return ch;
      }
      case 'rename_channel': {
        const c = this.c(a.community);
        const ch = this.ch(c, a.channel);
        const name = String(a.name ?? '').trim().replace(/^#/, '');
        if (!name) throw fail('input.cannot', 'Give the channel a name.', '');
        ch.name = name;
        ch.label = `#${name}`;
        this.send(c, { type: 'channel_changed', channel: ch });
        return ch;
      }
      case 'set_channel_members': {
        const c = this.c(a.community);
        const ch = this.ch(c, a.channel);
        const add = (a.add as string[]) ?? [];
        const remove = (a.remove as string[]) ?? [];
        const ids = new Set(ch.members.map((p) => p.id));
        const inIt = { channel: ch.id };
        for (const id of add) if (!ids.has(id)) this.happens(c, { kind: 'added' }, this.member(c, id), c.me, inIt);
        for (const id of remove) if (ids.has(id)) this.happens(c, { kind: 'taken_out' }, this.member(c, id), c.me, inIt);
        add.forEach((id) => ids.add(id));
        remove.forEach((id) => ids.delete(id));
        ch.members = c.members.filter((m) => ids.has(m.person.id)).map((m) => this.person(m, c.me));
        this.send(c, { type: 'channel_changed', channel: ch });
        return ch;
      }
      case 'open_dm': {
        const c = this.c(a.community);
        const people = (a.people as string[]) ?? [];
        const want = new Set([c.me.person.id, ...people]);
        const have = c.channels.find(
          (x) => x.kind === 'dm' && x.members.length === want.size && x.members.every((p) => want.has(p.id)),
        );
        if (have) return have;
        const ms = c.members.filter((m) => people.includes(m.person.id));
        if (!ms.length) throw fail('input.not_found', "That person isn't a member any more.", '');
        const ch = this.addChannel(c, '', 'dm', ms);
        this.send(c, { type: 'channel_changed', channel: ch });
        return ch;
      }
      case 'create_invite': {
        const days = Math.min(30, Math.max(1, Number(a.days ?? 7)));
        const uses = a.uses === null || a.uses === undefined ? null : Number(a.uses);
        const inviting = this.c(a.community);
        const unsaved = inviting.me.role === 'owner' ? inviting.recovery.status !== 'saved' || inviting.recovery.unheard : this.ownerUnsaved;
        if (unsaved) {
          throw fail(
            'invite.save_code_first',
            "Nobody can be invited yet: this community's owner has to save their recovery code first.",
            'The owner saves it with `pooch recovery save`. Then ask for a link again.',
          );
        }
        this.c(a.community).openLinks += 1;
        const token = hexId('7f').slice(0, 43).replace(/0+$/, 'x');
        return { link: `https://pooch.chat/join#${token}`, days, uses, expires_at: Date.now() + days * DAY };
      }
      case 'set_offline': {
        const c = this.c(a.community);
        c.connection = a.offline ? { state: 'working_offline' } : this.online ? { state: 'online' } : { state: 'offline' };
        this.send(c, { type: 'connection', status: c.connection });
        if (c.connection.state === 'online') this.caughtUp(c);
        this.flush(c);
        return null;
      }
      case 'doctor': {
        if (this.findings) return this.findings;
        const out: DoctorFinding[] = [
          { code: 'data.ok', level: 'ok', message: 'Your Pooch folder is in place.', action: null },
          { code: 'keys.ok', level: 'ok', message: 'Your keys are private to you.', action: null },
        ];
        if (!this.online) {
          out.push({
            code: 'server.unreachable',
            level: 'problem',
            message: "Can't reach the community's host.",
            action: 'Check your internet connection.',
          });
        }
        return out;
      }
      // ---- Spike 7 ----
      case 'set_profile': {
        const c = this.c(a.community);
        const name = this.checkName(a.name);
        const avatar = a.avatar === null || a.avatar === undefined || a.avatar === '' ? null : String(a.avatar);
        c.me.profile_name = name;
        c.me.avatar = avatar;
        this.memberChanged(c, c.me);
        return c.me;
      }
      case 'set_nickname': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        const nick = a.nickname === null || a.nickname === undefined ? '' : String(a.nickname).trim();
        if (nick.length > 32) throw fail('input.bad_name', 'That nickname is too long. Keep it to 32 characters.', '');
        m.nickname = nick || null;
        this.memberChanged(c, m);
        return m;
      }
      // ---- Spike 14 ----
      case 'set_check': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        if (m.is_you) throw fail('command.not_possible', "That's you: there is nothing to compare.", 'Pick someone else.');
        if (m.is_agent) throw fail('command.not_possible', "An agent can't compare numbers with you.", '');
        m.check = typeof a.matched === 'boolean' ? { matched: a.matched, ts: Date.now() } : null;
        this.memberChanged(c, m);
        return m;
      }
      case 'safety_number': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        const pair = [c.me.person.id, m.person.id].sort().join('');
        const digits = [...pair].map((ch) => parseInt(ch, 16) % 10).join('');
        return (digits.slice(0, 60).match(/.{5}/g) ?? []).join(' ');
      }
      case 'presence': {
        const c = this.c(a.community);
        return this.presenceList(c);
      }
      case 'appears_offline':
        return this.c(a.community).appearOffline;
      case 'set_appear_offline': {
        const c = this.c(a.community);
        c.appearOffline = !!a.hidden;
        if (c.appearOffline) c.presence.delete(c.me.person.id);
        else c.presence.set(c.me.person.id, 'online');
        this.sendPresence(c);
        return null;
      }
      case 'set_idle': {
        for (const c of this.communities.values()) {
          if (c.appearOffline) continue;
          c.presence.set(c.me.person.id, a.idle ? 'idle' : 'online');
          this.sendPresence(c);
        }
        return null;
      }
      case 'set_topic': {
        const c = this.c(a.community);
        const ch = this.ch(c, a.channel);
        this.admin(c);
        const topic = String(a.topic ?? '').trim();
        if ([...topic].length > 250) throw fail('input.bad_topic', 'That topic is too long. Keep it to 250 characters.', '');
        if (/[\n\r\t]/.test(String(a.topic ?? ''))) throw fail('input.bad_topic', 'Keep the topic to one line.', '');
        ch.topic = topic;
        this.send(c, { type: 'channel_changed', channel: ch });
        return ch;
      }
      case 'set_restricted': {
        const c = this.c(a.community);
        const ch = this.ch(c, a.channel);
        this.admin(c);
        if (ch.kind !== 'open' && ch.kind !== 'restricted') throw fail('input.cannot', 'Only channels can be opened or restricted.', '');
        const people = a.people as string[] | null;
        if (people) {
          ch.kind = 'restricted';
          const ids = new Set([c.me.person.id, ...people]);
          ch.members = c.members.filter((m) => ids.has(m.person.id)).map((m) => this.person(m, c.me));
        } else {
          ch.kind = 'open';
          ch.members = [];
        }
        this.send(c, { type: 'channel_changed', channel: ch });
        return ch;
      }
      case 'pause_agent': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        if (!m.is_agent) throw fail('auth.not_agent', "That's a person, not an agent.", '');
        if (!m.can_pause) throw fail('auth.not_allowed', 'Only the person who runs this agent can pause it.', '');
        m.paused = !!a.paused;
        this.send(c, { type: 'member_changed', member: m });
        return m;
      }
      case 'mute_agent': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        if (!m.is_agent) throw fail('auth.not_agent', "That's a person, not an agent.", '');
        this.admin(c);
        m.muted = !!a.muted;
        this.send(c, { type: 'member_changed', member: m });
        return m;
      }
      case 'answer_approval':
        return this.answer(this.c(a.community), String(a.channel), String(a.request), !!a.approve);
      // ---- Spike 9 ----
      case 'attach_start': {
        const c = this.c(a.community);
        const size = Number(a.size);
        if (!size) throw fail('file.empty', "That file is empty, so there's nothing to send.");
        if (size > c.limits.max_file) {
          throw fail('file.too_big', `That file is too big. This community takes files up to ${sizeWords(c.limits.max_file)}.`);
        }
        const id = hexId('8e').slice(0, 32);
        this.handed.set(id, { community: c.info.id, name: String(a.name), size, parts: [], got: 0 });
        return id;
      }
      case 'attach_check':
        return checkOf(this.arrived(a.attach));
      case 'attach_preview':
        return bytesOf(this.arrived(a.attach)).buffer;
      case 'attach_remove':
        this.handed.delete(String(a.attach));
        return null;
      case 'post_files':
        return this.postFiles(this.c(a.community), String(a.channel), a.message as NewMessage, a.files as AttachedFile[]);
      case 'save_file':
        return this.save(this.c(a.community), a.message as MessageRef, Number(a.index));
      case 'stop_file': {
        const { file } = this.file(this.c(a.community), a.message as MessageRef, Number(a.index));
        this.fetching.get(file.id)?.();
        return null;
      }
      case 'set_agent_files': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        if (!m.is_agent || !m.files) throw fail('auth.not_agent', "That's a person, not an agent.", '');
        if (!m.can_set_files) throw fail('auth.not_allowed', 'Only its owner or an admin can do that.', '');
        if (m.can_pause) m.files.owner = !!a.allowed;
        if (m.can_mute) m.files.admins = !!a.allowed;
        this.send(c, { type: 'member_changed', member: m });
        return m;
      }
      case 'set_file_limits': {
        const c = this.c(a.community);
        if (!c.hosting.running) throw fail('app.not_host', "This community isn't hosted on this computer.", '');
        c.limits = { max_file: Number(a.maxFile), max_total: Number(a.maxTotal) };
        return null;
      }
      // ---- Spike 10 ----
      case 'remove_member': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        this.allowed(c, m, m.can?.remove);
        this.putOut(c, m, false, c.me);
        if (a.linksOff) this.turnOffLinks(c);
        return m;
      }
      case 'ban_member': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        this.allowed(c, m, m.can?.ban);
        this.putOut(c, m, true, c.me);
        if (a.linksOff) this.turnOffLinks(c);
        if (a.delete) this.startCleanUp(c, m, a.delete as DeleteWindow);
        return m;
      }
      case 'unban_member': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        this.allowed(c, m, m.can?.unban);
        m.banned = false;
        this.stopCleanUp(c, m.person.id);
        this.note(c, c.me, 'lifted the ban on', m);
        this.memberChanged(c, m);
        return m;
      }
      case 'set_role': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        const role = a.role as GivenRole;
        this.allowed(c, m, m.can?.roles.includes(role));
        this.giveRole(c, m, role, c.me);
        return m;
      }
      case 'banned': {
        const c = this.c(a.community);
        this.mod(c);
        return this.bannedList(c);
      }
      case 'reviews':
        return this.reviews(this.c(a.community));
      case 'decide_review': {
        const c = this.c(a.community);
        const m = this.member(c, a.member);
        if (c.me.role !== 'owner') throw fail('auth.not_allowed', 'Only the owner can decide that.', '');
        const about = c.quarrels.filter((q) => q.target === m.person.id);
        if (!about.length) throw fail('input.cannot', `Nothing about ${m.handle} is waiting for you.`, 'Nothing to do.');
        c.quarrels = c.quarrels.filter((q) => q.target !== m.person.id);
        if (a.uphold) {
          this.putOut(c, m, about.some((q) => !q.remove), c.me);
        } else {
          this.note(c, c.me, 'let', m, 'stay');
          this.memberChanged(c, m);
        }
        this.send(c, { type: 'reviews', reviews: this.reviews(c) });
        return m;
      }
      case 'people_lines': {
        const c = this.c(a.community);
        const main = c.channels.find((x) => x.kind === 'open')?.id;
        const at = (id: string) => this.person(c.members.find((m) => m.person.id === id)!, c.me);
        return c.happened
          .filter((h) => (h.channel ?? main) === a.channel)
          .map((h) => ({
            id: h.id,
            ts: h.ts,
            what: h.what,
            who: at(h.who),
            by: h.by && at(h.by),
            signed_by: h.signed_by ? at(h.signed_by) : null,
            void: h.void ?? false,
          }));
      }
      case 'moderation_log': {
        const c = this.c(a.community);
        this.mod(c);
        return c.log;
      }
      case 'turn_off_links': {
        const c = this.c(a.community);
        this.mod(c);
        this.turnOffLinks(c);
        return null;
      }
      case 'links_off':
        return this.c(a.community).links;
      case 'clean_ups': {
        const c = this.c(a.community);
        return [...c.cleanUps.keys()].map((id) => this.cleanUp(c, id, 'working'));
      }
      case 'stop_clean_up':
        this.stopCleanUp(this.c(a.community), String(a.member));
        return null;
      case 'check_again': {
        const c = this.c(a.community);
        const was = c.connection;
        if (was.state !== 'ended') return null;
        this.connect(c, { state: 'connecting' });
        // Never undone (spike 15).
        if (was.how === 'device_removed' || was.how === 'recovered') {
          setTimeout(() => this.connect(c, was), this.delay);
          return null;
        }
        setTimeout(() => this.connect(c, c.me.role !== 'removed' ? { state: 'online' } : this.endedAs(c.me.banned ? 'banned' : 'removed')), this.delay);
        return null;
      }
      case 'rejoin': {
        const c = this.c(a.community);
        const link = String(a.link ?? '').replace(/\s+/g, '');
        if (!/^(https:\/\/)?pooch\.chat\/join#[A-Za-z0-9_-]{8,}$/.test(link)) {
          throw fail('invite.damaged', "That invite link isn't complete.", 'Copy the whole link again and paste it here.');
        }
        await new Promise((r) => setTimeout(r, this.delay));
        if (c.me.banned) throw fail('member.banned', ENDED.banned, '');
        if (link.includes('old')) {
          throw fail('invite.before_removal', 'This invite link was made before you were removed.', 'Ask someone there for a new one.');
        }
        this.youAre(null, { community: c.info.id });
        return this.snapshot(c);
      }
      // ---- Spike 17 ----
      case 'code_info':
        return this.codeInfo(this.c(a.community));
      case 'code_sheet':
        return this.sheet(this.c(a.community));
      case 'save_code_sheet': {
        const c = this.c(a.community);
        this.sheet(c);
        const file = `Pooch recovery code for ${c.info.name}.txt`;
        let n = 0;
        while (this.downloads.includes(numbered(file, n))) n += 1;
        this.downloads.push(numbered(file, n));
        return { name: numbered(file, n), folder: '/home/you/Downloads' };
      }
      case 'confirm_code': {
        const c = this.c(a.community);
        const parts = this.sheet(c).code.split('-');
        const answers = a.answers as [number, string][];
        const right = answers.length === 2 && answers.every(([n, typed]) => cleanCode(typed) === parts[n]);
        if (!right) throw fail('recovery.wrong_parts', "That isn't what the code says.", 'Look at what you wrote down, and try `pooch recovery save` again.');
        c.recovery.status = 'saved';
        c.recovery.unheard = this.holdHeard;
        return this.codeInfo(c);
      }
      case 'skip_code': {
        const c = this.c(a.community);
        this.sheet(c);
        if (c.me.role === 'owner') throw fail('input.cannot', "You're the owner, so you can't go without a recovery code.", '');
        c.recovery.status = 'skipped';
        return this.codeInfo(c);
      }
      case 'check_code':
        parseCode(a.code);
        return null;
      case 'replace_code': {
        const c = this.c(a.community);
        const old = parseCode(a.old);
        if (c.connection.state !== 'online') throw fail('recovery.offline', "You aren't connected.", 'Try again when you are.');
        if (old !== c.recovery.code) throw fail('recovery.not_current', "That isn't your current recovery code in this community.", '');
        c.recovery.next = newCode(100 + this.codes++).code;
        c.recovery.replacing = { state: 'waiting' };
        if (!this.holdReplacing) setTimeout(() => this.settleReplacing(true, { community: c.info.id }), this.delay);
        return this.codeInfo(c);
      }
      case 'community_address':
        return this.c(a.community).recovery.address;
      case 'recover_begin':
        return this.recoverBegin(String(a.address), parseCode(a.code));
      case 'recover_finish': {
        const c = this.asked;
        if (!c) throw fail('app.nothing_to_recover', 'Pooch has to ask the community again first. Nothing was changed.', 'Start again with the same code.');
        this.asked = null;
        await new Promise((r) => setTimeout(r, this.delay));
        const dropped = this.dropAnswer;
        this.dropAnswer = null;
        if (dropped !== 'before') this.comeBack(c);
        if (dropped === 'after') this.lostAnswer = c;
        if (dropped) throw fail('net.unreachable', "Pooch couldn't reach the community.", '');
        return this.snapshot(c);
      }
      case 'recover_cancel':
        this.asked = null;
        this.askedTurn += 1;
        return null;
      case 'my_changes':
        return this.c(a.community).changes.map(({ change, undo }) => ({ change, undo }));
      case 'undo_change': {
        const c = this.c(a.community);
        const m = c.changes.find((x) => x.change.id === a.change);
        if (m?.undo.state !== 'can') throw fail('input.cannot', "It isn't so any more: somebody changed it since.", 'Nothing to do.');
        m.undo = { state: 'changed' };
        const here = c.devices.find((d) => d.this_one)?.id ?? '';
        c.changes.unshift(change(m.back, here, Date.now(), { state: 'can' }, m.change.what));
        return null;
      }
      case 'notify':
        this.notifications.push({ title: String(a.title), body: String(a.body), to: a.to as Place });
        return null;
      case 'set_title':
        this.titles.push(String(a.title));
        return null;
      default:
        throw fail('app.unknown', `The pretend backend doesn't know "${cmd}".`, '');
    }
  }

  /** A display name as the Rust side checks it (simplified). */
  private checkName(v: unknown): string | null {
    const name = String(v ?? '').trim().replace(/\s+/g, ' ');
    if (!name) return null;
    if ([...name].length > 32) throw fail('input.bad_name', 'That name is too long. Keep it to 32 characters.', '');
    if (/[\u0000-\u001f\u200b-\u200f\u202a-\u202e\u2066-\u2069]/.test(name)) {
      throw fail('input.bad_name', 'That name has hidden or control characters. Type it again.', '');
    }
    if (/^(owner|member|agent)-[0-9a-f]{6}$/i.test(name)) {
      throw fail('input.bad_name', "That looks like someone's key name. Pick another name.", '');
    }
    return name;
  }

  // ---- Keeping order (spike 10) ----

  private allowed(c: Community, m: MemberInfo, may: boolean | undefined) {
    if (may) return;
    if (c.connection.state === 'ended') throw fail('member.removed', c.connection.message, '');
    if (m === c.me) throw fail('input.cannot', "You can't remove or ban yourself.", 'Ask another moderator, an admin or the owner.');
    if (m.role === 'owner') throw fail('auth.not_allowed', "The owner can't be removed, banned or given another role.", '');
    if (RANK[m.role] > RANK[c.me.role]) {
      throw fail('auth.not_allowed', "You can't do that to someone with a higher role than yours.", '');
    }
    throw fail('auth.not_allowed', "You can't do that.", '');
  }

  private mod(c: Community) {
    if (!this.isMod(c)) throw fail('auth.not_allowed', 'This is for moderators, admins and the owner.', '');
  }

  private note(c: Community, by: MemberInfo, action: string, target: MemberInfo, detail = '', ts = Date.now()) {
    c.log.unshift({ id: hexId('10'), ts, by: this.person(by, c.me), action, target: this.person(target, c.me), detail });
    const kind = { removed: 'removed', banned: 'banned', 'lifted the ban on': 'unbanned' }[action] as 'removed' | undefined;
    if (kind) this.happens(c, { kind }, target, by, { ts });
  }

  /** Something for the quiet lines about people. */
  private happens(
    c: Community,
    what: PeopleWhat,
    who: MemberInfo,
    by: MemberInfo | null,
    opts: { ts?: number; channel?: string } = {},
  ) {
    const { ts = Date.now(), channel = null } = opts;
    // (Not hexId: the next person's ID would be another one.)
    c.happened.push({ id: `line-${c.happened.length}`, ts, channel, what, who: who.person.id, by: by?.person.id ?? null });
  }

  private putOut(c: Community, m: MemberInfo, ban: boolean, by: MemberInfo) {
    m.role = 'removed';
    m.banned = ban;
    if (ban) c.bans.set(m.person.id, { by: by.person.id, ts: Date.now() });
    this.note(c, by, ban ? 'banned' : 'removed', m);
    const agents = c.members.filter((x) => x.agent_owner?.id === m.person.id);
    for (const x of [m, ...agents]) c.presence.delete(x.person.id);
    this.memberChanged(c, m);
    for (const x of agents) this.send(c, { type: 'member_changed', member: x });
    this.sendPresence(c);
    this.privateChanged(c);
  }

  private giveRole(c: Community, m: MemberInfo, role: GivenRole, by: MemberInfo) {
    const words = { member: 'an ordinary member', mod: 'a moderator', admin: 'an admin' }[role];
    const before = { owner: 'owner', admin: 'admin', mod: 'moderator', member: 'member', removed: 'member' }[m.role];
    this.note(c, by, 'made', m, `${words} (before: ${before})`);
    this.happens(c, { kind: 'role', from: m.role, to: role }, m, by);
    m.role = role;
    if (m === c.me) this.youChanged(c);
    else this.memberChanged(c, m);
  }

  /** Your own role changed: so did what you may do about everyone. */
  private youChanged(c: Community) {
    this.powers(c);
    for (const m of c.members) this.send(c, { type: 'member_changed', member: m });
    for (const channel of c.channels) this.send(c, { type: 'channel_changed', channel });
  }

  private bannedList(c: Community): BannedPerson[] {
    return c.members
      .filter((m) => m.banned)
      .map((m) => {
        const b = c.bans.get(m.person.id);
        const by = c.members.find((x) => x.person.id === b?.by);
        return { member: m, by: by ? this.person(by, c.me) : null, ts: b?.ts ?? null };
      })
      .sort((x, y) => (y.ts ?? 0) - (x.ts ?? 0));
  }

  private reviews(c: Community): Review[] {
    if (!c.quarrels.length) return [];
    const of = (id: string) => this.person(this.member(c, id), c.me);
    const did = (q: { remove: boolean }) => (q.remove ? 'removed' : 'banned');
    const targets = [...new Set(c.quarrels.map((q) => q.target))];
    const [q] = c.quarrels;
    const what =
      c.quarrels.length === 2 && targets.length === 2 && c.quarrels.every((x) => x.remove === q.remove)
        ? `${targets.map((t) => of(t).name).join(' and ')} ${did(q)} each other`
        : c.quarrels.map((x) => `${of(x.by).name} ${did(x)} ${of(x.target).name}`).join(' and ');
    const you_decide = c.me.role === 'owner';
    const members = targets.length === 1 ? `${of(targets[0]).name} is an ordinary member` : 'Both are ordinary members';
    const text = `${what} while disconnected. ${members} until ${you_decide ? 'you decide' : 'the owner decides'}.`;
    return [
      {
        text: text[0].toUpperCase() + text.slice(1),
        you_decide,
        people: targets.map((t) => {
          const about = c.quarrels.filter((x) => x.target === t);
          return { person: of(t), by: about.map((x) => of(x.by)), ban: about.some((x) => !x.remove) };
        }),
      },
    ];
  }

  private turnOffLinks(c: Community) {
    if (!this.canSend(c)) {
      c.links = { state: 'waiting' };
      return;
    }
    c.links = { state: 'done', count: c.openLinks };
    c.openLinks = 0;
    this.send(c, { type: 'links_off', links: c.links });
  }

  private cleanUp(c: Community, id: string, state: CleanUp['state']): CleanUp {
    const job = c.cleanUps.get(id);
    return { who: this.person(this.member(c, id), c.me), done: job?.done ?? 0, left: job?.left.length ?? 0, state };
  }

  private startCleanUp(c: Community, m: MemberInfo, w: DeleteWindow) {
    const since = Date.now() - { hour: DAY / 24, day: DAY, week: 7 * DAY, all: Date.now() }[w];
    const left = this.places(c)
      .filter((ch) => this.ch(c, ch.parent ?? ch.id).kind !== 'dm')
      .flatMap((ch) =>
        (c.messages.get(ch.id) ?? [])
          .filter((x) => x.author.id === m.person.id && !x.deleted && x.ts >= since)
          .map((x) => ({ chid: ch.id, id: x.id })),
      )
      .reverse();
    c.cleanUps.set(m.person.id, { left, done: 0 });
    this.send(c, { type: 'clean_up', clean_up: this.cleanUp(c, m.person.id, 'working') });
    this.runCleanUp(c, m.person.id);
  }

  /** A few at a time, newest first, while connected. */
  private runCleanUp(c: Community, id: string) {
    setTimeout(() => {
      const job = c.cleanUps.get(id);
      if (!job || this.holdCleanUps || !this.canSend(c)) return;
      for (const { chid, id: msg } of job.left.splice(0, 8)) {
        this.removeMessage(c, chid, msg, c.me);
        job.done += 1;
      }
      const state = job.left.length ? 'working' : 'finished';
      this.send(c, { type: 'clean_up', clean_up: this.cleanUp(c, id, state) });
      if (state === 'finished') c.cleanUps.delete(id);
      else this.runCleanUp(c, id);
    }, this.delay);
  }

  private stopCleanUp(c: Community, id: string) {
    if (!c.cleanUps.has(id)) return;
    this.send(c, { type: 'clean_up', clean_up: this.cleanUp(c, id, 'stopped') });
    c.cleanUps.delete(id);
  }

  /** `by` removes someone else's message; the log joins a run of them. */
  private removeMessage(c: Community, chid: string, id: string, by: MemberInfo) {
    const m = c.messages.get(chid)?.find((x) => x.id === id);
    const ch = this.places(c).find((x) => x.id === chid);
    if (!m || !ch || m.deleted) return;
    Object.assign(m, { deleted: true, removed_by: this.person(by, c.me), text: '', files: [], reactions: [] });
    this.send(c, { type: 'edited', channel: chid, message: m });
    this.threadChanged(c, chid);
    const detail = `in ${ch.label}`;
    const last = c.log[0];
    const n = /^deleted (?:a message|(\d+) messages) by$/.exec(last?.action ?? '');
    if (n && last.by.id === by.person.id && last.target.id === m.author.id && last.detail === detail) {
      last.action = `deleted ${Number(n[1] ?? 1) + 1} messages by`;
      last.ts = Date.now();
    } else {
      this.note(c, by, 'deleted a message by', this.member(c, m.author.id), detail);
    }
  }

  private endedAs(how: EndedHow): ConnectionStatus {
    return { state: 'ended', how, message: ENDED[how] };
  }

  private connect(c: Community, status: ConnectionStatus) {
    c.connection = status;
    this.send(c, { type: 'connection', status });
    if (status.state === 'online') this.caughtUp(c);
  }

  /** Approves or denies a request you may answer. */
  private answer(c: Community, chid: string, request: string, approve: boolean): OutboxEntry {
    const ch = this.ch(c, chid);
    const a = (c.approvals.get(ch.id) ?? []).find((x) => x.id.startsWith(request));
    if (!a) throw fail('input.not_found', "That request isn't here any more.", '');
    if (!a.you_can_answer) throw fail('auth.not_allowed', "You can't answer this request.", 'The agent asked someone else.');
    if (a.status.state !== 'pending') throw fail('input.cannot', 'That request was already answered.', '');
    if (Date.now() > a.expires_at) throw fail('input.cannot', 'That request ran out of time.', 'The agent can ask again.');
    const e = this.entry(c, ch.id, 'approval', approve ? 'approve' : 'deny', { id: a.id }, approve);
    c.actions.set(e.item, () => {
      const me = this.person(c.me, c.me);
      a.status = approve ? { state: 'approved', by: me } : { state: 'denied', by: me };
      this.send(c, { type: 'approval', channel: ch.id, approval: a });
      e.status = { state: 'delivered', message_id: a.id };
      this.send(c, { type: 'outbox', item: e });
    });
    this.send(c, { type: 'outbox', item: e });
    this.flush(c);
    return JSON.parse(JSON.stringify(e));
  }

  private page(c: Community, chid: unknown, before: string | null, limit: number, near?: { id: string; after: boolean }): MessagePage {
    const ch = this.place(c, chid);
    // Names as they are now (people may have renamed since).
    const named = (m: MessageItem): MessageItem => {
      const who = c.members.find((x) => x.person.id === m.author.id);
      return who ? { ...m, author: this.person(who, c.me), trust: m.private ? [] : this.trust(c, who) } : m;
    };
    const all = (c.messages.get(ch.id) ?? []).map(named);
    const t = c.threads.get(ch.id);
    const rootId = t && 'id' in t.root ? t.root.id : null;
    const root = t && c.messages.get(t.channel)?.find((m) => m.id === rootId);
    let end = all.length;
    if (before) {
      const at = all.findIndex((m) => m.id === before);
      if (at >= 0) end = at;
    }
    const size = Math.min(200, Math.max(1, limit));
    let start = Math.max(0, end - size);
    if (near) {
      const at = all.findIndex((m) => m.id === near.id);
      if (at < 0) throw fail('not_found', "There's no such message here.", '');
      start = near.after ? at + 1 : Math.max(0, Math.min(at - Math.floor(size / 2), all.length - size));
      end = Math.min(all.length, start + size);
    }
    return {
      channel: ch,
      messages: all.slice(start, end),
      more_before: start > 0,
      more_after: end < all.length,
      hidden: 0,
      pending: c.outbox.filter((e) => e.channel === ch.id),
      thread: t ? this.thread(c, t) : null,
      root: root ? named(root) : null,
      changes: t ? t.changes.map((_, i) => changeInfo(t, i, this.byId(c))) : [],
      approvals: c.approvals.get(ch.id) ?? [],
    };
  }

  private entry(c: Community, chid: string, kind: OutboxKind, text: string | null, target: MessageRef | null, on: boolean | null): OutboxEntry {
    const e: OutboxEntry = {
      item: this.item++,
      channel: chid,
      kind,
      text,
      target,
      reaction_on: on,
      queued_at: Date.now(),
      status: { state: 'sending', waiting: this.canSend(c) ? 'sending now' : 'waiting to connect' },
    };
    c.outbox.push(e);
    return e;
  }

  private canSend(c: Community): boolean {
    return this.online && c.connection.state !== 'working_offline' && c.connection.state !== 'ended';
  }

  // ---- Files (spike 9) ----

  /** attach_data: raw bytes, with the handle and offset as headers. */
  attachData(headers: Headers, bytes: Uint8Array): null {
    const f = this.handed.get(headers.get('attach') ?? '');
    if (!f) throw fail('app.not_attached', "That file isn't attached any more.", 'Attach it again.');
    if (Number(headers.get('offset')) !== f.got || f.got + bytes.length > f.size) {
      throw fail('file.changed', 'The file changed while Pooch was reading it.', 'Try again.');
    }
    f.parts.push(bytes);
    f.got += bytes.length;
    return null;
  }

  private arrived(id: unknown): Handed {
    const f = this.handed.get(String(id));
    if (!f || f.got !== f.size) throw fail('app.not_attached', "That file isn't attached any more.", 'Attach it again.');
    return f;
  }

  /** Files on this computer: those sent from here or downloaded. */
  private kept(c: Community): KeptFiles {
    const here = [...c.messages.values()].flat().flatMap((m) => m.files ?? []).filter((f) => f.here);
    return { used: here.reduce((n, f) => n + f.size, 0), limit: c.keep };
  }

  /** Removes the oldest until they take at most this much. */
  private letGo(c: Community, most: number) {
    for (const f of [...c.messages.values()].flat().flatMap((m) => m.files ?? [])) {
      if (this.kept(c).used <= most) return;
      if (!f.here) continue;
      f.here = false;
      this.send(c, { type: 'file', id: f.id, progress: { done: 0, total: 0, complete: false, failed: null } });
    }
  }

  private used(c: Community): number {
    const all = [...c.messages.values()].flat();
    return all.reduce((n, m) => n + (m.files ?? []).reduce((k, f) => k + f.size, 0), 0);
  }

  private file(c: Community, r: MessageRef, index: number): { file: FileInfo; message: MessageItem } {
    const id = this.resolve(c, r);
    for (const list of c.messages.values()) {
      const message = list.find((m) => m.id === id);
      const file = message?.files?.[index];
      if (message && file) return { file, message };
    }
    throw fail('file.unavailable', "That file isn't available any more.", '');
  }

  private postFiles(c: Community, chid: string, msg: NewMessage, files: AttachedFile[]): OutboxEntry {
    const infos = files.map((f, index) => {
      const h = this.arrived(f.attach);
      const check = checkOf(h);
      return fileInfo({
        index,
        id: hexId('5c'),
        name: check.name,
        kind: check.kind,
        size: check.size,
        picture: check.picture,
        alt: f.alt,
        here: true,
      });
    });
    const e = this.post(c, chid, msg, infos);
    this.posted.push(JSON.parse(JSON.stringify(files)));
    for (const f of files) this.handed.delete(f.attach);
    return e;
  }

  /** Moves a waiting message's files along, then lets it go out. */
  private upload(c: Community, e: OutboxEntry) {
    if (e.status.state !== 'sending' || !e.upload || e.upload.complete || this.uploading.has(e.item)) return;
    e.status.waiting = 'uploading';
    this.send(c, { type: 'outbox', item: e });
    if (this.holdUploads) return;
    this.uploading.add(e.item);
    setTimeout(() => {
      this.uploading.delete(e.item);
      if (!this.canSend(c) || !e.upload || e.status.state !== 'sending') return;
      if (this.holdUploads) return;
      e.upload.done = Math.min(e.upload.total, e.upload.done + Math.ceil(e.upload.total / 4));
      e.upload.complete = e.upload.done === e.upload.total;
      if (e.upload.complete) e.status.waiting = 'sending now';
      this.send(c, { type: 'outbox', item: e });
      this.flush(c);
    }, this.delay);
  }

  /** Saves a file, getting it first if it isn't here. */
  private async save(c: Community, r: MessageRef, index: number): Promise<Saved> {
    const { file } = this.file(c, r, index);
    if (!file.here) {
      let stopped = false;
      this.fetching.set(file.id, () => (stopped = true));
      try {
        for (let done = 0; done < 4; ) {
          await new Promise((go) => setTimeout(go, this.delay));
          if (stopped) throw fail('file.stopped', 'The download was stopped.');
          if (this.holdDownloads && done === 2) continue;
          done += 1;
          this.send(c, {
            type: 'file',
            id: file.id,
            progress: { done: Math.floor((file.size * done) / 4), total: file.size, complete: done === 4, failed: null },
          });
        }
      } finally {
        this.fetching.delete(file.id);
      }
      file.here = true;
    }
    let n = 0;
    while (this.downloads.includes(numbered(file.name, n))) n += 1;
    this.downloads.push(numbered(file.name, n));
    return { name: numbered(file.name, n), folder: '/home/you/Downloads' };
  }

  private post(c: Community, chid: string, msg: NewMessage, files: FileInfo[] = []): OutboxEntry {
    const ch = this.place(c, chid);
    const text = msg.text ?? '';
    if (!text.trim() && !files.length) throw fail('input.cannot', "There's nothing to send.", '');
    if (text.length > 4000) throw fail('app.too_long', 'That message is too long.', 'Split it into a few messages.');
    if (c.connection.state === 'ended') throw fail('member.removed', c.connection.message, '');
    if (ch.private?.cant_write) throw fail('auth.not_allowed', ch.private.cant_write, '');
    if (this.failWrites > 0) {
      this.failWrites--;
      throw fail('private.disk', "Pooch can't open or save the private messages on this device at the moment.", "Pooch keeps trying. Check that the disk isn't full.");
    }
    for (const id of msg.mentions ?? []) {
      if (!c.members.some((m) => m.person.id === id && m.role !== 'removed')) {
        throw fail('input.not_found', "Someone mentioned there isn't a member any more.", '');
      }
    }
    const e = this.entry(c, ch.id, 'message', text, msg.reply_to ?? null, null);
    if (files.length) {
      e.files = files;
      e.upload = { done: 0, total: files.reduce((n, f) => n + f.size, 0), complete: false, failed: null };
    }
    c.actions.set(e.item, () => {
      const reply = msg.reply_to ? this.resolve(c, msg.reply_to) : null;
      // Its thread may have been sent just before it.
      const to = e.channel;
      const m = this.addMessage(c, to, c.me, e.text ?? '', Date.now(), { reply_to: reply, files });
      if (m.private) {
        // It is signed, and on its way by itself from here on.
        const why = this.wontGo;
        this.wontGo = null;
        m.private.state = { state: 'sending', waiting: '' };
        this.later(() => {
          if (m.private) m.private.state = why ? { state: 'not_sent', reason: why } : { state: 'sent' };
          this.send(c, { type: 'edited', channel: to, message: m });
        }, this.delay);
      }
      e.status = { state: 'sent', message_id: m.id };
      this.send(c, { type: 'message', channel: to, message: m });
      this.threadChanged(c, to);
      this.send(c, { type: 'outbox', item: e });
      e.status = { state: 'delivered', message_id: m.id };
      this.send(c, { type: 'outbox', item: e });
    });
    this.send(c, { type: 'outbox', item: e });
    this.flush(c);
    return JSON.parse(JSON.stringify(e));
  }

  /** A target as a message ID (a queued post's, once sent). */
  private resolve(c: Community, r: MessageRef): string | null {
    if ('id' in r) return r.id;
    for (const e of c.outbox) {
      if (e.item === r.pending && (e.status.state === 'sent' || e.status.state === 'delivered')) return e.status.message_id;
    }
    return null;
  }

  private change(c: Community, chid: string, kind: OutboxKind, target: MessageRef, text: string | null, on: boolean | null = null): OutboxEntry {
    const ch = this.place(c, chid);
    if (kind === 'edit' && text !== null && text.length > 4000) throw fail('app.too_long', 'That message is too long.', '');
    const theirs = 'id' in target ? c.messages.get(ch.id)?.find((x) => x.id === target.id && !x.mine) : undefined;
    if (kind === 'delete' && theirs && !ch.can_moderate) {
      throw fail(
        'auth.not_allowed',
        this.ch(c, ch.parent ?? ch.id).kind === 'dm'
          ? 'In a DM, only the person who wrote a message can delete it.'
          : "Only moderators, admins and the owner can delete other people's messages.",
        '',
      );
    }
    // Nobody ever hears of a private one that hasn't gone out.
    if ('pending' in target && kind === 'delete' && ch.private) {
      const q = c.outbox.find((x) => x.item === target.pending);
      if (!q) throw fail('input.not_found', 'That message has already gone out. You can still delete it for everybody.', '');
      q.status = { state: 'discarded' };
      c.outbox = c.outbox.filter((x) => x !== q);
      c.actions.delete(q.item);
      this.send(c, { type: 'outbox', item: q });
      return q;
    }
    // Changing a post that hasn't gone out yet rewrites it in place.
    if ('pending' in target && kind === 'edit') {
      const q = c.outbox.find((x) => x.item === target.pending && x.status.state === 'sending');
      if (q && text !== null) {
        q.text = text;
        this.send(c, { type: 'outbox', item: q });
        return JSON.parse(JSON.stringify(q));
      }
    }
    const e = this.entry(c, ch.id, kind, text, target, on);
    c.actions.set(e.item, () => {
      const id = this.resolve(c, target);
      const at = e.channel;
      const m = (c.messages.get(at) ?? []).find((x) => x.id === id);
      if (m) {
        if (kind === 'edit' && text !== null) {
          m.text = text;
          m.edited = true;
          this.send(c, { type: 'edited', channel: at, message: m });
        } else if (kind === 'delete' && !m.mine) {
          this.removeMessage(c, at, m.id, c.me);
        } else if (kind === 'delete') {
          m.deleted = true;
          m.text = '';
          m.files = [];
          if (m.private) m.private.taken_back = true;
          this.send(c, { type: 'edited', channel: at, message: m });
          this.threadChanged(c, at);
        } else if (kind === 'reaction' && text) {
          const me = this.person(c.me, c.me);
          let r = m.reactions.find((x) => x.emoji === text);
          if (on && !r) m.reactions.push((r = { emoji: text, by: [], mine: false }));
          if (r) {
            r.by = r.by.filter((p) => p.id !== me.id);
            if (on) r.by.push(me);
            r.mine = !!on;
            if (!r.by.length) m.reactions = m.reactions.filter((x) => x !== r);
          }
          this.send(c, { type: 'reaction', channel: at, message: m });
        }
      }
      e.status = { state: 'delivered', message_id: id ?? '' };
      this.send(c, { type: 'outbox', item: e });
    });
    this.send(c, { type: 'outbox', item: e });
    this.flush(c);
    return JSON.parse(JSON.stringify(e));
  }

  /** Sends what's waiting, in order, if it can. Messages whose files are
   * still uploading step aside. */
  private flush(c: Community) {
    if (!this.canSend(c)) return;
    for (const e of c.outbox) this.upload(c, e);
    setTimeout(() => {
      if (!this.canSend(c)) return;
      for (const e of [...c.outbox].sort((x, y) => x.item - y.item)) {
        if (e.status.state !== 'sending' || (e.upload && !e.upload.complete)) continue;
        const act = c.actions.get(e.item);
        c.actions.delete(e.item);
        act?.();
      }
      c.outbox = c.outbox.filter((e) => e.status.state === 'sending' || e.status.state === 'not_sent');
    }, this.delay);
  }

  // ---- Test hooks ----

  /** What the check-up finds, if a test says so. */
  findings: DoctorFinding[] | null = null;

  /** The check-up as Windows gave it at first: the same line once per key
   * file, which nobody there can do anything about. */
  windowsFindings() {
    const secrets = (whose: string): DoctorFinding => ({
      code: 'keys.not_checked',
      level: 'note',
      message: `Your secrets for ${whose} in Pack are in your personal folder; this system doesn't let Pooch double-check who else can read them.`,
      action: null,
    });
    const running = (whose: string): DoctorFinding => ({
      code: 'profile.in_use',
      level: 'note',
      message: `Pooch is running for ${whose} in Pack right now, so some checks were skipped.`,
      action: null,
    });
    this.findings = [
      { code: 'data.ok', level: 'ok', message: "Pooch's data folder is fine.", action: null },
      ...['the host', 'you'].flatMap((w) => [secrets(w), secrets(w), running(w)]),
    ];
  }

  /** What a community's connection is from now on (by its name). */
  connectionIs(name: string, status: ConnectionStatus) {
    const c = [...this.communities.values()].find((x) => x.info.name === name);
    if (c) this.connect(c, status);
  }

  networkDown() {
    this.online = false;
    for (const c of this.communities.values()) {
      if (c.connection.state === 'working_offline' || c.connection.state === 'ended') continue;
      c.connection = { state: 'offline' };
      this.send(c, { type: 'connection', status: c.connection });
    }
  }

  networkUp() {
    this.online = true;
    for (const c of this.communities.values()) {
      if (c.connection.state === 'working_offline' || c.connection.state === 'ended') continue;
      c.connection = { state: 'online' };
      this.send(c, { type: 'connection', status: c.connection });
      this.caughtUp(c);
      this.flush(c);
      if (c.links.state === 'waiting') this.turnOffLinks(c);
      for (const id of c.cleanUps.keys()) this.runCleanUp(c, id);
    }
  }

  /** Everything that was missed is here now (spike 13). */
  private caughtUp(c: Community) {
    if (!this.holdCatchUp) this.send(c, { type: 'caught_up' });
  }

  /** Ends `holdCatchUp`. */
  releaseCatchUp() {
    this.holdCatchUp = false;
    for (const c of this.communities.values()) if (c.connection.state === 'online') this.caughtUp(c);
  }

  /** Someone clicks a notification (the last one by default). */
  clickNotification(at = this.notifications.length - 1) {
    const n = this.notifications[at];
    if (n) this.emit({ kind: 'open', place: n.to });
  }

  /** Somebody goes to a conversation, as from a notification. */
  goTo(channel: string) {
    this.emit({ kind: 'open', place: { community: this.order[0], channel, message: null } });
  }

  /** Everything still waiting runs out of time (as after 7 days). */
  expireWaiting() {
    for (const c of this.communities.values()) {
      for (const e of c.outbox) {
        if (e.status.state !== 'sending') continue;
        e.status = { state: 'not_sent', reason: "It couldn't be sent within 7 days." };
        this.send(c, { type: 'outbox', item: e });
        if (e.kind === 'task') this.threadChanged(c, e.channel);
      }
    }
  }

  /** Somebody else (by ID) starts a thread on a message (found by its
   * text), or on the channel's last one. */
  threadBy(id: string, title: string, opts: { community?: string; channel?: string; on?: string; ts?: number } = {}): string {
    const c = this.c(opts.community ?? this.order[0]);
    const ch = c.channels.find((x) => x.id === opts.channel || x.name === opts.channel) ?? c.channels[0];
    const list = c.messages.get(ch.id) ?? [];
    const root = list.find((m) => !!opts.on && m.text.includes(opts.on)) ?? list[list.length - 1];
    if (!root) throw fail('input.not_found', 'No such message.', '');
    const t: MockThread = {
      id: hexId('d8'),
      was: null,
      channel: ch.id,
      root: { id: root.id },
      title,
      by: this.member(c, id).person.id,
      ts: opts.ts ?? Date.now(),
      waiting: false,
      changes: [],
    };
    c.threads.set(t.id, t);
    c.messages.set(t.id, []);
    this.threadChanged(c, t.id);
    return t.id;
  }

  /** Somebody (by ID) changes the task of a thread (by ID or title). */
  taskBy(id: string, thread: string, set: TaskUpdate, opts: { community?: string; ts?: number } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const t = [...c.threads.values()].find((x) => x.id === thread || x.title === thread);
    if (!t) throw fail('input.not_found', 'No such thread.', '');
    this.applyTask(c, t, this.member(c, id), set, opts.ts);
  }

  /** A few threads in #general, plain ones and tasks. The window is told
   * of them, and has read them. */
  threads() {
    const c = this.c(this.order[0]);
    const by = (name: string) => c.members.find((m) => m.profile_name === name) ?? c.me;
    const helper = c.members.find((m) => m.is_agent) ?? c.me;
    const [sam, ana] = [by('Sam'), by('Ana')];
    const now = Date.now();
    const day = (n: number) => {
      const d = new Date(now + n * DAY);
      return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    };
    const say = (t: string, who: MemberInfo, text: string, minutes: number) => this.addMessage(c, t, who, text, now - minutes * MINUTE);
    const start = (who: MemberInfo, title: string, on: string, hours: number) =>
      this.threadBy(who.person.id, title, { on, ts: now - hours * 60 * MINUTE });
    const set = (t: string, who: MemberInfo, change: TaskUpdate, hours: number) =>
      this.taskBy(who.person.id, t, change, { ts: now - hours * 60 * MINUTE });

    const snacks = start(ana, 'Who brings what', 'I can bring snacks', 0.7);
    say(snacks, ana, 'I have crisps and olives.', 45);
    say(snacks, c.me, 'Then I get the drinks.', 42);
    const buy = start(sam, 'Buy the expansion', 'board games', 20);
    set(buy, sam, { status: 'open' }, 20);
    say(buy, sam, 'The shop has two left.', 1190);
    set(buy, ana, { status: 'in progress', assignee: ana.person.id }, 19);
    set(buy, sam, { due: day(-1) }, 18);
    const scores = start(c.me, 'Keep the scores', 'Carcassonne', 0.4);
    set(scores, c.me, { status: 'open', assignee: helper.person.id, due: day(5) }, 0.4);
    const table = start(sam, 'Fix the wobbly table before Saturday', 'Morning all', 23);
    set(table, sam, { status: 'blocked', assignee: c.me.person.id, due: day(1) }, 22);
    say(table, sam, 'Needs a longer screw.', 1300);
    const map = start(c.me, 'Send everyone the address', 'Directions', 0.1);
    set(map, c.me, { status: 'open' }, 0.1);
    set(map, c.me, { status: 'done' }, 0.05);
    const old = start(sam, 'Find a date for the summer party', 'Morning all', 24 * 40);
    set(old, sam, { status: 'open' }, 24 * 40);
    set(old, sam, { status: 'done' }, 24 * 30);
    for (const id of [snacks, buy, scores, table, map, old]) this.threadChanged(c, id);
  }

  /** This many plain threads on one message, the last one just now. */
  manyThreads(count: number) {
    const c = this.c(this.order[0]);
    for (let i = 1; i <= count; i++) this.threadBy(c.me.person.id, `Thread ${i}`, { ts: Date.now() - (count - i) * 60 * MINUTE });
  }

  /** Someone else posts (by default the first other member), maybe
   * mentioning you or others (by ID) or replying to a message. */
  incoming(opts: {
    community?: string;
    channel?: string;
    text: string;
    mentionMe?: boolean;
    from?: string;
    mention?: string[];
    replyTo?: string;
    files?: PretendFile[];
    extra?: Partial<MessageItem>;
  }) {
    const c = opts.community ? this.c(opts.community) : this.c(this.order[0]);
    const ch = opts.channel ? (this.places(c).find((x) => x.id === opts.channel || x.name === opts.channel) ?? c.channels[0]) : c.channels[0];
    const who = opts.from ? this.member(c, opts.from) : (c.members.find((m) => !m.is_you && !m.is_agent) ?? c.me);
    const named = [...(opts.mentionMe ? [c.me] : []), ...(opts.mention ?? []).map((id) => this.member(c, id))];
    const text = [...named.map((m) => `@${this.token(m)}`), opts.text].join(' ');
    const m = this.addMessage(c, ch.id, who, text, Date.now(), {
      reply_to: opts.replyTo ?? null,
      files: this.pretend(opts.files),
      ...opts.extra,
    });
    this.send(c, { type: 'message', channel: ch.id, message: m });
    this.threadChanged(c, ch.id);
    return m;
  }

  private pretend(files: PretendFile[] = []): FileInfo[] {
    return files.map((f, index) => fileInfo({ index, id: hexId('5c'), ...f }));
  }

  /** Every upload going on is this far (0 to 1), and stays there. */
  uploadTo(part: number) {
    this.holdUploads = true;
    for (const c of this.communities.values()) {
      for (const e of c.outbox) {
        if (!e.upload || e.status.state !== 'sending') continue;
        e.upload.done = Math.floor(e.upload.total * part);
        this.send(c, { type: 'outbox', item: e });
      }
    }
  }

  /** Uploads go on again. */
  releaseUploads() {
    this.holdUploads = false;
    for (const c of this.communities.values()) this.flush(c);
  }

  /** The server refuses every upload going on. */
  failUploads(reason: string) {
    for (const c of this.communities.values()) {
      for (const e of c.outbox) {
        if (!e.upload || e.status.state !== 'sending') continue;
        e.status = { state: 'not_sent', reason };
        this.send(c, { type: 'outbox', item: e });
      }
    }
  }

  /**
   * Spike 8: a post by the agent arrives that isn't confirmed yet (it was
   * paused around then, and the server hasn't said which came first).
   */
  unconfirmedPost(text: string, opts: { community?: string; files?: PretendFile[] } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const ch = c.channels[0];
    const agent = c.members.find((m) => m.is_agent);
    if (!agent) throw fail('input.not_found', 'No agent here.', '');
    const m = this.addMessage(c, ch.id, agent, text, Date.now() - 2 * MINUTE, { pending: true });
    if (opts.files?.length) {
      // Its files wait until it's confirmed.
      m.files_note = 'This message has files. Pooch shows them once it has checked the message.';
      this.heldFiles.set(m.id, this.pretend(opts.files));
    }
    this.send(c, { type: 'message', channel: ch.id, message: m });
    return m;
  }

  /** Spike 8: an unconfirmed post settles: it stays (`keep`) or goes. */
  settle(id: string, keep: boolean, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    for (const [chid, list] of c.messages) {
      const m = list.find((x) => x.id === id);
      if (!m) continue;
      m.pending = false;
      m.files_note = null;
      if (keep) m.files = this.heldFiles.get(m.id) ?? [];
      if (!keep) {
        m.deleted = true;
        m.text = '';
      }
      this.send(c, { type: 'edited', channel: chid, message: m });
      return m;
    }
    throw fail('input.not_found', 'No such message.', '');
  }

  /** Someone's presence changes (the first other person by default). */
  presenceChange(p: Presence, opts: { community?: string; member?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const who = opts.member
      ? this.member(c, opts.member)
      : (c.members.find((m) => !m.is_you && !m.is_agent) ?? c.me);
    if (p === 'offline') c.presence.delete(who.person.id);
    else c.presence.set(who.person.id, p);
    this.sendPresence(c);
    return who;
  }

  /** Your agent asks for approval in a channel (general by default). */
  agentAsks(summary: string, opts: { community?: string; channel?: string; minutes?: number; askOthers?: boolean } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const ch = opts.channel ? (c.channels.find((x) => x.id === opts.channel || x.name === opts.channel) ?? c.channels[0]) : c.channels[0];
    const agent = c.members.find((m) => m.is_agent);
    if (!agent) throw fail('input.not_found', 'No agent here.', '');
    const a = this.ask(c, ch.id, agent, summary, Date.now(), opts.minutes ?? 30);
    if (opts.askOthers) {
      // As if someone else ran the agent: you see it, but can't answer.
      const other = c.members.find((m) => !m.is_you && !m.is_agent);
      a.approvers = other ? [this.person(other, c.me)] : [];
      a.you_can_answer = false;
    }
    this.send(c, { type: 'approval', channel: ch.id, approval: a });
    return a;
  }

  /** An agent joins: yours, or run by `owner` (a member's ID). Without a
   * name it goes by its ID, as on the Rust side. */
  agentJoins(name: string, opts: { community?: string; owner?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const owner = opts.owner ? this.member(c, opts.owner) : c.me;
    const m = this.newMember('member', { name, owner: this.person(owner, c.me) });
    if (!name) {
      m.handle = m.handle.split(' ')[0];
      m.person = { ...m.person, name: m.handle, key_name: m.handle };
    }
    c.members.push(m);
    this.happens(c, { kind: 'joined' }, m, owner);
    c.presence.set(m.person.id, 'online');
    this.memberChanged(c, m);
    this.sendPresence(c);
    return m;
  }

  /** Marks someone as a lookalike (the Rust side never does for agents
   * today, but the window must be ready for it). */
  flag(id: string, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const m = this.member(c, id);
    m.lookalike = true;
    this.send(c, { type: 'member_changed', member: m });
    return m;
  }

  /** Someone new joins (for invite tests), maybe under a name, or word of
   * it comes late: `ts`. */
  memberJoins(community?: string, name: string | null = null, ts = Date.now()) {
    const c = this.c(community ?? this.order[0]);
    const m = this.newMember('member');
    m.profile_name = name;
    c.members.push(m);
    this.happens(c, { kind: 'joined' }, m, null, { ts });
    this.memberChanged(c, m);
    return m;
  }

  /** What was said about people turns out not to count (the last `n`). */
  neverHappened(n = 1, community?: string) {
    const c = this.c(community ?? this.order[0]);
    c.happened.splice(-n);
    this.send(c, { type: 'member_changed', member: c.me });
  }

  /** Someone else (by ID) chooses a new name. */
  memberRenames(id: string, name: string, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const m = this.member(c, id);
    m.profile_name = name;
    this.memberChanged(c, m);
    return m;
  }

  /** Someone (by ID) is banned, by `by` (else the owner). */
  memberBanned(id: string, opts: { community?: string; by?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const m = this.member(c, id);
    const by = opts.by ? this.member(c, opts.by) : (c.members.find((x) => x.role === 'owner') ?? c.me);
    this.putOut(c, m, true, by);
    return m;
  }

  /** The owner declares the last ban of someone (by ID) void: they are back
   * with the role they had, here an ordinary member's. */
  declaresVoid(id: string, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const m = this.member(c, id);
    const owner = c.members.find((x) => x.role === 'owner') ?? c.me;
    const ban = [...c.happened].reverse().find((h) => h.who === id && h.what.kind === 'banned');
    const line = c.log.find((l) => l.target.id === id && l.action === 'banned');
    if (!ban?.by || !line) throw new Error('nobody banned them');
    const by = this.member(c, ban.by);
    ban.void = true;
    line.detail = '(cancelled by the owner)';
    m.role = 'member';
    m.banned = false;
    c.bans.delete(id);
    const whose = by === c.me ? 'your' : `${this.person(by, c.me).name}'s`;
    this.note(c, owner, `cancelled ${whose} ban of`, m, '');
    this.happens(c, { kind: 'declared_void', was: 'ban' }, m, owner);
    c.happened[c.happened.length - 1].signed_by = by.person.id;
    this.memberChanged(c, m);
    return m;
  }

  /** You get another role (`owner` too, for tests). */
  yourRole(role: Exclude<Role, 'removed'>, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    c.me.role = role;
    this.youChanged(c);
  }

  /** Someone (by ID) has another role from now on. */
  personRole(id: string, role: Exclude<Role, 'removed'>, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const m = this.member(c, id);
    m.role = role;
    this.memberChanged(c, m);
  }

  /** You are removed or banned, or (null) let in again as a member. With
   * `quiet`, your app isn't told until it asks. (Then you aren't hosting
   * it either: that's the owner, who can't be removed.) */
  youAre(how: 'removed' | 'banned' | null, opts: { community?: string; quiet?: boolean } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    c.me.role = how ? 'removed' : 'member';
    c.me.banned = how === 'banned';
    c.info.hosted_here = false;
    if (opts.quiet) return;
    if (how) c.presence.clear();
    else c.presence.set(c.me.person.id, 'online');
    this.connect(c, how ? this.endedAs(how) : { state: 'online' });
    this.powers(c);
    this.emit({ kind: 'resync', community: c.info.id });
  }

  // ---- Your devices (spike 16) ----

  private newsOf(c: Community): DeviceNews {
    const mine = (d: DeviceRef | null) => d && { ...d, yours: c.devices.some((x) => x.id === d.id) };
    const count = (what: DeviceNewsItem['what']) => c.deviceNews.filter((n) => n.item.what === what).length;
    return {
      items: c.deviceNews.slice(0, NEWS_SHOWN).map(({ item }) => ({
        ...item,
        device: { ...item.device, yours: c.devices.some((x) => x.id === item.device.id) },
        added_by: mine(item.added_by),
        removed_by: mine(item.removed_by),
      })),
      added: count('added'),
      removed: count('removed'),
      added_and_removed: count('added_and_removed'),
      until: c.deviceTurn,
    };
  }

  private deviceRef(c: Community, id: string): DeviceRef {
    const d = c.devices.find((x) => x.id === id);
    return { id, name: d?.name ?? null, yours: !!d, this_one: !!d?.this_one };
  }

  /** Another device of yours (your laptop, or `by`) adds one, or `count` of
   * them at once. `claimed`: what its clock said, if that is far off. */
  devicesAdded(opts: { community?: string; count?: number; by?: string; claimed?: number; again?: boolean } = {}): string[] {
    const c = this.c(opts.community ?? this.order[0]);
    const by = opts.by ?? 'device-9be27a';
    const now = Date.now();
    c.deviceTurn += 1;
    const ids: string[] = [];
    for (let i = 0; i < (opts.count ?? 1); i++) {
      const start = (0x3fa2c1 + (c.devices.length - 2) * 0x1d0b3).toString(16);
      const d = device(start, null, {
        added_ts: opts.claimed ?? now,
        added_by: by,
        learned_ts: opts.claimed === undefined ? null : now,
        new: true,
      });
      c.devices.push(d);
      ids.push(d.id);
      const item: DeviceNewsItem = {
        device: this.deviceRef(c, d.id),
        what: 'added',
        added_by: this.deviceRef(c, by),
        removed_by: null,
        ts: now,
        claimed_ts: opts.claimed ?? null,
        again: !!opts.again,
      };
      c.deviceNews.push({ turn: c.deviceTurn, item });
    }
    this.send(c, { type: 'device_news', news: this.newsOf(c) });
    return ids;
  }

  /** Another device of yours removes one. */
  deviceGone(id: string, opts: { community?: string; by?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const open = c.deviceNews.find((n) => n.item.device.id === id && n.item.what === 'added');
    const item: DeviceNewsItem = {
      device: this.deviceRef(c, id),
      what: open ? 'added_and_removed' : 'removed',
      added_by: open?.item.added_by ?? null,
      removed_by: this.deviceRef(c, opts.by ?? 'device-9be27a'),
      ts: Date.now(),
      claimed_ts: null,
      again: false,
    };
    c.deviceTurn += 1;
    c.devices = c.devices.filter((d) => d.id !== id);
    c.deviceNews = [...c.deviceNews.filter((n) => n !== open), { turn: c.deviceTurn, item }];
    this.send(c, { type: 'device_news', news: this.newsOf(c) });
  }

  /** This device is removed from your account; you stay a member. */
  deviceRemoved(opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    c.info.hosted_here = false;
    this.connect(c, this.endedAs('device_removed'));
  }

  // ---- Recovery codes (spike 17) ----

  private codeInfo(c: Community): CodeInfo {
    const behind = c.recovery.status === 'waiting' && this.holdCatchUp && c.devices.some((d) => d.this_one && d.recovered_ts);
    const now = {
      status: behind ? ('on_its_way' as const) : c.recovery.status,
      must: c.me.role === 'owner',
      heard: c.recovery.status !== 'saved' || c.me.role !== 'owner' || !c.recovery.unheard,
      replacing: c.recovery.replacing,
    };
    // As in Rust: a new number whenever something is different.
    const said = JSON.stringify(now);
    if (said !== c.recovery.said) {
      c.recovery.said = said;
      c.recovery.turn = ++this.codeTurn;
    }
    return { ...now, turn: c.recovery.turn };
  }

  /** The community hears that its owner saved the code. */
  codeHeard(opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    c.recovery.unheard = false;
    this.send(c, { type: 'code', code: this.codeInfo(c) });
  }

  private sheet(c: Community): CodeSheet {
    if (this.codeInfo(c).status !== 'waiting' || c.recovery.replacing) {
      throw fail('input.cannot', 'There is no recovery code to save here.', 'See where you stand with `pooch recovery status`.');
    }
    return sheetOf(c.recovery);
  }

  /** The community that a new computer can get back into: you were an admin
   * in it, and a thief had your phone. */
  lost(): Community {
    if (!this.elsewhere) {
      const c = this.newCommunity('Pack', false);
      this.communities.delete(c.info.id);
      this.order.pop();
      const now = Date.now();
      const rae = this.newMember('owner');
      const ana = this.newMember('member');
      rae.profile_name = 'Rae';
      ana.profile_name = 'Ana';
      c.me.role = 'admin';
      c.me.profile_name = 'Jo';
      c.members.push(rae, ana);
      this.rename(c);
      c.presence.set(rae.person.id, 'online');
      this.addMessage(c, c.channels[0].id, rae, 'Has anybody heard from Jo?', now - 20 * MINUTE);
      c.devices = [device('41c09b', null), device('9be27a', null, { added_ts: now - 40 * DAY, added_by: 'device-41c09b' })];
      c.recovery.status = 'saved';
      c.changes = thiefChanges(now);
      this.elsewhere = c;
    }
    return this.elsewhere;
  }

  /** What was written down for it. */
  lostSheet(): { code: string; address: string } {
    const { code, address } = this.lost().recovery;
    return { code, address };
  }

  private async recoverBegin(address: string, code: string): Promise<Recovering> {
    const turn = ++this.askedTurn;
    this.asked = null;
    await new Promise((r) => setTimeout(r, this.delay));
    if (turn !== this.askedTurn) throw fail('app.stopped', 'Stopped.', '');
    if (this.unreachable) throw fail('net.unreachable', "Pooch couldn't reach the community. The host's computer may be off or offline.", '');
    if (this.lostAnswer) {
      const c = this.lostAnswer;
      this.lostAnswer = null;
      return { state: 'done', community: this.snapshot(c) };
    }
    if (this.recoverFails) throw this.recoverFails;
    const c = [...this.communities.values()].find((x) => x.recovery.address === address) ?? this.lost();
    if (c.recovery.used.includes(code)) throw fail('recovery.used', 'That recovery code was used or replaced already.', '');
    if (c.recovery.code !== code) throw fail('recovery.unknown', "That recovery code isn't for anybody in this community.", '');
    if (c.me.banned) throw fail('member.banned', ENDED.banned, '');
    const out = c.me.role === 'removed';
    if (out && address.startsWith('pooch-at:')) throw fail('member.removed', ENDED.removed, '');
    this.asked = c;
    return {
      state: 'ready',
      outlook: {
        community: c.info.name,
        name: c.me.profile_name ?? null,
        role: c.me.role === 'removed' ? null : c.me.role,
        devices: c.devices.filter((d) => !d.this_one).map((d) => ({ id: d.id, added: d.added_ts })),
        more_devices: 0,
        changes: c.changes.map((x) => x.change),
        more_changes: 0,
      },
    };
  }

  /** The code was used: this is your only device there from now on. */
  private comeBack(c: Community) {
    const id = c.info.id;
    c.recovery.used.push(c.recovery.code);
    Object.assign(c.recovery, { code: newCode(100 + this.codes++).code, status: 'waiting', replacing: null });
    c.devices = [device('c81d4e', 'desktop app', { this_one: true, recovered_ts: Date.now() })];
    c.deviceNews = [];
    if (c.me.role === 'removed') c.me.role = 'member';
    c.connection = { state: 'online' };
    c.presence.set(c.me.person.id, 'online');
    if (!this.order.includes(id)) this.order.push(id);
    this.communities.set(id, c);
    if (c === this.elsewhere) this.elsewhere = null;
  }

  /** The community takes the new code, or doesn't. */
  settleReplacing(taken: boolean, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const r = c.recovery;
    if (!r.next) return;
    if (taken) {
      r.used.push(r.code);
      r.code = r.next;
      r.status = 'waiting';
    }
    r.next = null;
    r.replacing = taken ? null : { state: 'refused' };
    this.send(c, { type: 'code', code: this.codeInfo(c) });
  }

  /** Your code was used on another device: this one is signed out. */
  codeUsed(opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    c.info.hosted_here = false;
    this.connect(c, this.endedAs('recovered'));
  }

  /** A device is being removed, and the community hasn't taken it yet. */
  deviceLeaving(id: string, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const d = c.devices.find((x) => x.id === id);
    if (d) d.leaving = true;
  }

  /** Someone else (by ID) removes a message: a moderator. */
  moderatorRemoves(message: string, by: string, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    for (const [chid, list] of c.messages) {
      if (list.some((m) => m.id === message)) this.removeMessage(c, chid, message, this.member(c, by));
    }
  }

  /** Two people (by ID) ban each other while disconnected; with `remove`,
   * the second one only removed the first. */
  quarrel(a: string, b: string, opts: { community?: string; remove?: boolean } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    c.quarrels = [
      { by: a, target: b, remove: false },
      { by: b, target: a, remove: !!opts.remove },
    ];
    for (const id of [a, b]) {
      const m = this.member(c, id);
      m.role = 'member';
      this.memberChanged(c, m);
    }
    this.send(c, { type: 'reviews', reviews: this.reviews(c) });
  }

  /** Someone (by ID) has posted `count` messages, a few seconds apart,
   * the last one just now. The window isn't told: use it before it opens
   * the channel, or reload. */
  posts(id: string, count: number, opts: { community?: string; channel?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    const ch = c.channels.find((x) => x.name === opts.channel) ?? c.channels[0];
    const who = this.member(c, id);
    for (let i = 1; i <= count; i++) this.addMessage(c, ch.id, who, `Buy now! ${i}`, Date.now() - (count - i) * 100);
    this.emit({ kind: 'resync', community: c.info.id });
  }

  /** Someone presses the window's close button (as tray.rs decides). */
  closing() {
    const choice = this.tray ? this.prefs.onClose : 'close';
    if (choice === 'keep') this.hidden = true;
    else if (!choice) this.emit({ kind: 'ask_close' });
    else this.quit();
  }

  /** "Quit" in the tray's menu. */
  quit() {
    if (this.unsent) {
      this.hidden = false;
      this.emit({ kind: 'closing' });
    } else this.closed = true;
  }

  /** Whoever wrote a message (found by its text) changes it. */
  edits(text: string, to: string, opts: { community?: string } = {}) {
    const c = this.c(opts.community ?? this.order[0]);
    for (const [chid, list] of c.messages) {
      const m = list.find((x) => x.text === text);
      if (!m) continue;
      Object.assign(m, { text: to, edited: true });
      this.send(c, { type: 'edited', channel: chid, message: m });
    }
  }

  /** Clean-ups go on again. */
  releaseCleanUps() {
    this.holdCleanUps = false;
    for (const c of this.communities.values()) for (const id of c.cleanUps.keys()) this.runCleanUp(c, id);
  }
}
