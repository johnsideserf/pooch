// "About Pooch", at the end of Settings.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, openSeeded, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));
const MEANING = 'The name also stands for Private Owner-Operated Community Hub.';

for (const theme of ['dark', 'light'] as const) {
  test(`About Pooch says what it is, and only there, ${theme}`, async ({ page }) => {
    // The licence is the one in the LICENSE file.
    const licence = readFileSync(new URL('../../../LICENSE', import.meta.url), 'utf8');
    expect(licence).toMatch(/^\s*GNU AFFERO GENERAL PUBLIC LICENSE\s+Version 3,/);

    await page.goto(`/?fresh&theme=${theme}`);
    await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
    await expect(page.getByText(MEANING)).toHaveCount(0);

    await openSeeded(page, `/?theme=${theme}`);
    await expect(page.getByText(MEANING)).toHaveCount(0);
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    const about = page.getByRole('region', { name: 'About Pooch' });
    await expect(about.getByText('Pooch 0.1.0', { exact: true })).toBeVisible();
    await expect(about.getByText(MEANING)).toBeVisible();
    const terms = 'LICENSE-ADDITIONAL-TERMS.md';
    expect(existsSync(new URL(`../../../${terms}`, import.meta.url))).toBe(true);
    await expect(
      about.getByText(`Licence: GNU Affero General Public License, version 3 only, with additional terms (${terms})`, { exact: true }),
    ).toBeVisible();
    await expect(about.getByText('Copyright (C) 2026 John Sideserf and contributors', { exact: true })).toBeVisible();
    await expect(about.getByText('github.com/johnsideserf/pooch')).toBeVisible();
    await expect(about.getByText('Pooch comes without any warranty.')).toBeVisible();
    await expect(about.locator('a, button')).toHaveText(['Licences']);
    await expect(about).not.toContainText('POOCH');
    await about.scrollIntoViewIfNeeded();
    await page.screenshot({ path: `${DIR}about-pooch-${theme}.png` });
  });
}
