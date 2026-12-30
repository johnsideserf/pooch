// Threads and the task board (spike 12), in a real browser: keyboard,
// focus, dragging, narrow windows and a channel with many threads.
import type { Page } from '@playwright/test';
import { DEV, expect, messages, openSeeded, test } from './fixtures';

const general = (page: Page) => messages(page, '#general');
const row = (page: Page, text: string) => general(page).locator('li.msg', { hasText: text });
const panel = (page: Page, title: string) => page.getByRole('complementary', { name: `Thread: ${title}`, exact: true });
const board = (page: Page) => page.getByRole('region', { name: 'Tasks in #general' });
const column = (page: Page, status: string) => board(page).locator(`.column[data-status="${status}"]`);
const card = (page: Page, title: string) => board(page).locator('.card', { hasText: title });
const mock = (page: Page, what: (m: NonNullable<Window['__poochMock']>) => void) =>
  page.evaluate(`(${what.toString()})(window.__poochMock)`);

async function openBoard(page: Page) {
  await openSeeded(page);
  await mock(page, (m) => m.threads());
  await page.getByRole('button', { name: 'Task board' }).click();
  await expect(card(page, 'Buy the expansion')).toBeVisible();
}

test('by keyboard alone: start a thread, reply in it, and Esc goes back to the message', async ({ page }) => {
  await openSeeded(page);
  const snacks = row(page, 'Yes! I can bring snacks.');
  await snacks.focus();
  await page.keyboard.press('t');
  const title = page.getByRole('dialog', { name: 'Start a thread' }).getByLabel('Title');
  await expect(title).toBeFocused();
  await expect(title).toHaveValue('Yes! I can bring snacks.');
  // The suggestion is selected: typing replaces it.
  await page.keyboard.type('Snack list');
  await page.keyboard.press('Enter');
  const p = panel(page, 'Snack list');
  const box = p.getByLabel('Reply in “Snack list”');
  await expect(box).toBeFocused();
  await expect(p.getByText('Yes! I can bring snacks.')).toBeVisible();
  await page.keyboard.type('Crisps, please');
  await page.keyboard.press('Enter');
  await expect(messages(page, 'Snack list').getByText('Crisps, please')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(p).toHaveCount(0);
  await expect(snacks).toBeFocused();
  await expect(snacks.getByRole('button', { name: /^Snack list.*1 reply/ })).toBeVisible();
  // The members are back.
  await expect(page.getByRole('complementary', { name: 'Members' })).toBeVisible();
});

test('from the hover button and the menu; Esc in the dialog changes nothing', async ({ page }) => {
  await openSeeded(page);
  const snacks = row(page, 'Yes! I can bring snacks.');
  await snacks.hover();
  await snacks.getByRole('button', { name: 'Start a thread' }).click();
  await expect(page.getByRole('dialog', { name: 'Start a thread' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(snacks.locator('.thread-chip')).toHaveCount(0);
  await snacks.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Start a thread' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Start thread' }).click();
  await expect(panel(page, 'Yes! I can bring snacks.')).toBeVisible();
});

test('a thread is a conversation like any other: replies, reactions, mentions, edits and files', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => m.threads());
  await row(page, 'Yes! I can bring snacks.').getByRole('button', { name: /^Who brings what/ }).click();
  const p = panel(page, 'Who brings what');
  const list = messages(page, 'Who brings what');
  const box = p.getByLabel('Reply in “Who brings what”');
  const crisps = list.locator('li.msg', { has: page.locator('.text', { hasText: 'I have crisps' }) });
  await crisps.focus();
  await page.keyboard.press('r');
  await expect(box).toBeFocused();
  await box.pressSequentially('Thanks @sam');
  await p.getByRole('option', { name: /Sam/ }).click();
  await box.press('Enter');
  const mine = list.locator('li.msg', { hasText: 'Thanks' });
  await expect(mine.locator('.reply-preview')).toContainText('I have crisps');
  await expect(mine.getByText('@Sam')).toBeVisible();
  // Once it's sent (an edit before that rewrites it in place).
  await expect(mine.getByText(/Sending/)).toHaveCount(0);
  // Something else happening in the thread leaves the box alone.
  await box.fill('half a sen');
  await mock(page, (m) => m.incoming({ channel: 'Who brings what', text: 'And ice' }));
  await expect(list.getByText('And ice')).toBeVisible();
  await expect(box).toHaveValue('half a sen');
  await expect(box).toBeFocused();
  await box.fill('');
  await box.press('ArrowUp');
  const edit = p.getByLabel('Edit message');
  await expect(edit).toBeFocused();
  await edit.press('End');
  await edit.pressSequentially(' again');
  await edit.press('Enter');
  await expect(mine).toContainText('(edited)');
  await crisps.focus();
  await page.keyboard.press('+');
  await page.getByRole('group', { name: 'Pick a reaction' }).getByRole('button', { name: 'React with 👍' }).click();
  await expect(crisps.getByRole('button', { name: /^👍 1/ })).toBeVisible();
  await p.locator('input[type=file]').setInputFiles({ name: 'list.pdf', mimeType: '', buffer: Buffer.from('%PDF-1.7 x') });
  await expect(p.getByText('list.pdf')).toBeVisible();
  // It's in the thread's box, not the channel's.
  await expect(page.locator('.chat').getByText('list.pdf')).toHaveCount(0);
  await box.press('Enter');
  await expect(list.getByRole('button', { name: 'Save list.pdf' })).toBeVisible();
  await expect(general(page).getByText('Thanks')).toHaveCount(0);
});

