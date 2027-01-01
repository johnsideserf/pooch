// Showing the outbox in the message list (docs/poc/spike-5.md, "The
// outbox, in plain words").
//
// A post is saved on this computer at once and shows as "sending…" until
// it goes out; if it can't go out within 7 days it shows "not sent" with
// retry and discard. Edits, reactions and deletes waiting to go out are
// shown on their message straight away (dimmed), so the screen always
// matches what you did; once sent, the real message takes over.

import { percent } from './files';
import type { AgentTrust, FileInfo, FileProgress, MessageItem, MessageRef, OutboxEntry, OutboxKind, Person, PrivateMark } from './types';

export type Delivery = 'sent' | 'sending' | 'not_sent';

export interface ViewReaction {
  emoji: string;
  count: number;
  mine: boolean;
  by: Person[];
  /** Your change to it hasn't gone out yet. */
  pending: boolean;
}

/** A change to a message that hasn't gone out. */
export interface PendingChange {
  /** Null: it is on its way by itself (a private message), and goes by the
   * message's ID. */
  item: number | null;
  kind: OutboxKind;
  state: 'sending' | 'not_sent';
  reason: string | null;
}

export interface ViewMessage {
  /** Stable key: the message ID, or "q<item>" while queued. */
  key: string;
  /** The message ID, once it has one. */
  id: string | null;
  /** The outbox item, while it's there. */
  item: number | null;
  author: Person;
  ts: number;
  text: string;
  edited: boolean;
  /** A moderator removed it (spike 10): who. Its text and files are gone. */
  removedBy: Person | null;
  flagged: boolean;
  /** Spike 8: not yet confirmed by the community's order (see MessageItem.pending). */
  unconfirmed: boolean;
  replyTo: MessageRef | null;
  mentions: Person[];
  mentionsYou: boolean;
  reactions: ViewReaction[];
  mine: boolean;
  delivery: Delivery;
  /** Why it's still waiting ("waiting to connect"). */
  waiting: string | null;
  /** Why it wasn't sent. */
  reason: string | null;
  /** Edits, reactions or a delete of it still waiting or not sent. */
  changes: PendingChange[];
  /** How each of your agents would treat it (spike 7). */
  trust: AgentTrust[];
  /** Its files (spike 9). */
  files: FileInfo[];
  /** Why its files can't be opened yet. */
  filesNote: string | null;
  /** How far its files are, while they upload. */
  upload: FileProgress | null;
  /** In a private conversation: what only those have. */
  mark: PrivateMark | null;
}

/** What is unread goes by this: when it came here, if that is known. */
export const cameAt = (m: Pick<MessageItem, 'ts' | 'private'>): number => m.private?.arrived ?? m.ts;

/** How to refer to a shown message when changing or replying to it. */
export function refOf(m: Pick<ViewMessage, 'id' | 'item'>): MessageRef | null {
  if (m.id) return { id: m.id };
  if (m.item !== null) return { pending: m.item };
  return null;
}

function fromItem(m: MessageItem): ViewMessage {
  const mark = m.private ?? null;
  const at = mark?.state;
  return {
    key: m.id,
    id: m.id,
    item: null,
    author: m.author,
    ts: m.ts,
    text: m.text,
    edited: m.edited,
    removedBy: m.deleted ? (m.removed_by ?? null) : null,
    flagged: m.flagged,
    unconfirmed: m.pending ?? false,
    replyTo: m.reply_to ? { id: m.reply_to } : null,
    mentions: m.mentions,
    mentionsYou: m.mentions_you,
    reactions: m.reactions.map((r) => ({
      emoji: r.emoji,
      count: r.by.length,
      mine: r.mine,
      by: r.by,
      pending: false,
    })),
    mine: m.mine,
    delivery: at?.state ?? 'sent',
    waiting: at?.state === 'sending' ? at.waiting || null : null,
    reason: at?.state === 'not_sent' ? at.reason : null,
    changes: [],
    trust: m.trust ?? [],
    files: m.files ?? [],
    filesNote: m.files_note ?? null,
    upload: null,
    mark,
  };
}

/** Is this outbox entry still the app's to show (not gone out yet)? */
export function isWaiting(e: OutboxEntry): boolean {
  return e.status.state === 'sending' || e.status.state === 'not_sent';
}

/**
 * The messages to show: the channel's messages, with what's in the outbox
 * for it laid over them. Ones their author deleted are left out; ones a
 * moderator removed leave a mark (spike 10).
 */
