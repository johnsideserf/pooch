// Where approval cards go in the message list (spike 7): each after the
// last message sent before it was asked, by time; ones older than every
// loaded message go first. Answering is for the Rust side to allow; the
// card only shows buttons when it says `you_can_answer`.

import type { ApprovalInfo } from './types';

export interface Placed<T = ApprovalInfo> {
  /** Cards before every loaded message. */
  before: T[];
  /** Cards after the message with this key. */
  after: Map<string, T[]>;
}

/** Places `approvals` (or anything else with an ID and a time: the lines
 * about a task, spike 12) among messages `msgs` (oldest first). */
export function placeApprovals<T extends { id: string; ts: number }>(msgs: { key: string; ts: number }[], approvals: T[]): Placed<T> {
  const before: T[] = [];
  const after = new Map<string, T[]>();
  const sorted = [...approvals].sort((a, b) => a.ts - b.ts || a.id.localeCompare(b.id));
  for (const a of sorted) {
    let at: string | null = null;
    for (const m of msgs) {
      if (m.ts <= a.ts) at = m.key;
      else break;
    }
    if (at === null) before.push(a);
    else {
      const list = after.get(at) ?? [];
      list.push(a);
      after.set(at, list);
    }
  }
  return { before, after };
}

/** Requests waiting for you to answer (not expired by `now`). */
export function waitingForYou(approvals: ApprovalInfo[], now: number): ApprovalInfo[] {
  return approvals.filter((a) => a.you_can_answer && a.status.state === 'pending' && now <= a.expires_at);
}
