// How people and agents are shown (src/lib/people.ts): when the short ID
// goes beside the name, and what an avatar looks like.

import { describe, expect, it } from 'vitest';
import { shortTime } from '../src/lib/format';
import { avatarLook, directory, showPerson } from '../src/lib/people';
import type { MemberInfo, Person } from '../src/lib/types';
import { ME, member } from './fixtures';

const badge = (hue: number, emoji: string) => ({ hue, emoji });

function person(id: string, name: string, key_name: string, hue = 3, emoji = '🐢'): Person {
  return { id, name, key_name, badge: badge(hue, emoji) };
}

const me = member({ ...ME, key_name: 'owner-a763dc', badge: badge(1, '🍀') }, { profile_name: 'Jo', handle: 'Jo' });
const agent = (id: string, key: string, over: Partial<MemberInfo> = {}, name = key) =>
  member(person(id, name, key), { is_agent: true, ...over });

function show(p: Person, ...others: MemberInfo[]) {
  return showPerson(p, directory([me, ...others], me));
}

describe('short IDs beside names', () => {
  const helper = agent('h1', 'agent-4045a2 (helper)');

  it('an agent goes by its name; the ID is still known, for its card', () => {
    const w = show(helper.person, helper);
    expect(w).toMatchObject({ name: 'helper', tag: null, id: 'agent-4045a2', agent: true, lookalike: false });
  });

  it('two agents with the same name both keep their IDs', () => {
    const twin = agent('h2', 'agent-bbbbbb (helper)');
    expect(show(helper.person, helper, twin).tag).toBe('agent-4045a2');
    expect(show(twin.person, helper, twin).tag).toBe('agent-bbbbbb');
  });

  it('so do names that only look the same, nicknames, and removed agents', () => {
    for (const other of [
      agent('h2', 'agent-bbbbbb (he1per)'),
      agent('h2', 'agent-bbbbbb (hеlper)'), // Cyrillic е
      agent('h2', 'agent-bbbbbb (Help-er)'),
      agent('h2', 'agent-bbbbbb (scout)', { nickname: 'helper' }, 'helper'),
      agent('h2', 'agent-bbbbbb (helper)', { role: 'removed' }),
    ]) {
      expect(show(helper.person, helper, other).tag, other.person.key_name).toBe('agent-4045a2');
      expect(show(other.person, helper, other).tag, other.person.key_name).toBe('agent-bbbbbb');
    }
  });

  it('an agent whose name looks like a person’s keeps its ID', () => {
    const ana = member(person('p1', 'Helper (member-ccccccdddddddddd)', 'member-cccccc'), { lookalike: true });
    expect(show(helper.person, helper, ana).tag).toBe('agent-4045a2');
  });

  it('a flagged agent keeps its ID', () => {
    const flagged = agent('h1', 'agent-4045a2 (helper)', { lookalike: true });
    expect(show(flagged.person, flagged)).toMatchObject({ tag: 'agent-4045a2', lookalike: true });
  });

  it('an agent without a name goes by its ID, once', () => {
    const bare = agent('h1', 'agent-4045a2');
    expect(show(bare.person, bare)).toMatchObject({ name: 'agent-4045a2', tag: null });
  });

  it('people: the long ID, only for lookalikes, even under your nickname', () => {
    const long = 'member-bbbbbbdddddddddd';
    const sam = member(person('p1', 'Sam', 'member-aaaaaa'));
    expect(show(sam.person, sam).tag).toBeNull();
    const ana = member({ ...person('p2', `Ana (${long})`, 'member-bbbbbb'), long_id: long }, { lookalike: true });
    expect(show(ana.person, ana)).toMatchObject({ name: 'Ana', tag: long });
    const nicknamed = member({ ...person('p2', 'Kit', 'member-bbbbbb'), long_id: long }, { lookalike: true, nickname: 'Kit' });
    expect(show(nicknamed.person, nicknamed)).toMatchObject({ name: 'Kit', tag: long });
  });

  it('goes by what is known now, not when the message was loaded', () => {
    const old = person('p2', 'Ana', 'member-bbbbbb');
    const check = { matched: true, ts: 5 };
    const now = member({ ...old, name: 'Ana (member-bbbbbbdddddddddd)' }, { lookalike: true, check });
    expect(show(old, now)).toMatchObject({ tag: 'member-bbbbbb', check });
  });
});

describe('avatars', () => {
  const look = (m: MemberInfo) => avatarLook(show(m.person, m));

  it('initials on the colour of their key, or what they chose', () => {
    const p = person('p1', 'Sam', 'member-aaaaaa', 6);
    expect(look(member(p))).toEqual({ hue: 'hue-6', kind: 'initials', text: 'SA' });
    expect(look(member(p, { avatar: 'hue:2' }))).toEqual({ hue: 'hue-2', kind: 'initials', text: 'SA' });
    expect(look(member(p, { avatar: '🐻' }))).toEqual({ hue: 'hue-6', kind: 'emoji', text: '🐻' });
  });

  it('a bare Person (no badge or picture with it) looks the same as the member', () => {
    const m = member(person('p1', 'Sam', 'member-aaaaaa', 6), { avatar: '🐻' });
    expect(avatarLook(show({ id: 'p1', name: 'Sam' }, m))).toEqual(look(m));
  });

  it('a lookalike is their badge, whatever they chose', () => {
    const p = person('p1', 'Ana (member-aaaaaadddddddddd)', 'member-aaaaaa', 6, '🐢🌙');
    for (const avatar of [null, 'hue:2', '🦋']) {
      expect(look(member(p, { lookalike: true, avatar }))).toEqual({ hue: 'hue-6', kind: 'emoji', text: '🐢🌙', badge: true });
    }
    expect(look(agent('h1', 'agent-4045a2 (helper)', { lookalike: true })).text).toBe('🐢');
    expect(look(agent('h1', 'agent-4045a2 (helper)')).kind).toBe('agent');
  });
});

describe('a deadline, short', () => {
  const at = new Date(2026, 11, 21, 21, 43).getTime();

  it('just the time today, with the day otherwise', () => {
    const time = shortTime(at, new Date(2026, 11, 21, 8, 0).getTime());
    expect(time).toMatch(/^(9:43\sPM|21:43)$/);
    const late = shortTime(at, new Date(2026, 11, 20, 23, 0).getTime());
    expect(late).toContain(time);
    expect(late).toMatch(/21/);
    expect(late.length).toBeGreaterThan(time.length + 4);
  });
});
