// Who's really who (spike 14): the marks and the words beside names, with
// the pretend backend. What people do with the keyboard, and in a small
// window, is in e2e/whos-who.spec.ts.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cautionFlag, cautionWords, onDay, serious, spoken } from '../src/lib/checks';
import type { Caution } from '../src/lib/types';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start() {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ fresh: false, delay: 5 });
  const pack = [...backend.communities.values()][0];
  const id = (name: string) => pack.members.find((m) => m.profile_name === name)?.person.id ?? '';
  const ids = { jo: id('Jo'), sam: id('Sam'), ana: id('Ana'), kit: id('Аna') };
  const { default: App } = await import('../src/App.svelte');
  tl.render(App);
  const members = await tl.screen.findByRole('complementary', { name: 'Members' });
  await tl.within(members).findByRole('button', { name: /^Sam, / });
  const row = (name: string) => tl.within(members).getByRole('button', { name: new RegExp(`^${name}, `) });
  const card = async (name: string) => {
    if (!tl.within(members).queryByRole('group', { name: `${name}'s card` })) await tl.fireEvent.click(row(name));
    return tl.within(members).getByRole('group', { name: `${name}'s card` });
  };
  const press = async (inside: HTMLElement, name: string) => {
    await tl.fireEvent.click(await tl.within(inside).findByRole('button', { name }));
  };
  return { backend, pack, ids, members, row, card, press, ...tl };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
});

const KINDS: Caution['kind'][] = ['differs', 'like_checked', 'like_you', 'like_owner', 'like_admin', 'misleading'];

describe('the words', () => {
  it('beside a name never have a name in them, and differ', () => {
    const flags = KINDS.map((kind) => cautionFlag({ kind, name: 'EVIL' }));
    expect(new Set(flags).size).toBe(KINDS.length);
    expect(flags.join()).not.toContain('EVIL');
  });

  it('in full say who it is not, without jargon', () => {
    expect(cautionWords({ kind: 'like_checked', name: 'Ana' })).toMatch(/^This is not the Ana you checked\./);
    expect(cautionWords({ kind: 'like_owner', name: 'Jo' })).toMatch(/^This is not Jo, the owner\./);
    for (const kind of KINDS) expect(cautionWords({ kind, name: 'Ana' })).not.toMatch(/\bkeys?\b|hash|verif|identity/i);
  });

  it('somebody with your own name is not something to stop for', () => {
    expect(KINDS.filter((kind) => !serious({ kind }))).toEqual(['like_you']);
    expect(serious(null)).toBe(false);
  });

  it('a day, with the year if it is another one; and for a screen reader', () => {
    const day = new Date(2026, 11, 27, 9).getTime();
    expect(onDay(day, day)).toBe('27 December');
    expect(onDay(day, new Date(2027, 0, 2).getTime())).toBe('27 December 2026');
    expect(spoken({ check: { matched: true, ts: day }, caution: null })).toBe(', checked by you');
    expect(spoken({ check: { matched: false, ts: day }, caution: { kind: 'differs' } })).toBe(", Numbers didn't match");
    expect(spoken({ check: null, caution: null })).toBe('');
  });
});

