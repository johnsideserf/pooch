// @vitest-environment node
// Names compare here as they do in Rust (crates/pooch-auth/src/looks.rs):
// the same table and the same examples.

import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { alike, looks, misleading, TABLE } from '../src/lib/lookalikes';

const lines = (path: string) =>
  readFileSync(new URL(`../../../crates/pooch-auth/${path}`, import.meta.url), 'utf8')
    .split(/\r?\n/)
    .filter((l) => l && !l.startsWith('#'));

it('the table is the one Rust has', () => {
  expect(TABLE.trim().split('\n')).toEqual(lines('src/lookalikes.txt'));
});

it('names compare as the shared examples say', () => {
  const honest: string[] = [];
  let n = 0;
  for (const line of lines('tests/vectors/looks.txt')) {
    const [kind, name, ...rest] = line.split('\t');
    if (kind === 'looks') expect(looks(name), line).toEqual(rest);
    else if (kind === 'alike') expect(alike(name, rest[0]), line).toBe(true);
    else if (kind === 'differ') expect(alike(name, rest[0]), line).toBe(false);
    else if (kind === 'misleading') expect(misleading(name), line).toBe(true);
    else if (kind === 'plain') {
      expect(misleading(name), line).toBe(false);
      for (const other of honest) expect(alike(name, other), `${name} / ${other}`).toBe(false);
      honest.push(name);
    } else {
      // Rust alone says this one, once.
      expect(kind, line).toBe('mixed');
    }
    n++;
  }
  expect(n).toBeGreaterThan(90);
});