test('unread threads show quietly under their channel until they are read', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => m.threads());
  const nav = page.getByRole('navigation', { name: 'Channels and direct messages' });
  await expect(row(page, 'Yes! I can bring snacks.').locator('.thread-chip')).toBeVisible();
  await expect(nav.getByRole('button', { name: /^Thread: / })).toHaveCount(0);
  await mock(page, (m) => m.incoming({ channel: 'Who brings what', text: 'And napkins', mentionMe: true }));
  const link = nav.getByRole('button', { name: 'Thread: Who brings what, mentions you' });
  await expect(link).toBeVisible();
  await expect(page.getByRole('button', { name: 'Threads, 1 unread' })).toBeVisible();
  await link.click();
  await expect(messages(page, 'Who brings what').getByText('And napkins')).toBeVisible();
  await expect(nav.getByRole('button', { name: 'Thread: Who brings what', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(nav.getByRole('button', { name: /^Thread: / })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Threads', exact: true })).toBeVisible();
});

test('the list of threads: active and older, by keyboard, one panel at a time', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => m.threads());
  const button = page.getByRole('button', { name: 'Threads', exact: true });
  await button.focus();
  await page.keyboard.press('Enter');
  const list = page.getByRole('complementary', { name: 'Threads', exact: true });
  await expect(list.getByRole('list', { name: 'Older' })).toContainText('Find a date for the summer party');
  await expect(page.getByRole('complementary', { name: 'Members' })).toHaveCount(0);
  const active = list.getByRole('list', { name: 'Active' }).getByRole('button');
  await expect(active).toHaveCount(5);
  await expect(active.first()).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(list).toHaveCount(0);
  await expect(button).toBeFocused();

  await page.keyboard.press('Enter');
  await page.keyboard.press('ArrowDown');
  await expect(active.nth(1)).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(list).toHaveCount(0);
  await expect(page.locator('.thread-panel')).toHaveCount(1);
  await page.keyboard.press('Control+f');
  await expect(page.locator('.thread-panel')).toHaveCount(0);
  await expect(page.getByRole('complementary', { name: 'Search' })).toBeVisible();
  await page.getByRole('button', { name: 'Show members' }).click();
  await expect(page.getByRole('complementary')).toHaveCount(2);
  await expect(page.getByRole('complementary', { name: 'Members' })).toBeVisible();
});

