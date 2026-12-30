// Who's really who (spike 14), in a real browser: comparing numbers with the
// mouse and with the keyboard alone, in a big and a small window, and the
// words about people who look like somebody you checked. Screenshots go to
// docs/ui/screens.
import { fileURLToPath } from 'node:url';
import type { Locator, Page } from '@playwright/test';
import { expect, messages, openSeeded, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));
const NUMBER = /^\d{5}( \d{5}){11}$/;
const NOT_ANA = 'This is not the Ana you checked.';
const BIG = { width: 1240, height: 800 };
const SMALL = { width: 800, height: 600 };

const membersOf = (page: Page) => page.getByRole('complementary', { name: 'Members' });
const rowOf = (page: Page, text: string) => messages(page, '#general').getByRole('listitem').filter({ hasText: text });

/** Somebody's ID in the pretend data. */
const idOf = (page: Page, name: string) =>
  page.evaluate((n) => {
    const m = window.__poochMock!;
    return m.communities.get(m.order[0])!.members.find((x) => x.profile_name === n)!.person.id;
  }, name);

/** You compared numbers with somebody before. */
async function checked(page: Page, name: string, matched = true) {
  const member = await idOf(page, name);
  await page.evaluate(
    async ([id, yes]) => {
      const m = window.__poochMock!;
      await m.handle('set_check', { community: m.order[0], member: id, matched: yes });
    },
    [member, matched] as const,
  );
}

/** Presses Tab until `to` has the focus. */
async function tabTo(page: Page, to: Locator, key = 'Tab') {
  for (let i = 0; i < 25; i++) {
    if (await to.evaluate((el) => el === document.activeElement).catch(() => false)) return;
    await page.keyboard.press(key);
  }
  await expect(to).toBeFocused();
}

test('the numbers match: a mark wherever their name is, and it can be taken back', async ({ page }) => {
  await openSeeded(page);
  const members = membersOf(page);
  await members.getByRole('button', { name: /^Sam, / }).click();
  const card = members.getByRole('group', { name: "Sam's card" });
  await card.getByRole('button', { name: 'Show safety number' }).click();
  await expect(card.getByText(NUMBER)).toBeVisible();
  await card.getByRole('button', { name: 'The numbers match' }).click();
  await expect(card.getByText(/^You compared numbers with Sam on \d+ \w+\.$/)).toBeVisible();
  await expect(members.getByRole('button', { name: /^Sam, .*checked by you/ })).toBeVisible();
  await expect(rowOf(page, 'Around 6 works for me.').locator('.meta .checked')).toBeVisible();
  // In search, and where you pick people.
  await page.keyboard.press('Control+f');
  const search = page.getByRole('complementary', { name: 'Search' });
  await search.getByRole('textbox', { name: 'Search messages' }).fill('works');
  await expect(search.locator('.hit').first().locator('.checked')).toBeVisible();
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Message someone' }).click();
  await expect(page.getByRole('dialog', { name: 'Message someone' }).locator('li', { hasText: 'Sam' }).locator('.checked')).toBeVisible();
  await page.keyboard.press('Escape');

  if (!(await card.isVisible())) await members.getByRole('button', { name: /^Sam, / }).click();
  await card.getByRole('button', { name: 'Take the mark back' }).click();
  await expect(card.getByRole('button', { name: 'Show safety number' })).toBeFocused();
  await expect(page.locator('.checked')).toHaveCount(0);
});

