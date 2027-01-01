// The types the Rust side sends, mirrored from pooch-client (types.rs)
// and the app layer (backend.rs). Field names stay snake_case, as serde
// writes them.

/** A badge made from their identity: shown next to every name, so two people
 * who picked the same name nearly always look different. (Somebody
 * determined can copy one.) */
export interface Badge {
  /** Colour index 0–9 (the `hue-N` classes). */
  hue: number;
  /** Two of them. */
  emoji: string;
}

/** You compared numbers with someone (spike 14). Only this device knows. */
export interface Check {
  matched: boolean;
  ts: number;
}

/** Why to be careful about someone (spike 14), for your own screen. */
export interface Caution {
  kind: 'differs' | 'like_checked' | 'like_you' | 'like_owner' | 'like_admin' | 'misleading';
  /** Whose name theirs looks like. */
  name?: string | null;
}

export interface Person {
  id: string;
  /** What to show: "you", your nickname for them, the name they chose
   * (with their key name after it when it looks like someone else's), or
   * their key name. */
  name: string;
  /** "member-3fa2c1", "owner-a763dc", "agent-645e26 (helper)". */
  key_name?: string;
  /** The same with a longer ID, where people have to be told apart:
   * "member-3fa2c19b04d7e6a1". */
  long_id?: string;
  badge?: Badge;
  is_agent?: boolean;
}

export type Role = 'owner' | 'admin' | 'mod' | 'member' | 'removed';

export type Presence = 'online' | 'idle' | 'offline';

export interface MemberInfo {
  person: Person;
  role: Role;
  is_agent: boolean;
  agent_owner: Person | null;
  is_you: boolean;
  /** What everyone else calls them (never "you"). */
  handle: string;
  /** The name they chose here (people only). */
  profile_name?: string | null;
  /** `hue:N` or an emoji. */
  avatar?: string | null;
  /** Your private nickname for them. */
  nickname?: string | null;
  /** Someone else's name looks the same: the ID goes beside it. By itself
   * nothing to worry about; `caution` says when there is. */
  lookalike?: boolean;
  check?: Check | null;
  caution?: Caution | null;
  /** A word of their name has letters of several alphabets. */
  mixed?: boolean;
  presence?: Presence;
  paused?: boolean;
  muted?: boolean;
  /** You run this agent. */
  can_pause?: boolean;
  /** You're an admin. */
  can_mute?: boolean;
  /** Who lets this agent open files people send (agents only; spike 9).
   * It needs both. */
  files?: AgentFiles | null;
  /** You may change that (you run it, or you're an admin). */
  can_set_files?: boolean;
  /** Banned, not just removed (spike 10): the role is 'removed' either way. */
  banned?: boolean;
  /** An agent that stopped because whoever runs it was removed or banned. */
  stopped?: boolean;
  /** What you may do about them: offer this and nothing else. */
  can?: ModOffers;
}

/** The roles people can be given (ownership can't be handed over yet). */
export type GivenRole = 'member' | 'mod' | 'admin';

/** What you may do about someone (spike 10). */
export interface ModOffers {
  remove: boolean;
  ban: boolean;
  unban: boolean;
  /** The other roles you could give them. */
  roles: GivenRole[];
}

/** How far back to delete a banned person's messages. */
export type DeleteWindow = 'hour' | 'day' | 'week' | 'all';

export interface BannedPerson {
  member: MemberInfo;
  by: Person | null;
  /** By that person's clock. */
  ts: number | null;
}

/** People who removed or banned each other while disconnected: ordinary
 * members until the owner decides about each. */
export interface Review {
  people: ReviewPerson[];
  /** What happened, in plain words. */
  text: string;
  /** You're the owner: show the choices. */
  you_decide: boolean;
}

export interface ReviewPerson {
  person: Person;
  by: Person[];
  /** A ban (else a removal). */
  ban: boolean;
}

/** `by`, `action`, `target`, `detail` make a sentence, in that order. */
export interface ModLogEntry {
  id: string;
  ts: number;
  by: Person;
  action: string;
  target: Person;
  detail: string;
}