export function applyOutbox(messages: MessageItem[], pending: OutboxEntry[], me: Person): ViewMessage[] {
  // (One you took back, and that couldn't be told to the others.)
  const untold = (m: MessageItem) => !!m.private?.taken_back && m.private.change?.state === 'not_sent';
  const views = messages.filter((m) => !m.deleted || m.removed_by || untold(m)).map(fromItem);
  const byId = new Map<string, ViewMessage>();
  for (const v of views) if (v.id) byId.set(v.id, v);
  const byItem = new Map<number, ViewMessage>();
  const entries = [...pending].sort((a, b) => a.item - b.item);

  // New posts first, in the order they were written.
  for (const e of entries) {
    if (e.kind !== 'message') continue;
    const s = e.status;
    if (s.state === 'discarded') continue;
    if (s.state === 'sent' || s.state === 'delivered') {
      const have = byId.get(s.message_id);
      if (have) {
        have.item = e.item;
        byItem.set(e.item, have);
        continue;
      }
    }
    const v: ViewMessage = {
      key: `q${e.item}`,
      id: s.state === 'sent' || s.state === 'delivered' ? s.message_id : null,
      item: e.item,
      author: me,
      ts: e.queued_at,
      text: e.text ?? '',
      edited: false,
      removedBy: null,
      flagged: false,
      unconfirmed: false,
      replyTo: e.target,
      mentions: [],
      mentionsYou: false,
      reactions: [],
      mine: true,
      delivery: s.state === 'sending' ? 'sending' : s.state === 'not_sent' ? 'not_sent' : 'sent',
      waiting: s.state === 'sending' ? s.waiting : null,
      reason: s.state === 'not_sent' ? s.reason : null,
      changes: [],
      trust: [],
      files: e.files ?? [],
      filesNote: null,
      upload: s.state === 'sending' && e.upload && !e.upload.complete ? e.upload : null,
      mark: null,
    };
    views.push(v);
    byItem.set(e.item, v);
    if (v.id) byId.set(v.id, v);
  }

  const find = (r: MessageRef | null): ViewMessage | undefined => {
    if (!r) return undefined;
    return 'id' in r ? byId.get(r.id) : byItem.get(r.pending);
  };

  // Then changes still waiting, laid over their message.
  const deleted = new Set<ViewMessage>();
  for (const e of entries) {
    // A thread being started hangs on its message too; its own panel says
    // if that didn't work out (spike 12).
    if (e.kind === 'message' || e.kind === 'thread' || !isWaiting(e)) continue;
    const v = find(e.target);
    if (!v) continue;
    const state = e.status.state === 'not_sent' ? 'not_sent' : 'sending';
    v.changes.push({
      item: e.item,
      kind: e.kind,
      state,
      reason: e.status.state === 'not_sent' ? e.status.reason : null,
    });
    if (state !== 'sending') continue;
    if (e.kind === 'edit' && e.text !== null) {
      v.text = e.text;
      v.edited = true;
    } else if (e.kind === 'delete') {
      if (v.mine) deleted.add(v);
      else remove(v, me);
    } else if (e.kind === 'reaction' && e.text) {
      toggle(v, e.text, e.reaction_on ?? true, me);
    }
  }
  for (const v of views) {
    const ch = v.mark?.change;
    if (!ch || ch.state === 'sent' || v.changes.length) continue;
    const kind = v.mark?.taken_back ? 'delete' : 'other';
    v.changes.push({ item: null, kind, state: ch.state, reason: ch.state === 'not_sent' ? ch.reason : null });
  }
  return views.filter((v) => !deleted.has(v));
}

/** Your deletion of someone else's message, before it has gone out. */
function remove(v: ViewMessage, me: Person) {
  Object.assign(v, { removedBy: me, text: '', edited: false, files: [], filesNote: null, reactions: [], trust: [] });
}

function toggle(v: ViewMessage, emoji: string, on: boolean, me: Person) {
  const r = v.reactions.find((x) => x.emoji === emoji);
  if (on) {
    if (!r) {
      v.reactions.push({ emoji, count: 1, mine: true, by: [me], pending: true });
    } else if (!r.mine) {
      r.count += 1;
      r.mine = true;
      r.by = [...r.by, me];
      r.pending = true;
    }
  } else if (r && r.mine) {
    r.count -= 1;
    r.mine = false;
    r.by = r.by.filter((p) => p.id !== me.id);
    r.pending = true;
    if (r.count <= 0) v.reactions = v.reactions.filter((x) => x !== r);
  }
}

/** Keeps the latest status per item; drops what's finished with. */
export function upsertEntry(list: OutboxEntry[], e: OutboxEntry): OutboxEntry[] {
  const rest = list.filter((x) => x.item !== e.item);
  if (e.status.state === 'discarded' || e.status.state === 'delivered') return rest;
  return [...rest, e];
}

/** The words for a message's delivery state. */
export function deliveryWords(
  v: Pick<ViewMessage, 'delivery' | 'waiting' | 'reason'> & Partial<Pick<ViewMessage, 'files' | 'upload'>>,
): string | null {
  switch (v.delivery) {
    case 'sending':
      // "uploading" is the core's word for waiting on its files.
      if (v.upload && v.waiting === 'uploading') {
        const n = v.files?.length ?? 0;
        return `Uploading ${n === 1 ? '1 file' : `${n} files`}… ${percent(v.upload)}%`;
      }
      return v.waiting ? `Sending… (${v.waiting})` : 'Sending…';
    case 'not_sent':
      return `Not sent. ${v.reason ?? ''}`.trim();
    case 'sent':
      return null;
  }
}
