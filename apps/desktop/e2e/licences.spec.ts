// The "Licences" page, from "About Pooch" at the end of Settings.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { BUILT, expect, openSeeded, test } from './fixtures';
import { readNotices } from '../src/lib/licences.ts';
import type { Page } from '@playwright/test';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));
const read = (name: string) => readFileSync(new URL(`../../../${name}`, import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const notices = readNotices(read('THIRD-PARTY-NOTICES.txt'));

async function open(page: Page) {
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('region', { name: 'About Pooch' }).getByRole('button', { name: 'Licences' }).click();
  const dialog = page.getByRole('dialog', { name: 'Licences' });
  await expect(dialog.getByText(`${notices.parts.length} parts`, { exact: true })).toBeVisible();
  return dialog;
}

for (const theme of ['dark', 'light'] as const) {
  test(`Pooch's own licence comes first, then everybody else's, ${theme}`, async ({ page }) => {
    await openSeeded(page, `/?theme=${theme}`);
    const dialog = await open(page);

    const headings = await dialog.getByRole('heading').allTextContents();
    expect(headings).toEqual(['Licences', 'Pooch', 'Work by others']);
    const own = dialog.getByRole('region', { name: 'Pooch', exact: true });
    await expect(own.getByText('Copyright (C) 2026 John Sideserf and contributors')).toBeVisible();
    await expect(own.getByText(/without any warranty/)).toBeVisible();
    await expect(own.getByText('https://github.com/johnsideserf/pooch', { exact: true })).toBeVisible();
    await page.waitForTimeout(200);
    await page.screenshot({ path: `${DIR}licences-${theme}.png` });

    await own.getByText('GNU Affero General Public License, version 3', { exact: true }).click();
    await expect(own.locator('pre:visible')).toHaveCount(1);
    expect(await own.locator('pre:visible').textContent()).toBe(read('LICENSE').trimEnd());
    await own.getByText('GNU Affero General Public License, version 3', { exact: true }).click();
    await own.getByText('Additional terms', { exact: true }).click();
    await expect(own.getByText('1. Additional permission: app stores')).toBeVisible();

    // One part, found by its name, with its copyright lines and texts.
    await dialog.getByLabel('Find a part').fill('blake3');
    await expect(dialog.getByText('1 part', { exact: true })).toBeVisible();
    const part = notices.parts.find((p) => p.name === 'blake3')!;
    await dialog.getByText(`blake3 ${part.version}`).click();
    const shown = dialog.getByRole('listitem').filter({ hasText: 'blake3' });
    for (const line of part.copyright) await expect(shown.getByText(line, { exact: true })).toBeVisible();
    await expect(shown.getByText(part.source)).toBeVisible();
    await expect(shown.locator('details details')).toHaveCount(part.texts.length);
    await shown.locator('details details summary').first().click();
    await expect(shown.locator('pre:visible')).toHaveCount(1);
    await shown.scrollIntoViewIfNeeded();
    await page.screenshot({ path: `${DIR}licences-part-${theme}.png` });

    await dialog.getByLabel('Find a part').fill('no such thing');
    await expect(dialog.getByText('No part has that name or licence.')).toBeVisible();
  });
}

for (const [size, width, height] of [
  ['small', 760, 500], // the smallest window
  ['narrow', 400, 700],
] as const) {
  test(`long texts wrap instead of running out of a ${size} window`, async ({ page }) => {
    await openSeeded(page, '/?theme=light');
    const dialog = await open(page);
    await page.setViewportSize({ width, height });
    await dialog.getByText('GNU Affero General Public License, version 3', { exact: true }).click();
    await dialog.getByLabel('Find a part').fill('ring');
    await dialog.getByText(/^ring \d/).click();
    for (const s of await dialog.locator('details details summary').all()) await s.click();
    const wide = await dialog.evaluate((d) => {
      const body = d.querySelector('.body')!;
      const right = body.getBoundingClientRect().right;
      return {
        sideways: body.scrollWidth - body.clientWidth,
        out: [...body.querySelectorAll('*')].filter((e) => e.getBoundingClientRect().right > right + 1).map((e) => e.textContent?.slice(0, 40)),
        hidden: [...body.querySelectorAll('pre')].filter((e) => e.scrollWidth > e.clientWidth).length,
      };
    });
    expect(wide).toEqual({ sideways: 0, out: [], hidden: 0 });
    await dialog.getByText(/^ring \d/).scrollIntoViewIfNeeded();
    await page.screenshot({ path: `${DIR}licences-${size}.png` });
  });
}

test('the keyboard is enough, and Esc goes back to Settings', async ({ page }) => {
  await openSeeded(page, '/');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const button = page.getByRole('region', { name: 'About Pooch' }).getByRole('button', { name: 'Licences' });
  await button.focus();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Licences' });
  await expect(dialog.getByText(`${notices.parts.length} parts`, { exact: true })).toBeVisible();
  const focused = () => page.evaluate(() => document.activeElement?.textContent?.trim() ?? '');
  const tabTo = async (what: RegExp) => {
    for (let i = 0; i < 12; i++) {
      if (what.test(await focused())) return;
      await page.keyboard.press('Tab');
    }
    throw new Error(`Tab never got to ${what}, but to ${await focused()}`);
  };
  await tabTo(/^GNU Affero/);
  await page.keyboard.press('Enter');
  await expect(dialog.getByText('GNU AFFERO GENERAL PUBLIC LICENSE').first()).toBeVisible();
  await tabTo(new RegExp(`^${notices.parts[0].name} `));
  await page.keyboard.press('Space');
  await expect(dialog.getByText(notices.parts[0].source)).toBeVisible();
  // Around the end and back: Tab stays in the page.
  await dialog.getByRole('button', { name: 'Close' }).focus();
  await page.keyboard.press('Shift+Tab');
  expect(await focused()).toMatch(new RegExp(`^${notices.parts.at(-1)!.name} `));
  await page.keyboard.press('Tab');
  await expect(dialog.getByRole('button', { name: 'Close' })).toBeFocused();

  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('dialog', { name: 'Settings' })).toBeVisible();
  await expect(button).toBeFocused();
});

test('the built app loads the texts only when the page is opened, and from itself', async ({ page }) => {
  const asked: string[] = [];
  page.on('request', (r) => asked.push(r.url()));
  await page.goto(BUILT);
  await expect(page.getByRole('button', { name: 'Settings', exact: true })).toBeVisible();
  const texts = () => asked.filter((u) => /NOTICES|licen[cs]e/i.test(u));
  expect(texts()).toEqual([]);
  await open(page);
  expect(texts().length).toBeGreaterThan(0);
  expect(asked.filter((u) => !u.startsWith(BUILT))).toEqual([]);
});
