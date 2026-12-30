import { describe, expect, it } from 'vitest';
import { newestTs, total, unreadOf, windowTitle } from '../src/lib/unread';
import { ME, msg } from './fixtures';

describe('unread', () => {
  const items = [
    msg({ ts: 100 }),
    msg({ ts: 200 }),
    msg({ ts: 300, author: ME, mine: true }),
    msg({ ts: 400, mentions_you: true }),
    msg({ ts: 500, deleted: true }),
  ];

  it('counts messages from others after the read marker', () => {
    expect(unreadOf(items, 150, { dm: false, moreBefore: false })).toEqual({ count: 2, mentions: 1, more: false });
  });

  it('ignores your own and deleted messages', () => {
    expect(unreadOf(items, 350, { dm: false, moreBefore: false })).toEqual({ count: 1, mentions: 1, more: false });
  });

  it('counts nothing for a channel never seen (no marker yet)', () => {
    expect(unreadOf(items, undefined, { dm: false, moreBefore: false }).count).toBe(0);
  });

  it('does not count a pending message until it is confirmed', () => {
    const late = msg({ ts: 600, mentions_you: true, pending: true });
    expect(unreadOf([late], 0, { dm: true, moreBefore: false })).toEqual({ count: 0, mentions: 0, more: false });
    expect(unreadOf([{ ...late, pending: false }], 0, { dm: true, moreBefore: false }).count).toBe(1);
  });

  it('treats every DM message as a mention', () => {
    expect(unreadOf(items, 0, { dm: true, moreBefore: false })).toEqual({ count: 3, mentions: 3, more: false });
  });

  it('says there may be more when the whole loaded page is unread', () => {
    expect(unreadOf(items, 50, { dm: false, moreBefore: true }).more).toBe(true);
    expect(unreadOf(items, 150, { dm: false, moreBefore: true }).more).toBe(false);
  });

  it('adds up and finds the newest time', () => {
    expect(
      total([
        { count: 1, mentions: 0, more: false },
        { count: 2, mentions: 1, more: true },
      ]),
    ).toEqual({ count: 3, mentions: 1, more: true });
    expect(newestTs(items)).toBe(500);
    expect(newestTs([])).toBe(0);
  });

  it('puts unread in the window title', () => {
    expect(windowTitle({ count: 0, mentions: 0, more: false })).toBe('Pooch');
    expect(windowTitle({ count: 4, mentions: 0, more: false }, '#general')).toBe('• Pooch | #general');
    expect(windowTitle({ count: 4, mentions: 2, more: false })).toBe('(2) Pooch');
    expect(windowTitle({ count: 400, mentions: 150, more: false })).toBe('(99+) Pooch');
  });
});
