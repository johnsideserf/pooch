// What the connection is called (from the first test: with the host off, it
// wasn't clear whose connection was the trouble), in words and on screen.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { connectionWords, lastConnected, waitingWords, type Facts } from '../src/lib/connection';
import type { Hosting } from '../src/lib/types';

const facts = (f: Partial<Facts>): Facts => ({ status: { state: 'offline' }, name: 'Book club', ...f });
const hosting = (h: Partial<Hosting>): Hosting => ({ running: false, reach: null, problem: null, ...h });

describe('the words', () => {
  it('no network: this computer is offline, and the host is not suspected', () => {
    const w = connectionWords(facts({ status: { state: 'offline', no_network: true }, other: 'Pack' }));
    expect(w).toMatchObject({ tone: 'bad', short: 'This computer is offline', text: 'This computer is offline.' });
    expect(w.more).not.toMatch(/host|Pack/i);
  });

  it('no answer: the host may be off or have moved, and your own internet comes second', () => {
    const w = connectionWords(facts({}));
    expect(w.short).toBe("Can't reach Book club");
    expect(w.text).toBe("Can't reach Book club. The host's computer may be off.");
    expect(w.more).toMatch(/firewall.*new address.*new invite link.*check your own internet connection/);
  });

  it('no answer while another community is connected: your own connection seems to work', () => {
    const w = connectionWords(facts({ other: 'Climbing crew' }));
    expect(w.text).toBe("Can't reach Book club. The host's computer may be off.");
    expect(w.more).toMatch(/new invite link/);
    expect(w.more).toMatch(/Pooch is connected to Climbing crew, so your own connection seems to work\.$/);
  });

  it("your own community: its server's state, and never \"the host\"", () => {
    const own = (h: Hosting | null, state: 'offline' | 'connecting' = 'offline') =>
      connectionWords(facts({ status: { state }, hostedHere: true, hosting: h }));
    expect(own(hosting({ starting: true })).short).toBe('Starting…');
    expect(own(hosting({ starting: true }), 'connecting').short).toBe('Starting…');
    expect(own(null).short).toBe('Connecting…');
    expect(own(hosting({})).text).toBe('Hosting is off on this computer.');
    expect(own(hosting({ running: true }), 'connecting').short).toBe('Connecting…');
    expect(own(hosting({ running: true })).text).toMatch(/^Hosting is on/);
    const failed = own(hosting({ problem: { code: 'x', message: 'The port is taken.', action: 'Close the other one.' } }));
    expect(failed).toMatchObject({ short: 'Not hosting', more: 'Close the other one.' });
    for (const h of [null, hosting({}), hosting({ running: true }), hosting({ starting: true })]) {
      expect(`${own(h).text} ${own(h).more}`).not.toMatch(/the host|the host's/i);
    }
  });

  it('messages wait: the same sentence, and nothing while it only takes a moment', () => {
    expect(waitingWords(facts({ status: { state: 'online' } }))).toBeNull();
    expect(waitingWords(facts({ status: { state: 'connecting' } }))).toBeNull();
    for (const status of [{ state: 'offline' }, { state: 'offline', no_network: true }, { state: 'working_offline' }] as const) {
      const f = facts({ status });
      expect(waitingWords(f)).toBe(`${connectionWords(f).text} Messages are saved here and sent later.`);
    }
  });

  it('when it was last connected, with the day unless that was today', () => {
    const now = new Date(2026, 11, 21, 20, 12).getTime();
    const at = new Date(2026, 11, 21, 14, 32).getTime();
    expect(lastConnected(null, now)).toBeNull();
    expect(lastConnected(at, now)).toMatch(/^Last connected at \D*0?(14|2)\D32/);
    expect(lastConnected(at - 86_400_000, now)).toMatch(/^Last connected: Yesterday at /);
  });
});

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start() {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ delay: 5 });
  const { app } = await import('../src/lib/state.svelte');
  const { default: App } = await import('../src/App.svelte');
  tl.render(App);
  await tl.screen.findByRole('list', { name: 'Messages in #general' });
  const id = (name: string) => app.order.find((x) => app.communities[x].info.name === name)!;
  await tl.waitFor(() => expect(app.communities[id('Pack')].hosting?.running).toBe(true));
  return { app, backend, id, ...tl };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
  vi.restoreAllMocks();
});

describe('on screen', () => {
  it('goes from one state to the other, in the bar, under the box and in the panel', async () => {
    const t = await start();
    t.app.selectCommunity(t.id('Book club'));
    t.app.show({ kind: 'connection' });
    const panel = await t.screen.findByRole('dialog', { name: 'Connection' });
    const everywhere = async (short: string, sentence: string) => {
      await t.screen.findByRole('button', { name: short, hidden: true });
      await t.within(panel).findByText(sentence);
      await t.screen.findByText(`${sentence} Messages are saved here and sent later.`);
    };
    t.backend.connectionIs('Book club', { state: 'offline', no_network: true });
    await everywhere('This computer is offline', 'This computer is offline.');
    t.within(panel).getByText(/^Last connected at /);
    t.backend.connectionIs('Book club', { state: 'offline', no_network: false });
    await everywhere("Can't reach Book club", "Can't reach Book club. The host's computer may be off.");
    t.within(panel).getByText(/^Last connected at /);
    t.backend.connectionIs('Book club', { state: 'online' });
    await t.within(panel).findByText('Connected');
    expect(t.screen.queryByText(/Messages are saved here/)).toBeNull();
    expect(t.within(panel).queryByText(/^Last connected/)).toBeNull();
  });

  it('a community on this computer is no proof that your own connection works', async () => {
    const t = await start();
    expect(t.app.communities[t.id('Pack')].connection.state).toBe('online');
    t.backend.connectionIs('Book club', { state: 'offline' });
    await t.waitFor(() => expect(t.app.communities[t.id('Book club')].connection.state).toBe('offline'));
    expect(t.app.connectionFacts(t.id('Book club'))?.other).toBeNull();
    t.app.communities[t.id('Pack')].info.hosted_here = false;
    expect(t.app.connectionFacts(t.id('Book club'))?.other).toBe('Pack');
  });

  it('starting to host says so at once, and the button waits', async () => {
    const t = await start();
    t.app.show({ kind: 'connection' });
    const panel = await t.screen.findByRole('dialog', { name: 'Connection' });
    await t.fireEvent.click(await t.within(panel).findByRole('button', { name: 'Stop hosting' }));
    await t.within(panel).findByText('Hosting is off on this computer.');
    t.backend.holdHosting = true;
    const calls = vi.spyOn(t.backend, 'handle');
    await t.fireEvent.click(t.within(panel).getByRole('button', { name: 'Start hosting' }));
    const button = await t.within(panel).findByRole('button', { name: 'Starting…' });
    expect(button).toHaveProperty('disabled', true);
    const starting = await t.screen.findAllByRole('button', { name: 'Starting…', hidden: true });
    expect(starting).toHaveLength(2); // the bar's and the panel's
    expect(t.screen.getByRole('switch', { name: /host/i, hidden: true })).toHaveProperty('disabled', true);
    void t.app.startHosting(t.id('Pack'));
    expect(calls.mock.calls.filter(([cmd]) => cmd === 'start_hosting')).toHaveLength(1);
    t.backend.holdHosting = false;
    await t.within(panel).findByText('Connected');
    await t.within(panel).findByRole('button', { name: 'Stop hosting' });
  });
});
