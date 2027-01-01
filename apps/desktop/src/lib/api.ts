// The window's only door to the Rust side: one function per Tauri command
// (src-tauri/src/commands.rs), plus the event stream. Errors always come
// back as a UiError in plain words.

import { convertFileSrc, invoke, type InvokeArgs, type InvokeOptions } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  AppInfo,
  AttachedFile,
  BannedPerson,
  ChannelInfo,
  CleanUp,
  CodeInfo,
  CodeSheet,
  CommunityInfo,
  ConnectionStatus,
  Created,
  DeleteHere,
  DeleteWindow,
  DeviceInfo,
  DeviceNews,
  DoctorFinding,
  FileCheck,
  ForYou,
  GivenRole,
  Hosting,
  HostingStatus,
  Invite,
  KeptFiles,
  LinksOff,
  MemberInfo,
  MemberPresence,
  MessagePage,
  MessageRef,
  ModLogEntry,
  MyChange,
  NewMessage,
  OutboxEntry,
  PeopleLine,
  Place,
  Prefs,
  PrivateDo,
  PrivateNotes,
  Recovering,
  Review,
  Saved,
  SearchPage,
  SearchQuery,
  Snapshot,
  StartedThread,
  TaskUpdate,
  ThreadInfo,
  UiError,
  UiEvent,
} from './types';

/** The Tauri event carrying UiEvents. */
export const EVENT = 'pooch:event';

/** Any thrown value, as an error in plain words. */
export function toUiError(e: unknown): UiError {
  if (e && typeof e === 'object' && 'message' in e) {
    const o = e as Partial<UiError>;
    if (typeof o.message === 'string') {
      return {
        code: typeof o.code === 'string' ? o.code : 'app.unknown',
        message: o.message,
        action: typeof o.action === 'string' ? o.action : '',
      };
    }
  }
  if (typeof e === 'string' && e.length > 0) {
    return { code: 'app.unknown', message: e, action: '' };
  }
  return { code: 'app.unknown', message: 'Something went wrong.', action: 'Try again.' };
}

export function isUiError(e: unknown): e is UiError {
  return !!e && typeof e === 'object' && 'code' in e && 'message' in e && 'action' in e;
}

async function call<T>(cmd: string, args?: InvokeArgs, options?: InvokeOptions): Promise<T> {
  try {
    return await invoke<T>(cmd, args, options);
  } catch (e) {
    throw toUiError(e);
  }
}

/** The scheme pictures come through (src-tauri/src/files.rs SCHEME). */
const PICTURES = 'pooch-file';

