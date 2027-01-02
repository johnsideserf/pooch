import { describe, expect, it } from 'vitest';
import { connectionWords } from '../src/lib/connection';
import { appAction, reachAction } from '../src/lib/doctor';
import { inviteLimits } from '../src/lib/format';
import { shownName } from '../src/lib/names';
import { filterItems, score, type SwitchItem } from '../src/lib/switcher';

const item = (kind: SwitchItem['kind'], label: string, over: Partial<SwitchItem> = {}): SwitchItem => ({
  kind,
  community: 'c',
  channel: kind === 'community' ? undefined : label,
  label,
  detail: '',
  unread: false,
  mentions: 0,
  ...over,
});

describe('quick switcher matching', () => {
  const items = [
    item('community', 'Pack'),
    item('channel', 'general'),
    item('channel', 'games', { unread: true }),
    item('channel', 'plans'),
    item('dm', 'member-3fa2c1', { mentions: 2 }),
  ];

  it('prefers prefixes, then substrings, then letters in order', () => {
    expect(score('gen', 'general')).toBeGreaterThan(score('ner', 'general'));
    expect(score('ner', 'general')).toBeGreaterThan(score('gnl', 'general'));
    expect(score('xyz', 'general')).toBe(-1);
  });

  it('filters and orders', () => {
    expect(filterItems(items, 'ga').map((i) => i.label)).toEqual(['games', 'general'].filter((l) => score('ga', l) >= 0));
    expect(filterItems(items, 'pl').map((i) => i.label)[0]).toBe('plans');
  });

  it('narrows by # (channels), @ (DMs) and * (communities)', () => {
    expect(filterItems(items, '#').every((i) => i.kind === 'channel')).toBe(true);
    expect(filterItems(items, '@').map((i) => i.label)).toEqual(['member-3fa2c1']);
    expect(filterItems(items, '*pa').map((i) => i.label)).toEqual(['Pack']);
  });

  it('lists mentions, then unread, first when nothing is typed', () => {
    expect(filterItems(items, '').map((i) => i.label).slice(0, 2)).toEqual(['member-3fa2c1', 'games']);
  });
});

describe('plain words', () => {
  it('names people: your chosen name, an agent by its name', () => {
    expect(shownName({ id: '1', name: 'you' }, 'Jo', 'owner-a763dc')).toEqual({ primary: 'Jo', secondary: null });
    expect(shownName({ id: '1', name: 'you' }, '', 'owner-a763dc').primary).toBe('owner-a763dc');
    expect(shownName({ id: '2', name: 'agent-645e26 (helper)' })).toEqual({ primary: 'helper', secondary: 'agent-645e26' });  });

  it('says invite limits plainly', () => {
    expect(inviteLimits(7, 5)).toBe('Works for 7 days, for 5 people.');
    expect(inviteLimits(1, 1)).toBe('Works for 1 day, for 1 person.');
    expect(inviteLimits(30, null)).toBe('Works for 30 days, for any number of people.');
  });

  it('turns doctor findings into app actions without command-line syntax', () => {
    expect(appAction({ code: 'keys.exposed', level: 'problem', message: 'x', action: 'Run `pooch doctor --fix`.' })).toEqual({
      text: 'Pooch can make them private for you.',
      fix: true,
    });
    const other = appAction({ code: 'something.new', level: 'note', message: 'x', action: 'Run `pooch thing`.' });
    expect(other.text).toBe('Run pooch thing.');
    expect(other.fix).toBe(false);
  });

  it('describes the connection and reach', () => {
    expect(connectionWords({ status: { state: 'online' }, name: 'Pack' })).toMatchObject({ text: 'Connected', tone: 'ok' });
    expect(connectionWords({ status: { state: 'refused', message: 'Removed.' }, name: 'Pack' }).tone).toBe('bad');
    expect(reachAction({ case: 'this_computer', summary: '', outside_can_join: false })).toMatch(/only this computer/);
  });

  it("doesn't blame the router for what a firewall here may have done", () => {
    const r = { case: 'same_network_only', summary: '', outside_can_join: false } as const;
    expect(reachAction({ ...r, router_silent: true })).toMatch(/UPnP may be off.*firewall on this computer/);
    expect(reachAction({ ...r, router_silent: false })).not.toMatch(/firewall/);
  });

  it('advises no backup server: the app has no place to enter one', () => {
    for (const c of ['router_partly', 'double_nat', 'same_network_only', 'internet', 'router_opened'] as const) {
      expect(reachAction({ case: c, summary: '', outside_can_join: false }), c).not.toMatch(/backup server/);
    }
  });
});
