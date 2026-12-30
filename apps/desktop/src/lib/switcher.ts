// The Ctrl+K quick switcher's matching. Typing "#" first looks only at
// channels, "@" only at DMs, "*" only at communities.

import type { Person } from './types';

export interface SwitchItem {
  kind: 'channel' | 'dm' | 'community';
  community: string;
  channel?: string;
  /** What's matched and shown: "general", "member-3fa2c1", "Pack". */
  label: string;
  /** Who a DM is with, for their avatar. */
  person?: Person;
  /** A lookalike's short ID, shown after the name. */
  tag?: string | null;
  /** Shown after it: the community's name, for channels and DMs. */
  detail: string;
  unread: boolean;
  mentions: number;
}

/**
 * How well `query` matches `label`: -1 for no match; higher is better.
 * Every query letter must appear in order; a prefix or a run of letters
 * scores higher.
 */
export function score(query: string, label: string): number {
  const q = query.toLowerCase();
  const l = label.toLowerCase();
  if (!q) return 0;
  if (l.startsWith(q)) return 1000 - l.length;
  const at = l.indexOf(q);
  if (at >= 0) return 800 - at - l.length;
  let s = 0;
  let li = 0;
  let run = 0;
  for (const c of q) {
    const found = l.indexOf(c, li);
    if (found < 0) return -1;
    run = found === li ? run + 1 : 0;
    s += 10 + run * 5 - (found - li);
    li = found + 1;
  }
  return Math.max(1, s);
}

export function filterItems(items: SwitchItem[], raw: string, limit = 20): SwitchItem[] {
  let query = raw.trim();
  let only: SwitchItem['kind'] | null = null;
  if (query.startsWith('#')) only = 'channel';
  else if (query.startsWith('@')) only = 'dm';
  else if (query.startsWith('*')) only = 'community';
  if (only) query = query.slice(1);
  const pool = only ? items.filter((i) => i.kind === only) : items;
  if (!query) {
    // Unread first, then in the given order.
    return [...pool]
      .sort((a, b) => Number(b.mentions > 0) - Number(a.mentions > 0) || Number(b.unread) - Number(a.unread))
      .slice(0, limit);
  }
  return pool
    .map((i) => ({ i, s: score(query, i.label) }))
    .filter((x) => x.s >= 0)
    .sort((a, b) => b.s - a.s)
    .slice(0, limit)
    .map((x) => x.i);
}