export const api = {
  appInfo: () => call<AppInfo>('app_info'),
  listCommunities: () => call<CommunityInfo[]>('list_communities'),
  openCommunity: (community: string) => call<Snapshot>('open_community', { community }),
  createCommunity: (name: string, history: boolean, yourName: string | null) =>
    call<Created>('create_community', { name, history, yourName }),
  joinCommunity: (link: string, yourName: string | null) =>
    call<Snapshot>('join_community', { link, yourName }),
  // Spike 7: names, presence, topics, restricting, agents.
  setProfile: (community: string, name: string, avatar: string | null) =>
    call<MemberInfo>('set_profile', { community, name, avatar }),
  setNickname: (community: string, member: string, nickname: string | null) =>
    call<MemberInfo>('set_nickname', { community, member, nickname }),
  safetyNumber: (community: string, member: string) =>
    call<string>('safety_number', { community, member }),
  /** Whether the numbers matched; null forgets it. Stays on this device. */
  setCheck: (community: string, member: string, matched: boolean | null) =>
    call<MemberInfo>('set_check', { community, member, matched }),
  presence: (community: string) => call<MemberPresence[]>('presence', { community }),
  setAppearOffline: (community: string, hidden: boolean) =>
    call<null>('set_appear_offline', { community, hidden }),
  appearsOffline: (community: string) => call<boolean>('appears_offline', { community }),
  setIdle: (idle: boolean) => call<null>('set_idle', { idle }),
  setTopic: (community: string, channel: string, topic: string) =>
    call<ChannelInfo>('set_topic', { community, channel, topic }),
  /** `people` = null opens the channel to everyone. */
  setRestricted: (community: string, channel: string, people: string[] | null) =>
    call<ChannelInfo>('set_restricted', { community, channel, people }),
  pauseAgent: (community: string, member: string, paused: boolean) =>
    call<MemberInfo>('pause_agent', { community, member, paused }),
  muteAgent: (community: string, member: string, muted: boolean) =>
    call<MemberInfo>('mute_agent', { community, member, muted }),
  answerApproval: (community: string, channel: string, request: string, approve: boolean) =>
    call<OutboxEntry>('answer_approval', { community, channel, request, approve }),
  startHosting: (community: string) => call<Hosting>('start_hosting', { community }),
  stopHosting: (community: string) => call<Hosting>('stop_hosting', { community }),
  hostingStatus: (community: string) => call<HostingStatus>('hosting_status', { community }),
  members: (community: string) => call<MemberInfo[]>('members', { community }),
  channels: (community: string) => call<ChannelInfo[]>('channels', { community }),
  connection: (community: string) => call<ConnectionStatus>('connection', { community }),
  messages: (community: string, channel: string, before: string | null, limit: number) =>
    call<MessagePage>('messages', { community, channel, before, limit }),
  post: (community: string, channel: string, message: NewMessage) =>
    call<OutboxEntry>('post', { community, channel, message }),
  edit: (community: string, channel: string, target: MessageRef, text: string) =>
    call<OutboxEntry>('edit', { community, channel, target, text }),
  deleteMessage: (community: string, channel: string, target: MessageRef) =>
    call<OutboxEntry>('delete_message', { community, channel, target }),
  react: (community: string, channel: string, target: MessageRef, emoji: string, on: boolean) =>
    call<OutboxEntry>('react', { community, channel, target, emoji, on }),
  outbox: (community: string) => call<OutboxEntry[]>('outbox', { community }),
  retry: (community: string, item: number) => call<null>('retry', { community, item }),
  discard: (community: string, item: number) => call<null>('discard', { community, item }),
  createChannel: (community: string, name: string, restricted: boolean) =>
    call<ChannelInfo>('create_channel', { community, name, restricted }),
  renameChannel: (community: string, channel: string, name: string) =>
    call<ChannelInfo>('rename_channel', { community, channel, name }),
  setChannelMembers: (community: string, channel: string, add: string[], remove: string[]) =>
    call<ChannelInfo>('set_channel_members', { community, channel, add, remove }),
  openDm: (community: string, people: string[]) => call<ChannelInfo>('open_dm', { community, people }),
  createInvite: (community: string, days: number, uses: number | null) =>
    call<Invite>('create_invite', { community, days, uses }),
  setOffline: (community: string, offline: boolean) =>
    call<null>('set_offline', { community, offline }),
  doctor: (fix: boolean) => call<DoctorFinding[]>('doctor', { fix }),
  getPrefs: () => call<Prefs>('get_prefs'),
  setPrefs: (value: Prefs) => call<null>('set_prefs', { value }),
  notify: (title: string, body: string, to: Place) => call<null>('notify', { title, body, to }),
  forYou: (community: string, limit: number) => call<ForYou[]>('for_you', { community, limit }),
  setTitle: (title: string) => call<null>('set_title', { title }),
  // Spike 9: files. The window reads a file in slices and hands them over;
  // Rust keeps them until the message is queued.
  attachStart: (community: string, name: string, size: number) =>
    call<string>('attach_start', { community, name, size }),
  attachData: (attach: string, offset: number, bytes: Uint8Array) =>
    call<null>('attach_data', bytes, { headers: { attach, offset: String(offset) } }),
  attachCheck: (community: string, attach: string) => call<FileCheck>('attach_check', { community, attach }),
  attachPreview: (attach: string) => call<ArrayBuffer>('attach_preview', { attach }),
  attachRemove: (attach: string) => call<null>('attach_remove', { attach }),
  postFiles: (community: string, channel: string, message: NewMessage, files: AttachedFile[]) =>
    call<OutboxEntry>('post_files', { community, channel, message, files }),
  /** Saves into the Downloads folder; answers with where it went. */
  saveFile: (community: string, message: MessageRef, index: number) =>
    call<Saved>('save_file', { community, message, index }),
  stopFile: (community: string, message: MessageRef, index: number) =>
    call<null>('stop_file', { community, message, index }),
  setAgentFiles: (community: string, member: string, allowed: boolean) =>
    call<MemberInfo>('set_agent_files', { community, member, allowed }),
  setFileLimits: (community: string, maxFile: number, maxTotal: number) =>
    call<null>('set_file_limits', { community, maxFile, maxTotal }),
  // Spike 10: keeping a community in order.
  removeMember: (community: string, member: string, linksOff: boolean) =>
    call<MemberInfo>('remove_member', { community, member, linksOff }),
  /** `del`: also delete their messages this far back (null: none). */
  banMember: (community: string, member: string, del: DeleteWindow | null, linksOff: boolean) =>
    call<MemberInfo>('ban_member', { community, member, delete: del, linksOff }),
  unbanMember: (community: string, member: string) => call<MemberInfo>('unban_member', { community, member }),
  setRole: (community: string, member: string, role: GivenRole) =>
    call<MemberInfo>('set_role', { community, member, role }),
  banned: (community: string) => call<BannedPerson[]>('banned', { community }),
  reviews: (community: string) => call<Review[]>('reviews', { community }),
  decideReview: (community: string, member: string, uphold: boolean) =>
    call<MemberInfo>('decide_review', { community, member, uphold }),
  moderationLog: (community: string) => call<ModLogEntry[]>('moderation_log', { community }),
  turnOffLinks: (community: string) => call<null>('turn_off_links', { community }),
  linksOff: (community: string) => call<LinksOff>('links_off', { community }),
  cleanUps: (community: string) => call<CleanUp[]>('clean_ups', { community }),
  stopCleanUp: (community: string, member: string) => call<null>('stop_clean_up', { community, member }),
  checkAgain: (community: string) => call<null>('check_again', { community }),
  rejoin: (community: string, link: string) => call<Snapshot>('rejoin', { community, link }),
  // Spike 11: search (on this computer alone), downloaded files, and
  // closing the window.
  /** Messages around `message`, or (`after`) those that follow it. */
  messagesNear: (community: string, channel: string, message: string, after: boolean, limit: number) =>
    call<MessagePage>('messages_near', { community, channel, message, after, limit }),
  search: (community: string, query: SearchQuery) => call<SearchPage>('search', { community, query }),
  keptFiles: (community: string) => call<KeptFiles>('kept_files', { community }),
  setKeptLimit: (community: string, limit: number) => call<KeptFiles>('set_kept_limit', { community, limit }),
  clearFiles: (community: string) => call<KeptFiles>('clear_files', { community }),
  setUnsent: (unsent: boolean) => call<null>('set_unsent', { unsent }),
  closeWindow: () => call<null>('close_window'),
  hideWindow: () => call<boolean>('hide_window'),
  /** The quiet lines about people in a channel. */
  peopleLines: (community: string, channel: string) => call<PeopleLine[]>('people_lines', { community, channel }),
  // Spike 12: threads and tasks.
  threads: (community: string, channel: string) => call<ThreadInfo[]>('threads', { community, channel }),
  startThread: (community: string, channel: string, root: MessageRef, title: string) =>
    call<StartedThread>('start_thread', { community, channel, root, title }),
  updateTask: (community: string, thread: string, change: TaskUpdate) =>
    call<OutboxEntry>('update_task', { community, thread, change }),
  /** Who can read a channel or thread: who its tasks can be given to. */
  readers: (community: string, channel: string) => call<MemberInfo[]>('readers', { community, channel }),
  // Spike 16: your own devices, to look at.
  myDevices: (community: string) => call<DeviceInfo[]>('my_devices', { community }),
  deviceNews: (community: string) => call<DeviceNews>('device_news', { community }),
  /** Stays on this device. Answers with what is still open. */
  answerDeviceNews: (community: string, until: number) => call<DeviceNews>('answer_device_news', { community, until }),
  // Spike 17: recovery codes. A code goes over here only to be shown once,
  // checked or used; nothing on either side may log these arguments.
  codeInfo: (community: string) => call<CodeInfo>('code_info', { community }),
  /** The code that waits to be saved, for the screen that shows it. */
  codeSheet: (community: string) => call<CodeSheet>('code_sheet', { community }),
  /** Writes the sheet into the Downloads folder, for you alone to read. */
  saveCodeSheet: (community: string) => call<Saved>('save_code_sheet', { community }),
  /** You saved it: two of its parts, by number (from 0). It is deleted
   * here. For the owner this answers once the server has heard it. */
  confirmCode: (community: string, answers: [number, string][]) => call<CodeInfo>('confirm_code', { community, answers }),
  /** You don't want one. Final. */
  skipCode: (community: string) => call<CodeInfo>('skip_code', { community }),
  /** Looks for typing mistakes. Asks nobody. */
  checkCode: (code: string) => call<null>('check_code', { code }),
  /** Answers before the community has: `replacing` and the 'code' event
   * say what became of it. */
  replaceCode: (community: string, old: string) => call<CodeInfo>('replace_code', { community, old }),
  /** The address of a community this computer knows. */
  communityAddress: (community: string) => call<string>('community_address', { community }),
  /** Proves a code, and tells what using it would do. Changes nothing. One
   * at a time: Rust keeps it until one of the next two. */
  recoverBegin: (address: string, code: string) => call<Recovering>('recover_begin', { address, code }),
  /** Does what `recoverBegin` told. */
  recoverFinish: () => call<Snapshot>('recover_finish'),
  recoverCancel: () => call<null>('recover_cancel'),
  /** What your devices changed, latest first. */
  myChanges: (community: string) => call<MyChange[]>('my_changes', { community }),
  undoChange: (community: string, change: string) => call<null>('undo_change', { community, change }),
  // Private conversations: what only they have.
  privateNotes: (community: string) => call<PrivateNotes>('private_notes', { community }),
  /** What deleting a message on this device only would mean. */
  privateAsk: (community: string, channel: string, message: string) => call<DeleteHere>('private_ask', { community, channel, message }),
  privateDo: (community: string, what: PrivateDo) => call<null>('private_do', { community, what }),
  /** The address of a picture on a message (or its preview), for an
   * <img>. Rust checks the content before it answers. */
  pictureUrl: (community: string, message: MessageRef, index: number, version: 'full' | 'preview') => {
    const m = 'id' in message ? message.id : `pending-${message.pending}`;
    return `${convertFileSrc('', PICTURES)}${community}/${m}/${index}/${version}`;
  },
};

/** Calls `cb` for every UiEvent; resolves to the function that stops it. */
export function onEvent(cb: (e: UiEvent) => void): Promise<UnlistenFn> {
  return listen<UiEvent>(EVENT, (e) => cb(e.payload));
}
