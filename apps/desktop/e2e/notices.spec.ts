// Notifications, muting, do not disturb and "For you" (spike 13), in a real
// browser: menus, keyboard, the clock moved, and a small window.
import type { Page } from '@playwright/test';
import { expect, messages, openSeeded, test } from './fixtures';

const mock = (page: Page, what: (m: NonNullable<Window['__poochMock']>) => void) =>
  page.evaluate(`(${what.toString()})(window.__poochMock)`);
const away = (page: Page) => page.evaluate(() => void (document.hasFocus = () => false));
const told = (page: Page) => page.evaluate(() => window.__poochMock!.notifications.map((n) => `${n.title} / ${n.body}`));
const saved = (page: Page) => page.evaluate(() => JSON.stringify(window.__poochMock!.prefs.notify ?? {}));
const channel = (page: Page, name: RegExp) =>
  page.getByRole('navigation', { name: 'Channels and direct messages' }).getByRole('button', { name });
const menu = (page: Page, of: string) => page.getByRole('menu', { name: of });

test('mute a channel from its menu: quieter, out of the title, and back', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => void m.incoming({ channel: 'games', text: 'x', mentionMe: true }));
  await expect(page).toHaveTitle(/^\(3\) /);
  await channel(page, /^#games, 1 mentions/).click({ button: 'right' });
  const m = menu(page, 'Notifications for #games');
  await expect(m.getByRole('menuitemradio', { name: 'Mentions only' })).toHaveAttribute('aria-checked', 'true');
  await m.getByRole('menuitem', { name: 'Mute until I turn it back on' }).click();
  await expect(channel(page, /^#games, muted, 1 mentions/)).toBeVisible();
  await expect(page).toHaveTitle(/^\(2\) /);
  await away(page);
  await mock(page, (b) => void b.incoming({ channel: 'games', text: 'y', mentionMe: true }));
  await expect(channel(page, /^#games, muted, 2 mentions/)).toBeVisible();
  expect(await told(page)).toEqual([]);
  await channel(page, /^#games/).click({ button: 'right' });
  await m.getByRole('menuitem', { name: 'Unmute' }).click();
  await expect(page).toHaveTitle(/^\(4\) /);
  await mock(page, (b) => void b.incoming({ channel: 'games', text: 'z', mentionMe: true }));
  await expect.poll(() => told(page)).toEqual(['Sam / Mentioned you in #games, Pack']);
});

test('by keyboard alone: levels, a mute and do not disturb', async ({ page }) => {
  await openSeeded(page);
  const games = channel(page, /^#games/);
  await games.focus();
  await page.keyboard.press('Shift+F10');
  const m = menu(page, 'Notifications for #games');
  await expect(m.getByRole('menuitemradio', { name: 'Everything' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(games).toBeFocused();
  await expect.poll(() => saved(page)).toContain('"all"');
  await page.keyboard.press('Shift+F10');
  await expect(m.getByRole('menuitemradio', { name: 'Everything' })).toHaveAttribute('aria-checked', 'true');
  await page.keyboard.press('End');
  await page.keyboard.press('Enter');
  await expect(channel(page, /^#games, muted/)).toBeFocused();
  await page.keyboard.press('Shift+F10');
  await page.keyboard.press('Escape');
  await expect(m).toHaveCount(0);
  await expect(games).toBeFocused();

  const moon = page.getByRole('button', { name: /^Do not disturb/ });
  await moon.focus();
  await page.keyboard.press('Enter');
  await expect(menu(page, 'Do not disturb').getByRole('menuitem', { name: 'For 1 hour' })).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('button', { name: /^Do not disturb is on until \d/ })).toBeFocused();
  await expect(page.locator('.me').getByText('Do not disturb', { exact: true })).toBeVisible();
  // Nobody else is told: still online, and nothing was sent.
  expect(
    await page.evaluate(() => {
      const m = window.__poochMock!;
      const c = m.communities.get(m.order[0])!;
      return [c.presence.get(c.me.person.id), m.calls.some((x) => /appear|idle/.test(x.cmd) && x.cmd !== 'appears_offline')];
    }),
  ).toEqual(['online', false]);
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('button', { name: 'Do not disturb', exact: true })).toBeFocused();
  // Without an end it says how it ends.
  await page.keyboard.press('Enter');
  await page.keyboard.press('End');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('button', { name: 'Do not disturb is on until you turn it off' })).toBeFocused();
});

test('from the top bar, the community menu and a thread', async ({ page }) => {
  await openSeeded(page);
  const bell = page.locator('.topbar').getByRole('button', { name: /^Notifications/ });
  await bell.click();
  await menu(page, 'Notifications for #general').getByRole('menuitem', { name: 'Mute for 1 hour' }).click();
  await expect(bell).toHaveAccessibleName('Notifications, muted');
  await bell.click();
  await expect(page.getByText(/^#general is muted until \d/)).toBeVisible();
  await bell.click();
  await expect(page.getByRole('menu')).toHaveCount(0);

  await mock(page, (m) => void m.threadBy(m.communities.get(m.order[0])!.me.person.id, 'Mine'));
  await page.getByRole('button', { name: /^Threads/ }).click();
  await page.getByRole('complementary', { name: 'Threads' }).getByRole('button', { name: /^Mine/ }).click();
  await page.getByRole('button', { name: 'Notifications for this thread, muted' }).click();
  // It says what it is muted with, and undoes that.
  await menu(page, 'Notifications for Mine').getByRole('menuitem', { name: 'Unmute #general' }).click();
  await expect(bell).toHaveAccessibleName('Notifications');

  await page.locator('#community-menu-button').click();
  await page.getByRole('menuitem', { name: 'Notifications' }).click();
  await menu(page, 'Notifications for Pack').getByRole('menuitemradio', { name: 'Nothing' }).click();
  await expect(page.getByRole('navigation', { name: 'Communities' }).getByRole('button', { name: 'Pack, muted' })).toBeVisible();
  await expect(channel(page, /^#games, muted/)).toBeVisible();
  await expect(page.locator('#community-menu-button')).toBeFocused();
});

test('a mute ends on time, with the clock moved', async ({ page }) => {
  await page.clock.install({ time: new Date(2026, 11, 21, 20, 12) });
  await openSeeded(page);
  await channel(page, /^#games/).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Mute for 8 hours' }).click();
  await expect(channel(page, /^#games, muted/)).toBeVisible();
  await page.clock.fastForward(7 * 3_600_000);
  await expect(channel(page, /^#games, muted/)).toBeVisible();
  await page.clock.fastForward(3_601_000);
  await expect(channel(page, /^#games$/)).toBeVisible();
});

test('settings: no message text unless you turn it on, and what that means', async ({ page }) => {
  await openSeeded(page);
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const group = page.getByRole('radiogroup', { name: 'Notifications show' });
  await expect(group.getByRole('radio', { name: 'Who it is from, and where' })).toBeChecked();
  await expect(page.getByText(/may keep notifications in a list of its own, outside Pooch/)).toBeVisible();
  await group.getByRole('radio', { name: 'Who it is from, and where' }).focus();
  await page.keyboard.press('ArrowDown');
  await expect(group.getByRole('radio', { name: 'Show message text in notifications' })).toBeChecked();
  await page.keyboard.press('Escape');
  await away(page);
  await mock(page, (m) => void m.incoming({ channel: 'games', text: 'ends with ||a wedding||', mentionMe: true }));
  await expect.poll(async () => (await told(page))[0]).toMatch(/^Sam \/ Mentioned you in #games, Pack: .*ends with ▒▒▒$/);
});

test('clicking a notification shows its message', async ({ page }) => {
  await openSeeded(page);
  await away(page);
  await mock(page, (m) => void m.incoming({ channel: 'games', text: 'over here', mentionMe: true }));
  await expect.poll(() => told(page)).toHaveLength(1);
  await mock(page, (m) => m.clickNotification());
  await expect(messages(page, '#games').getByText('over here')).toBeInViewport();
});

test('a long channel name makes room for the buttons in a small window', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 });
  await openSeeded(page);
  const name = page.locator('.topbar h1');
  // A short one isn't cut, though its topic is.
  await expect(name).toHaveText('general');
  expect(await name.evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(true);
  await page.getByRole('button', { name: 'Create channel' }).click();
  await page.getByLabel('Channel name').fill('a-rather-long-name-for-a-channel');
  await page.getByRole('dialog').getByRole('button', { name: 'Create channel' }).click();
  await expect(name).toHaveText('a-rather-long-name-for-a-channel');
  const [title, tools] = [await name.boundingBox(), await page.locator('.topbar .tools').boundingBox()];
  expect(title!.width).toBeGreaterThan(80);
  expect(title!.x + title!.width).toBeLessThanOrEqual(tools!.x);
  expect(tools!.x + tools!.width).toBeLessThanOrEqual(800);
});

for (const size of [
  { width: 1240, height: 800 },
  { width: 800, height: 600 },
]) {
  test(`For you, by keyboard, at ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size);
    await openSeeded(page);
    await mock(page, (m) => {
      m.threads();
      m.incoming({ channel: 'games', text: 'early one', mentionMe: true });
    });
    const button = page.getByRole('button', { name: 'For you', exact: true });
    await button.focus();
    await page.keyboard.press('Enter');
    const panel = page.getByRole('complementary', { name: 'For you' });
    const items = panel.locator('.item');
    await expect(items.first()).toBeFocused();
    await expect(items.filter({ hasText: 'mentioned you' }).first()).toBeVisible();
    await expect(items.filter({ hasText: 'gave you a task' })).toContainText('Fix the wobbly table');
    await expect(items.filter({ hasText: 'needs your answer' })).toHaveCount(1);
    // What you haven't read is marked; #general is open, so that is read.
    await expect(items.filter({ hasText: ', new' })).toHaveCount(1);
    await expect(items.filter({ hasText: ', new' })).toContainText('early one');
    // Something new comes in while it's open.
    await mock(page, (m) => void m.incoming({ channel: 'games', text: 'late one', mentionMe: true }));
    await expect(items.first()).toContainText('late one');
    await page.keyboard.press('Escape');
    await expect(panel).toHaveCount(0);
    await expect(button).toBeFocused();
    // Looked at: no longer new.
    await page.keyboard.press('Enter');
    await expect(items.first()).toBeFocused();
    await expect(items.filter({ hasText: ', new' })).toHaveCount(0);
    await page.keyboard.press('Enter');
    await expect(messages(page, '#games').getByText('late one')).toBeInViewport();
  });
}
