// Your devices changed (spike 16): the words, what "That wasn't me" points
// at, and the desktop notification, with the app's real state against the
// pretend backend and a clock the tests move.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { command, deviceNotice, newsWords, noticeWords, originWords, suspects } from '../src/lib/devices';
import type { MockBackend } from '../src/lib/mock/backend';
import { GAP, SETTLE } from '../src/lib/notify';
import type { AppState } from '../src/lib/state.svelte';
import type { DeviceNews, DeviceNewsItem, DeviceRef } from '../src/lib/types';

const NOON = new Date(2026, 11, 27, 12, 0).getTime();
const MINUTE = 60_000;

const ref = (id: string, more: Partial<DeviceRef> = {}): DeviceRef => ({ id: `device-${id}`, name: null, yours: true, this_one: false, ...more });
const NEW = ref('3fa2c1');
const PHONE = ref('9be27a', { name: 'Pixel' });
const THIS = ref('41c09b', { this_one: true });
const item = (more: Partial<DeviceNewsItem> = {}): DeviceNewsItem => ({
  device: NEW,
  what: 'added',
  added_by: PHONE,
  removed_by: null,
  ts: NOON,
  claimed_ts: null,
  again: false,
  ...more,
});
const news = (items: DeviceNewsItem[], more: Partial<DeviceNews> = {}): DeviceNews => ({
  items,
  added: items.filter((x) => x.what === 'added').length,
  removed: items.filter((x) => x.what === 'removed').length,
  added_and_removed: items.filter((x) => x.what === 'added_and_removed').length,
  until: 1,
  ...more,
});

describe('words', () => {
  const day = new Date(NOON).toLocaleDateString(undefined, { day: 'numeric', month: 'long' });

  it('say what happened, to which device, by which, and when', () => {
    expect(newsWords(item(), 'Pack', NOON)).toBe(
      `A new device was added to your account in Pack: device-3fa2c1, by device-9be27a (“Pixel”), on ${day}.`,
    );
    const gone = item({ what: 'removed', removed_by: PHONE });
    expect(newsWords(gone, 'Pack', NOON)).toBe(
      `A device was removed from your account in Pack: device-3fa2c1, by device-9be27a (“Pixel”), on ${day}.`,
    );
    expect(newsWords({ ...gone, removed_by: NEW }, 'Pack', NOON)).toContain('device-3fa2c1, by itself, on');
    const both = item({ what: 'added_and_removed', removed_by: ref('aaaaaa') });
    expect(newsWords(both, 'Pack', NOON)).toBe(
      `A device was added to your account in Pack and is gone again: device-3fa2c1, added by device-9be27a (“Pixel”), removed by device-aaaaaa, on ${day}.`,
    );
    // Nobody removed it.
    expect(newsWords({ ...both, removed_by: null }, 'Pack', NOON)).toMatch(/The device that added it was removed\.$/);
    expect(newsWords({ ...gone, removed_by: null }, 'Pack', NOON)).toMatch(/no longer part of your account.*added it was removed\.$/);
  });

  it('mention the other clock only when it is far off', () => {
    expect(newsWords(item(), 'Pack', NOON)).not.toMatch(/clock/);
    const text = newsWords(item({ claimed_ts: new Date(2019, 2, 3).getTime() }), 'Pack', NOON);
    expect(text).toContain(`noticed here on ${day}`);
    expect(text).toMatch(/The clock of the device that did it said .*2019\.$/);
  });

  it('count when there are several', () => {
    const n = news([item(), item(), item({ what: 'removed' })], { added: 200 });
    expect(noticeWords(n, 'Pack')).toBe('Your devices in Pack changed: 200 added, 1 removed.');
  });

  it('say where a device in the list came from', () => {
    const d = { key: '', id: 'device-1', name: null, this_one: false, added_ts: NOON, added_by: null, learned_ts: null, new: false };
    expect(originWords({ ...d, added_ts: null }, NOON)).toBe('your first device');
    expect(originWords(d, NOON)).toBe(`added on ${day} by a device you no longer have`);
    expect(originWords({ ...d, added_by: 'device-2', added_ts: 0, learned_ts: NOON }, NOON)).toMatch(/noticed here on .*clock said/);
  });
});

describe('what to do when it was not you', () => {
  it('is about the new device and the one that did it, never this one or one that is out', () => {
    expect(suspects(news([item()]))).toEqual({ added: [NEW], did: [PHONE] });
    const gone = { ...NEW, yours: false };
    expect(suspects(news([item({ device: gone, what: 'removed', removed_by: PHONE, added_by: THIS })]))).toEqual({ added: [], did: [PHONE] });
    expect(suspects(news([item({ device: gone, what: 'added_and_removed', added_by: THIS })]))).toEqual({ added: [], did: [] });
    // A thief's device that added the next one is named once.
    const next = ref('bbbbbb');
    expect(suspects(news([item(), item({ device: next, added_by: NEW })]))).toEqual({ added: [NEW, next], did: [PHONE] });
  });

  it('gives commands that are safe to paste, whatever the community is called', () => {
    const cid = `b7${'0'.repeat(62)}`;
    expect(command({ remove: NEW }, cid, false)).toBe('pooch device remove device-3fa2c1');
    expect(command({ remove: PHONE }, cid, true)).toBe('pooch device remove device-9be27a --community b70000000000');
    expect(command('list', cid, true)).toBe('pooch device list --community b70000000000');
  });
});

