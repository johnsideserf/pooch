// Keeping a community in order (spike 10) in a real browser: the menus by
// mouse and keyboard, focus, a long clean-up, the person who is out, and
// that all of it can be read.
import type { Locator, Page } from '@playwright/test';
import { expect, messages, openSeeded, test } from './fixtures';

const membersOf = (page: Page) => page.getByRole('complementary', { name: 'Members' });
const general = (page: Page) => messages(page, '#general');
const rowOf = (page: Page, text: string) =>
  general(page).locator('li.msg').filter({ has: page.locator('.text', { hasText: text }) });

function ids(page: Page) {
  return page.evaluate(() => {
    const m = window.__poochMock!;
    const c = m.communities.get(m.order[0])!;
    const by = (name: string) => c.members.find((x) => x.profile_name === name)!.person.id;
    return { sam: by('Sam'), ana: by('Ana'), kit: by('\u0410na') };
  });
}

/** The lowest contrast of these elements' text against what's behind it. */
function contrast(els: Locator) {
  return els.evaluateAll((list) => {
    const cx = Object.assign(document.createElement('canvas'), { width: 1, height: 1 }).getContext('2d', { willReadFrequently: true })!;
    const paint = (colours: string[]) => {
      for (const c of colours) {
        cx.fillStyle = c;
        cx.fillRect(0, 0, 1, 1);
      }
      const [r, g, b] = [...cx.getImageData(0, 0, 1, 1).data].map((v) =>
        v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4,
      );
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    return Math.min(
      ...list.map((el) => {
        const behind: string[] = [];
        for (let p: Element | null = el; p; p = p.parentElement) behind.unshift(getComputedStyle(p).backgroundColor);
        const [bg, fg] = [paint(behind), paint([getComputedStyle(el).color])];
        return (Math.max(bg, fg) + 0.05) / (Math.min(bg, fg) + 0.05);
      }),
    );
  });
}

test('right-click a name: ban, with Cancel first and focus back after Esc', async ({ page }) => {
  await openSeeded(page);
  await rowOf(page, 'Around 6 works for me.').locator('.gutter time, .meta .name').first().hover();
  await rowOf(page, 'Count me in').locator('.meta .name').click({ button: 'right' });
  const menu = page.getByRole('menu', { name: /^About Аna/ });
  await expect(menu.getByRole('menuitem')).toHaveText([/^Send a message$/, /^Compare numbers with Аna /, /^Change role of Аna /, /^Remove Аna /, /^Ban Аna /]);
  await expect(menu.getByRole('menuitem').first()).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await expect(menu.getByRole('menuitem').last()).toBeFocused();
  await page.keyboard.press('Enter');
  const dlg = page.getByRole('dialog', { name: 'Ban Аna from Pack?' });
  await expect(dlg.getByRole('button', { name: 'Cancel' })).toBeFocused();
  // Enter on it changes nothing.
  await page.keyboard.press('Enter');
  await expect(dlg).toHaveCount(0);
  await expect(membersOf(page).getByRole('button', { name: /^Аna, / })).toBeVisible();

  // The keyboard's way: a focused message, its menu, Esc.
  const row = rowOf(page, 'Count me in');
  await row.focus();
  await row.getByRole('button', { name: 'More' }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('menuitem', { name: 'Start a thread' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('menu')).toHaveCount(0);
  await expect(row.getByRole('button', { name: 'More' })).toBeFocused();
  // "More" opens and closes it.
  await row.getByRole('button', { name: 'More' }).click();
  await expect(page.getByRole('menu')).toHaveCount(1);
  await row.getByRole('button', { name: 'More' }).click();
  await expect(page.getByRole('menu')).toHaveCount(0);
});

test('menus stay in the window, also for the last message and at the edge', async ({ page }) => {
  await page.setViewportSize({ width: 760, height: 500 });
  await openSeeded(page);
  const last = rowOf(page, 'Around 6 works for me.');
  await last.hover();
  await last.getByRole('button', { name: 'More' }).click();
  const menu = page.getByRole('menu', { name: 'More actions' });
  await expect(menu).toBeInViewport({ ratio: 1 });
  await expect(menu.getByRole('menuitem', { name: 'Ban Sam' })).toBeInViewport({ ratio: 1 });
  await page.keyboard.press('Escape');
  const box = (await last.boundingBox())!;
  await page.mouse.click(box.x + box.width - 4, box.y + box.height - 2, { button: 'right' });
  await expect(menu).toBeInViewport({ ratio: 1 });
  // A click elsewhere closes it.
  await page.mouse.click(400, 20);
  await expect(menu).toHaveCount(0);
});

test('selected text keeps the system menu', async ({ page }) => {
  await openSeeded(page);
  const text = rowOf(page, 'Yes! I can bring snacks.').locator('.text');
  await text.dblclick();
  await text.click({ button: 'right' });
  await expect(page.getByRole('menu')).toHaveCount(0);
});

test('delete a message with the Delete key: only where you may', async ({ page }) => {
  await openSeeded(page);
  const row = rowOf(page, 'Yes! I can bring snacks.');
  await row.focus();
  await page.keyboard.press('Delete');
  const dlg = page.getByRole('dialog', { name: 'Delete this message by Sam?' });
  await expect(dlg.getByRole('button', { name: 'Cancel' })).toBeFocused();
  await dlg.getByRole('button', { name: 'Delete' }).click();
  const mark = general(page).getByRole('listitem', { name: /^A moderator removed a message by Sam, / });
  await expect(mark).toBeVisible();
  // The arrow keys stop at it like at any message.
  await rowOf(page, 'I made a list').focus();
  await page.keyboard.press('ArrowUp');
  await expect(mark).toBeFocused();

  await page.evaluate(() => window.__poochMock!.yourRole('member'));
  await expect(page.getByText("You're now an ordinary member in Pack.")).toBeVisible();
  await rowOf(page, 'Around 6 works for me.').focus();
  await page.keyboard.press('Delete');
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('a clean-up of 3,000 messages: the window keeps up, and history can still be reached', async ({ page }) => {
  await openSeeded(page);
  const { kit } = await ids(page);
  await page.evaluate((id) => {
    const m = window.__poochMock!;
    m.delay = 5;
    m.posts(id, 3000);
  }, kit);
  await expect(general(page).getByText('Buy now! 3000', { exact: true })).toBeVisible();
  // How long the page is ever stuck.
  await page.evaluate(() => {
    const w = window as unknown as { __stuck: number };
    w.__stuck = 0;
    let last = performance.now();
    setInterval(() => {
      const now = performance.now();
      w.__stuck = Math.max(w.__stuck, now - last - 20);
      last = now;
    }, 20);
  });
  await membersOf(page).getByRole('button', { name: /^Аna, / }).click();
  await membersOf(page).getByRole('button', { name: 'Ban', exact: true }).click();
  const dlg = page.getByRole('dialog');
  await dlg.getByLabel('Delete their messages').selectOption('Everything they wrote');
  await dlg.getByRole('button', { name: 'Ban', exact: true }).click();
  await expect(page.getByRole('region', { name: /^Deleting messages by Аna/ })).toBeVisible();
  // Chat goes on meanwhile.
  const box = page.getByLabel('Message #general');
  await box.fill('Sorry about that, everyone');
  await box.press('Enter');
  await expect(rowOf(page, 'Sorry about that, everyone')).toBeVisible();
  await expect(page.getByText(/^Deleted 3001 messages by Аna/)).toBeVisible({ timeout: 60_000 });
  // Usually 0.2 to 0.4 s, but a busy test machine adds its own pauses. If
  // removed messages weren't shown together, this wouldn't get here at all:
  // the clean-up above would run out of time.
  expect(await page.evaluate(() => (window as unknown as { __stuck: number }).__stuck)).toBeLessThan(1500);

  // What was removed takes one line, so the pages before it are fetched
  // until there's something to scroll.
  await expect(general(page).getByText('Around 6 works for me.')).toBeAttached({ timeout: 30_000 });
  await expect(general(page).getByText(/^A moderator removed 3000 messages by Аna/)).toHaveCount(1);
});

test('removed: reads on, no message box, no reconnecting, back with a new invite', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => window.__poochMock!.youAre('removed'));
  const box = page.getByRole('region', { name: "You've been removed from Pack" });
  await expect(box).toBeVisible();
  await expect(page.getByLabel('Message #general')).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'Skip to the message box' })).toHaveCount(0);
  await expect(rowOf(page, 'Around 6 works for me.')).toBeVisible();
  // The network going and coming changes nothing about it.
  await page.evaluate(() => {
    window.__poochMock!.networkDown();
    window.__poochMock!.networkUp();
  });
  await expect(box).toBeVisible();
  await expect(page.getByText(/Not connected|Connecting|Offline/)).toHaveCount(0);
  // Other channels can still be read.
  await page.getByRole('button', { name: /^#games/ }).click();
  await expect(messages(page, '#games').getByText('New expansion is out')).toBeVisible();
  await expect(box).toBeVisible();

  await box.getByRole('button', { name: 'Use a new invite link' }).click();
  await expect(box.getByLabel('New invite link')).toBeFocused();
  await page.keyboard.type('https://pooch.chat/join#new-link-123456');
  await page.keyboard.press('Enter');
  await expect(page.getByText("You're back in Pack.")).toBeVisible();
  await expect(page.getByLabel('Message #games')).toBeVisible();
});

for (const theme of ['dark', 'light'] as const) {
  test(`all of it is easy to read (${theme})`, async ({ page }) => {
    await openSeeded(page, `/?theme=${theme}`);
    const { sam, ana, kit } = await ids(page);
    const check = async (what: string, els: Locator) => {
      await expect(els.first(), what).toBeVisible();
      expect(await contrast(els), what).toBeGreaterThanOrEqual(4.5);
    };
    const members = membersOf(page);
    await members.getByRole('button', { name: /^Аna, / }).click();
    await check('card buttons', members.locator('.moderate .btn'));
    await members.getByRole('button', { name: 'Ban', exact: true }).click();
    const dlg = page.getByRole('dialog');
    await dlg.getByLabel('Delete their messages').selectOption('Everything they wrote');
    await check('ban dialog', dlg.locator('p, label > span, .btn, select'));
    await page.keyboard.press('Escape');
    await members.getByRole('button', { name: 'Change role' }).click();
    await check('role dialog', dlg.locator('strong, .may, .now, .btn:enabled'));
    await page.keyboard.press('Escape');
    const row = rowOf(page, 'Yes! I can bring snacks.');
    await row.hover();
    await row.getByRole('button', { name: 'More' }).click();
    await page.mouse.move(0, 0);
    await check('menu', page.getByRole('menuitem'));
    await page.keyboard.press('Escape');

    await page.evaluate(
      ({ sam, ana, kit }) => {
        const m = window.__poochMock!;
        const c = m.communities.get(m.order[0])!;
        for (const x of c.messages.get(c.channels[0].id)!.filter((x) => x.author.id === ana)) m.moderatorRemoves(x.id, sam);
        m.agentJoins('scout', { owner: kit });
        m.memberBanned(kit, { by: sam });
        m.quarrel(sam, ana);
      },
      { sam, ana, kit },
    );
    await check('review', page.locator('.review .text, .review strong, .review .sub, .review .btn, .review .hint'));
    await check('removed', page.locator('li.removed .words, li.removed time'));
    await members.getByRole('button', { name: /^Banned/ }).click();
    await check('banned list', members.locator('h3, ul[aria-label="Banned people"] :is(.name, .sub, .btn)'));
    await check('stopped agent', members.locator('.flag'));
    await page.getByRole('button', { name: 'Pack', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Moderation log' }).click();
    await check('log', dlg.locator('.what, .tag, time, .hint'));
    await page.keyboard.press('Escape');
    await page.evaluate(() => window.__poochMock!.youAre('removed'));
    await check('ended', page.locator('.ended h2, .ended p, .ended .btn'));
  });
}