/** Where turning off the open invite links stands. */
export type LinksOff =
  | { state: 'none' }
  | { state: 'waiting' }
  | { state: 'done'; count: number }
  | { state: 'refused'; reason: string };

/** Deleting a banned person's messages. */
export interface CleanUp {
  who: Person;
  done: number;
  left: number;
  state: 'working' | 'finished' | 'stopped';
}

/** How your time in a community ended. */
export type EndedHow =
  | 'removed'
  | 'banned'
  | 'agent_stopped'
  | 'device_removed'
  /** Your recovery code was used on another device (spike 17), so this one
   * was signed out. */
  | 'recovered';

export interface AgentFiles {
  owner: boolean;
  admins: boolean;
}

/** A file on a message (spike 9). Its content comes through
 * api.pictureUrl and api.saveFile, never as data in here. */
export interface FileInfo {
  /** Its number in the message, from 0. */
  index: number;
  /** As the 'file' event names it. */
  id: string;
  /** Made safe to show. */
  name: string;
  /** What a computer goes by ("exe" for photo.jpg.exe). */
  extension: string | null;
  /** "Picture", "PDF". */
  kind: string;
  size: number;
  size_words: string;
  picture: boolean;
  /** Width and height, as the sender says. */
  dims: [number, number] | null;
  alt: string | null;
  /** The preview's width and height, if there is one. */
  preview: [number, number] | null;
  /** All of it is on this computer. */
  here: boolean;
}

export interface FileProgress {
  done: number;
  /** 0 while unknown. */
  total: number;
  complete: boolean;
  /** It stopped, and why. */
  failed: string | null;
}

/** What Pooch found in a file that was just attached. */
export interface FileCheck {
  name: string;
  kind: string;
  size: number;
  size_words: string;
  picture: boolean;
  /** Pooch removes hidden details, unless told to keep the original. */
  cleanable: boolean;
  /** Show this before it's sent. */
  warning: string | null;
}

/** A file to send, by its handle from attach_start. */
export interface AttachedFile {
  attach: string;
  keep_original: boolean;
  alt: string | null;
}

export interface Saved {
  name: string;
  folder: string;
}

export interface FileLimits {
  max_file: number;
  max_total: number;
}

export interface MemberPresence {
  id: string;
  presence: Presence;
}

export type TrustTag = 'owner_verified' | 'delegated_command' | 'delegated_ask' | 'untrusted';

export interface AgentTrust {
  agent: Person;
  tag: TrustTag;
  words: string;
}

export type ApprovalStatus =
  | { state: 'pending' }
  | { state: 'approved'; by: Person }
  | { state: 'denied'; by: Person }
  | { state: 'expired' };

export interface ApprovalInfo {
  id: string;
  agent: Person;
  summary: string;
  action_hash: string;
  approvers: Person[];
  admins_too: boolean;
  ts: number;
  expires_at: number;
  status: ApprovalStatus;
  you_can_answer: boolean;
}

export type ChannelKind = 'open' | 'restricted' | 'dm' | 'thread';

export interface ChannelInfo {
  id: string;
  kind: ChannelKind;
  label: string;
  name: string;
  topic: string;
  members: Person[];
  keys_ready: boolean;
  /** You may change its topic and open or restrict it (admins). */
  can_manage?: boolean;
  /** You may delete other people's messages here (moderators and up,
   * never in a DM; spike 10). */
  can_moderate?: boolean;
  /** For a thread: the channel or DM it is in (spike 12). */
  parent?: string | null;
  /** A private conversation between people: what there is to say about it.
   * A DM without this has an agent in it (or private ones are off). */
  private?: PrivateInfo | null;
}

/** In plain words. Nothing, if all is well. */
export interface PrivateInfo {
  /** Why nothing can be written here now. */
  cant_write: string | null;
  /** Who gets nothing, or gets it later. */
  notes: string[];
  /** So many messages never came here. */
  missing: string | null;
}

