// Your devices changed (spike 16), in a real browser: the notice, both
// answers, by keyboard alone, in both window sizes, and the list.
import type { Page } from '@playwright/test';
import { expect, openSeeded, test } from './fixtures';

const mock = (page: Page, what: (m: NonNullable<Window['__poochMock']>) => void) =>
  page.evaluate(`(${what.toString()})(window.__poochMock)`);
const notice = (page: Page) => page.getByRole('region', { name: 'Your devices changed' });
const advice = (page: Page) => page.getByRole('dialog', { name: "If that wasn't you" });
/** Commands that change something beyond this device. */
const sent = (page: Page) =>
  page.evaluate(() => window.__poochMock!.calls.filter((c) => /^(post|react|edit|delete|set_(?!prefs|title|unsent|idle))/.test(c.cmd)).length);

for (const size of [
  { width: 1240, height: 800 },
  { width: 800, height: 600 },
]) {
  test(`the notice stays until answered, by keyboard, at ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size);
    await openSeeded(page);
    const box = page.getByLabel('Message #general');
    await box.focus();
    await mock(page, (m) => void m.devicesAdded());
    await expect(notice(page)).toContainText(
      /A new device was added to your account in Pack: device-3fa2c1, by device-9be27a \(“laptop”\), on /,
    );
    // It doesn't take the keyboard from what you were writing.
    await expect(box).toBeFocused();
    // All of it is on screen, and there is still room to write.
    for (const at of [notice(page), box]) {
      const r = (await at.boundingBox())!;
      expect(r.x).toBeGreaterThanOrEqual(0);
      expect(r.x + r.width).toBeLessThanOrEqual(size.width);
      expect(r.y + r.height).toBeLessThanOrEqual(size.height);
    }

    // It stays while you go elsewhere, and after a reload.
    await page.getByRole('button', { name: /^Book club/ }).click();
    await expect(notice(page)).toContainText('in Pack');
    await page.getByRole('button', { name: /^Pack/ }).first().click();

    // "That wasn't me": closing it answers nothing.
    const wasnt = notice(page).getByRole('button', { name: "That wasn't me" });
    await wasnt.focus();
    await page.keyboard.press('Enter');
    await expect(advice(page)).toBeVisible();
    // It starts at the top, also when it doesn't all fit.
    await expect(advice(page).getByRole('button', { name: 'Close' })).toBeFocused();
    await expect(advice(page).getByText('Somebody may be using your account in Pack.')).toBeInViewport();
    await page.keyboard.press('Escape');
    await expect(advice(page)).toHaveCount(0);
    await expect(wasnt).toBeFocused();

    // "That was me".
    await page.keyboard.press('Shift+Tab');
    await expect(notice(page).getByRole('button', { name: 'That was me' })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(notice(page)).toHaveCount(0);
    await expect(page.getByLabel('Message #general')).toBeFocused();
    expect(await sent(page)).toBe(0);
  });

  test(`what to do when it wasn't you, at ${size.width}x${size.height}`, async ({ page, context, browserName }) => {
    if (browserName === 'chromium') await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await page.setViewportSize(size);
    await openSeeded(page);
    await mock(page, (m) => void m.devicesAdded());
    await notice(page).getByRole('button', { name: "That wasn't me" }).click();
    const d = advice(page);
    const id = await page.evaluate(() => window.__poochMock!.order[0].slice(0, 12));
    const commands = d.locator('.line code');
    await expect(commands).toHaveText([
      `pooch device remove device-3fa2c1 --community ${id}`,
      `pooch device remove device-9be27a --community ${id}`,
      `pooch device list --community ${id}`,
    ]);
    // Honest about what it can't do.
    for (const words of [/may already have read things/, /can remove your others too/, /Pooch can't stop that yet/, /Close Pooch/]) {
      await expect(d.getByText(words)).toBeVisible();
    }
    await expect(d).not.toContainText('This device was removed');
    const copy = d.getByRole('button', { name: 'Copy the command: remove device-3fa2c1' });
    await copy.click();
    await expect(copy).toHaveText('Copied');
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(`pooch device remove device-3fa2c1 --community ${id}`);
    // Nothing in the app removes a device.
    await expect(d.getByRole('button', { name: /^Remove/ })).toHaveCount(0);
    await d.getByRole('button', { name: "I've dealt with it" }).click();
    await expect(d).toHaveCount(0);
    await expect(notice(page)).toHaveCount(0);
  });
}

