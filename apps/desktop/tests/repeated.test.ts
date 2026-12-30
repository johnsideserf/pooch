// A list in the window can't hold the same entry twice: Svelte stops
// drawing the whole window. These can really repeat (found while looking
// into the check-up, see checkup.test.ts).

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, expect, it, vi } from 'vitest';
import type { FileInfo, ForYou, Review } from '../src/lib/types';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start() {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ delay: 1 });
  const { api } = await import('../src/lib/api');
  const { app } = await import('../src/lib/state.svelte');
  const { default: App } = await import('../src/App.svelte');
  tl.render(App);
  await tl.screen.findByRole('list', { name: 'Messages in #general' });
  const cid = app.current!;
  return { ...tl, app, api, backend, cid, c: app.communities[cid] };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
  vi.restoreAllMocks();
});

it('the same file twice in a message', async () => {
  const t = await start();
  const file = { index: 0, id: 'ab', name: 'map.txt', size: 3, size_words: '3 bytes', picture: false, preview: null, dims: null };
  const items = t.c.messages[t.c.channels[0].id].items;
  items[items.length - 1].files = [file, { ...file, index: 1 }] as unknown as FileInfo[];
  await t.waitFor(() => expect(t.screen.getAllByText('map.txt')).toHaveLength(2));
});

it('two disputes between people with the same names', async () => {
  const t = await start();
  const review = (a: number, b: number): Review =>
    ({
      text: 'Ana and Sam banned each other while disconnected.',
      you_decide: false,
      people: [a, b].map((i) => ({ person: t.c.members[i].person })),
    }) as unknown as Review;
  t.c.reviews = [review(0, 1), review(2, 3)];
  await t.waitFor(() => expect(t.screen.getAllByText(/^Ana and Sam banned each other/)).toHaveLength(2));
});

it('two requests of an agent in the same moment', async () => {
  const t = await start();
  const ch = t.c.channels[0];
  const by = t.c.members.find((m) => m.is_agent)!.person;
  const ask = (text: string): ForYou =>
    ({ kind: 'approval', channel: { id: ch.id, label: '#general', parent: null }, message: null, by, ts: 1000, text }) as ForYou;
  vi.spyOn(t.api, 'forYou').mockResolvedValue([ask('Post the list'), ask('Pin the list')]);
  await t.fireEvent.click(t.screen.getByRole('button', { name: /^For you/ }));
  await t.screen.findByText(/Post the list/);
  await t.screen.findByText(/Pin the list/);
});

it('the same filter twice in a search', async () => {
  const t = await start();
  await t.fireEvent.click(t.screen.getByRole('button', { name: /^Search messages/ }));
  await t.fireEvent.input(await t.screen.findByRole('textbox', { name: 'Search messages' }), {
    target: { value: 'in:games in:games dragons' },
  });
  await t.waitFor(() => expect(document.querySelectorAll('.note .as')).toHaveLength(2));
});