/** Where your private message stands, or your change to it. */
export type Standing = { state: 'sending'; waiting: string } | { state: 'sent' } | { state: 'not_sent'; reason: string };

/** What a private message has that others don't. */
export interface PrivateMark {
  taken_back: boolean;
  /** When it came to this device: what is unread goes by this. */
  arrived: number;
  /** Null if this device didn't write it. */
  state: Standing | null;
  change: Standing | null;
  /** Instead of the text, or under it: why it isn't all there. */
  note: string | null;
  /** Somebody isn't honest. */
  warning: string | null;
  details: string[];
}

/** What happened to private messages that isn't in any conversation. */
export interface PrivateNotes {
  lines: string[];
  /** They can't be opened on this device. */
  trouble: { message: string; action: string; can_start_anew: boolean } | null;
}

/** What deleting a private message on this device only would mean. */
export type DeleteHere = 'never_sent' | 'on_its_way' | 'on_its_way_to_yours' | 'only_here';

/** What only private conversations have. */
export type PrivateDo =
  | { do: 'delete_here' | 'retry' | 'drop_change'; channel: string; message: string }
  /** You have read what was lost, in a conversation or in general. */
  | { do: 'read'; channel: string | null }
  | { do: 'start_anew' };

export interface Reaction {
  emoji: string;
  by: Person[];
  mine: boolean;
}

/** A thread on a message (spike 12). It is a task if it has `task`. */
export interface ThreadInfo {
  id: string;
  /** The channel or DM it is in. */
  channel: string;
  root: MessageRef;
  title: string;
  by: Person;
  ts: number;
  task: TaskInfo | null;
  replies: number;
  last_by: Person | null;
  last_ts: number | null;
  /** When something last happened in it. */
  active_ts: number;
  /** When someone else last wrote in it. */
  others_ts: number | null;
  /** When someone else last mentioned you in it. */
  mention_ts: number | null;
  /** You started it or wrote in it: replies are for you (spike 13). */
  joined?: boolean;
  /** Yours, and not sent yet. */
  waiting: boolean;
  /** The ID it had before it was sent: it is the same thread. */
  was: string | null;
}

export interface TaskInfo {
  status: string;
  assignee: Person | null;
  /** Who gave it to them, and when, once that is sent (spike 13). */
  assigned_by?: Person | null;
  assigned_ts?: number | null;
  /** "2027-01-05": a day, never to be moved by a time zone (due.ts). */
  due: string | null;
  changed_ts: number;
  /** Part of it is a change of yours that isn't sent yet. */
  waiting: boolean;
}

/** One change to a task: only what it set is there. */
export interface TaskChangeInfo {
  id: string;
  by: Person;
  ts: number;
  /** It made the thread a task. */
  first: boolean;
  status: string | null;
  assigned: { to: Person | null } | null;
  due: { day: string | null } | null;
}

export interface TaskUpdate {
  status?: string;
  /** A member's ID, or "nobody". */
  assignee?: string;
  /** A day, or "none". */
  due?: string;
}

export interface StartedThread {
  thread: ThreadInfo;
  entry: OutboxEntry;
}

export interface MessageItem {
  id: string;
  author: Person;
  ts: number;
  text: string;
  edited: boolean;
  deleted: boolean;
  /** Deleted by a moderator, not its author: who (spike 10). */
  removed_by?: Person | null;
  flagged: boolean;
  /**
   * Spike 8: its author was stopped or removed around when it came in,
   * and the community's servers haven't yet said whether they saw it
   * before that. Shown dimmed with "pending"; it then stays or goes. Not
   * the outbox's "pending" (your own unsent post).
   */
  pending?: boolean;
  reply_to: string | null;
  mentions: Person[];
  mentions_you: boolean;
  reactions: Reaction[];
  mine: boolean;
  /** How each of your agents that reads here would treat it. */
  trust?: AgentTrust[];
  files?: FileInfo[];
  /** It has files that can't be opened yet: why (`files` is empty). */
  files_note?: string | null;
  private?: PrivateMark | null;
}

