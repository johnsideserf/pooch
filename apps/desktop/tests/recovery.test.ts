// Recovery codes (spike 17): reading what somebody typed, the words for
// what goes wrong, and the app's real state and screens against the pretend
// backend.

import { readFileSync } from 'node:fs';
import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { newsLine, newsWords, originWords } from '../src/lib/devices';
import type { MockBackend } from '../src/lib/mock/backend';
import { makeAddress, makeCode, parseCode } from '../src/lib/mock/recovery';
import {
  addressProblem,
  CODE_CHARS,
  CODE_PARTS,
  codeProblem,
  codeState,
  NEVER,
  partIs,
  readSheet,
  REMIND_AFTER,
  roleWords,
  sheetText,
  troubleWords,
  unreachable,
  whyNot,
} from '../src/lib/recovery';
import type { CodeInfo, DeviceInfo, DeviceNewsItem } from '../src/lib/types';

const CODE = makeCode(3);
// (Windows checks files out with its own line endings.)
const rust = (path: string) => readFileSync(`../../crates/${path}`, 'utf8').replace(/\r\n/g, '\n');
const err = (code: string, message = '', action = '') => ({ code, message, action });

describe('reading a code', () => {
  it('is as long as the real ones', () => {
    const code = rust('pooch-identity/src/code.rs');
    const n = (name: string) => Number(new RegExp(`const ${name}: usize = (\\d+);`).exec(code)?.[1]);
    expect(((n('SECRET') + n('CHECK')) * 8) / 5).toBe(CODE_CHARS);
    expect(CODE_CHARS / n('GROUP')).toBe(CODE_PARTS);
    // The one pinned in the Rust tests is fine here too, however it's typed.
    const pinned = '000G-40R4-0M30-E209-185G-R38E-1YK2-CKX8';
    expect(code).toContain(pinned);
    for (const typed of [pinned, pinned.toLowerCase(), pinned.replaceAll('-', ' '), pinned.replaceAll('0', 'O').replaceAll('1', 'l')]) {
      expect(codeProblem(typed)).toBeNull();
    }
  });

  it('says what can be seen to be wrong while typing', () => {
    expect(codeProblem('  - ')).toBe('Type your recovery code.');
    expect(codeProblem(CODE.slice(0, -1))).toBe('A recovery code has 32 letters and digits. This has 31, so 1 is missing.');
    expect(codeProblem(`${CODE}22`)).toBe('A recovery code has 32 letters and digits. This has 34, so 2 are too many.');
    expect(codeProblem(`U${CODE.slice(1)}`)).toBe("“U” isn't in any recovery code. Look at that letter again.");
    expect(codeProblem(`é${CODE.slice(1)}`)).toContain('“É”');
  });

  it('asks parts back as forgivingly as the command line', () => {
    const parts = CODE.split('-');
    parts.forEach((p, n) => {
      expect(partIs(CODE, n, ` ${p.toLowerCase()} `)).toBe(true);
      expect(partIs(CODE, n, p.slice(1))).toBe(false);
      expect(partIs(CODE, n, `${p}0`)).toBe(false);
      expect(partIs(CODE, n, '')).toBe(false);
    });
    expect(partIs(CODE, CODE_PARTS, '')).toBe(false);
  });

  it('takes an address or a link, and a whole sheet at once', () => {
    const address = makeAddress(0);
    for (const good of [address, ` ${address}\n`, address.split(',')[0], 'https://pooch.chat/i#abc', 'pooch.chat/i#abc']) expect(addressProblem(good)).toBeNull();
    for (const bad of ['pooch-at:', 'pooch-at:abc', 'hello', 'https://example.com/i#abc', address.slice(0, 40)]) expect(addressProblem(bad), bad).toMatch(/whole community address/);
    expect(addressProblem(' ')).toMatch(/^Paste/);
    const sheet = sheetText({ code: CODE, address, ask: [0, 1] }, 'Pack');
    expect(readSheet(sheet)).toEqual({ code: CODE, address });
    expect(readSheet(CODE)).toBeNull();
    expect(readSheet(address)).toBeNull();
  });

  it('copies the same words that Rust writes into the file', () => {
    const lines = /let lines = \[\n([\s\S]*?)\n {4}\];/.exec(rust('pooch-client/src/code_info.rs'))![1];
    const values: Record<string, string> = { community: 'Pack', 's.code.as_str()': CODE, '&s.address': makeAddress(0) };
    const file = lines.split(/,\n/).map((l) => l.trim().replace(/,$/, ''));
    const text = file.map((l) => values[l] ?? (JSON.parse(l) as string)).join('');
    expect(sheetText({ code: CODE, address: makeAddress(0), ask: [0, 1] }, 'Pack')).toBe(text);
  });

  it('the pretend codes notice every wrong character, as the real ones do', () => {
    expect(parseCode(CODE)).toBe(CODE);
    [...CODE].forEach((c, i) => {
      if (c === '-') return;
      const other = c === '7' ? '8' : '7';
      expect(() => parseCode(CODE.slice(0, i) + other + CODE.slice(i + 1))).toThrow();
    });
  });
});

