// Private conversations in a real browser: with the keyboard, in small
// tiles, and as pictures of every state to look at (docs/ui/screens, not in
// the repository).
import { fileURLToPath } from 'node:url';
import type { Locator, Page } from '@playwright/test';
import { expect, messages, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));

const SIZES = { wide: [1240, 800], half: [632, 850], small: [480, 320] } as const;
type Size = keyof typeof SIZES;

async function open(page: Page, query = '', size: Size = 'wide') {
  const [width, height] = SIZES[size];
  await page.setViewportSize({ width, height });
  await page.clock.setSystemTime(new Date(2026, 11, 21, 20, 12));
  await page.goto(`/?private${query}`);
  await expect(messages(page, '#general')).toBeVisible();
}

/** Opens a conversation through the app: in a small tile the list of them
 * may be out of sight. */
async function talk(page: Page, which: 'sam' | 'group' | 'agent'): Promise<Locator> {
  const label = await page.evaluate((w) => {
    const m = window.__poochMock!;
    const c = m.communities.get(m.order[0])!;
    const dms = c.channels.filter((x) => x.kind === 'dm');
    const ch = dms.find((x) => (w === 'agent' ? !x.private : !!x.private && x.members.length === (w === 'sam' ? 2 : 3)))!;
    m.goTo(ch.id);
    return ch.label;
  }, which);
  const list = messages(page, label);
  await expect(list).toBeVisible();
  return list;
}

/** A conversation with something of everything in it. */
async function lively(page: Page) {
  await page.evaluate(async () => {
    const m = window.__poochMock!;
    const c = m.communities.get(m.order[0])!;
    const ch = c.channels.find((x) => x.label === '@Sam')!;
    const sam = c.members.find((x) => x.profile_name === 'Sam')!.person.id;
    const ask = (cmd: string, a: Record<string, unknown>) => m.handle(cmd, { community: c.info.id, channel: ch.id, ...a });
    const wait = () => new Promise((r) => setTimeout(r, 400));
    await ask('post', { message: { text: 'I do! Shall I bring it on Saturday?' } });
    await wait();
    const q = m.incoming({ channel: ch.id, from: sam, text: 'Yes please, and the expansion if you can find it.' });
    await ask('post', { message: { text: 'It is somewhere under the bed.', reply_to: { id: q.id } } });
    await wait();
    const mine = c.messages.get(ch.id)!.at(-1)!;
    await ask('edit', { target: { id: mine.id }, text: 'It is somewhere under the bed. Found it!' });
    await ask('react', { target: { id: q.id }, emoji: '👍', on: true });
    await wait();
  });
}

const mock = (page: Page, f: (m: NonNullable<Window['__poochMock']>) => unknown) =>
  page.evaluate(`(${f.toString()})(window.__poochMock)`);

async function fits(page: Page, size: Size) {
  const [width, height] = SIZES[size];
  expect(await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.scrollHeight])).toEqual([width, height]);
  const out = await page.locator('.chat').first().evaluate((chat) => {
    const right = chat.getBoundingClientRect().right;
    return [...chat.querySelectorAll('p, button, span')].filter((e) => {
      const r = e.getBoundingClientRect();
      return r.width > 1 && r.right > right + 1 && !e.closest('.sr-only, pre, table');
    }).map((e) => e.textContent);
  });
  expect(out).toEqual([]);
}

async function inside(page: Page, l: Locator) {
  const { width, height } = page.viewportSize()!;
  const b = (await l.boundingBox())!;
  expect(b.x).toBeGreaterThanOrEqual(0);
  expect(b.y).toBeGreaterThanOrEqual(0);
  expect(b.x + b.width).toBeLessThanOrEqual(width);
  expect(b.y + b.height).toBeLessThanOrEqual(height);
}