test('200 devices are one notice', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 });
  await openSeeded(page);
  await mock(page, (m) => void m.devicesAdded({ count: 200 }));
  await expect(notice(page)).toHaveCount(1);
  await expect(notice(page)).toContainText('Your devices in Pack changed: 200 added.');
  await expect(notice(page).getByRole('listitem')).toHaveCount(4);
  await expect(notice(page)).toContainText('and 197 more');
  const r = (await notice(page).boundingBox())!;
  expect(r.height).toBeLessThanOrEqual(240);
  await notice(page).getByRole('button', { name: "That wasn't me" }).click();
  await expect(advice(page)).toContainText('There are more.');
  await advice(page).getByRole('button', { name: "I've dealt with it" }).click();
  await expect(notice(page)).toHaveCount(0);
});

test('two communities, one after the other', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => {
    m.devicesAdded({ community: m.order[1] });
    m.devicesAdded();
  });
  await expect(notice(page)).toContainText('in Pack');
  await notice(page).getByRole('button', { name: 'That was me' }).click();
  await expect(notice(page)).toContainText('in Book club');
  await expect(notice(page).getByRole('button', { name: 'That was me' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(notice(page)).toHaveCount(0);
});

test('added and gone again, a clock that is far off, and told again', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => {
    const [id] = m.devicesAdded();
    m.deviceGone(id);
  });
  await expect(notice(page)).toContainText(/added to your account in Pack and is gone again: device-3fa2c1/);
  await notice(page).getByRole('button', { name: "That wasn't me" }).click();
  // It is out already; what is left is the device that did it.
  await expect(advice(page).locator('.line code').first()).toContainText('remove device-9be27a');
  await advice(page).getByRole('button', { name: "I've dealt with it" }).click();
  await mock(page, (m) => void m.devicesAdded({ claimed: Date.UTC(2019, 2, 3, 12), again: true }));
  await expect(notice(page)).toContainText(/noticed here on .*The clock of the device that did it said .*2019/);
  await expect(notice(page)).toContainText('You may have answered this before');
});

test('if this device was removed, the advice is for another one', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => {
    m.devicesAdded();
    m.deviceRemoved();
  });
  await notice(page).getByRole('button', { name: "That wasn't me" }).click();
  await expect(advice(page)).toContainText("This device was removed, so it can't remove others.");
  await expect(advice(page)).not.toContainText('on this computer');
});

test('the list in settings: read only, new ones marked, and it answers nothing', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => void m.devicesAdded());
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const list = page.getByRole('region', { name: 'Your devices in Pack' });
  const rows = list.getByRole('listitem');
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(0)).toContainText('device-41c09b “desktop app” this one your first device');
  await expect(rows.nth(1)).toContainText(/“laptop”\s+added on .* by device-41c09b/);
  await expect(rows.nth(2)).toContainText('new');
  await expect(list.getByRole('button')).toHaveCount(0);
  await expect(page.getByText('To add or remove one, use the command line')).toBeVisible();
  // It follows what happens meanwhile, and a long list is reached by keyboard.
  await mock(page, (m) => void m.devicesAdded({ count: 30 }));
  await expect(rows).toHaveCount(33);
  await list.focus();
  await page.keyboard.press('End');
  await expect(rows.last()).toBeInViewport();
  await page.keyboard.press('Escape');
  await expect(notice(page)).toBeVisible();
});