export type OutboxKind = 'message' | 'edit' | 'delete' | 'reaction' | 'task' | 'thread' | 'approval' | 'other';

export type OutboxStatus =
  | { state: 'sending'; waiting: string }
  | { state: 'sent'; message_id: string }
  | { state: 'delivered'; message_id: string }
  | { state: 'not_sent'; reason: string }
  | { state: 'discarded' };

export type MessageRef = { id: string } | { pending: number };

export interface OutboxEntry {
  item: number;
  channel: string;
  kind: OutboxKind;
  text: string | null;
  target: MessageRef | null;
  /** For a new thread: the ID it goes by until it is sent (spike 12). */
  thread?: string | null;
  reaction_on: boolean | null;
  queued_at: number;
  status: OutboxStatus;
  files?: FileInfo[];
  /** How far its files are; it goes out once they're all there. */
  upload?: FileProgress | null;
}

export interface MessagePage {
  channel: ChannelInfo;
  messages: MessageItem[];
  more_before: boolean;
  /** Newer ones exist than the last one here (spike 11). */
  more_after?: boolean;
  hidden: number;
  pending: OutboxEntry[];
  /** For a thread (spike 12): itself, the message it was started on (null
   * if it can't be read here), and what was changed about its task. */
  thread?: ThreadInfo | null;
  root?: MessageItem | null;
  changes?: TaskChangeInfo[];
  /** Agents' approval requests, oldest first. */
  approvals?: ApprovalInfo[];
}

export interface NewMessage {
  text: string;
  reply_to?: MessageRef | null;
  mentions?: string[];
}

/** What happened to somebody. */
export type PeopleWhat =
  | { kind: 'joined' | 'came_back' | 'removed' | 'banned' | 'unbanned' | 'added' | 'taken_out' }
  | { kind: 'role'; from: Role; to: Role }
  /** Something done to them doesn't count, by the owner's word:
   * `signed_by` says who had done it. */
  | { kind: 'declared_void'; was: 'ban' | 'removal' | 'role' };

/** A quiet line between the messages, never a message. */
export interface PeopleLine {
  id: string;
  /** By the clock of whoever did it. */
  ts: number;
  what: PeopleWhat;
  who: Person;
  /** Who did it; for an agent that joined, who runs it. */
  by: Person | null;
  /** For `declared_void`: who had done what is void. */
  signed_by?: Person | null;
  /** The owner declared this void since: it happened, and doesn't count. */
  void?: boolean;
}

export type ConnectionStatus =
  /** `no_network`: this computer has no network at all. Otherwise the
   * community doesn't answer, and why can't be known from here. */
  | { state: 'offline'; no_network?: boolean }
  | { state: 'working_offline' }
  | { state: 'connecting' }
  | { state: 'online' }
  | { state: 'refused'; message: string }
  /** You were removed or banned (spike 10): not a fault. */
  | { state: 'ended'; how: EndedHow; message: string };

export type Level = 'ok' | 'note' | 'problem';

/** What kind of thing a finding asks for; the app phrases it. */
export type ActionKind =
  | 'none'
  | 'run_fix'
  | 'start_or_join'
  | 'check_data_folder'
  | 'restore_or_rejoin'
  | 'relink_device'
  | 'set_clock'
  | 'check_host_online'
  | 'leave_test_mode'
  | 'ask_joiner_to_check'
  | 'use_backup_server'
  | 'enable_router_mapping'
  | 'self_repairs'
  | 'ask_owner'
  | 'close_other_app'
  | 'make_room_for_files';

export interface DoctorFinding {
  code: string;
  level: Level;
  message: string;
  /** The command line's words. */
  action: string | null;
  action_kind?: ActionKind;
}

