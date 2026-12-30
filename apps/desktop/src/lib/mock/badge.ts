// The badge as pooch-auth's badge.rs works it out, for the pretend backend
// (the real window gets it from Rust). Tested against the same examples:
// crates/pooch-auth/tests/vectors/badges.txt.

import type { Badge } from '../types';

const DOMAIN = 'pooch-badge-v2:';

const EMOJI = [
  '🦊', '🐢', '🦉', '🐙', '🦋', '🐝', '🐳', '🦔', '🐸', '🦀', '🐌', '🦒', '🐧', '🦜', '🦓', '🐘',
  '🦁', '🐼', '🐔', '🐫', '🐴', '🦇', '🐍', '🐞', '🌵', '🍄', '🌻', '🍀', '🍋', '🍇', '🥕', '🍉',
  '🍓', '🍍', '🥑', '🍌', '🍒', '🍕', '🧀', '🍩', '🌙', '⭐', '🔥', '💧', '🌈', '⚡', '🎈', '⚓',
  '🧭', '🎁', '🎸', '🥁', '🚲', '🚀', '⛵', '🎲', '⏰', '💡', '🎩', '🔨', '🎯', '🏀', '⛄', '🧩',
];

const IV = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
const ORDER = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
/** First and last block of the first chunk, and the root. */
const FLAGS = 1 | 2 | 8;

/** BLAKE3 of at most 64 bytes (one block): the first 32 bytes. */
export function blake3(input: Uint8Array): Uint8Array {
  if (input.length > 64) throw new Error('one block only');
  const block = new Uint8Array(64);
  block.set(input);
  const view = new DataView(block.buffer);
  let m = Array.from({ length: 16 }, (_, i) => view.getUint32(4 * i, true));
  const v = Uint32Array.from([...IV, ...IV.slice(0, 4), 0, 0, input.length, FLAGS]);
  const turn = (x: number, n: number) => (x >>> n) | (x << (32 - n));
  const mix = (a: number, b: number, c: number, d: number, x: number, y: number) => {
    v[a] = v[a] + v[b] + x;
    v[d] = turn(v[d] ^ v[a], 16);
    v[c] = v[c] + v[d];
    v[b] = turn(v[b] ^ v[c], 12);
    v[a] = v[a] + v[b] + y;
    v[d] = turn(v[d] ^ v[a], 8);
    v[c] = v[c] + v[d];
    v[b] = turn(v[b] ^ v[c], 7);
  };
  for (let round = 0; round < 7; round++) {
    mix(0, 4, 8, 12, m[0], m[1]);
    mix(1, 5, 9, 13, m[2], m[3]);
    mix(2, 6, 10, 14, m[4], m[5]);
    mix(3, 7, 11, 15, m[6], m[7]);
    mix(0, 5, 10, 15, m[8], m[9]);
    mix(1, 6, 11, 12, m[10], m[11]);
    mix(2, 7, 8, 13, m[12], m[13]);
    mix(3, 4, 9, 14, m[14], m[15]);
    m = ORDER.map((i) => m[i]);
  }
  const out = new DataView(new ArrayBuffer(32));
  for (let i = 0; i < 8; i++) out.setUint32(4 * i, v[i] ^ v[i + 8], true);
  return new Uint8Array(out.buffer);
}

/** The badge for an identity ID (64 hex digits). */
export function badgeOf(id: string): Badge {
  const bytes = (id.match(/../g) ?? []).map((h) => parseInt(h, 16));
  const h = blake3(Uint8Array.from([...new TextEncoder().encode(DOMAIN), ...bytes]));
  const n = new DataView(h.buffer).getUint32(2, true);
  return { hue: n % 10, emoji: EMOJI[h[0] % 64] + EMOJI[h[1] % 64] };
}
