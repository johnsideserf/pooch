// News about a community that arrives before the window knows it, or while
// it is being opened. (Found in the real app: after "Start a community" the
// host stayed on "Connecting…" for good, although it was connected.)

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, expect, it, vi } from 'vitest';
import type { ConnectionStatus, DoctorFinding, Snapshot, UiEvent } from '../src/lib/types';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start(fresh: boolean, before?: (t: { api: Api; app: AppState }) => void) {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ delay: 1, fresh });
  const { api } = await import('../src/lib/api');
  const { app } = await import('../src/lib/state.svelte');
  const { default: App } = await import('../src/App.svelte');
  before?.({ api, app });
  tl.render(App);
  return { ...tl, api, app, backend };
}
type Api = (typeof import('../src/lib/api'))['api'];
type AppState = (typeof import('../src/lib/state.svelte'))['app'];

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
  vi.restoreAllMocks();
});

const says = (community: string, status: ConnectionStatus): UiEvent => ({ kind: 'community', community, event: { type: 'connection', status } });
const asItWas = (s: Snapshot): Snapshot => ({ ...s, connection: { state: 'connecting' }, catching_up: true });

it('a community just started: what happened before "Go to" counts', async () => {
  const t = await start(true, ({ api }) => {
    const create = api.createCommunity;
    // Made before its own connection was up, as with a real server.
    vi.spyOn(api, 'createCommunity').mockImplementation(async (...a) => {
      const made = await create(...a);
      return { ...made, community: asItWas(made.community) };
    });
  });
  await t.fireEvent.click(await t.screen.findByRole('button', { name: /Start a community/ }));
  await t.fireEvent.input(t.screen.getByLabelText('Community name'), { target: { value: 'Friday games' } });
  await t.fireEvent.click(t.screen.getByRole('button', { name: 'Start community' }));
  await t.screen.findByText('Friday games is ready');
  const made = [...t.backend.communities.values()].find((c) => c.info.name === 'Friday games');
  const cid = made?.info.id ?? '';
  expect(t.app.communities[cid]).toBeUndefined();
  t.app.handle(says(cid, { state: 'online' }));

  await t.fireEvent.click(t.screen.getByRole('button', { name: 'Go to Friday games' }));
  await t.waitFor(() => expect(t.app.communities[cid].connection.state).toBe('online'));
  await t.waitFor(() => expect(t.app.communities[cid].catchingUp).toBe(false));
});

// (Found in the real app: after a restart you stayed offline in your own
// list, although everybody else saw you online.)
it('who is here: news that overtakes an older answer counts', async () => {
  const t = await start(false);
  await t.screen.findByRole('list', { name: 'Messages in #general' });
  const [cid] = t.app.order;
  const me = t.app.communities[cid].me.person.id;
  vi.spyOn(t.api, 'presence').mockImplementation(async () => {
    t.app.handle({ kind: 'community', community: cid, event: { type: 'presence', here: [{ id: me, presence: 'online' }] } });
    return [];
  });
  await t.app.refreshPresence(cid);
  expect(t.app.presenceOf(cid, me)).toBe('online');
});

it('at the start: news that overtakes the first look at a community counts', async () => {
  const late = new Set<string>();
  const t = await start(false, ({ api, app }) => {
    const open = api.openCommunity;
    vi.spyOn(api, 'openCommunity').mockImplementation(async (cid) => {
      const s = await open(cid);
      if (late.has(cid)) return s;
      late.add(cid);
      // The look was taken, and then the connection came up.
      app.handle(says(cid, { state: 'online' }));
      return asItWas(s);
    });
  });
  await t.screen.findByRole('list', { name: 'Messages in #general' });
  expect(late.size).toBeGreaterThan(0);
  for (const cid of late) expect(t.app.communities[cid].connection.state).toBe('online');
});

it('joined before the channels came: the first one opens by itself', async () => {
  const seen: { s?: Snapshot } = {};
  const t = await start(true, ({ api }) => {
    const join = api.joinCommunity;
    vi.spyOn(api, 'joinCommunity').mockImplementation(async (...a) => {
      seen.s = await join(...a);
      return { ...asItWas(seen.s), channels: [] };
    });
  });
  await t.fireEvent.click(await t.screen.findByRole('button', { name: /Join with a link/ }));
  await t.fireEvent.input(t.screen.getByLabelText('Invite link'), { target: { value: 'https://pooch.chat/join#abcdefgh12345678' } });
  await t.fireEvent.click(t.screen.getByRole('button', { name: 'Join' }));
  await t.screen.findByText('No channels you can read yet.');
  const s = seen.s as Snapshot;
  t.app.handle({ kind: 'community', community: s.info.id, event: { type: 'channel_changed', channel: s.channels[0] } });
  await t.screen.findByRole('list', { name: 'Messages in #general' });
  expect(t.screen.queryByText('No channels you can read yet.')).toBeNull();
});

it('a community in constant change still opens', async () => {
  let looks = 0;
  const t = await start(false, ({ api, app }) => {
    const open = api.openCommunity;
    vi.spyOn(api, 'openCommunity').mockImplementation(async (cid) => {
      looks++;
      app.handle(says(cid, { state: 'online' }));
      return open(cid);
    });
  });
  await t.screen.findByRole('list', { name: 'Messages in #general' });
  expect(looks).toBeLessThanOrEqual(5 * t.app.order.length);
});

it('a damaged file: what is so and what to do stays until somebody closes it', async () => {
  const t = await start(false);
  const cid = await t.waitFor(() => {
    const first = Object.keys(t.app.communities)[0];
    expect(first).toBeTruthy();
    return first;
  });
  vi.useFakeTimers();
  try {
    for (const code of ['outbox.damaged', 'keys.lost', 'log.other']) {
      const finding: DoctorFinding = { code, level: 'problem', message: `${code}: so it is.`, action: 'Do this.', action_kind: 'none' };
      t.app.handle({ kind: 'community', community: cid, event: { type: 'doctor_warning', finding } });
    }
    const said = () => t.app.toasts.map((x) => x.text);
    expect(said()).toEqual(['outbox.damaged: so it is. Do this.', 'keys.lost: so it is. Do this.', 'log.other: so it is.']);
    vi.advanceTimersByTime(60_000);
    expect(said()).toHaveLength(2);
  } finally {
    vi.useRealTimers();
  }
});