export type PoochEvent =
  | { type: 'private_notes'; notes: PrivateNotes }
  | { type: 'private_changed'; channels: string[] }
  | { type: 'message'; channel: string; message: MessageItem }
  | { type: 'edited'; channel: string; message: MessageItem }
  | { type: 'reaction'; channel: string; message: MessageItem }
  | { type: 'thread'; thread: ThreadInfo }
  | { type: 'task_change'; thread: string; change: TaskChangeInfo }
  | { type: 'unlocked'; channel: string }
  | { type: 'member_changed'; member: MemberInfo }
  | { type: 'channel_changed'; channel: ChannelInfo }
  | { type: 'channel_gone'; channel: string }
  | { type: 'outbox'; item: OutboxEntry }
  | { type: 'connection'; status: ConnectionStatus }
  /** What was missed is all here; what comes now is new (spike 13). */
  | { type: 'caught_up' }
  /** Your devices changed: everything you haven't answered (spike 16). */
  | { type: 'device_news'; news: DeviceNews }
  | { type: 'doctor_warning'; finding: DoctorFinding }
  | { type: 'presence'; here: MemberPresence[] }
  | { type: 'approval'; channel: string; approval: ApprovalInfo }
  | { type: 'file'; id: string; progress: FileProgress }
  | { type: 'reviews'; reviews: Review[] }
  | { type: 'links_off'; links: LinksOff }
  | { type: 'clean_up'; clean_up: CleanUp }
  /** Where you stand with your recovery code changed (spike 17). */
  | { type: 'code'; code: CodeInfo };

export interface CommunityInfo {
  id: string;
  name: string;
  hosted_here: boolean;
  member_here: boolean;
}

/** One of your devices in a community (spike 15). */
export interface DeviceInfo {
  key: string;
  /** "device-3fa2c1". */
  id: string;
  /** Known only on the device that added it. */
  name: string | null;
  this_one: boolean;
  /** By the clock of the device that added it; null for your first. */
  added_ts: number | null;
  added_by: string | null;
  /** When this device learned of it, if that is far from `added_ts`. */
  learned_ts: number | null;
  /** When your recovery code put it on your account, if it did (spike 17). */
  recovered_ts?: number | null;
  /** It is being removed, and the community hasn't taken that yet. */
  leaving?: boolean;
  /** You haven't answered yet that it was added. */
  new: boolean;
}

// ---- Recovery codes (spike 17; pooch-client's recovery.rs) ----

/** Where you stand with your recovery code in a community. */
export interface CodeInfo {
  /** - `none`: an agent, which has no code.
   * - `waiting`: it is on this device, and you haven't saved it.
   * - `on_its_way`: you joined or used your code here, and the new one can
   *   be shown once this device has caught up.
   * - `saved`, `skipped`: what you said on this device. The code isn't here.
   * - `elsewhere`: it was made on another device, which knows more. */
  status: 'none' | 'waiting' | 'on_its_way' | 'saved' | 'skipped' | 'elsewhere';
  /** You're the owner: nobody can be invited before you've saved it. */
  must: boolean;
  /** False only while you're the owner, have saved it, and the community
   * hasn't heard of that yet: until then it makes no invite links. */
  heard: boolean;
  /** You asked for a new code, and the community hasn't taken it (yet). */
  replacing: { state: 'waiting' } | { state: 'refused' } | null;
  /** Of two of these the one with the higher number is newer, whichever
   * came in first. */
  turn: number;
}

/** The code, for the one screen that shows it. Never keep it anywhere. */
export interface CodeSheet {
  /** "1KQ7-M3XP-…": eight parts of four. */
  code: string;
  /** "pooch-at:…": where the community is. Not secret. */
  address: string;
  /** Two parts to ask back, from 0. */
  ask: [number, number];
}

/** Something one of your devices did in the community. */
export interface OwnChange {
  id: string;
  /** By that device's clock, which can be wrong. */
  when: number;
  /** "device-3fa2c1". */
  by: string;
  /** "banned Ana". */
  what: string;
}

/** Whether it can be undone, with the role you have now. */
export type Undo = { state: 'can' } | { state: 'changed' } | { state: 'not_you'; why: string } | { state: 'never'; instead: string };

