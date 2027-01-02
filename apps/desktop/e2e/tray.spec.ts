// X and the tray, with the pretend backend's `?tray`.
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';
import { expect, openSeeded, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));
const pressX = (page: Page) => page.evaluate(() => window.__poochMock!.closing());
const state = (page: Page) =>
  page.evaluate(() => {
    const m = window.__poochMock!;
    return { closed: m.closed, hidden: m.hidden, choice: m.prefs.onClose };
  });
const question = (page: Page) => page.getByRole('dialog', { name: 'Keep Pooch running in the background?' });

async function addFile(page: Page) {
  await page
    .locator('input[type=file]')
    .first()
    .setInputFiles({ name: 'plan.txt', mimeType: 'text/plain', buffer: Buffer.from('the plan') });
  await expect(page.getByText('plan.txt', { exact: true })).toBeVisible();
}

for (const size of [
  { width: 1240, height: 800 },
  { width: 800, height: 600 },
]) {
  test.describe(`${size.width}x${size.height}`, () => {
    test.use({ viewport: size });

    test('the first X asks, warns a host, and the answer is kept', async ({ page }) => {
      await openSeeded(page, '/?tray');
      await pressX(page);
      const q = question(page);
      await expect(q.getByText('You host Pack on this computer.')).toBeVisible();
      await expect(q.getByRole('button', { name: 'Keep running' })).toBeFocused();
      await expect(q.getByRole('button', { name: 'Close Pooch' })).toBeInViewport({ ratio: 1 });
      // Esc: neither.
      await page.keyboard.press('Escape');
      await expect(q).toHaveCount(0);
      expect(await state(page)).toEqual({ closed: false, hidden: false, choice: undefined });

      await pressX(page);
      await expect(q.getByRole('button', { name: 'Keep running' })).toBeFocused();
      await page.keyboard.press('Enter');
      await expect.poll(() => state(page)).toEqual({ closed: false, hidden: true, choice: 'keep' });
      // Never asked again.
      await page.evaluate(() => void (window.__poochMock!.hidden = false));
      await pressX(page);
      await expect.poll(() => state(page)).toEqual({ closed: false, hidden: true, choice: 'keep' });
      await expect(q).toHaveCount(0);
    });

    test('Settings changes it', async ({ page }) => {
      await openSeeded(page, '/?tray');
      await page.getByRole('button', { name: 'Settings', exact: true }).press('Enter');
      const group = page.getByRole('radiogroup', { name: 'When you close the window' });
      await group.getByRole('radio', { name: 'Close Pooch' }).press('Space');
      await expect.poll(async () => (await state(page)).choice).toBe('close');
      await page.keyboard.press('Escape');
      await pressX(page);
      expect((await state(page)).closed).toBe(true);
    });
  });
}

test('someone who hosts nothing gets no warning', async ({ page }) => {
  await openSeeded(page, '/?tray');
  await page.evaluate(() => window.__poochMock!.handle('stop_hosting', { community: window.__poochMock!.order[0] }));
  await expect(page.getByText('Not hosting right now')).toBeVisible();
  await pressX(page);
  await expect(question(page)).toBeVisible();
  await expect(question(page).getByText(/You host/)).toHaveCount(0);
});

test('files that were not sent are asked about when Pooch really closes', async ({ page }) => {
  await openSeeded(page, '/?tray');
  await addFile(page);
  await pressX(page);
  await question(page).getByRole('button', { name: 'Close Pooch' }).click();
  const files = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(files.getByText(/added a file/)).toBeVisible();
  expect((await state(page)).closed).toBe(false);
  await files.getByRole('button', { name: 'Stay' }).click();
  // Hiding loses nothing, so it asks nothing; Quit in the tray does.
  await page.evaluate(() => void (window.__poochMock!.prefs.onClose = 'keep'));
  await pressX(page);
  await expect(files).toHaveCount(0);
  expect((await state(page)).hidden).toBe(true);
  await page.evaluate(() => window.__poochMock!.quit());
  await expect(files).toBeVisible();
  expect(await state(page)).toMatchObject({ closed: false, hidden: false });
});

