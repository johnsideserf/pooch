// Small builders for test data.

import type { MemberInfo, MessageItem, OutboxEntry, Person } from '../src/lib/types';

export const ME: Person = { id: 'me000000', name: 'you' };
export const SAM: Person = { id: 'sam00000', name: 'member-3fa2c1' };
export const ANA: Person = { id: 'ana00000', name: 'member-7d0e44' };

let n = 0;
export function msg(over: Partial<MessageItem> = {}): MessageItem {
  n++;
  return {
    id: `m${n.toString().padStart(4, '0')}`,
    author: SAM,
    ts: Date.UTC(2026, 11, 21, 12, 0) + n,
    text: `message ${n}`,
    edited: false,
    deleted: false,
    flagged: false,
    reply_to: null,
    mentions: [],
    mentions_you: false,
    reactions: [],
    mine: false,
    ...over,
  };
}

export function entry(over: Partial<OutboxEntry> = {}): OutboxEntry {
  n++;
  return {
    item: n,
    channel: 'c1',
    kind: 'message',
    text: 'hello',
    target: null,
    reaction_on: null,
    queued_at: Date.UTC(2026, 11, 21, 13, 0),
    status: { state: 'sending', waiting: 'waiting to connect' },
    ...over,
  };
}

export function member(p: Person, over: Partial<MemberInfo> = {}): MemberInfo {
  return {
    person: p,
    role: 'member',
    is_agent: false,
    agent_owner: null,
    is_you: p.name === 'you',
    handle: p.name === 'you' ? 'owner-a763dc' : p.name,
    ...over,
  };
}
