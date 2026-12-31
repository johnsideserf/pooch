// The quiet lines about people: what they say, where they go,
// when they fold, and that nothing treats them as messages.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { lineParts, placeLines } from '../src/lib/peopleLines';
import type { PeopleLine, PeopleWhat, Person } from '../src/lib/types';

const person = (name: string, is_agent = false) => ({ id: name, name, key_name: name, is_agent }) as Person;
let n = 0;
const line = (what: PeopleWhat, who: Person, by: Person | null = null, ts = 0): PeopleLine => ({ id: `l${n++}`, ts, what, who, by });

describe('the words', () => {
  const [ana, sam, you, bot] = [person('Ana'), person('Sam'), person('you'), person('helper', true)];
  const say = (l: PeopleLine, me = 'you') =>
    lineParts(l, me)
      .map((p) => (typeof p === 'string' ? p : p.person.name))
      .join('');

  it('"You" is you, not somebody who took that name', () => {
    const fake = { ...person('you'), id: 'someone-else' };
    expect(lineParts(line({ kind: 'banned' }, sam, fake), 'you')[0]).toEqual({ person: fake });
  });

  it('says who did what to whom', () => {
    expect(say(line({ kind: 'joined' }, sam))).toBe('Sam joined');
    expect(say(line({ kind: 'came_back' }, sam))).toBe('Sam came back');
    expect(say(line({ kind: 'removed' }, sam, ana))).toBe('Ana removed Sam');
    expect(say(line({ kind: 'banned' }, sam, ana))).toBe('Ana banned Sam');
    expect(say(line({ kind: 'unbanned' }, sam, ana))).toBe('Ana lifted the ban on Sam');
    expect(say(line({ kind: 'role', from: 'member', to: 'mod' }, sam, ana))).toBe('Ana made Sam a moderator');
    expect(say(line({ kind: 'added' }, sam, ana))).toBe('Ana added Sam');
    expect(say(line({ kind: 'taken_out' }, sam, ana))).toBe('Ana took Sam out of this channel');
  });

  it('agents, and you', () => {
    expect(say(line({ kind: 'joined' }, bot, ana))).toBe('Ana added the agent helper');
    expect(say(line({ kind: 'removed' }, bot, you))).toBe('You removed the agent helper');
    expect(say(line({ kind: 'joined' }, you))).toBe('You joined');
    expect(say(line({ kind: 'unbanned' }, you, ana))).toBe('Ana lifted your ban');
  });

  it('a void names whose ban of whom, and the ban keeps its line', () => {
    const word = (was: 'ban' | 'removal' | 'role', by: Person, signed_by: Person, who = sam) =>
      say({ ...line({ kind: 'declared_void', was }, who, by), signed_by });
    const bob = person('Bob');
    expect(word('ban', ana, bob)).toBe("Ana declared Bob's ban of Sam void");
    expect(word('removal', ana, bob)).toBe("Ana declared Bob's removal of Sam void");
    expect(word('role', ana, bob)).toBe('Ana declared the lower role that Bob gave Sam void');
    expect(word('ban', ana, bob, you)).toBe("Ana declared Bob's ban of you void");
    expect(word('ban', ana, you)).toBe('Ana declared your ban of Sam void');
    expect(word('ban', you, you)).toBe('You declared your own ban of Sam void');
    expect(word('ban', ana, ana)).toBe('Ana declared their own ban of Sam void');
    expect(word('role', ana, ana)).toBe('Ana declared the lower role that they gave Sam void');
    expect(word('role', ana, you)).toBe('Ana declared the lower role that you gave Sam void');
    expect(say({ ...line({ kind: 'banned' }, sam, bob), void: true })).toBe('Bob banned Sam (declared void by the owner)');
  });
});

