// Searching and going to what was found (spike 11), in a real browser:
// keyboard, focus, and where the list ends up.
import type { Page } from '@playwright/test';
import { expect, messages, openSeeded, test } from './fixtures';

const panelOf = (page: Page) => page.getByRole('complementary', { name: 'Search' });
const hits = (page: Page) => panelOf(page).locator('.hit');
const row = (page: Page, channel: string, text: string) =>
  messages(page, channel).locator('li.msg').filter({ has: page.locator('.text', { hasText: new RegExp(`^\\s*${text}\\s*$`) }) });

async function find(page: Page, text: string) {
  await page.keyboard.press('Control+f');
  const input = panelOf(page).getByRole('textbox', { name: 'Search messages' });
  await expect(input).toBeFocused();
  await input.fill(text);
  return input;
}

test('by keyboard alone: search, choose, go there, and back to where you were', async ({ page }) => {
  await openSeeded(page, '/?long');
  const box = page.getByLabel('Message #general');
  await box.focus();
  const input = await find(page, 'old message 1');
  await expect(panelOf(page).getByRole('heading', { name: '42 messages' })).toBeVisible();
  await input.press('Enter');
  await expect(hits(page).first()).toBeFocused();
  await expect(hits(page).first()).toContainText('Old message 130');
  await page.keyboard.press('ArrowDown');
  await expect(hits(page).nth(1)).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('ArrowUp');
  await expect(input).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(panelOf(page)).toHaveCount(0);
  await expect(box).toBeFocused();
});

test('going to a message far back shows it in its place, and scrolling reaches the present again', async ({ page }) => {
  await openSeeded(page, '/?long');
  await find(page, '"old message 7"');
  await expect(hits(page)).toHaveCount(1);
  await hits(page).first().click();

  const seven = row(page, '#games', 'Old message 7');
  await expect(seven).toBeInViewport();
  await expect(seven).toBeFocused();
  await expect(seven).toHaveClass(/found/);
  // Its neighbours are there, the newest messages aren't yet.
  await expect(row(page, '#games', 'Old message 8')).toBeInViewport();
  await expect(messages(page, '#games').getByText('New expansion is out')).toHaveCount(0);
  await expect(page.getByRole('button', { name: /Jump to present/ })).toBeVisible();
  // Only for a moment.
  await expect(seven).not.toHaveClass(/found/, { timeout: 5000 });
  // Nothing jumps while a page joins below.
  const scroller = page.locator('.scroller');
  await expect(async () => {
    await scroller.evaluate((el) => (el.scrollTop = el.scrollHeight));
    await expect(messages(page, '#games').getByText('New expansion is out')).toBeInViewport({ timeout: 200 });
  }).toPass();
  // Every message once, in order.
  const texts = await messages(page, '#games').locator('li.msg .text').allInnerTexts();
  const numbers = texts.map((t) => /Old message (\d+)/.exec(t)?.[1]).filter(Boolean).map(Number);
  expect(numbers).toEqual(Array.from({ length: 130 }, (_, i) => i + 1));
  await expect(page.getByRole('button', { name: /Jump to present/ })).toHaveCount(0);
});

test('jumping to the present, and new messages while looking at old ones', async ({ page }) => {
  await openSeeded(page, '/?long');
  await find(page, '"old message 20"');
  await hits(page).first().click();
  await expect(row(page, '#games', 'Old message 20')).toBeInViewport();
  const before = await page.locator('.scroller').evaluate((el) => el.scrollTop);
  await page.evaluate(() => window.__poochMock!.incoming({ channel: 'games', text: 'who is in tonight' }));
  // It counts as unread, and doesn't move or join the old ones.
  await page.waitForTimeout(300);
  expect(await page.locator('.scroller').evaluate((el) => el.scrollTop)).toBe(before);
  await expect(messages(page, '#games').getByText('who is in tonight')).toHaveCount(0);
  await page.getByRole('button', { name: /Jump to present/ }).click();
  await expect(messages(page, '#games').getByText('who is in tonight')).toBeInViewport();
  await expect(page.getByRole('button', { name: /Jump to present/ })).toHaveCount(0);

  // Sending from among old messages goes to the present as well.
  await hits(page).first().click();
  await expect(row(page, '#games', 'Old message 20')).toBeInViewport();
  const box = page.getByLabel('Message #games');
  await box.fill('me!');
  await box.press('Enter');
  await expect(row(page, '#games', 'me!')).toBeInViewport();
});