describe('the desktop notification', () => {
  let app: AppState;
  let backend: MockBackend;
  let focused = false;
  const pass = (ms = 20) => vi.advanceTimersByTimeAsync(ms);
  const shown = () => backend.notifications.map((n) => `${n.title} / ${n.body}`);
  const [pack, club] = [() => app.order[0], () => app.order[1]];

  async function start() {
    const { AppState } = await import('../src/lib/state.svelte');
    app = new AppState();
    const ready = app.init();
    await pass(50);
    await ready;
  }

  beforeEach(async () => {
    vi.useFakeTimers({ now: NOON });
    focused = false;
    vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
    vi.resetModules();
    const { installMock } = await import('../src/lib/mock/install');
    backend = installMock({ delay: 5 });
    await start();
  });

  afterEach(() => {
    app.dispose();
    clearMocks();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('gets through mutes, "Nothing" and do not disturb', async () => {
    app.notices.mute(pack(), pack(), 0);
    app.notices.setLevel(pack(), pack(), 'nothing');
    app.notices.setDnd(8);
    backend.devicesAdded();
    backend.incoming({ text: 'x', mentionMe: true });
    await pass(SETTLE + 20);
    expect(shown()).toEqual(['Pack / A device was added to your account']);
    expect(backend.notifications[0].to).toEqual({ community: pack(), channel: null, message: null });
  });

  it('names no device, and says only the fixed words if that is what you chose', async () => {
    app.notices.setShowing('text');
    const [id] = backend.devicesAdded();
    await pass(SETTLE + 20);
    app.notices.setShowing('little');
    await pass(30 * MINUTE);
    backend.deviceGone(id);
    await pass(SETTLE + 20);
    expect(shown()).toEqual(['Pack / A device was added to your account', 'New message in Pooch / ']);
    expect(JSON.stringify(backend.notifications.map((n) => [n.title, n.body]))).not.toMatch(/device-|laptop/);
  });

  it('is one for 200 devices, whether at once or one after the other', async () => {
    backend.devicesAdded({ count: 100 });
    for (let i = 0; i < 100; i++) {
      backend.devicesAdded();
      await pass(20);
    }
    await pass(SETTLE);
    expect(shown()).toEqual(['Pack / 200 devices were added to your account']);
    // Going on for ten minutes: held back more and more.
    for (let i = 0; i < 120; i++) {
      backend.devicesAdded();
      await pass(5000);
    }
    expect(shown().length).toBeLessThanOrEqual(6);
    expect(shown().length).toBeGreaterThan(1);
  });

  it('is one for two communities at the same time', async () => {
    backend.devicesAdded();
    backend.devicesAdded({ community: club() });
    await pass(SETTLE + 20);
    expect(shown()).toEqual(['Your account / Your devices changed in 2 communities']);
    expect(backend.notifications[0].to.community).toBeNull();
  });

  it('is not shown while you look at the window, nor again at the next start or after a reload', async () => {
    focused = true;
    backend.devicesAdded();
    await pass(GAP);
    expect(shown()).toEqual([]);
    expect(app.deviceNotice).toBe(pack());
    focused = false;
    await app.reload(pack());
    app.dispose();
    await start();
    await pass(GAP);
    expect(shown()).toEqual([]);
    expect(app.deviceNotice, 'the notice is still there').toBe(pack());
  });

  it('comes from a reload if the event was lost', async () => {
    const c = backend.communities.get(pack())!;
    const send = vi.spyOn(backend as unknown as { send: () => void }, 'send').mockImplementation(() => undefined);
    backend.devicesAdded();
    send.mockRestore();
    expect(c.deviceNews).toHaveLength(1);
    await app.reload(pack());
    await pass(SETTLE + 20);
    expect(shown()).toEqual(['Pack / A device was added to your account']);
  });

  it('is not held back by many messages', async () => {
    for (let i = 0; i < 20; i++) backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    backend.devicesAdded();
    await pass(SETTLE + 20);
    expect(shown()).toContain('Pack / A device was added to your account');
  });

  it('is gone if you answered before it came', async () => {
    backend.devicesAdded();
    await pass();
    void app.answerDevices(pack());
    await pass(GAP);
    expect(shown()).toEqual([]);
    expect(app.deviceNotice).toBeNull();
  });

  it('and nothing about it goes anywhere but to this device', async () => {
    // (Starting saves where you are.)
    await pass(1000);
    const before = backend.calls.length;
    backend.devicesAdded();
    await pass(SETTLE + 20);
    void app.answerDevices(pack());
    await pass();
    const calls = new Set(backend.calls.slice(before).map((c) => c.cmd));
    expect([...calls].sort()).toEqual(['answer_device_news', 'notify']);
  });

  it('answers what was shown, and nothing that came after', async () => {
    backend.devicesAdded();
    await pass();
    // The backend knows of another one that the window doesn't yet.
    const until = app.deviceNews(pack())!.until;
    backend.devicesAdded();
    const left = (await backend.handle('answer_device_news', { community: pack(), until })) as DeviceNews;
    expect(left.added).toBe(1);
  });
});

describe('its words by setting', () => {
  it('has fixed words for one and for many, and for a mix', () => {
    const list = (n: DeviceNews) => [{ community: 'Pack', news: n }];
    expect(deviceNotice(list(news([item({ what: 'removed' })])), 'who').body).toBe('A device was removed from your account');
    expect(deviceNotice(list(news([item(), item({ what: 'removed' })])), 'who').body).toBe('Your devices changed: 1 added, 1 removed');
    expect(deviceNotice(list(news([item()], { added: 200 })), 'little')).toEqual({ title: 'New message in Pooch', body: '' });
  });
});