describe('comparing numbers', () => {
  it('marks them wherever their name is, follows a new name and nickname, and can be undone', async () => {
    const t = await start();
    const ana = await t.card('Ana');
    expect(ana.querySelector('.checked')).toBeNull();
    await t.press(ana, 'Show safety number');
    await t.press(ana, 'The numbers match');
    await t.within(ana).findByText(/^You compared numbers with Ana on \d+ \w+\.$/);
    expect(ana.textContent).toMatch(/Only you see it/);
    const list = t.screen.getByRole('list', { name: 'Messages in #general' });
    const marked = () => [...list.querySelectorAll('.meta')].filter((m) => m.querySelector('.checked')).map((m) => m.querySelector('.name')?.textContent);
    expect(new Set(marked())).toEqual(new Set(['Ana']));
    expect(t.row('Ana').getAttribute('aria-label')).toContain('checked by you');

    t.backend.memberRenames(t.ids.ana, 'Queen');
    await t.waitFor(() => expect(new Set(marked())).toEqual(new Set(['Queen'])));
    // Somebody else takes the name she had: no mark for them.
    t.backend.memberRenames(t.ids.sam, 'Ana');
    await t.waitFor(() => expect(t.row('Ana')).toBeTruthy());
    expect(t.row('Ana').querySelector('.checked')).toBeNull();

    await t.press(await t.card('Queen'), 'Take the mark back');
    await t.waitFor(() => expect(marked()).toEqual([]));
    await t.within(await t.card('Queen')).findByRole('button', { name: 'Show safety number' });
  });

  it('warns about somebody with the name of the one you checked, and only then', async () => {
    const t = await start();
    // Ana and Аna: told apart, no warning.
    expect(t.row('Аna').textContent).toMatch(/member-[0-9a-f]{16}/);
    expect(t.members.querySelector('.careful')).toBeNull();
    expect((await t.card('Аna')).querySelector('.warn')).toBeNull();

    await t.press(await t.card('Ana'), 'Show safety number');
    await t.press(await t.card('Ana'), 'The numbers match');
    await t.waitFor(() => expect(t.row('Аna').textContent).toContain('Not the one you checked'));
    expect(t.row('Ana').textContent).not.toContain('Not the');
    expect((await t.card('Аna')).textContent).toContain('This is not the Ana you checked.');

    // A nickname says that you know who it is.
    const kit = await t.card('Аna');
    await t.fireEvent.input(t.within(kit).getByLabelText(/Your nickname for them/), { target: { value: 'Kit' } });
    await t.press(kit, 'Save');
    await t.waitFor(() => expect(t.members.querySelector('.careful')).toBeNull());
  });

  it('numbers that differ: calm advice, and it stays beside the name', async () => {
    const t = await start();
    const sam = await t.card('Sam');
    await t.press(sam, 'Show safety number');
    await t.press(sam, "They don't match");
    await t.within(sam).findByText(/^The numbers didn't match on \d+ \w+\.$/);
    expect(sam.textContent).toMatch(/Don't share anything private with them here/);
    expect(sam.textContent).toMatch(/not through Pooch/);
    expect(sam.querySelector('.checked')).toBeNull();
    expect(t.row('Sam').textContent).toContain("Numbers didn't match");
    await t.press(sam, 'Forget this');
    await t.waitFor(() => expect(t.row('Sam').textContent).not.toContain("Numbers didn't match"));
  });

  it('a tick in a name is not the mark, and is pointed out', async () => {
    const t = await start();
    t.backend.memberRenames(t.ids.sam, 'Sam ✔');
    await t.waitFor(() => expect(t.row('Sam ✔').textContent).toContain('Misleading name'));
    expect(t.row('Sam ✔').querySelector('.checked')).toBeNull();
  });

  it('an agent has no number; its card says whom to compare with', async () => {
    const t = await start();
    t.backend.agentJoins('scout', { owner: t.ids.sam });
    await t.waitFor(() => t.row('scout'));
    const scout = await t.card('scout');
    expect(t.within(scout).queryByRole('button', { name: 'Show safety number' })).toBeNull();
    expect(scout.textContent).toContain('compare numbers with Sam, who runs it');
  });

  it('is kept by Rust alone: nothing about it in the app’s own settings', async () => {
    const t = await start();
    const kept = () => Object.keys(t.backend.prefs).sort();
    const before = kept();
    await t.press(await t.card('Ana'), 'Show safety number');
    await t.press(await t.card('Ana'), 'The numbers match');
    await t.within(await t.card('Ana')).findByText(/^You compared numbers/);
    await new Promise((r) => setTimeout(r, 400));
    expect(kept()).toEqual(before);
    expect(JSON.stringify(t.backend.prefs)).not.toContain(t.ids.ana);
    for (const store of [localStorage, sessionStorage]) expect(JSON.stringify({ ...store })).not.toMatch(/match|check/);
  });
});