describe('the place', () => {
  const msgs = [10, 20, 30].map((ts) => ({ key: `m${ts}`, ts }));
  const joined = (ts: number, name = `p${ts}`) => line({ kind: 'joined' }, person(name), null, ts);

  it('goes by time, also when word of it comes late', () => {
    const p = placeLines(msgs, [joined(35), joined(12), joined(5)]);
    expect(p.before.map((g) => g.lines[0].ts)).toEqual([5]);
    expect(p.after.get('m10')?.[0].lines[0].ts).toBe(12);
    expect(p.after.get('m30')?.[0].lines[0].ts).toBe(35);
  });

  it('leaves out what belongs to messages that are not loaded', () => {
    const p = placeLines(msgs, [joined(5), joined(15), joined(35)], 10, 30);
    expect(p.before).toEqual([]);
    expect([...p.after.keys()]).toEqual(['m10']);
  });

  it('folds three or more in a row, and not two', () => {
    const p = placeLines(msgs, [joined(11), joined(12), joined(21), joined(22), joined(23)]);
    expect(p.after.get('m10')?.map((g) => g.folded)).toEqual([null, null]);
    expect(p.after.get('m20')?.map((g) => g.folded)).toEqual(['3 people joined']);
    const mixed = [joined(31), line({ kind: 'banned' }, person('x'), person('y'), 32), joined(33)];
    expect(placeLines(msgs, mixed).after.get('m30')?.[0].folded).toBe('3 changes to who is here');
  });

  it('says so when one of those folded is a void', () => {
    const lines = [joined(31), joined(32), line({ kind: 'declared_void', was: 'ban' }, person('x'), person('y'), 33)];
    expect(placeLines(msgs, lines).after.get('m30')?.[0].folded).toBe(
      '3 changes to who is here, with something declared void by the owner',
    );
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
  const list = await tl.screen.findByRole('list', { name: 'Messages in #general' });
  const c = backend.communities.get(backend.order[0])!;
  const id = (name: string) => c.members.find((m) => m.profile_name === name)!.person.id;
  const said = () => [...document.querySelectorAll('.people-line')].map((x) => x.textContent!.replace(/\s+/g, ' ').trim());
  return { app, backend, list, id, said, cid: backend.order[0], ...tl };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
  vi.restoreAllMocks();
});

describe('on screen', () => {
  it('shows a line without counting, notifying or announcing', async () => {
    const t = await start();
    // Looking elsewhere, in another channel.
    vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    t.app.selectChannel(t.cid, t.app.communities[t.cid].channels.find((c) => c.name === 'games')!.id);
    const before = JSON.stringify(t.app.allUnread());
    const told = t.backend.notifications.length;
    t.backend.memberJoins(undefined, 'Dave');
    t.backend.memberBanned(t.id('Sam'));
    const general = t.app.communities[t.cid].channels[0].id;
    await t.waitFor(() => expect(t.app.communities[t.cid].people[general]).toHaveLength(2));
    expect(JSON.stringify(t.app.allUnread())).toBe(before);
    expect(t.backend.notifications).toHaveLength(told);
    expect(t.app.announcement).not.toMatch(/Dave|banned/);
    expect(t.said()).toEqual([]); // not in #games
    t.app.selectChannel(t.cid, general);
    await t.waitFor(() => expect(t.said()).toHaveLength(2));
    expect(t.said()[0]).toMatch(/^Dave.* joined/);
    expect(t.said()[1]).toMatch(/^You banned Sam/);
  });

  it('names are as they are now, and a line that does not count goes', async () => {
    const t = await start();
    const dave = t.backend.memberJoins(undefined, 'Dave');
    await t.waitFor(() => expect(t.said()[0]).toMatch(/^Dave/));
    t.backend.memberRenames(dave.person.id, 'David');
    await t.waitFor(() => expect(t.said()[0]).toMatch(/^David/));
    await t.app.setNickname(t.cid, dave.person.id, 'Neighbour');
    await t.waitFor(() => expect(t.said()[0]).toMatch(/^Neighbour/));
    t.backend.neverHappened();
    await t.waitFor(() => expect(t.said()).toEqual([]));
  });

  it('a ban that is declared void stays, marked, with a line about that', async () => {
    const t = await start();
    const ana = t.id('Ana');
    t.backend.memberBanned(t.id('Sam'), { by: ana });
    await t.waitFor(() => expect(t.said()).toHaveLength(1));
    t.backend.declaresVoid(t.id('Sam'));
    await t.waitFor(() => expect(t.said()).toHaveLength(2));
    // (There are two Anas: her ID is there too, after a space.)
    expect(t.said()[0]).toMatch(/^Ana.* banned Sam.* \(declared void by the owner\)/);
    expect(t.said()[1]).toMatch(/^You declared Ana.*'s ban of Sam.* void/);
    expect(t.app.communities[t.cid].members.find((m) => m.person.name === 'Sam')?.role).not.toBe('removed');
  });

  it('being added to a channel for some shows there only', async () => {
    const t = await start();
    const plans = t.app.communities[t.cid].channels.find((c) => c.name === 'plans')!.id;
    await t.backend.handle('set_channel_members', { community: t.cid, channel: plans, add: [t.id('Ana')], remove: [] });
    await t.waitFor(() => expect(t.app.communities[t.cid].people[plans]).toHaveLength(1));
    expect(t.said()).toEqual([]);
    t.app.selectChannel(t.cid, plans);
    // (There are two Anas: her ID is there too, after a space.)
    await t.waitFor(() => expect(t.said()[0]).toMatch(/^You added Ana \(member-/));
  });
});
