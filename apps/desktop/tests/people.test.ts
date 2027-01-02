// Spike 7's pure helpers: where approval cards go, how names split into
// a name and a key-name tag, how the doctor's structured actions are
// phrased, and mention tokens.

import { describe, expect, it } from 'vitest';
import { placeApprovals, waitingForYou } from '../src/lib/approvals';
import { mentionToken, findMentions } from '../src/lib/composer';
import { appAction } from '../src/lib/doctor';
import { presenceWords, shownName, trustWords } from '../src/lib/names';
import type { ApprovalInfo, DoctorFinding, MemberInfo } from '../src/lib/types';

const AGENT = { id: 'bot', name: 'agent-645e26 (helper)' };

function approval(id: string, ts: number, extra: Partial<ApprovalInfo> = {}): ApprovalInfo {
  return {
    id,
    agent: AGENT,
    summary: `do ${id}`,
    action_hash: 'ab'.repeat(32),
    approvers: [{ id: 'me', name: 'you' }],
    admins_too: false,
    ts,
    expires_at: ts + 60_000,
    status: { state: 'pending' },
    you_can_answer: true,
    ...extra,
  };
}

describe('approval cards', () => {
  const msgs = [
    { key: 'a', ts: 100 },
    { key: 'b', ts: 200 },
    { key: 'c', ts: 300 },
  ];

  it('go after the last message sent before them, by time', () => {
    const p = placeApprovals(msgs, [approval('x', 250), approval('y', 200), approval('z', 999)]);
    expect(p.before).toEqual([]);
    expect(p.after.get('b')?.map((a) => a.id)).toEqual(['y', 'x']);
    expect(p.after.get('c')?.map((a) => a.id)).toEqual(['z']);
    expect(p.after.has('a')).toBe(false);
  });

  it('older than every loaded message: before them', () => {
    const p = placeApprovals(msgs, [approval('old', 50)]);
    expect(p.before.map((a) => a.id)).toEqual(['old']);
    expect(placeApprovals([], [approval('only', 1)]).before).toHaveLength(1);
  });

  it('waiting for you: pending, yours to answer, not expired', () => {
    const list = [
      approval('mine', 0),
      approval('theirs', 0, { you_can_answer: false }),
      approval('done', 0, { status: { state: 'approved', by: { id: 'me', name: 'you' } } }),
      approval('late', 0, { expires_at: 10 }),
    ];
    expect(waitingForYou(list, 20).map((a) => a.id)).toEqual(['mine']);
  });
});

describe('names (spike 7)', () => {
  it('a lookalike shows its long ID as a tag; an agent its ID', () => {
    const [ana, owner] = ['member-3fa2c19b04d7e6a1', 'owner-a763dc5b0e9f41d2'];
    expect(shownName({ id: '1', name: `Ana (${ana})` })).toEqual({ primary: 'Ana', secondary: ana });
    expect(shownName({ id: '1', name: `Ana (${owner})` })).toEqual({ primary: 'Ana', secondary: owner });
    expect(shownName({ id: '2', name: 'agent-645e26aabbccddee (helper)' })).toEqual({ primary: 'helper', secondary: 'agent-645e26aabbccddee' });
    expect(shownName({ id: '2', name: 'agent-645e26 (helper)' })).toEqual({ primary: 'helper', secondary: 'agent-645e26' });
    // A name that merely has brackets in it stays whole.
    expect(shownName({ id: '3', name: 'Jo (she/her)' })).toEqual({ primary: 'Jo (she/her)', secondary: null });
    expect(shownName({ id: '4', name: 'Sam' })).toEqual({ primary: 'Sam', secondary: null });
  });

  it('you are your chosen name, else what others call you', () => {
    expect(shownName({ id: '1', name: 'you' }, 'Jo Park', 'Jo Park').primary).toBe('Jo Park');
    expect(shownName({ id: '1', name: 'you' }, '', 'member-3fa2c1').primary).toBe('member-3fa2c1');
  });

  it('trust tags in a few words', () => {
    expect(trustWords('owner_verified')).toBe('your words');
    expect(trustWords('delegated_command')).toBe('may instruct');
    expect(trustWords('delegated_ask')).toBe('may ask');
    expect(trustWords('untrusted')).toBe('not trusted');
  });

  it('presence in words', () => {
    expect(presenceWords('online')).toBe('online');
    expect(presenceWords('idle')).toBe('idle');
    expect(presenceWords(undefined)).toBe('offline');
  });

  it('mention tokens are key names, so chosen names may repeat or have spaces', () => {
    const m = (id: string, handle: string, key: string): MemberInfo => ({
      person: { id, name: handle, key_name: key },
      role: 'member',
      is_agent: false,
      agent_owner: null,
      is_you: false,
      handle,
    });
    const members = [m('a', 'Alex Ng', 'member-aaaaaa'), m('b', 'Alex Ng (member-bbbbbb)', 'member-bbbbbb')];
    expect(mentionToken(members[0])).toBe('member-aaaaaa');
    expect(mentionToken({ handle: 'agent-645e26 (helper)', person: { key_name: 'agent-645e26 (helper)' } })).toBe('agent-645e26');
    // Older shapes without a key name fall back to the handle.
    expect(mentionToken({ handle: 'member-3fa2c1' })).toBe('member-3fa2c1');
    expect(findMentions('hi @member-bbbbbb', members)).toEqual(['b']);
    expect(findMentions('hi @Alex', members)).toEqual([]);
  });
});

describe('doctor actions by kind (spike 7)', () => {
  const f = (extra: Partial<DoctorFinding>): DoctorFinding => ({
    code: 'something.new',
    level: 'problem',
    message: 'Something.',
    action: 'Run `pooch doctor --fix`.',
    ...extra,
  });

  it('a structured kind is phrased by the app, without command syntax', () => {
    expect(appAction(f({ action_kind: 'run_fix' }))).toEqual({ text: 'Pooch can fix this for you.', fix: true });
    expect(appAction(f({ action_kind: 'set_clock' })).text).toMatch(/automatic date and time/);
    expect(appAction(f({ action_kind: 'close_other_app' })).text).toMatch(/Close the other Pooch/);
    for (const kind of [
      'start_or_join',
      'check_data_folder',
      'restore_or_rejoin',
      'relink_device',
      'check_host_online',
      'leave_test_mode',
      'ask_joiner_to_check',
      'use_backup_server',
      'open_ports',
      'ask_provider',
      'enable_router_mapping',
      'self_repairs',
      'ask_owner',
    ] as const) {
      const a = appAction(f({ action_kind: kind }));
      expect(a.text, kind).not.toMatch(/`|pooch /);
      expect(a.text.length, kind).toBeGreaterThan(10);
    }
  });

  it('no kind: falls back to the code table, then the core words', () => {
    expect(appAction(f({ action_kind: 'none', code: 'something.new' })).text).not.toMatch(/`/);
    expect(appAction(f({ code: 'something.new' })).text).not.toMatch(/`/);
  });
});