test('a search finds what was said in a thread and goes there', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => m.threads());
  await expect(row(page, 'Yes! I can bring snacks.').locator('.thread-chip')).toBeVisible();
  await page.keyboard.press('Control+f');
  const search = page.getByRole('complementary', { name: 'Search' });
  await search.getByRole('textbox', { name: 'Search messages' }).fill('longer screw');
  await search.locator('.hit').click();
  const found = messages(page, 'Fix the wobbly table before Saturday').locator('li.msg', { hasText: 'Needs a longer screw.' });
  await expect(found).toBeFocused();
  // The search is still there behind it.
  await page.keyboard.press('Escape');
  await expect(search).toBeVisible();
});

test('the header of a task: status, person and due date by keyboard', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => m.threads());
  await row(page, 'Yes! I can bring snacks.').getByRole('button', { name: /^Who brings what/ }).click();
  const p = panel(page, 'Who brings what');
  await p.getByRole('button', { name: 'Make this a task' }).focus();
  await page.keyboard.press('Enter');
  const status = p.getByRole('button', { name: 'Status: Open' });
  await status.focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('menuitem', { name: 'In progress' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(p.getByRole('button', { name: 'Status: In progress' })).toBeVisible();
  await expect(messages(page, 'Who brings what').getByText('You started this')).toBeVisible();

  await p.getByRole('button', { name: 'Assign to someone' }).focus();
  await page.keyboard.press('Enter');
  const who = page.getByRole('dialog', { name: 'Who does this?' });
  await expect(who.getByLabel('Find people')).toBeFocused();
  await page.keyboard.type('sam');
  await page.keyboard.press('ArrowDown');
  await expect(who.getByRole('button', { name: /^Sam/ })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(p.getByRole('button', { name: 'Assigned to Sam' })).toBeVisible();

  const due = p.getByRole('button', { name: 'Add a due date' });
  await due.focus();
  await page.keyboard.press('Enter');
  const day = p.getByLabel('Due date');
  await expect(day).toBeFocused();
  // Esc leaves the date alone, and the thread open.
  await page.keyboard.press('Escape');
  await expect(due).toBeFocused();
  await page.keyboard.press('Enter');
  await day.fill('2099-01-05');
  await page.keyboard.press('Enter');
  await expect(p.getByRole('button', { name: /^Due .*2099/ })).toBeFocused();
  await p.getByRole('button', { name: /^Due .*2099/ }).click();
  await day.fill('2020-01-05');
  await p.getByRole('button', { name: 'Save' }).click();
  await p.getByRole('button', { name: /^Overdue: .*2020/ }).click();
  await p.getByRole('button', { name: 'Remove' }).click();
  await expect(p.getByRole('button', { name: 'Add a due date' })).toBeVisible();
});

test('a due date is the same day for readers far apart', async ({ browser }) => {
  for (const timezoneId of ['Pacific/Pago_Pago', 'Pacific/Kiritimati']) {
    const context = await browser.newContext({ timezoneId, locale: 'en-GB' });
    const page = await context.newPage();
    await openSeeded(page, DEV);
    await page.evaluate(() => {
      const m = window.__poochMock!;
      m.threads();
      const c = m.communities.get(m.order[0])!;
      m.taskBy(c.me.person.id, 'Keep the scores', { due: '2099-03-01' });
    });
    await page.getByRole('button', { name: 'Task board' }).click();
    await expect(card(page, 'Keep the scores'), timezoneId).toContainText('Due 1 Mar 2099');
    await context.close();
  }
});

test('the board by keyboard alone: go to a card, move it, and stay on it', async ({ page }) => {
  await openBoard(page);
  await expect(column(page, 'open').locator('.card')).toHaveCount(1);
  await column(page, 'open').locator('.open').focus();
  await page.keyboard.press('ArrowRight');
  const buy = card(page, 'Buy the expansion');
  await expect(buy.locator('.open')).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(buy.getByRole('button', { name: 'Move Buy the expansion' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('menuitem', { name: 'Move to Open' })).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(column(page, 'blocked').locator('.card')).toHaveCount(2);
  await expect(buy.locator('.open')).toBeFocused();
  await expect(page.locator('[role=status][aria-atomic]')).toHaveText('“Buy the expansion” moved to Blocked');
  // Esc in the menu moves nothing.
  await page.keyboard.press('Tab');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Escape');
  await expect(buy.getByRole('button', { name: 'Move Buy the expansion' })).toBeFocused();
  // The card opens its thread beside the board, and Esc comes back to it.
  await buy.locator('.open').focus();
  await page.keyboard.press('Enter');
  await expect(panel(page, 'Buy the expansion')).toBeVisible();
  await expect(messages(page, 'Buy the expansion').getByText('You marked this as blocked')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(buy.locator('.open')).toBeFocused();
});

test('dragging a card to another column', async ({ page }) => {
  await openBoard(page);
  await card(page, 'Buy the expansion').dragTo(column(page, 'done'));
  await expect(column(page, 'done')).toContainText('Buy the expansion');
  await expect(column(page, 'in progress').locator('.card')).toHaveCount(0);
  // Files dropped on the board go nowhere, and no message box is there.
  await expect(page.locator('#composer-input')).toHaveCount(0);
});

test('whose tasks, overdue in words, and old done ones folded', async ({ page }) => {
  await openBoard(page);
  await expect(card(page, 'Buy the expansion')).toContainText('Overdue: yesterday');
  await expect(card(page, 'Keep the scores')).toContainText('Agent');
  await expect(card(page, 'summer party')).toHaveCount(0);
  await board(page).getByRole('button', { name: 'Show 1 older' }).click();
  await expect(card(page, 'summer party')).toBeVisible();
  await board(page).getByRole('button', { name: 'Hide older' }).click();
  await expect(card(page, 'summer party')).toHaveCount(0);
  await board(page).getByRole('button', { name: 'Mine' }).click();
  await expect(board(page).locator('.card')).toHaveCount(1);
  await expect(card(page, 'Fix the wobbly table')).toBeVisible();
  // Back to the messages.
  await page.getByRole('button', { name: 'Task board' }).click();
  await expect(general(page)).toBeVisible();
});

test('offline, a card moves at once and stays there', async ({ page }) => {
  await openBoard(page);
  await mock(page, (m) => m.networkDown());
  await card(page, 'Buy the expansion').getByRole('button', { name: /^Move/ }).click();
  await page.getByRole('menuitem', { name: 'Move to Done' }).click();
  await expect(column(page, 'done')).toContainText('Buy the expansion');
  await mock(page, (m) => m.networkUp());
  await page.waitForTimeout(400);
  await expect(column(page, 'done')).toContainText('Buy the expansion');
});

test('800x600: the board stacks and a thread covers the messages', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 });
  await openBoard(page);
  const [open, doing] = [await column(page, 'open').boundingBox(), await column(page, 'in progress').boundingBox()];
  expect(doing!.y).toBeGreaterThan(open!.y);
  expect(open!.x + open!.width).toBeLessThanOrEqual(800);
  const done = card(page, 'Send everyone the address');
  await done.scrollIntoViewIfNeeded();
  await expect(done).toBeInViewport();
  await page.getByRole('button', { name: 'Task board' }).click();
  const chip = row(page, 'Yes! I can bring snacks.').getByRole('button', { name: /^Who brings what/ });
  await chip.click();
  const p = panel(page, 'Who brings what');
  const at = (await p.boundingBox())!;
  expect(Math.round(at.x + at.width)).toBe(800);
  expect(at.width).toBeGreaterThan(450);
  // What's behind it can't be reached.
  await expect(page.locator('#composer-input')).toBeHidden();
  await page.keyboard.press('Escape');
  await expect(chip).toBeFocused();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(800);
});

test('a channel with 500 threads stays quick', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => m.manyThreads(500));
  await expect(general(page).locator('.thread-chip').first()).toBeVisible();
  const started = Date.now();
  await page.getByRole('button', { name: 'Threads', exact: true }).click();
  const list = page.getByRole('complementary', { name: 'Threads', exact: true });
  await expect(list.getByRole('button', { name: /^Thread 500/ })).toBeVisible();
  await list.getByRole('button', { name: /^Thread 500/ }).click();
  await expect(panel(page, 'Thread 500')).toBeVisible();
  expect(Date.now() - started).toBeLessThan(5000);
});