export interface MyChange {
  change: OwnChange;
  undo: Undo;
}

/** What using a code would do, before it does anything. */
export interface Outlook {
  community: string;
  /** Your name there, if you chose one. */
  name: string | null;
  /** Null if you were removed: you come back as an ordinary member. */
  role: Exclude<Role, 'removed'> | null;
  /** The devices that are signed out; `added` is null for the first one. */
  devices: { id: string; added: number | null }[];
  more_devices: number;
  /** Latest first. */
  changes: OwnChange[];
  more_changes: number;
}

export type Recovering =
  | { state: 'ready'; outlook: Outlook }
  /** An earlier try had worked, and only the answer was lost. */
  | { state: 'done'; community: Snapshot };

/** A device named in some news (spike 16). */
export interface DeviceRef {
  id: string;
  name: string | null;
  /** It is one of your devices now. */
  yours: boolean;
  this_one: boolean;
}

export interface DeviceNewsItem {
  device: DeviceRef;
  what: 'added' | 'removed' | 'added_and_removed';
  added_by: DeviceRef | null;
  /** Null if it is out because the device that added it was removed. */
  removed_by: DeviceRef | null;
  /** When it happened; if `claimed_ts` is there, when this device learned
   * of it, and that is what the other device's clock said. */
  ts: number;
  claimed_ts: number | null;
  /** Your recovery code did it, not one of your devices (spike 17). */
  by_code?: boolean;
  /** You may have been told before. */
  again: boolean;
}

/** What happened to your devices and you haven't answered. */
export interface DeviceNews {
  /** The first few. */
  items: DeviceNewsItem[];
  added: number;
  removed: number;
  added_and_removed: number;
  /** An answer covers what happened up to here. */
  until: number;
}

export type ReachCase =
  | 'this_computer'
  | 'internet'
  | 'router_opened'
  | 'router_partly'
  | 'double_nat'
  | 'backup_server'
  | 'same_network_only';

export interface HostReach {
  case: ReachCase;
  summary: string;
  outside_can_join: boolean;
}

export interface UiError {
  code: string;
  message: string;
  action: string;
}

export interface Hosting {
  running: boolean;
  /** Switched on and not up yet (up to 10 s). */
  starting?: boolean;
  reach: HostReach | null;
  problem: UiError | null;
}

export interface HostingStatus {
  hosting: Hosting;
  online: string[];
  open_invites: number;
  /** While running. */
  file_limits: FileLimits | null;
  /** Bytes. */
  files_used: number;
}

export interface Snapshot {
  info: CommunityInfo;
  me: MemberInfo;
  members: MemberInfo[];
  channels: ChannelInfo[];
  connection: ConnectionStatus;
  /** Not connected, or still getting what was missed (spike 13). */
  catching_up?: boolean;
}

export interface Created {
  community: Snapshot;
  hosting: Hosting;
}

export interface Invite {
  link: string;
  days: number;
  uses: number | null;
  expires_at: number;
}

export type UiEvent =
  | { kind: 'community'; community: string; event: PoochEvent }
  | { kind: 'resync'; community: string }
  | { kind: 'hosting'; community: string; hosting: Hosting }
  /** Someone closes the window while files wait to be sent (spike 11). */
  | { kind: 'closing' }
  /** Someone presses X and hasn't chosen yet what that does. */
  | { kind: 'ask_close' }
  /** Someone clicked a notification (spike 13). */
  | { kind: 'open'; place: Place };

// ---- Search (spike 11) ----

/** Text, and whether it is what was searched for. */
export interface Piece {
  text: string;
  hit: boolean;
}

export interface SearchPlace {
  ts: number;
  id: string;
}

export interface SearchQuery {
  /** Words, "phrases", from:, in: and has:file. */
  text: string;
  /** Chosen people and channels, by ID. */
  from: string[];
  channels: string[];
  files: boolean;
  before: SearchPlace | null;
  limit: number;
}

