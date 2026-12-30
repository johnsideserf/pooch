import { expect, it } from 'vitest';
import { isMac, SHORTCUTS } from '../src/lib/shortcuts';

const all = (mac: boolean) => SHORTCUTS(mac).flatMap((g) => g.rows);

it('names the keys as they are called on each system', () => {
  expect(isMac('MacIntel')).toBe(true);
  expect(isMac('Win32')).toBe(false);
  expect(isMac('Linux x86_64')).toBe(false);
  const search = (mac: boolean) => all(mac).find((r) => r.what === 'Search messages')?.keys;
  expect(search(true)).toEqual([['⌘', 'F']]);
  expect(search(false)).toEqual([['Ctrl', 'F']]);
  expect(all(true).flatMap((r) => r.keys.flat())).not.toContain('Ctrl');
});

it('keeps explanations out of the keys', () => {
  for (const r of [...all(true), ...all(false)]) for (const k of r.keys.flat()) expect(k.length).toBeLessThanOrEqual(6);
});