test('a conversation with the keyboard alone', async ({ page }) => {
  await open(page);
  // Find Sam in "Jump to".
  await page.keyboard.press('Control+k');
  await page.keyboard.type('sam');
  await page.keyboard.press('Enter');
  const list = messages(page, '@Sam');
  await expect(list).toBeVisible();
  const box = page.getByRole('textbox', { name: 'Message Sam' });
  await expect(box).toBeFocused();
  await page.keyboard.type('by hand');
  await page.keyboard.press('Enter');
  const row = list.locator('li.msg', { hasText: 'by hand' });
  await expect(row.getByTitle('Sent')).toBeVisible();
  await expect(row).toHaveAccessibleName(/, sent$/);
  // Change it, answer the one before, and delete.
  await page.keyboard.press('ArrowUp');
  await page.getByRole('textbox', { name: 'Edit message' }).fill('by keys');
  await page.keyboard.press('Enter');
  const now = list.locator('li.msg', { hasText: 'by keys' });
  await expect(now).toContainText('(edited)');
  await expect(now).toBeFocused();
  await page.keyboard.press('Delete');
  const dialog = page.getByRole('dialog', { name: 'Delete this message?' });
  await expect(dialog.getByRole('button', { name: 'Cancel' })).toBeFocused();
  await expect(dialog.getByRole('button', { name: 'For everybody' })).toBeEnabled();
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  await page.keyboard.press('Enter');
  await expect(now).toHaveCount(0);
});

for (const size of ['half', 'small'] as const) {
  test(`everything fits: ${size}`, async ({ page }) => {
    await open(page, '', size);
    const list = await talk(page, 'sam');
    await lively(page);
    await fits(page, size);
    await inside(page, page.getByRole('textbox', { name: 'Message Sam' }));
    await list.locator('li.msg', { hasText: 'Found it!' }).focus();
    await page.keyboard.press('Delete');
    const dialog = page.getByRole('dialog');
    await expect(dialog.getByRole('button', { name: 'For everybody' })).toBeEnabled();
    await inside(page, dialog);
    const body = dialog.getByRole('button', { name: 'For everybody' });
    await body.scrollIntoViewIfNeeded();
    await inside(page, body);
    await page.keyboard.press('Escape');
    await mock(page, (m) => m.banBy([...m.communities.values()][0].members.find((x) => x.profile_name === 'Sam')!.person.id));
    const why = page.getByText("Sam isn't in this community any more, so you can't write here.");
    await expect(why).toBeVisible();
    await inside(page, why);
    await fits(page, size);
  });
}

