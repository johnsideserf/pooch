// Threads and tasks for the pretend backend (spike 12): what pooch-core's
// `threads` answers, in a simplified way. backend.ts keeps them, sends the
// events and does the waiting.

import { dateOf } from '../due';
import type { MemberInfo, MessageItem, MessageRef, OutboxEntry, Person, TaskChangeInfo, TaskInfo, TaskUpdate, ThreadInfo } from '../types';

export interface MockThread {
  id: string;
  /** The ID it had while it waited to be sent. */
  was: string | null;
  channel: string;
  root: MessageRef;
  title: string;
  by: string;
  ts: number;
  waiting: boolean;
  changes: { by: string; ts: number; id: string; set: TaskUpdate }[];
}

const STATUS = ['open', 'in progress', 'blocked', 'done'];

/** What the changes add up to; null for a plain thread. A plain thread
 * becomes a task only by a status. */
function fold(changes: { ts: number; set: TaskUpdate }[]): (TaskUpdate & { ts: number }) | null {
  if (!changes.length) return null;
  const out = { status: 'open', ts: 0 } as TaskUpdate & { ts: number };
  for (const c of changes) {
    for (const k of ['status', 'assignee', 'due'] as const) if (c.set[k] !== undefined) out[k] = c.set[k];
    out.ts = Math.max(out.ts, c.ts);
  }
  return out;
}

export function threadInfo(
  t: MockThread,
  messages: MessageItem[],
  waiting: { ts: number; set: TaskUpdate }[],
  me: string,
  person: (id: string) => Person,
): ThreadInfo {
  const said = messages.filter((m) => !m.deleted);
  const last = said[said.length - 1];
  const others = said.filter((m) => m.author.id !== me);
  const mentions = others.filter((m) => m.mentions_you);
  const f = fold([...t.changes, ...waiting]);
  const given = t.changes.filter((c) => c.set.assignee !== undefined).pop();
  const task: TaskInfo | null = f && {
    status: f.status ?? 'open',
    assignee: f.assignee && f.assignee !== 'nobody' ? person(f.assignee) : null,
    assigned_by: given ? person(given.by) : null,
    assigned_ts: given?.ts ?? null,
    due: f.due && f.due !== 'none' ? f.due : null,
    changed_ts: f.ts,
    waiting: waiting.length > 0,
  };
  return {
    id: t.id,
    channel: t.channel,
    root: t.root,
    title: t.title,
    by: person(t.by),
    ts: t.ts,
    task,
    replies: said.length,
    last_by: last ? person(last.author.id) : null,
    last_ts: last?.ts ?? null,
    active_ts: Math.max(t.ts, last?.ts ?? 0, f?.ts ?? 0),
    others_ts: others.length ? others[others.length - 1].ts : null,
    mention_ts: mentions.length ? mentions[mentions.length - 1].ts : null,
    joined: t.by === me || said.some((m) => m.author.id === me),
    waiting: t.waiting,
    was: t.was,
  };
}

export function changeInfo(t: MockThread, i: number, person: (id: string) => Person): TaskChangeInfo {
  const { id, by, ts, set } = t.changes[i];
  return {
    id,
    by: person(by),
    ts,
    first: i === 0,
    status: set.status ?? null,
    assigned: set.assignee === undefined ? null : { to: set.assignee === 'nobody' ? null : person(set.assignee) },
    due: set.due === undefined ? null : { day: set.due === 'none' ? null : set.due },
  };
}

type Problem = [code: string, message: string, action: string];

/** The title as it's kept, or what's wrong with it. */
export function checkTitle(v: unknown): string | Problem {
  const title = String(v ?? '')
    .replace(/\s+/g, ' ')
    .trim();
  if (!title) return ['input.bad_title', 'A thread needs a title.', 'Say in a few words what it is about.'];
  if ([...title].length > 100) {
    return ['input.bad_title', 'That title is too long (at most 100 characters).', 'Make it shorter and put the rest in the thread.'];
  }
  return title;
}

/** What's wrong with a change to a task, if anything. */
export function checkTask(set: TaskUpdate, isTask: boolean, readers: MemberInfo[]): Problem | null {
  if (set.status !== undefined && !STATUS.includes(set.status)) {
    return ['task.bad_status', `"${set.status}" isn't a task status.`, 'Use open, in progress, blocked or done.'];
  }
  if (set.due !== undefined && set.due !== 'none' && !dateOf(set.due)) {
    return ['task.bad_date', `"${set.due}" isn't a date.`, 'Write it as year-month-day, for example 2027-01-05, or none.'];
  }
  if (!isTask && set.status === undefined) {
    return ['input.cannot', "That thread isn't a task.", 'Give it a status first.'];
  }
  if (set.assignee !== undefined && set.assignee !== 'nobody' && !readers.some((m) => m.person.id === set.assignee)) {
    return ['input.cannot', "They can't read this thread, so they can't be given this task.", ''];
  }
  return null;
}

/** The change an outbox entry of kind "task" makes (kept as its text). */
export function setOf(e: OutboxEntry): TaskUpdate {
  return JSON.parse(e.text ?? '{}') as TaskUpdate;
}
