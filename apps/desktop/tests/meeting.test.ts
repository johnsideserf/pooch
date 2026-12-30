// Where features meet (the bug hunt after spike 16): the real app with the
// pretend backend. Each of these went wrong once.

import { readFileSync } from 'node:fs';
import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { MockBackend } from '../src/lib/mock/backend';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start(opts: { fresh?: boolean; prepare?: (b: MockBackend) => void } = {}) {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ fresh: opts.fresh ?? false, delay: 5 });
  opts.prepare?.(backend);
  const { app } = await import('../src/lib/state.svelte');
  const { default: App } = await import('../src/App.svelte');
  tl.render(App);
  return { app, backend, ...tl };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
  vi.restoreAllMocks();
});

describe('starting a community from the list on the left', () => {
  /** Opens the dialog, fills it in and presses the button. */
  async function make(t: Awaited<ReturnType<typeof start>>) {
    await t.screen.findByRole('list', { name: 'Messages in #general' });
    t.app.show({ kind: 'add-community' });
    await t.fireEvent.click(await t.screen.findByRole('button', { name: /Start a community/ }));
    await t.fireEvent.input(t.screen.getByLabelText('Community name'), { target: { value: 'Friday games' } });
    await t.fireEvent.click(t.screen.getByRole('button', { name: 'Start community' }));
  }
  const names = (t: Awaited<ReturnType<typeof start>>) => t.app.order.map((id) => t.app.communities[id].info.name);

  it('keeps it when the dialog is closed instead of pressing "Go to"', async () => {
    const t = await start();
    await make(t);
    await t.screen.findByText('Friday games is ready');
    await t.fireEvent.keyDown(window, { key: 'Escape' });
    await t.waitFor(() => expect(names(t)).toContain('Friday games'));
    expect(t.app.community?.info.name).toBe('Friday games');
    expect(t.app.community?.hosting?.running).toBe(true);
    expect(t.screen.queryByRole('dialog')).toBeNull();
  });

  it('keeps it when the dialog is closed while it is being made', async () => {
    const t = await start();
    // Making it takes until `finish`.
    let finish = () => {};
    const made = new Promise<void>((r) => (finish = r));
    const handle = t.backend.handle.bind(t.backend);
    t.backend.handle = async (cmd, a) => {
      if (cmd === 'create_community') await made;
      return handle(cmd, a);
    };
    await make(t);
    await t.fireEvent.keyDown(window, { key: 'Escape' });
    await t.waitFor(() => expect(t.screen.queryByRole('dialog')).toBeNull());
    expect(names(t)).not.toContain('Friday games');
    finish();
    await t.waitFor(() => expect(names(t)).toContain('Friday games'));
    expect(t.app.toasts).toEqual([]);
  });

  it('adds it once, with the recovery code, the ordinary way', async () => {
    const t = await start();
    await make(t);
    await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Go to Friday games' }));
    await t.screen.findByRole('dialog', { name: 'Save your recovery code' });
    expect(names(t).filter((n) => n === 'Friday games')).toHaveLength(1);
  });
});

describe('starting Pooch', () => {
  it('says so when your communities are open in another program, and tries again', async () => {
    let locked = true;
    const t = await start({
      prepare: (b) => {
        const handle = b.handle.bind(b);
        b.handle = async (cmd, a) => {
          if (cmd === 'open_community' && locked) {
            throw {
              code: 'store.locked',
              message: 'Another Pooch program is already using /data/pack. Close it, or wait for it to finish.',
              action: 'Close the other Pooch window or command, then try again.',
            };
          }
          return handle(cmd, a);
        };
      },
    });
    const alert = await t.screen.findByRole('alert');
    expect(alert.textContent).toContain('Another Pooch program is already using /data/pack.');
    expect(alert.textContent).toContain('Close the other Pooch window or command, then try again.');
    // Nobody is new here.
    expect(t.screen.queryByText('Welcome to Pooch')).toBeNull();
    locked = false;
    await t.fireEvent.click(t.screen.getByRole('button', { name: 'Try again' }));
    await t.screen.findByRole('list', { name: 'Messages in #general' });
  });

  it('shows what a real invite link looks like', async () => {
    const t = await start({ fresh: true });
    await t.fireEvent.click(await t.screen.findByRole('button', { name: /Join with a link/ }));
    const rust = readFileSync('../../crates/pooch-invite/src/lib.rs', 'utf8');
    const prefix = /LINK_PREFIX: &str = "([^"]+)"/.exec(rust)?.[1] ?? 'not found';
    expect(t.screen.getByLabelText('Invite link').getAttribute('placeholder')).toBe(`${prefix}…`);
  });
});

describe('a channel that is gone when the window catches up', () => {
  it('takes its threads and what they counted along, and is left', async () => {
    const t = await start();
    await t.screen.findByRole('list', { name: 'Messages in #general' });
    const cid = t.app.order[0];
    const plans = t.app.communities[cid].channels.find((c) => c.name === 'plans')?.id ?? '';
    const sam = t.app.communities[cid].members.find((m) => m.profile_name === 'Sam')?.person.id ?? '';
    const thread = t.backend.threadBy(sam, 'Cake', { channel: plans });
    await t.waitFor(() => expect(t.app.communities[cid].threads[thread]).toBeTruthy());
    t.app.prefs.read![cid][thread] = 0;
    t.app.communities[cid].threads[thread].others_ts = Date.now();
    t.app.selectChannel(cid, plans);
    t.app.openThread(cid, thread);
    expect(t.app.unreadThread(cid, t.app.communities[cid].threads[thread]).count).toBe(1);

    // You were taken out of it, and the event that said so was missed.
    const c = t.backend.communities.get(cid)!;
    c.channels = c.channels.filter((x) => x.id !== plans);
    t.app.handle({ kind: 'resync', community: cid });
    await t.waitFor(() => expect(t.app.communities[cid].channels.some((x) => x.id === plans)).toBe(false));
    expect(t.app.communities[cid].threads[thread]).toBeUndefined();
    expect(t.app.thread).toBeNull();
    expect(t.app.channel?.name).toBe('general');
  });
});