test('without an icon in the tray, closing asks only while this computer hosts', async ({ page }) => {
  await openSeeded(page);
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await expect(page.getByRole('radiogroup', { name: 'Theme' })).toBeVisible();
  await expect(page.getByRole('radiogroup', { name: 'When you close the window' })).toHaveCount(0);
  await page.keyboard.press('Escape');

  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(q.getByText('You host Pack on this computer.')).toBeVisible();
  // Nothing that isn't there is offered.
  await expect(q.getByText(/clock|minimi|background|Settings/i)).toHaveCount(0);
  await expect(q.getByRole('button', { name: 'Keep it open' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(q).toHaveCount(0);
  expect(await state(page)).toEqual({ closed: false, hidden: false, choice: undefined });
  // Each time: this isn't a setting.
  await pressX(page);
  await q.getByRole('button', { name: 'Close Pooch' }).click();
  await expect.poll(() => state(page)).toEqual({ closed: true, hidden: false, choice: undefined });
});

// Logging out closes every window in the same way, and KDE gives each ten
// seconds before it holds the logout up. So nobody answering is an answer.
test('without an answer a host closes after eight seconds, so that logging out goes on', async ({ page }) => {
  await page.clock.install();
  await openSeeded(page);
  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(q.getByText(/closes by itself after 8 seconds/)).toBeVisible();
  // Kept open: the time is over for good.
  await q.getByRole('button', { name: 'Keep it open' }).click();
  await page.clock.runFor(20_000);
  expect((await state(page)).closed).toBe(false);
  // Somebody moving about in it with the keyboard is there.
  await pressX(page);
  await expect(q).toBeVisible();
  await page.keyboard.press('Shift+Tab');
  await page.clock.runFor(20_000);
  await expect(q).toBeVisible();
  expect((await state(page)).closed).toBe(false);
  await q.getByRole('button', { name: 'Keep it open' }).click();
  // Nobody there.
  await pressX(page);
  await expect(q).toBeVisible();
  await page.clock.runFor(7_000);
  expect((await state(page)).closed).toBe(false);
  await page.clock.runFor(1_500);
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

// A key shows that somebody is there, and not that they stay: whoever
// pressed one and went away must not hold up a logout for good.
test('a key gives a host more time, not all the time', async ({ page }) => {
  await page.clock.install();
  await openSeeded(page);
  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(q).toBeVisible();
  await page.keyboard.press('Tab');
  await page.clock.runFor(50_000);
  expect((await state(page)).closed).toBe(false);
  await page.clock.runFor(11_000);
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

test('logging out while the question is on screen counts its eight seconds anew', async ({ page }) => {
  await page.clock.install();
  await openSeeded(page);
  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(q).toBeVisible();
  await page.keyboard.press('Tab');
  await page.clock.runFor(5_000);
  await pressX(page);
  await page.clock.runFor(7_000);
  expect((await state(page)).closed).toBe(false);
  await page.clock.runFor(1_500);
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

// Its own profile is open in another program, so the window doesn't show
// the community that it hosts.
test('a host is asked about a community that the window does not show', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(async () => {
    const m = window.__poochMock!;
    await m.handle('stop_hosting', { community: m.order[0] });
    m.alsoHosts = ['Book club at home'];
  });
  await expect(page.getByText('Not hosting right now')).toBeVisible();
  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(q.getByText('You host Book club at home on this computer.')).toBeVisible();
  expect((await state(page)).closed).toBe(false);
});

test('nobody answers a host with a file that was not sent: no second question holds it up', async ({ page }) => {
  await page.clock.install();
  await openSeeded(page);
  await page.locator('input[type=file]').setInputFiles({ name: 'plan.pdf', mimeType: '', buffer: Buffer.from('%PDF-1.7 x') });
  await expect.poll(() => page.evaluate(() => window.__poochMock!.unsent)).toBe(true);
  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(q.getByText(/Files you haven't sent are lost then/)).toBeVisible();
  // Somebody who is there is still asked about the file.
  await q.getByRole('button', { name: 'Close Pooch' }).click();
  await expect(q.getByRole('button', { name: 'Stay' })).toBeFocused();
  await page.keyboard.press('Enter');
  expect((await state(page)).closed).toBe(false);
  await pressX(page);
  await expect(q.getByRole('button', { name: 'Keep it open' })).toBeVisible();
  await page.clock.runFor(8_500);
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

test('without an icon in the tray, and hosting nothing, X just closes', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => window.__poochMock!.handle('stop_hosting', { community: window.__poochMock!.order[0] }));
  await expect(page.getByText('Not hosting right now')).toBeVisible();
  await pressX(page);
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

test('a host with files that were not sent is asked about both', async ({ page }) => {
  await openSeeded(page);
  await addFile(page);
  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await q.getByRole('button', { name: 'Close Pooch' }).click();
  await expect(q.getByText(/added a file/)).toBeVisible();
  expect((await state(page)).closed).toBe(false);
  await q.getByRole('button', { name: 'Close anyway' }).click();
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

test('before there is a community, X just closes', async ({ page }) => {
  await page.goto('/?fresh&tray');
  await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
  await pressX(page);
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

test('the only community is hosted but not shown: closing still asks', async ({ page }) => {
  await page.goto('/?fresh');
  await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
  await page.evaluate(() => void (window.__poochMock!.alsoHosts = ['Book club at home']));
  await pressX(page);
  const q = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(q.getByText('You host Book club at home on this computer.')).toBeVisible();
  expect((await state(page)).closed).toBe(false);
  await q.getByRole('button', { name: 'Close Pooch' }).click();
  await expect.poll(async () => (await state(page)).closed).toBe(true);
});

for (const theme of ['dark', 'light'] as const) {
  test(`screens, ${theme}`, async ({ page }) => {
    await page.clock.setSystemTime(new Date(2026, 11, 21, 20, 12));
    await openSeeded(page, `/?tray&theme=${theme}`);
    await pressX(page);
    await expect(question(page)).toBeVisible();
    await page.screenshot({ path: `${DIR}on-close-${theme}.png` });
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    const group = page.getByRole('radiogroup', { name: 'When you close the window' });
    await group.scrollIntoViewIfNeeded();
    await page.screenshot({ path: `${DIR}on-close-settings-${theme}.png` });
  });

  test(`screens without a tray, ${theme}`, async ({ page }) => {
    await page.clock.setSystemTime(new Date(2026, 11, 21, 20, 12));
    await openSeeded(page, `/?theme=${theme}`);
    await pressX(page);
    await expect(page.getByRole('dialog', { name: 'Close Pooch?' })).toBeVisible();
    await page.screenshot({ path: `${DIR}on-close-hosting-${theme}.png` });
  });
}