export interface SearchChannel {
  id: string;
  label: string;
  /** For a thread: the channel or DM it is in (spike 12). */
  parent?: string | null;
}

export interface SearchHit {
  id: string;
  channel: SearchChannel;
  author: Person;
  ts: number;
  text: Piece[];
  files: Piece[][];
  edited: boolean;
  /** Folded away in its channel too: text and files are empty. */
  flagged: boolean;
  pending: boolean;
}

/** A filter that was typed, and what it means here. */
export interface SearchFilter {
  kind: 'from' | 'in' | 'has_file';
  value: string;
  /** The search text without it. */
  rest: string;
  /** It means exactly one thing; if not, nothing was searched. */
  clear: boolean;
  people: Person[];
  channels: SearchChannel[];
}

export interface SearchPage {
  hits: SearchHit[];
  found: number;
  next: SearchPlace | null;
  /** Messages here that can't be read on this computer. */
  unreadable: number;
  /** Some messages haven't arrived yet. */
  missing: boolean;
  filters: SearchFilter[];
  searched: boolean;
}

/** Downloaded files kept on this computer, in bytes. */
export interface KeptFiles {
  used: number;
  limit: number;
}

/** What X does: keep Pooch in the tray, or close it. */
export type OnClose = 'keep' | 'close';

/** The app's own settings (desktop.json), owned by the window. */
export interface Prefs {
  /** Asked at the first X. (Rust reads this one: tray.rs.) */
  onClose?: OnClose;
  theme?: 'dark' | 'light' | 'system';
  /** Spike 6's local-only names, per community. Spike 7 replaced them
   * with the signed profile name; kept only to read old files. */
  names?: Record<string, string>;
  /** A colour and emoji per community (only on this computer). */
  looks?: Record<string, { color?: string; emoji?: string }>;
  /** Hosting switched off, per community (on unless false). */
  hosting?: Record<string, boolean>;
  /** Last read message time, per community per channel. */
  read?: Record<string, Record<string, number>>;
  /** Unsent text, per community per channel. */
  drafts?: Record<string, Record<string, string>>;
  /** The member list is hidden. */
  hideMembers?: boolean;
  /** The last community and channel open. */
  last?: { community?: string; channels?: Record<string, string> };
  /** What notifies, and what is muted (spike 13). */
  notify?: NotifyPrefs;
  /** When you last said "Later" about saving your recovery code, per
   * community. Only the time: a code is never in here. */
  codeLater?: Record<string, number>;
}

/** How much a place may notify (spike 13): everything said there, what is
 * for you, or nothing. */
export type NoticeLevel = 'all' | 'mentions' | 'nothing';

/** What a notification shows: who and where, also the text, or only that
 * there is something. */
export type ShowInNotices = 'who' | 'text' | 'little';

export interface NotifyPrefs {
  /** Who and where, unless chosen otherwise. */
  show?: ShowInNotices;
  /** Do not disturb until this time (ms); 0: until switched off. */
  dnd?: number;
  /** By community, then by channel, DM or thread, or the community's own
   * ID for all of it. Only what you chose is here. */
  levels?: Record<string, Record<string, NoticeLevel>>;
  /** Likewise: muted until this time (ms); 0: until switched back on. */
  muted?: Record<string, Record<string, number>>;
  /** When you last looked at "For you" (ms), by community. */
  seen?: Record<string, number>;
}

/** Something for you (spike 13). */
export interface ForYou {
  kind: 'mention' | 'reply' | 'task' | 'approval';
  channel: SearchChannel;
  /** None for a task or a request. */
  message: string | null;
  by: Person;
  ts: number;
  text: string;
}

/** What a click on a notification opens. */
export interface Place {
  community: string | null;
  channel: string | null;
  message: string | null;
}

export interface AppInfo {
  /** There is an icon in the tray. */
  tray?: boolean;
  version: string;
  data_dir: string;
  prefs: Prefs;
  /** People's direct messages are private conversations. */
  private_messages?: boolean;
}
