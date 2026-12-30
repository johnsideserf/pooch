// Recovery codes for the pretend backend (spike 17): made up, the same ones
// every run, and with a sum of their own that finds typing mistakes, as the
// real ones have. A real code never comes near this file.

import { cleanCode, NEVER } from '../recovery';
import type { CodeInfo, CodeSheet, MyChange, UiError, Undo } from '../types';

const ALPHABET = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
const PARTS = 8;

/** What a community's pretend server and this device know about your code. */
export interface MockCode {
  code: string;
  /** Codes that were used or replaced. */
  used: string[];
  status: CodeInfo['status'];
  replacing: CodeInfo['replacing'];
  /** You saved it as the owner, and the community does not know yet. */
  unheard: boolean;
  /** What the window was last told, and the number of that. */
  said: string;
  turn: number;
  /** The one the community hasn't taken yet. */
  next: string | null;
  address: string;
}

/** Four characters that depend on all the others and their order. */
function sum(chars: string): string {
  let h = 7;
  for (const c of chars) h = (h * 33 + ALPHABET.indexOf(c) + 1) % 1_048_576;
  return [15, 10, 5, 0].map((s) => ALPHABET[(h >> s) & 31]).join('');
}

const dashed = (s: string) => (s.match(/.{4}/g) ?? []).join('-');

/** The `n`th pretend code. */
export function makeCode(n: number): string {
  let x = 0x9e3779b9 ^ Math.imul(n + 1, 0x85ebca6b);
  let out = '';
  while (out.length < (PARTS - 1) * 4) {
    x ^= x << 13;
    x ^= x >>> 17;
    x ^= x << 5;
    out += ALPHABET[(x >>> 7) & 31];
  }
  return dashed(out + sum(out));
}

/** The code somebody typed, or what is wrong with it. */
export function parseCode(typed: unknown): string {
  const c = cleanCode(String(typed ?? ''));
  if (c.length === PARTS * 4 && sum(c.slice(0, -4)) === c.slice(-4)) return dashed(c);
  const e: UiError = { code: 'recovery.typo', message: "There's a typing mistake somewhere in that recovery code.", action: '' };
  throw e;
}

/** Where the `n`th pretend community is. */
export function makeAddress(n: number): string {
  const key = `${(n + 10).toString(16).padStart(2, '0')}c4e19b`.repeat(8);
  return `pooch-at:${key},http://192.0.2.${n + 7}:3340,192.0.2.${n + 7}:4433`;
}

export function newCode(n: number): MockCode {
  return { code: makeCode(n), used: [], status: 'waiting', replacing: null, unheard: false, said: '', turn: 0, next: null, address: makeAddress(n) };
}

/** The same two parts are always asked back. */
export function sheetOf(c: MockCode): CodeSheet {
  return { code: c.code, address: c.address, ask: [2, 5] };
}

/** Something your devices changed, and what undoing it is called. */
export interface MockChange extends MyChange {
  back: string;
}

let made = 0;

export function change(what: string, by: string, when: number, undo: Undo | string, back = ''): MockChange {
  // In the Rust side's own words, commands and all: the window has to deal
  // with those.
  const u: Undo = typeof undo === 'string' ? { state: 'never', instead: `${undo} (\`pooch channel\`).` } : undo;
  return { change: { id: (++made).toString(16).padStart(64, '0'), when, by, what }, undo: u, back };
}

const CAN: Undo = { state: 'can' };
const HOUR = 3_600_000;

/** What a thief did with a phone, and what you did before. */
export function thiefChanges(now: number): MockChange[] {
  const phone = 'device-9be27a';
  const laptop = 'device-41c09b';
  return [
    change('removed Theo', phone, now - 20 * HOUR, NEVER[1][0]),
    change('banned Ana', phone, now - 20.2 * HOUR, CAN, 'lifted the ban of Ana'),
    change('made Kit an admin', phone, now - 20.5 * HOUR, { state: 'not_you', why: 'Only the owner can change the role of an admin.' }),
    change('renamed #plans to #free-stuff', phone, now - 21 * HOUR, CAN, 'renamed #free-stuff to #plans'),
    change('made the channel #crypto-tips', phone, now - 21.1 * HOUR, NEVER[0][0]),
    change('changed the topic of #general', phone, now - 21.3 * HOUR, { state: 'changed' }),
    change('added device-9be27a', laptop, now - 40 * 24 * HOUR, NEVER[3][0]),
    change('set your name to Jo', laptop, now - 41 * 24 * HOUR, { state: 'changed' }),
  ];
}
