// The quiet lines about people in a conversation.
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';
import { expect, messages, openSeeded, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));

/** Dave joined and was banned by Sam; Ana became a moderator. */
async function happen(page: Page) {
  await page.evaluate(() => {
    const m = window.__poochMock!;
    const c = m.communities.get(m.order[0])!;
    const id = (name: string) => c.members.find((x) => x.profile_name === name)!.person.id;
    // Word of this one comes late: it belongs further up.
    m.memberJoins(undefined, 'Dave', Date.now() - 25 * 60_000);
    m.personRole(id('Ana'), 'mod');
    m.memberBanned(id('Dave'), { by: id('Sam') });
  });
}

const line = (page: Page, text: RegExp) => page.locator('.people-line', { hasText: text });

for (const size of [
  { width: 1240, height: 800 },
  { width: 800, height: 600 },
]) {
  test(`${size.width}x${size.height}: lines in their place, folded, opened with the keyboard`, async ({ page }) => {
    await page.setViewportSize(size);
    await openSeeded(page);
    const title = await page.title();
    await happen(page);
    await expect(line(page, /Sam.*banned Dave/)).toBeInViewport();
    // After the approval card of 29 minutes ago, before the next message.
    const order = await messages(page, '#general').evaluate((ol) => {
      const at = (what: string) => [...ol.children].findIndex((x) => x.textContent?.includes(what));
      return [at('Post the game list'), at('Dave'), at('Count me in')];
    });
    expect(order[1]).toBeGreaterThan(order[0]);
    expect(order[1]).toBeLessThan(order[2]);
    expect(await page.title()).toBe(title);

    // A message between, then five people.
    const box = page.getByLabel('Message #general');
    await box.fill('Welcome, everybody!');
    await box.press('Enter');
    const welcome = messages(page, '#general').locator('li.msg:not(.sending)', { hasText: 'Welcome, everybody!' });
    await expect(welcome).toBeVisible();
    await page.evaluate(() => {
      for (const n of ['Mia', 'Leo', 'Zoe', 'Tom', 'Eva']) window.__poochMock!.memberJoins(undefined, n);
    });
    const five = page.getByText('5 people joined');
    await expect(five).toBeInViewport();
    await expect(line(page, /5 people joined/).getByText('Mia')).not.toBeVisible();
    await page.locator('.people-line summary', { hasText: '5 people joined' }).focus();
    await page.keyboard.press('Enter');
    await expect(line(page, /5 people joined/).getByText(/Leo/)).toBeVisible();
    // The messages' own keys still work, and skip the lines.
    const last = messages(page, '#general').locator('li.msg').last();
    await last.focus();
    await page.keyboard.press('ArrowUp');
    await expect(messages(page, '#general').locator('li.msg:focus')).toContainText('Around 6 works for me.');
  });
}

test('search does not find them', async ({ page }) => {
  await openSeeded(page);
  await happen(page);
  await expect(line(page, /banned Dave/)).toBeVisible();
  await page.getByRole('button', { name: /^Search messages/ }).click();
  await page.getByRole('textbox', { name: 'Search messages' }).fill('banned');
  await expect(page.getByText('Nothing found.').first()).toBeVisible();
});

for (const theme of ['dark', 'light'] as const) {
  test(`screens, ${theme}`, async ({ page }) => {
    await page.clock.setSystemTime(new Date(2026, 11, 21, 20, 12));
    await openSeeded(page, `/?theme=${theme}`);
    await happen(page);
    await expect(line(page, /banned Dave/)).toBeVisible();
    await page.mouse.move(0, 0);
    await page.screenshot({ path: `${DIR}people-lines-${theme}.png` });
    await page.evaluate(() => {
      const m = window.__poochMock!;
      m.agentJoins('scout');
      for (const n of ['Mia', 'Leo', 'Zoe']) m.memberJoins(undefined, n);
    });
    const folded = page.getByText(/changes to who is here/);
    await expect(folded).toBeVisible();
    await folded.click();
    await expect(line(page, /Zoe/)).toBeVisible();
    await line(page, /Zoe/).scrollIntoViewIfNeeded();
    await page.locator('.scroller').evaluate((el) => (el.scrollTop = el.scrollHeight));
    await page.mouse.move(0, 0);
    await page.screenshot({ path: `${DIR}people-lines-open-${theme}.png` });
  });

  test(`a ban declared void, ${theme}`, async ({ page }) => {
    await page.clock.setSystemTime(new Date(2026, 11, 21, 20, 12));
    await openSeeded(page, `/?theme=${theme}`);
    await happen(page);
    await expect(line(page, /banned Dave/)).toBeVisible();
    await page.evaluate(() => {
      const m = window.__poochMock!;
      const c = m.communities.get(m.order[0])!;
      m.declaresVoid(c.members.find((x) => x.profile_name === 'Dave')!.person.id);
    });
    await expect(line(page, /Sam.*banned Dave.*\(declared void by the owner\)/)).toBeVisible();
    await expect(line(page, /You declared Sam.*'s ban of Dave.* void/)).toBeVisible();
    await page.locator('.scroller').evaluate((el) => (el.scrollTop = el.scrollHeight));
    await page.mouse.move(0, 0);
    await page.screenshot({ path: `${DIR}people-lines-void-${theme}.png` });

    await page.getByRole('button', { name: 'Pack', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Moderation log' }).click();
    const rows = page.getByRole('dialog').getByRole('listitem');
    await expect(rows.nth(0)).toContainText(/declared Sam's ban of\s+Dave.*void/);
    await expect(rows.nth(1)).toContainText(/banned\s+Dave.*\(declared void by the owner\)/);
    await page.screenshot({ path: `${DIR}moderation-log-void-${theme}.png` });
  });
}
