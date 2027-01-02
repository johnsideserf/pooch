// The connection in the real window: whose trouble it is, and hosting that
// starts, with the keyboard and in a small window.
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';
import { expect, messages, openSeeded, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));
const NO_ANSWER = "Can't reach Book club. The host's computer may be off.";

async function openPanel(page: Page, name: string) {
  await page.getByRole('button', { name: new RegExp(`^${name}$`) }).focus();
  await page.keyboard.press('Enter');
  await page.getByRole('menuitem', { name: 'Connection' }).press('Enter');
  return page.getByRole('dialog', { name: 'Connection' });
}

async function openClub(page: Page, theme = 'dark') {
  await page.goto(`/?theme=${theme}`);
  await expect(messages(page, '#general')).toBeVisible();
  await page.evaluate(() => {
    const m = window.__poochMock!;
    m.prefs.last = undefined;
  });
  await page.getByRole('button', { name: /^Book club/ }).first().click();
  await expect(page.getByRole('button', { name: /^Book club$/ }).last()).toBeVisible();
}

// Many Linux desktops come with a closed firewall, and a host there waits
// for friends who never arrive.
for (const theme of ['dark', 'light']) {
  test(`a host sees the ports, and what to type for the firewall, ${theme}`, async ({ page, context }) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await openSeeded(page, `/?theme=${theme}`);
    const dlg = await openPanel(page, 'Pack');
    await expect(dlg.getByText(/26248 \(TCP\) and 22342 \(UDP\)/)).toBeVisible();
    await expect(dlg.getByText(/a firewall on this computer may keep them out/)).toBeVisible();
    await expect(dlg.getByRole('button', { name: 'Copy the lines' })).toHaveCount(0);
    await page.keyboard.press('Escape');

    await page.evaluate(() => {
      const m = window.__poochMock!;
      m.ufw = true;
      m.setReach(m.order[0], {
        case: 'same_network_only',
        summary: 'Only people on your network (192.168.1.20) can join right now.',
        outside_can_join: false,
        router_silent: true,
      });
    });
    await openPanel(page, 'Pack');
    await expect(dlg.getByText(/UPnP may be off/)).toBeVisible();
    await expect(dlg.getByText(/firewall, ufw, is on/)).toBeVisible();
    await dlg.getByRole('button', { name: 'Copy the lines' }).click();
    await expect(dlg.getByRole('button', { name: 'Copied' })).toBeVisible();
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
      "sudo ufw allow 26248/tcp comment 'Pooch'\nsudo ufw allow 22342/udp comment 'Pooch'",
    );
    await page.screenshot({ path: `${DIR}connection-firewall-${theme}.png` });
  });
}