for (const theme of ['light', 'dark'] as const) {
  for (const size of ['wide', 'half', 'small'] as const) {
    test(`pictures: ${theme}, ${size}`, async ({ page }) => {
      test.slow();
      let n = 0;
      const shot = async (name: string) => {
        n++;
        await page.mouse.move(0, 0);
        await page.screenshot({ path: `${DIR}private-${String(n).padStart(2, '0')}-${name}-${size}-${theme}.png` });
      };
      await open(page, `&theme=${theme}`, size);
      let list = await talk(page, 'sam');
      await lively(page);
      await expect(list.getByTitle('Sent')).toHaveCount(2);
      await shot('two-people');
      await list.locator('li.msg', { hasText: 'Found it!' }).hover();
      await page.screenshot({ path: `${DIR}private-${String(++n).padStart(2, '0')}-hover-${size}-${theme}.png` });

      // On its way, and not sent.
      await mock(page, (m) => m.sendFails("It couldn't be sent within 90 days."));
      const box = page.getByRole('textbox', { name: 'Message Sam' });
      await box.fill('Are you still coming?');
      await box.press('Enter');
      await expect(list.getByText(/^Not sent/)).toBeVisible();
      await mock(page, (m) => m.networkDown());
      await box.fill('I am on the train, more later.');
      await box.press('Enter');
      await expect(list.getByText('Sending… (waiting to connect)')).toBeVisible();
      await shot('offline-and-not-sent');
      await mock(page, (m) => m.networkUp());
      await expect(list.getByText('Sending…')).toHaveCount(0);

      // Deleting: yours, somebody else's.
      const press = async (text: string) => {
        // (The first: an answer to it quotes it.)
        await list.locator('li.msg', { hasText: text }).first().focus();
        await page.keyboard.press('Delete');
        await expect(page.getByRole('dialog').getByRole('button', { name: /^(Delete|For everybody)$/ })).toBeEnabled();
      };
      await press('Found it!');
      await shot('delete-yours');
      await page.keyboard.press('Escape');
      await press('the expansion if you can');
      await shot('delete-theirs');
      await page.keyboard.press('Escape');

      // What isn't all there.
      await page.evaluate(() => {
        const m = window.__poochMock!;
        const c = [...m.communities.values()][0];
        const ch = c.channels.find((x) => x.label === '@Sam')!;
        const sam = c.members.find((x) => x.profile_name === 'Sam')!.person.id;
        const say = (text: string) => m.incoming({ channel: ch.id, from: sam, text }).id;
        m.marked(say('x'), { note: "The text of this message didn't arrive." }, '');
        m.marked(say('x'), { note: 'This needs a newer version of Pooch.' }, '');
        m.marked(say('See you at six.'), {
          warning: "Sam's device sent two different messages as the same one. Others may have got something else.",
          details: ["Something before this message isn't on this device."],
        });
        m.missing(ch.id, "3 messages in this conversation didn't reach this device.");
      });
      await expect(list.getByText('See you at six.')).toBeVisible();
      await shot('not-all-there');
      await list.locator('li.msg', { hasText: 'See you at six.' }).click({ button: 'right' });
      await page.getByRole('menuitem', { name: 'Details' }).click();
      await expect(page.getByRole('dialog', { name: 'Message details' })).toBeVisible();
      await shot('details');
      await page.keyboard.press('Escape');

      // A group, one of them gone; then nobody is left.
      list = await talk(page, 'group');
      await shot('group');
      await mock(page, (m) => {
        const c = [...m.communities.values()][0];
        m.banBy(c.members.find((x) => x.profile_name === 'Sam')!.person.id);
      });
      await expect(page.getByText(/gets nothing\.$/)).toBeVisible();
      await shot('group-one-gone');
      await talk(page, 'sam');
      await expect(page.getByRole('textbox', { name: 'Message Sam' })).toHaveCount(0);
      await shot('nobody-left');
      await mock(page, (m) => {
        const c = [...m.communities.values()][0];
        m.unbanBy(c.members.find((x) => x.profile_name === 'Sam')!.person.id);
        m.notYet = ['Sam'];
        m.privateChanged();
      });
      await expect(page.getByText('Your messages wait until Sam opens Pooch.')).toBeVisible();
      await shot('has-to-open-pooch');

      // With an agent in it, and one where nothing is written yet.
      await talk(page, 'agent');
      await expect(page.getByText(/can see that this conversation exists/)).toBeVisible();
      await shot('with-an-agent');
      await page.locator('button[aria-label="Message someone"]').evaluate((b) => (b as HTMLElement).click());
      const pick = page.getByRole('dialog', { name: 'Message someone' });
      await pick.getByLabel(/helper/).check();
      await shot('new-with-agent');
      await pick.getByLabel(/helper/).uncheck();
      await pick.getByLabel(/Ana/).first().check();
      await pick.getByRole('button', { name: 'Start message' }).click();
      await expect(page.getByText('No messages yet. Say hello!')).toBeVisible();
      await shot('new-and-empty');

      // What was lost, and what can't be opened.
      await mock(page, (m) => m.privateNews({ lines: ['3 private messages waited too long for this device and are gone.', '1 private message couldn’t be opened.'], trouble: null }));
      const news = page.getByRole('button', { name: /^Private messages/ });
      await expect(news).toBeAttached();
      await shot('something-lost');
      await news.evaluate((b) => (b as HTMLElement).click());
      await shot('something-lost-dialog');
      await page.getByRole('button', { name: 'OK', exact: true }).click();
      await expect(news).toHaveCount(0);
      await mock(page, (m) => m.damage());
      await expect(news).toBeAttached();
      await shot('damaged');
      await news.evaluate((b) => (b as HTMLElement).click());
      await shot('damaged-dialog');
    });
  }
}