describe('words', () => {
  it('has its own for every refusal the core knows, without commands or jargon', () => {
    const sources = ['pooch-core/src/host.rs', 'pooch-core/src/recovery.rs', 'pooch-core/src/recovery/using.rs', 'pooch-client/src/recovery.rs', 'pooch-core/src/member.rs', 'pooch-core/src/control.rs'].map(rust).join('\n');
    const codes = new Set([...sources.matchAll(/"((?:recovery|app|host)\.[a-z_]+|member\.(?:banned|removed))"/g)].map((m) => m[1]));
    for (const c of ['recovery.used', 'recovery.unknown', 'recovery.not_accepted', 'recovery.garbled', 'recovery.bad_signature', 'app.too_old', 'host.too_old', 'member.banned', 'member.removed']) {
      expect(codes).toContain(c);
    }
    const fallback = troubleWords(err('x.y')).text;
    const mine = ['recovery.typo', 'recovery.not_current', 'recovery.offline', 'recovery.bad_address', 'recovery.someone_else', 'invite.expired', 'invite.damaged'];
    for (const c of [...codes, ...mine]) {
      const t = troubleWords(err(c));
      expect(t.text, c).not.toBe(fallback);
      expect(`${t.text} ${t.next}`, c).not.toMatch(/`|POOCH|\b([Kk]eys?|entry|entries|log|sync|identity)\b/);
    }
  });

  it('points at the field to look at', () => {
    expect(troubleWords(err('recovery.typo')).at).toBe('code');
    expect(troubleWords(err('recovery.used')).at).toBe('code');
    expect(troubleWords(err('member.removed')).at).toBe('address');
    expect(troubleWords(err('invite.expired')).text).toMatch(/removed from this community/);
    expect(troubleWords(err('member.banned')).next).toMatch(/lift the ban first.*still works/);
  });

  it('drops advice for the command line from words it does not know', () => {
    expect(troubleWords(err('input.cannot', 'It is busy.', 'Try `pooch recovery save` again.'))).toEqual({ text: 'It is busy.', next: '', at: null });
    expect(troubleWords(err('input.cannot', 'It is busy (`pooch x`).', 'Wait.'))).toEqual({ text: 'It is busy.', next: 'Wait.', at: null });
    expect(troubleWords(err('input.cannot', 'No.', 'Use your code in another data folder (--data-dir).')).next).toBe('');
  });

  it('knows when to go on asking', () => {
    expect(['net.unreachable', 'net.timeout', 'net.setup'].every((c) => unreachable(err(c)))).toBe(true);
    expect(unreachable(err('recovery.used'))).toBe(false);
  });

  it('has its own words for everything the core says can never be undone', () => {
    const all = [...rust('pooch-core/src/recovery.rs').matchAll(/const NO_[A-Z]+: &str =\s*"([^"]+)"/g)].map((m) => m[1]);
    expect(all).toHaveLength(NEVER.length);
    for (const instead of all) {
      const words = whyNot({ state: 'never', instead });
      expect(NEVER.map((n) => n[1])).toContain(words);
      expect(words).not.toMatch(/`/);
    }
    expect(whyNot({ state: 'can' })).toBeNull();
    expect(whyNot({ state: 'not_you', why: 'Only the owner can do that.' })).toBe('Only the owner can do that.');
    expect(whyNot({ state: 'never', instead: 'Do `x`.' })).toBe("This can't be undone.");
  });

  it('says that a role stays, or that it is gone', () => {
    expect(roleWords({ role: 'owner', community: 'Pack' })).toBe("You're the owner of Pack, and that stays as it is.");
    expect(roleWords({ role: null, community: 'Pack' })).toMatch(/come back as an ordinary member/);
  });

  it('has a state for each way a code can be', () => {
    const at = (c: Partial<CodeInfo>) => codeState({ status: 'saved', must: false, heard: true, replacing: null, turn: 1, ...c }, 'Pack');
    expect(at({})).toMatchObject({ title: 'Saved', act: 'replace' });
    expect(at({ status: 'waiting' })).toMatchObject({ title: 'Not saved yet', act: 'save' });
    expect(at({ status: 'waiting' })?.text).not.toMatch(/invite/);
    expect(at({ status: 'waiting', must: true })?.text).toMatch(/can't invite anybody/);
    expect(at({ status: 'skipped' })?.act).toBeNull();
    expect(at({ status: 'none' })).toBeNull();
    // Whatever else is known, a code being replaced is said first.
    for (const status of ['saved', 'waiting', 'elsewhere'] as const) {
      expect(at({ status, replacing: { state: 'waiting' } })).toMatchObject({ title: 'Being replaced', text: expect.stringContaining('Keep your old code') });
      expect(at({ status, replacing: { state: 'refused' } })?.title).toBe('Not replaced');
    }
  });

  it('says what a code did to your devices', () => {
    const now = new Date(2026, 11, 27, 12).getTime();
    const ref = { id: 'device-c81d4e', name: null, yours: true, this_one: false };
    const n: DeviceNewsItem = { device: ref, what: 'added', added_by: null, removed_by: null, ts: now, claimed_ts: null, by_code: true, again: false };
    expect(newsWords(n, 'Pack', now)).toMatch(/^Your recovery code was used to get back into Pack: device-c81d4e, on /);
    expect(newsLine({ ...n, what: 'removed' }, now)).toMatch(/signed out with your recovery code/);
    const d: DeviceInfo = { key: '', id: ref.id, name: null, this_one: true, added_ts: null, added_by: null, learned_ts: null, recovered_ts: now, new: false };
    expect(originWords(d, now)).toMatch(/^got back in with your recovery code on /);
    expect(originWords({ ...d, recovered_ts: null }, now)).toBe('your first device');
  });
});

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
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const press = (t: Awaited<ReturnType<typeof start>>, name: string | RegExp) => t.fireEvent.click(t.screen.getByRole('button', { name }));

describe('the app', () => {
  it('reminds quietly, and not for some days after Later', async () => {
    const t = await start({ prepare: (b) => void (b.communities.get(b.order[0])!.recovery.status = 'waiting') });
    await t.screen.findByRole('button', { name: 'Save your recovery code' });
    // Nothing popped up by itself.
    expect(t.screen.queryByRole('dialog')).toBeNull();
    expect(t.app.toasts).toEqual([]);
    expect(t.backend.notifications).toEqual([]);
    await press(t, 'Remind me later');
    expect(t.screen.queryByRole('button', { name: 'Save your recovery code' })).toBeNull();
    const [cid] = t.app.order;
    const at = t.app.prefs.codeLater![cid];
    const now = vi.spyOn(Date, 'now');
    now.mockReturnValue(at + REMIND_AFTER - 1);
    expect(t.app.codeReminder(cid)).toBe(false);
    now.mockReturnValue(at + REMIND_AFTER);
    expect(t.app.codeReminder(cid)).toBe(true);
  });

  it('keeps the code out of its state, its settings and what is read out', async () => {
    const t = await start({ prepare: (b) => void (b.communities.get(b.order[0])!.recovery.status = 'waiting') });
    const code = t.backend.communities.get(t.backend.order[0])!.recovery.code;
    const first = code.split('-')[0];
    await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Save your recovery code' }));
    await t.screen.findByText(first);
    const state = () => JSON.stringify([t.app.communities, t.app.modal, t.app.prefs, t.app.toasts, t.app.announcement, t.backend.calls, t.backend.notifications, t.backend.titles]);
    expect(state()).not.toContain(first);
    await t.fireEvent.keyDown(window, { key: 'Escape' });
    await t.waitFor(() => expect(t.screen.queryByRole('dialog')).toBeNull());
    expect(document.documentElement.outerHTML).not.toContain(first);
    expect(state()).not.toContain(first);
  });

  it('getting back in ends well though the dialog was closed while it was done', async () => {
    const t = await start();
    await t.screen.findByRole('list', { name: 'Messages in #general' });
    t.app.show({ kind: 'add-community' });
    await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Get back in with your code' }));
    const sheet = t.backend.lostSheet();
    await t.fireEvent.input(t.screen.getByLabelText('Community address or invite link'), { target: { value: sheet.address } });
    await t.fireEvent.input(t.screen.getByLabelText('Your recovery code'), { target: { value: sheet.code } });
    await press(t, 'Continue');
    const go = await t.screen.findByRole('button', { name: 'Get back in' });
    let finish = () => {};
    const held = new Promise<void>((r) => (finish = r));
    const handle = t.backend.handle.bind(t.backend);
    t.backend.handle = async (cmd, a) => {
      if (cmd === 'recover_finish') await held;
      return handle(cmd, a);
    };
    await t.fireEvent.click(go);
    await t.fireEvent.keyDown(window, { key: 'Escape' });
    await t.waitFor(() => expect(t.screen.queryByRole('dialog')).toBeNull());
    // Nothing takes it back once it is being done.
    expect(t.backend.calls.some((c) => c.cmd === 'recover_cancel')).toBe(false);
    finish();
    await t.screen.findByRole('dialog', { name: "You're back in. Save your new code" });
    expect(t.app.order).toHaveLength(3);
  });

  it('stopping forgets an answer that comes late', async () => {
    const t = await start({ fresh: true });
    await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Get back in with your code' }));
    const sheet = t.backend.lostSheet();
    t.backend.delay = 40;
    await t.fireEvent.input(t.screen.getByLabelText('Community address or invite link'), { target: { value: sheet.address } });
    await t.fireEvent.input(t.screen.getByLabelText('Your recovery code'), { target: { value: sheet.code } });
    await press(t, 'Continue');
    await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Stop' }));
    await t.screen.findByRole('button', { name: 'Continue' });
    await new Promise((r) => setTimeout(r, 80));
    expect(t.screen.queryByRole('button', { name: 'Get back in' })).toBeNull();
    expect(t.screen.queryByRole('alert')).toBeNull();
    // What was typed is still there, to go on with.
    expect((t.screen.getByLabelText('Your recovery code') as HTMLInputElement).value).toBe(sheet.code);
  });

  it('a new code that was taken while nobody looked is said once', async () => {
    const t = await start();
    await t.screen.findByRole('list', { name: 'Messages in #general' });
    const [cid] = t.app.order;
    const old = t.backend.communities.get(cid)!.recovery.code;
    t.backend.holdReplacing = true;
    const { api } = await import('../src/lib/api');
    t.app.putCode(cid, await api.replaceCode(cid, old));
    // The old one still counts, so nothing asks to save the new one.
    expect(t.app.codeReminder(cid)).toBe(false);
    t.backend.settleReplacing(true);
    await t.waitFor(() => expect(t.app.toasts.map((x) => x.text)).toEqual([expect.stringMatching(/^Pack has your new recovery code/)]));
    expect(t.app.codeReminder(cid)).toBe(true);
  });

  it('the newer of two answers about the code stays, whichever came last', async () => {
    const t = await start();
    await t.waitFor(() => expect(t.app.communities[t.app.order[0]]?.code).toBeTruthy());
    const [cid] = t.app.order;
    const code = (turn: number, status: CodeInfo['status']): CodeInfo => ({ status, must: false, heard: true, replacing: null, turn });
    t.app.putCode(cid, code(501, 'waiting'));
    t.app.putCode(cid, code(500, 'saved'));
    expect(t.app.communities[cid].code?.status).toBe('waiting');
    t.app.putCode(cid, code(502, 'saved'));
    expect(t.app.communities[cid].code?.status).toBe('saved');
  });

  it('an invite waits for the community to hear of the saved code, then comes by itself', async () => {
    const t = await start({
      prepare: (b) => Object.assign(b.communities.get(b.order[0])!.recovery, { status: 'saved', unheard: true }),
    });
    await t.waitFor(() => expect(t.app.community?.code?.heard).toBe(false));
    t.app.show({ kind: 'invite' });
    await t.screen.findByText('Almost there.');
    expect(t.backend.calls.some((c) => c.cmd === 'create_invite')).toBe(false);
    t.backend.codeHeard();
    await t.waitFor(() => expect((t.screen.getByLabelText('Invite link') as HTMLInputElement).value).toMatch(/pooch\.chat/));
    expect(t.backend.calls.filter((c) => c.cmd === 'create_invite')).toHaveLength(1);
  });

  it('a community closed for getting back in is opened again if that fails after the dialog closed', async () => {
    const t = await start();
    await t.screen.findByRole('list', { name: 'Messages in #general' });
    t.app.show({ kind: 'add-community' });
    await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Get back in with your code' }));
    const sheet = t.backend.lostSheet();
    await t.fireEvent.input(t.screen.getByLabelText('Community address or invite link'), { target: { value: sheet.address } });
    await t.fireEvent.input(t.screen.getByLabelText('Your recovery code'), { target: { value: sheet.code } });
    await press(t, 'Continue');
    const go = await t.screen.findByRole('button', { name: 'Get back in' });
    t.backend.dropAnswer = 'before';
    t.backend.delay = 40;
    await t.fireEvent.click(go);
    await t.fireEvent.keyDown(window, { key: 'Escape' });
    await t.waitFor(() => expect(t.backend.calls.some((c) => c.cmd === 'recover_cancel')).toBe(true));
  });

  it('a new code of an owner after getting back in: no invites before it is saved', async () => {
    const t = await start({ prepare: (b) => void (b.communities.get(b.order[0])!.recovery.status = 'on_its_way') });
    await t.screen.findByRole('list', { name: 'Messages in #general' });
    await t.waitFor(() => expect(t.app.community?.code).toBeTruthy());
    t.app.show({ kind: 'invite' });
    await t.screen.findByText('Save your recovery code first.');
    expect(t.backend.calls.some((c) => c.cmd === 'create_invite')).toBe(false);
    await press(t, 'Save my code');
    await t.screen.findByText(/Your new code is still on its way/);
    // It appears by itself.
    const c = t.backend.communities.get(t.backend.order[0])!;
    c.recovery.status = 'waiting';
    t.app.handle({ kind: 'community', community: c.info.id, event: { type: 'code', code: { status: 'waiting', must: true, heard: true, replacing: null, turn: 1000 } } });
    await t.screen.findByText(c.recovery.code.split('-')[0]);
  });
});