test('a message already on screen is only pointed out, again and again', async ({ page }) => {
  await openSeeded(page);
  await find(page, 'morning');
  for (let i = 0; i < 2; i++) {
    await hits(page).first().click();
    const m = messages(page, '#general').locator('li.msg', { hasText: 'Morning all!' });
    await expect(m).toBeInViewport();
    await expect(m).toBeFocused();
    await page.locator('.scroller').evaluate((el) => (el.scrollTop = el.scrollHeight));
  }
  // Esc from the message closes the panel too.
  await hits(page).first().click();
  await page.keyboard.press('Escape');
  await expect(panelOf(page)).toHaveCount(0);
});

test('a message deleted in the meantime says so', async ({ page }) => {
  await openSeeded(page, '/?long');
  await find(page, '"old message 9"');
  await expect(hits(page)).toHaveCount(1);
  // Gone without the window having been told.
  await page.evaluate(() => {
    const m = window.__poochMock!;
    for (const list of m.communities.get(m.order[0])!.messages.values()) {
      const at = list.findIndex((x) => x.text === 'Old message 9');
      if (at >= 0) list.splice(at, 1);
    }
  });
  await hits(page).first().click();
  await expect(page.getByText("That message isn't here any more.")).toBeVisible();
  await expect(messages(page, '#general')).toBeVisible();
});

test('more results load on the way down, each once', async ({ page }) => {
  await openSeeded(page, '/?long');
  await find(page, 'old');
  await expect(panelOf(page).getByRole('heading', { name: '130 messages' })).toBeVisible();
  await expect(hits(page)).toHaveCount(25);
  await expect(async () => {
    await panelOf(page).locator('.results').evaluate((el) => (el.scrollTop = el.scrollHeight));
    await expect(hits(page)).toHaveCount(130, { timeout: 200 });
  }).toPass();
  const all = await hits(page).locator('.text').allInnerTexts();
  expect(new Set(all).size).toBe(130);
});

test('in a small window it lies over the messages and still closes', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 });
  await openSeeded(page);
  await find(page, 'snacks');
  await expect(hits(page)).toHaveCount(1);
  const box = (await panelOf(page).boundingBox())!;
  expect(box.x + box.width).toBeLessThanOrEqual(800);
  await panelOf(page).getByRole('button', { name: 'Close search' }).click();
  await expect(panelOf(page)).toHaveCount(0);
  // Going to a message gets the panel out of its way.
  await find(page, 'snacks');
  await hits(page).first().click();
  await expect(panelOf(page)).toHaveCount(0);
  await expect(row(page, '#general', 'Yes! I can bring snacks\\.')).toBeFocused();
});

test('closing with files that were not sent asks, and Enter stays', async ({ page }) => {
  await openSeeded(page);
  await page.locator('input[type=file]').setInputFiles({ name: 'plan.pdf', mimeType: '', buffer: Buffer.from('%PDF-1.7 x') });
  await expect(page.getByText('plan.pdf', { exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => window.__poochMock!.unsent)).toBe(true);
  // (A host is asked about that first: tray.spec.ts.)
  await page.evaluate(async () => {
    const m = window.__poochMock!;
    for (const community of m.order) await m.handle('stop_hosting', { community });
  });
  await page.evaluate(() => window.__poochMock!.closing());
  const dialog = page.getByRole('dialog', { name: 'Close Pooch?' });
  await expect(dialog.getByRole('button', { name: 'Stay' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(dialog).toHaveCount(0);
  expect(await page.evaluate(() => window.__poochMock!.closed)).toBe(false);
  await expect(page.getByText('plan.pdf', { exact: true })).toBeVisible();
});
