// @vitest-environment node
// The pretend backend's badges are the ones Rust makes: the same examples
// as crates/pooch-auth (badge.rs).

import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { badgeOf, blake3 } from '../src/lib/mock/badge';

const lines = readFileSync(new URL('../../../crates/pooch-auth/tests/vectors/badges.txt', import.meta.url), 'utf8')
  .split(/\r?\n/)
  .filter((l) => l && !l.startsWith('#'));

it('badges are as in the shared examples', () => {
  expect(lines.length).toBeGreaterThanOrEqual(8);
  const ours = lines.map((l) => {
    const id = l.split(' ')[0];
    const b = badgeOf(id);
    return `${id} ${b.hue} ${b.emoji}`;
  });
  expect(ours).toEqual(lines);
});

it('BLAKE3 of nothing is what it should be', () => {
  const hex = [...blake3(new Uint8Array())].map((b) => b.toString(16).padStart(2, '0')).join('');
  expect(hex).toBe('af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262');
});