test('by keyboard, in the member list: compare, "They don\'t match", compare again', async ({ page }) => {
  await openSeeded(page);
  const members = membersOf(page);
  const sam = members.getByRole('button', { name: /^Sam, / });
  await sam.focus();
  await page.keyboard.press('Enter');
  const card = members.getByRole('group', { name: "Sam's card" });
  await tabTo(page, card.getByRole('button', { name: 'Show safety number' }));
  await page.keyboard.press('Enter');
  await expect(card.getByRole('group', { name: 'Safety number' })).toBeFocused();
  await tabTo(page, card.getByRole('button', { name: "They don't match" }));
  await page.keyboard.press('Enter');
  const said = card.getByRole('group', { name: 'Your comparison' });
  await expect(said).toBeFocused();
  await expect(said).toContainText("The numbers didn't match on");
  await expect(said).toContainText("Don't share anything private with them here.");
  await expect(sam).toHaveAccessibleName(/Numbers didn't match/);
  await tabTo(page, card.getByRole('button', { name: 'Compare again' }));
  await page.keyboard.press('Enter');
  await tabTo(page, card.getByRole('button', { name: 'The numbers match' }));
  await page.keyboard.press('Enter');
  await expect(sam).toHaveAccessibleName(/checked by you/);
  await expect(sam).not.toHaveAccessibleName(/didn't match/);
  await page.keyboard.press('Escape');
  await expect(sam).toBeFocused();
});

for (const size of [BIG, SMALL]) {
  test(`by keyboard, from a message, at ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size);
    await openSeeded(page);
    const row = rowOf(page, 'Around 6 works for me.');
    await row.focus();
    await page.keyboard.press('Shift+F10');
    const item = page.getByRole('menuitem', { name: 'Compare numbers with Sam' });
    await tabTo(page, item, 'ArrowDown');
    await page.keyboard.press('Enter');
    const dialog = page.getByRole('dialog', { name: 'Is this really Sam?' });
    const show = dialog.getByRole('button', { name: 'Show safety number' });
    await tabTo(page, show);
    await page.keyboard.press('Enter');
    await expect(dialog.getByText(NUMBER)).toBeInViewport({ ratio: 1 });
    const match = dialog.getByRole('button', { name: 'The numbers match' });
    await tabTo(page, match);
    await expect(match).toBeInViewport({ ratio: 1 });
    await page.keyboard.press('Enter');
    await expect(dialog.getByRole('group', { name: 'Your comparison' })).toBeFocused();
    await expect(dialog.getByText(/^You compared numbers with Sam on/)).toBeInViewport({ ratio: 1 });
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(row.locator('.meta .checked')).toBeVisible();
    await expect(row).toHaveAccessibleName(/checked by you/);
  });

  test(`somebody with a checked person's name, everywhere, at ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size);
    await openSeeded(page);
    await expect(page.locator('.caution, .careful')).toHaveCount(0);
    await checked(page, 'Ana');
    const kit = await idOf(page, 'Аna');

    // Beside what they wrote.
    const flag = 'Not the one you checked';
    await expect(rowOf(page, 'Count me in').locator('.meta')).toContainText(flag);

    // Search and "For you".
    await page.keyboard.press('Control+f');
    const search = page.getByRole('complementary', { name: 'Search' });
    await search.getByRole('textbox', { name: 'Search messages' }).fill('count me');
    await expect(search.locator('.hit')).toContainText(flag);
    await page.keyboard.press('Escape');
    await page.evaluate((from) => void window.__poochMock!.incoming({ from, text: 'hey, it is me', mentionMe: true }), kit);
    await page.getByRole('button', { name: 'For you', exact: true }).click();
    const forYou = page.getByRole('complementary', { name: 'For you' });
    await expect(forYou.getByRole('button', { name: /hey, it is me/ })).toContainText(flag);
    await page.keyboard.press('Escape');

    // A new message.
    await page.getByRole('button', { name: 'Message someone' }).click();
    const dm = page.getByRole('dialog', { name: 'Message someone' });
    await expect(dm.locator('li', { hasText: 'Аna' })).toContainText(flag);
    await expect(dm.getByRole('status')).toBeEmpty();
    await dm.getByRole('checkbox', { name: /^Аna/ }).check();
    await expect(dm.getByRole('status')).toContainText(NOT_ANA);
    await dm.getByRole('checkbox', { name: /^Аna/ }).uncheck();
    await dm.getByRole('checkbox', { name: /^Ana/ }).check();
    await expect(dm.getByRole('status')).toBeEmpty();
    await page.keyboard.press('Escape');

    // A channel that only some can read.
    await page.getByRole('button', { name: 'Create channel' }).first().click();
    const make = page.getByRole('dialog', { name: 'Create a channel' });
    await make.getByRole('radio', { name: /Only some people/ }).check();
    await make.getByRole('checkbox', { name: /^Аna/ }).check();
    await expect(make.getByRole('status')).toContainText(NOT_ANA);
    await page.keyboard.press('Escape');

    // A role.
    await rowOf(page, 'Count me in').focus();
    await page.keyboard.press('Shift+F10');
    await page.getByRole('menuitem', { name: /^Change role of Аna/ }).click();
    await expect(page.getByRole('dialog', { name: /role$/ })).toContainText(NOT_ANA);
    await page.keyboard.press('Escape');

    // A task.
    await page.evaluate(() => window.__poochMock!.threads());
    await page.getByRole('button', { name: 'Task board' }).click();
    await page.getByRole('region', { name: 'Tasks in #general' }).getByRole('button', { name: /^Buy the expansion/ }).click();
    await page.getByRole('button', { name: /^Assign/ }).click();
    const assign = page.getByRole('dialog', { name: 'Who does this?' });
    await expect(assign.getByRole('button', { name: /^Аna/ })).toContainText(NOT_ANA);
    await expect(assign.getByRole('button', { name: /^Ana/ })).not.toContainText(NOT_ANA);
  });
}

test('names made to look like the mark are pointed out; the mark is a drawing', async ({ page }) => {
  await openSeeded(page);
  const kit = await idOf(page, 'Аna');
  await checked(page, 'Sam');
  await page.evaluate((id) => void window.__poochMock!.memberRenames(id, 'Sam ✅ (checked)'), kit);
  const fake = rowOf(page, 'Count me in').locator('.meta');
  await expect(fake).toContainText('Misleading name');
  await expect(fake.locator('.checked')).toHaveCount(0);
  await expect(rowOf(page, 'Around 6 works for me.').locator('.meta .checked svg')).toBeVisible();
});

for (const theme of ['dark', 'light'] as const) {
  test(`screenshots (${theme})`, async ({ page }) => {
    await page.clock.setSystemTime(new Date(2026, 11, 27, 20, 12));
    await openSeeded(page, `/?theme=${theme}`);
    await expect(rowOf(page, 'Around 6 works for me.')).toBeVisible();
    const members = membersOf(page);
    const shot = async (name: string) => {
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}${name}-${theme}.png` });
    };
    const ana = members.getByRole('button', { name: /^Ana, / });
    const card = members.getByRole('group', { name: /'s card$/ });
    await ana.click();
    await card.getByRole('button', { name: 'Show safety number' }).click();
    await shot('check-number');
    await card.getByRole('button', { name: 'The numbers match' }).click();
    await expect(card.getByText(/^You compared numbers with Ana/)).toBeVisible();
    await shot('check-matched');
    await ana.click();
    await members.getByRole('button', { name: /^Аna, / }).click();
    await expect(card.getByText(NOT_ANA)).toBeVisible();
    await shot('check-lookalike');
    await members.getByRole('button', { name: /^Аna, / }).click();

    const sam = members.getByRole('button', { name: /^Sam, / });
    await sam.click();
    await card.getByRole('button', { name: 'Show safety number' }).click();
    await card.getByRole('button', { name: "They don't match" }).click();
    await shot('check-differs');
    await sam.click();

    await page.getByRole('button', { name: 'Message someone' }).click();
    await page.getByRole('checkbox', { name: /^Аna/ }).check();
    await shot('check-new-message');
    await page.keyboard.press('Escape');
    await members.getByRole('button', { name: /^Аna, / }).click();
    await card.getByRole('button', { name: 'Change role' }).click();
    await shot('check-role');
    await page.keyboard.press('Escape');
    await page.evaluate(() => window.__poochMock!.threads());
    await page.getByRole('button', { name: 'Task board' }).click();
    await page.getByRole('region', { name: 'Tasks in #general' }).getByRole('button', { name: /^Buy the expansion/ }).click();
    await page.getByRole('button', { name: /^Assign/ }).click();
    await expect(page.getByRole('dialog', { name: 'Who does this?' }).getByText(NOT_ANA)).toBeVisible();
    await shot('check-assign');
    await page.keyboard.press('Escape');

    await page.setViewportSize(SMALL);
    await openSeeded(page, `/?theme=${theme}`);
    await checked(page, 'Ana');
    await rowOf(page, 'Count me in').focus();
    await page.keyboard.press('Shift+F10');
    await page.getByRole('menuitem', { name: /^Compare numbers with/ }).click();
    await page.getByRole('button', { name: 'Show safety number' }).click();
    await shot('check-small');
  });
}
