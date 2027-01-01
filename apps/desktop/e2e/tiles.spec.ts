// Small windows: a tiling window manager gives Pooch the place there is, and
// what doesn't fit would be cut off.
import { readFileSync } from 'node:fs';
import { expect, openSeeded, test } from './fixtures';
import type { Locator, Page } from '@playwright/test';

const conf = JSON.parse(readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8'));
const { minWidth, minHeight } = conf.app.windows[0];

const box = async (l: Locator) => (await l.boundingBox())!;

/** `l` is whole in the window. */
async function inside(page: Page, l: Locator) {
  const { width, height } = page.viewportSize()!;
  const b = await box(l);
  expect(b.x).toBeGreaterThanOrEqual(0);
  expect(b.y).toBeGreaterThanOrEqual(0);
  expect(b.x + b.width).toBeLessThanOrEqual(width);
  expect(b.y + b.height).toBeLessThanOrEqual(height);
}

test('the window can get as small as a tile', () => {
  // Half of a laptop's screen, and a third of its height.
  expect(minWidth).toBeLessThanOrEqual(480);
  expect(minHeight).toBeLessThanOrEqual(320);
});

for (const [name, width, height] of [
  ['half', 632, 850],
  ['narrow', 480, 850],
  ['short', 1270, 320],
  ['smallest', 480, 320],
] as const) {
  test(`everything fits into a ${name} tile`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await openSeeded(page);

    // The page itself never scrolls sideways or down.
    expect(await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.scrollHeight])).toEqual([width, height]);

    const message = page.getByRole('textbox', { name: /^Message/ });
    await inside(page, message);
    expect((await box(message)).width).toBeGreaterThan(120);

    // The channel's name can be read, and nothing lies over the buttons.
    const bar = page.locator('header.topbar');
    const title = bar.getByRole('heading', { level: 1 });
    await inside(page, title);
    expect(await title.evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
    const t = await box(title);
    for (const b of await bar.getByRole('button').filter({ visible: true }).all()) {
      await inside(page, b);
      const r = await box(b);
      const over = r.x < t.x + t.width && r.x + r.width > t.x && r.y < t.y + t.height && r.y + r.height > t.y;
      expect(over, await b.textContent() ?? '').toBe(false);
    }

    // No message's text runs out of its column.
    const feed = await page.locator('.chat').first().boundingBox();
    const out = await page.locator('.chat').first().evaluate((chat, right) =>
      [...chat.querySelectorAll('p, button, span')].filter((e) => {
        const r = e.getBoundingClientRect();
        return r.width > 1 && r.right > right + 1 && !e.closest('.sr-only, pre, table');
      }).map((e) => e.textContent), feed!.x + feed!.width);
    expect(out).toEqual([]);
    await page.screenshot({ path: test.info().outputPath(`tile-${name}.png`) });

    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Settings' });
    await inside(page, dialog);
    await inside(page, dialog.getByRole('button', { name: 'Close' }).first());
    await page.screenshot({ path: test.info().outputPath(`tile-settings-${name}.png`) });
  });
}
