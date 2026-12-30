import { describe, expect, it } from 'vitest';
import { buildRows, GROUP_MS } from '../src/lib/grouping';
import { applyOutbox } from '../src/lib/outbox';
import { ANA, ME, SAM, msg } from './fixtures';

const T = new Date(2026, 11, 21, 12, 0).getTime();
const view = (items: ReturnType<typeof msg>[]) => applyOutbox(items, [], ME);

describe('message grouping', () => {
  it('groups consecutive messages from one person within a few minutes', () => {
    const rows = buildRows(
      view([
        msg({ author: SAM, ts: T }),
        msg({ author: SAM, ts: T + 60_000 }),
        msg({ author: SAM, ts: T + 120_000 }),
      ]),
      { now: T },
    );
    const heads = rows.filter((r) => r.kind === 'msg').map((r) => (r.kind === 'msg' ? r.head : null));
    expect(heads).toEqual([true, false, false]);
  });

  it('starts a new group for another person, a long gap, or a reply', () => {
    const first = msg({ author: SAM, ts: T });
    const rows = buildRows(
      view([
        first,
        msg({ author: ANA, ts: T + 1000 }),
        msg({ author: ANA, ts: T + 1000 + GROUP_MS + 1 }),
        msg({ author: ANA, ts: T + 1000 + GROUP_MS + 2, reply_to: first.id }),
        msg({ author: ANA, ts: T + 1000 + GROUP_MS + 3 }),
      ]),
      { now: T },
    );
    const heads = rows.flatMap((r) => (r.kind === 'msg' ? [r.head] : []));
    expect(heads).toEqual([true, true, true, true, false]);
  });

  it('puts a day divider before the first message of each day', () => {
    const yesterday = T - 86_400_000;
    const rows = buildRows(
      view([msg({ ts: yesterday }), msg({ ts: yesterday + 1000 }), msg({ ts: T }), msg({ ts: T + 1000 })]),
      { now: T },
    );
    expect(rows.map((r) => r.kind)).toEqual(['day', 'msg', 'msg', 'day', 'msg', 'msg']);
    const labels = rows.flatMap((r) => (r.kind === 'day' ? [r.label] : []));
    expect(labels).toEqual(['Yesterday', 'Today']);
  });

  it('never groups across midnight, even minutes apart', () => {
    const midnight = new Date(2026, 11, 21, 0, 0).getTime();
    const rows = buildRows(view([msg({ ts: midnight - 60_000 }), msg({ ts: midnight + 60_000 })]), { now: T });
    expect(rows.map((r) => (r.kind === 'msg' ? `msg:${r.head}` : r.kind))).toEqual([
      'day',
      'msg:true',
      'day',
      'msg:true',
    ]);
  });

  it('makes one line of what a moderator removed, however much it was', () => {
    const gone = (ts: number, author = SAM) => msg({ author, ts, deleted: true, text: '', removed_by: ANA });
    const rows = buildRows(
      view([
        msg({ author: SAM, ts: T }),
        ...Array.from({ length: 500 }, (_, i) => gone(T + 1000 + i)),
        gone(T + 2000, ME),
        msg({ author: SAM, ts: T + 3000 }),
      ]),
      { now: T, readUpTo: T },
    );
    expect(rows.map((r) => (r.kind === 'removed' ? `${r.m.author.id} ${r.count}` : r.kind))).toEqual([
      'day',
      'msg',
      `${SAM.id} 500`,
      `${ME.id} 1`,
      // "New" starts at something there is to read, which has its own header.
      'new',
      'msg',
    ]);
    expect(rows.at(-1)).toMatchObject({ head: true });
  });

  it('shows older days as dates', () => {
    const old = new Date(2026, 0, 5, 10, 0).getTime();
    const rows = buildRows(view([msg({ ts: old })]), { now: T });
    const day = rows[0];
    expect(day.kind).toBe('day');
    if (day.kind === 'day') expect(day.label).toMatch(/2026/);
  });

  it('marks where new messages start, but not before your own', () => {
    const items = [
      msg({ ts: T }),
      msg({ ts: T + 1000, author: ME, mine: true }),
      msg({ ts: T + 2000 }),
      msg({ ts: T + 3000 }),
    ];
    const rows = buildRows(view(items), { now: T, readUpTo: T + 500 });
    expect(rows.map((r) => r.kind)).toEqual(['day', 'msg', 'msg', 'new', 'msg', 'msg']);
    // The first new message starts a group.
    const afterNew = rows[4];
    expect(afterNew.kind === 'msg' && afterNew.head).toBe(true);
  });

  it('shows no "new" line when everything is read', () => {
    const rows = buildRows(view([msg({ ts: T })]), { now: T, readUpTo: T + 1 });
    expect(rows.some((r) => r.kind === 'new')).toBe(false);
  });

  it('leaves deleted messages out', () => {
    const rows = buildRows(view([msg({ ts: T }), msg({ ts: T + 1, deleted: true, text: '' })]), { now: T });
    expect(rows.filter((r) => r.kind === 'msg')).toHaveLength(1);
  });
});