test('a host enters the public address after opening the ports by hand', async ({ page }) => {
  await openSeeded(page);
  const dlg = await openPanel(page, 'Pack');
  // The router did it: nothing to enter.
  await expect(dlg.getByText('Hosting on this computer')).toBeVisible();
  await expect(dlg.getByLabel('Public address')).toHaveCount(0);
  await page.keyboard.press('Escape');
  await page.evaluate(() => {
    const m = window.__poochMock!;
    m.setReach(m.order[0], { case: 'same_network_only', summary: 'Only people on your network.', outside_can_join: false });
  });
  await openPanel(page, 'Pack');
  const field = dlg.getByLabel('Public address');
  await expect(dlg.getByText(/Pooch can't check whether it works from outside/)).toBeVisible();
  await field.fill('192.168.1.20');
  await field.press('Enter');
  await expect(page.getByText(/isn't a public address/)).toBeVisible();
  await field.fill('81.2.3.4');
  await dlg.getByRole('button', { name: 'Save' }).first().click();
  await expect(dlg.getByText(/Invite links lead to 81\.2\.3\.4/)).toBeVisible();
  await page.screenshot({ path: `${DIR}connection-address-dark.png` });
  await dlg.getByRole('button', { name: 'Remove' }).click();
  await expect(dlg.getByText(/Only people on your own network can join/)).toBeVisible();
  await expect(field).toHaveValue('');
});

// The host has a new address: somebody who is in pastes a new link.
test('a new link for a community you are in only brings its address', async ({ page }) => {
  await openSeeded(page);
  const before = await page.evaluate(() => {
    const m = window.__poochMock!;
    m.linkOf = m.order[1];
    return m.order.length;
  });
  await page.getByRole('button', { name: 'Start or join a community' }).click();
  await page.getByRole('button', { name: /Join with a link/ }).click();
  // Nobody who only needs the new address may be scared off.
  await expect(page.getByText(/already in the community here, you stay who you are/)).toBeVisible();
  await expect(page.getByText(/Were you in it on another computer\?/)).toBeVisible();
  await page.getByLabel('Invite link').fill('https://pooch.chat/join#abcdefgh12345678');
  await page.evaluate(() => window.__poochMock!.networkDown());
  await page.getByRole('button', { name: 'Join', exact: true }).click();
  await expect(page.getByText(/You're connected to Book club\. You were in already/)).toBeVisible();
  // No second membership, and no new recovery code to save.
  expect(await page.evaluate(() => window.__poochMock!.order.length)).toBe(before);
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

async function pasteLink(page: Page) {
  await page.getByRole('button', { name: 'Start or join a community' }).click();
  await page.getByRole('button', { name: /Join with a link/ }).click();
  await page.getByLabel('Invite link').fill('https://pooch.chat/join#abcdefgh12345678');
  await page.getByRole('button', { name: 'Join', exact: true }).click();
}

test('a new link while you are connected takes nothing, and says so', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => void (window.__poochMock!.linkOf = window.__poochMock!.order[1]));
  await pasteLink(page);
  await expect(page.getByText(/You're connected to Book club already, so the link wasn't used/)).toBeVisible();
  await expect(page.getByText(/was taken from the link/)).toHaveCount(0);
});

test('somebody who was put out comes back with the invite, and reads that', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => {
    const m = window.__poochMock!;
    m.linkOf = m.order[1];
    m.youAre('removed', { community: m.order[1] });
  });
  await pasteLink(page);
  await expect(page.getByText("You're back in Book club.")).toBeVisible();
  await expect(page.getByText(/was taken from the link/)).toHaveCount(0);
});

// On a Windows computer the check-up stayed on "Checking…" for good,
// because it found the same thing twice.
test('the check-up finishes with what Windows finds', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => window.__poochMock!.windowsFindings());
  await page.getByRole('button', { name: /^Pack$/ }).click();
  await page.getByRole('menuitem', { name: 'Connection' }).click();
  const dlg = page.getByRole('dialog', { name: 'Connection' });
  await expect(dlg.getByText('Everything looks fine.')).toBeVisible();
  const again = dlg.getByRole('button', { name: 'Check again' });
  await expect(again).toBeEnabled();
  await again.press('Enter');
  await expect(dlg.getByText('Everything looks fine.')).toBeVisible();
  await dlg.getByText('What was checked (7)').click();
  await expect(dlg.getByText(/Your secrets for you in Pack/)).toHaveCount(2);
  for (const theme of ['dark', 'light'] as const) {
    await page.evaluate((t) => void (document.documentElement.dataset.theme = t), theme);
    await dlg.getByText(/Your secrets for you in Pack/).last().scrollIntoViewIfNeeded();
    await page.screenshot({ path: `${DIR}check-up-windows-${theme}.png` });
  }
});

for (const size of [
  { width: 1240, height: 800 },
  { width: 800, height: 600 },
]) {
  test(`${size.width}x${size.height}: from the community's files to your own, by keyboard`, async ({ page }) => {
    await page.setViewportSize(size);
    await openSeeded(page);
    await page.getByRole('button', { name: /^Pack$/ }).click();
    await page.getByRole('menuitem', { name: 'Connection' }).click();
    const dlg = page.getByRole('dialog', { name: 'Connection' });
    await expect(dlg.getByText('Files this community stores here')).toBeVisible();
    // Nothing here clears them: that would be for everyone.
    await expect(dlg.getByRole('button', { name: /clear|delete/i })).toHaveCount(0);
    await dlg.getByRole('button', { name: 'Manage downloaded files' }).focus();
    await page.keyboard.press('Enter');
    const settings = page.getByRole('dialog', { name: 'Settings' });
    const heading = settings.locator('legend', { hasText: 'Downloaded files' });
    await expect(heading).toBeFocused();
    await expect(heading).toBeInViewport({ ratio: 1 });
    // The next stop is that part's own first control.
    await page.keyboard.press('Tab');
    await expect(settings.getByLabel('Keep at most')).toBeFocused();
    // Opened the usual way, it starts at the top.
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    await expect(settings.getByRole('radio', { name: 'Dark' })).toBeFocused();
  });
}

for (const size of [
  { width: 1240, height: 800 },
  { width: 800, height: 600 },
]) {
  test(`${size.width}x${size.height}: offline here, then no answer, then connected`, async ({ page }) => {
    await page.setViewportSize(size);
    await openClub(page);
    const set = (status: object) =>
      page.evaluate((s) => window.__poochMock!.connectionIs('Book club', s as { state: 'online' }), status);
    await set({ state: 'offline', no_network: true });
    const bar = page.getByRole('button', { name: 'This computer is offline' });
    await expect(bar).toBeInViewport({ ratio: 1 });
    await expect(page.getByText('This computer is offline. Messages are saved here and sent later.')).toBeVisible();

    await set({ state: 'offline', no_network: false });
    const none = page.getByRole('button', { name: "Can't reach Book club" });
    await expect(none).toBeInViewport({ ratio: 1 });
    // It takes nothing away from its neighbours.
    const name = (await page.getByRole('heading', { name: 'general', exact: true }).boundingBox())!;
    const conn = (await none.boundingBox())!;
    expect(name.width).toBeGreaterThan(40);
    expect(name.x + name.width).toBeLessThanOrEqual(conn.x);
    await expect(page.getByRole('button', { name: /^Search messages/ })).toBeInViewport({ ratio: 1 });
    await expect(page.getByText(`${NO_ANSWER} Messages are saved here and sent later.`)).toBeVisible();
    // The bar leads to the panel, by keyboard too.
    await none.press('Enter');
    const dlg = page.getByRole('dialog', { name: 'Connection' });
    await expect(dlg.getByText(NO_ANSWER)).toBeVisible();
    await expect(dlg.getByText(/^Last connected at /)).toBeVisible();
    await set({ state: 'online' });
    await expect(dlg.getByText('Connected', { exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(none).toHaveCount(0);
  });

  test(`${size.width}x${size.height}: hosting says that it is starting`, async ({ page }) => {
    await page.setViewportSize(size);
    await openSeeded(page);
    const dlg = await openPanel(page, 'Pack');
    await dlg.getByRole('button', { name: 'Stop hosting' }).press('Enter');
    await expect(dlg.getByText('Hosting is off on this computer.')).toBeVisible();
    await page.evaluate(() => void (window.__poochMock!.holdHosting = true));
    await dlg.getByRole('button', { name: 'Start hosting' }).press('Enter');
    await expect(dlg.getByRole('button', { name: 'Starting…' })).toBeDisabled();
    await expect(dlg.getByText('Your community is starting on this computer.')).toBeVisible();
    await page.evaluate(() => void (window.__poochMock!.holdHosting = false));
    await expect(dlg.getByText('Connected', { exact: true })).toBeVisible();
    await expect(dlg.getByRole('button', { name: 'Stop hosting' })).toBeEnabled();
  });
}

for (const theme of ['dark', 'light'] as const) {
  test(`screens, ${theme}`, async ({ page }) => {
    await page.clock.setSystemTime(new Date(2026, 11, 21, 20, 12));
    await openClub(page, theme);
    const shot = async (name: string) => {
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}${name}-${theme}.png` });
    };
    await page.evaluate(() => window.__poochMock!.connectionIs('Book club', { state: 'offline', no_network: true }));
    await expect(page.getByRole('button', { name: 'This computer is offline' })).toBeVisible();
    await shot('offline-here');
    await page.evaluate(() => window.__poochMock!.connectionIs('Book club', { state: 'offline', no_network: false }));
    const none = page.getByRole('button', { name: "Can't reach Book club" });
    await expect(none).toBeVisible();
    await shot('offline-no-answer');
    await none.click();
    const dlg = page.getByRole('dialog', { name: 'Connection' });
    await expect(dlg.getByText(/^Last connected at /)).toBeVisible();
    await expect(dlg.getByRole('button', { name: 'Check again' })).toBeVisible();
    await shot('offline-panel');
    await page.setViewportSize({ width: 800, height: 600 });
    await page.keyboard.press('Escape');
    await expect(dlg).toHaveCount(0);
    await shot('offline-no-answer-small');

    await page.setViewportSize({ width: 1240, height: 800 });
    await page.getByRole('button', { name: /^Pack/ }).first().click();
    await expect(messages(page, '#general')).toBeVisible();
    const own = await openPanel(page, 'Pack');
    await own.getByRole('button', { name: 'Stop hosting' }).click();
    await page.evaluate(() => void (window.__poochMock!.holdHosting = true));
    await own.getByRole('button', { name: 'Start hosting' }).click();
    await expect(own.getByRole('button', { name: 'Starting…' })).toBeVisible();
    await expect(own.getByRole('button', { name: 'Check again' })).toBeVisible();
    await shot('hosting-starting');
    await page.evaluate(() => void (window.__poochMock!.holdHosting = false));
  });
}
