// @vitest-environment node
// Small, quiet text must still be readable: the ratios of --text-faint and
// --text-muted, worked out from app.css, on every background they're on.

import { readdirSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const read = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8');

type Colour = [r: number, g: number, b: number, a: number];

/** The variables in a theme's block. */
function theme(name: 'dark' | 'light'): Map<string, string> {
  const block = read('app.css').match(new RegExp(`:root\\[data-theme='${name}'\\] \\{([^}]*)\\}`))?.[1];
  if (!block) throw new Error(`no ${name} theme in app.css`);
  return new Map([...block.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
}

function parse(value: string | undefined): Colour {
  const hex = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(value ?? '');
  if (hex) return [parseInt(hex[1], 16), parseInt(hex[2], 16), parseInt(hex[3], 16), 1];
  const rgba = /^rgba\((\d+), (\d+), (\d+), ([\d.]+)\)$/.exec(value ?? '');
  if (rgba) return [Number(rgba[1]), Number(rgba[2]), Number(rgba[3]), Number(rgba[4])];
  throw new Error(`can't read the colour ${value}`);
}

const over = (top: Colour, under: Colour): Colour => {
  const mix = (i: 0 | 1 | 2) => top[i] * top[3] + under[i] * (1 - top[3]);
  return [mix(0), mix(1), mix(2), 1];
};

function luminance([r, g, b]: Colour): number {
  const [x, y, z] = [r, g, b].map((v) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4));
  return 0.2126 * x + 0.7152 * y + 0.0722 * z;
}

function ratio(a: Colour, b: Colour): number {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

/** Where each component puts faint text: a background, then any tint on
 * it. A component that starts using it has to be added here. */
const MAIN = ['--bg-main'];
const FAINT: Record<string, string[][]> = {
  'ChannelDialog.svelte': [MAIN],
  // The placeholder, and mention tokens in the suggestions.
  'Composer.svelte': [['--bg-input'], ['--bg-popover'], ['--bg-popover', '--bg-active']],
  'MessagePane.svelte': [MAIN],
  'PeopleLines.svelte': [MAIN],
  // Plain, hovered, and mentioning you.
  'MessageRow.svelte': [MAIN, ['--bg-main', '--bg-hover'], ['--bg-main', '--mention-bg']],
  'NewDmDialog.svelte': [MAIN, ['--bg-main', '--bg-hover']],
  // The keys in the tip are on --bg-elev.
  'QuickSwitcher.svelte': [['--bg-sidebar'], ['--bg-elev']],
  'Sidebar.svelte': [['--bg-sidebar'], ['--bg-sidebar', '--bg-hover']],
  'ThreadPanel.svelte': [MAIN],
  'TopBar.svelte': [MAIN],
};

/** The chosen row in the quick switcher uses --text-muted instead. */
const MUTED = [...new Set(Object.values(FAINT).flat()), ['--bg-sidebar', '--bg-active']];

describe.each(['dark', 'light'] as const)('contrast, %s theme', (name) => {
  const vars = theme(name);
  const colour = (v: string) => parse(vars.get(v));
  const on = (text: string, layers: string[]) =>
    ratio(
      colour(text),
      layers.slice(1).reduce((under, tint) => over(colour(tint), under), colour(layers[0])),
    );

  it.each(Object.entries(FAINT))('faint text in %s', (_, places) => {
    for (const layers of places) expect(on('--text-faint', layers), layers.join(' + ')).toBeGreaterThanOrEqual(4.5);
  });

  it('words a search found, on a result and on a hovered one', () => {
    for (const under of ['--bg-main', '--bg-elev']) {
      expect(on('--heading', [under, '--found-bg']), under).toBeGreaterThanOrEqual(4.5);
      expect(on('--text-muted', [under]), under).toBeGreaterThanOrEqual(4.5);
    }
    // A message someone went to has the tint of a mention, checked above.
  });

  it('an overdue date and a status, on a card or a chip (spike 12)', () => {
    expect(on('--danger', ['--bg-elev'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--text-muted', ['--bg-elev'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--text', ['--bg-elev', '--bg-active'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--on-accent', ['--accent'])).toBeGreaterThanOrEqual(4.5);
  });

  it('what stands out less when muted, and the note in its menu (spike 13)', () => {
    // The count on a muted channel, also hovered and chosen.
    for (const under of [[], ['--bg-hover'], ['--bg-active']]) {
      const layers = ['--bg-sidebar', ...under, '--bg-active'];
      expect(on('--text', layers), layers.join(' + ')).toBeGreaterThanOrEqual(4.5);
      // The crossed-out bell.
      expect(on('--text-muted', layers.slice(0, -1))).toBeGreaterThanOrEqual(4.5);
    }
    expect(on('--text-muted', ['--bg-popover'])).toBeGreaterThanOrEqual(4.5);
    // Do not disturb is on, and the words in "For you".
    expect(on('--accent-text', ['--bg-rail'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--text-muted', ['--bg-sidebar', '--bg-hover'])).toBeGreaterThanOrEqual(4.5);
  });

  it('the notice about your devices, its advice and the list (spike 16)', () => {
    for (const text of ['--heading', '--text', '--text-muted']) {
      expect(on(text, ['--bg-elev']), text).toBeGreaterThanOrEqual(4.5);
    }
    // "That was me", also hovered, "this one", and a command.
    expect(on('--text', ['--bg-elev', '--bg-hover'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--text', ['--bg-elev', '--bg-active'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--text', ['--code-bg'])).toBeGreaterThanOrEqual(4.5);
    // "That wasn't me", also hovered, and "new".
    expect(on('--on-accent', ['--accent'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--on-accent', ['--accent-hover'])).toBeGreaterThanOrEqual(4.5);
  });

  it('how a recovery code stands, a device on its way out, the code and the reminder (spike 17)', () => {
    for (const text of ['--ok', '--warn', '--heading', '--text-muted']) {
      expect(on(text, ['--bg-elev']), text).toBeGreaterThanOrEqual(4.5);
    }
    expect(on('--heading', ['--code-bg'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--text-muted', ['--code-bg'])).toBeGreaterThanOrEqual(4.5);
    expect(on('--accent-text', ['--bg-sidebar'])).toBeGreaterThanOrEqual(4.5);
  });

  it('muted text, and it stands out more than faint', () => {
    for (const layers of MUTED) {
      const muted = on('--text-muted', layers);
      expect(muted, layers.join(' + ')).toBeGreaterThanOrEqual(4.5);
      expect(muted).toBeGreaterThan(on('--text-faint', layers));
    }
  });
});

it('knows every component with faint text', () => {
  const using = readdirSync(new URL('../src/components/', import.meta.url))
    .filter((f) => f.endsWith('.svelte') && /(^|[\s;{])color:\s*var\(--text-faint\)/m.test(read(`components/${f}`)))
    .sort();
  expect(using).toEqual(Object.keys(FAINT).sort());
});

it('works ratios out as WCAG does', () => {
  expect(ratio(parse('#ffffff'), parse('#000000'))).toBeCloseTo(21, 5);
  expect(ratio(parse('#767676'), parse('#ffffff'))).toBeCloseTo(4.54, 2);
  expect(over(parse('rgba(255, 255, 255, 0.5)'), parse('#000000'))).toEqual([127.5, 127.5, 127.5, 1]);
});
