// Recovery codes (spike 17), in a real browser: saving one, going without,
// replacing it, getting back in with it and every way that can fail, what
// your devices changed, and a device that was signed out. By keyboard, in
// the smallest window, and with a look at where the code must not be.
import { fileURLToPath } from 'node:url';
import type { Locator, Page } from '@playwright/test';
import { BUILT, expect, messages, openSeeded, saveCode, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));
const SMALL = { width: 760, height: 500 };
const LARGE = { width: 1240, height: 800 };

type Mock = NonNullable<Window['__poochMock']>;
const mock = <T>(page: Page, what: (m: Mock) => T) => page.evaluate(`(${what.toString()})(window.__poochMock)`) as Promise<T>;
const dialog = (page: Page, name: string | RegExp) => page.getByRole('dialog', { name });
const show = (page: Page) => dialog(page, 'Save your recovery code');

/** All of it is in the window: no button hidden, no text cut off, and
 * nothing that scrolls but what is meant to. */
async function fits(page: Page, box: Locator) {
  const size = page.viewportSize()!;
  await expect(box).toBeVisible();
  const r = (await box.boundingBox())!;
  expect(r.x).toBeGreaterThanOrEqual(0);
  expect(r.y).toBeGreaterThanOrEqual(0);
  expect(r.x + r.width).toBeLessThanOrEqual(size.width);
  expect(r.y + r.height).toBeLessThanOrEqual(size.height);
  for (const b of await box.locator('button:not(.scroll button), input').all()) await expect(b).toBeInViewport({ ratio: 1 });
  const over = await box.evaluate((el) =>
    [el, ...el.querySelectorAll<HTMLElement>('*')]
      .filter((x) => !x.closest('svg') && !['INPUT', 'TIME'].includes(x.tagName) && !x.classList.contains('sr-only'))
      .filter((x) => x.scrollWidth > x.clientWidth + 1 && x.clientWidth > 0 || (!x.closest('.scroll') && getComputedStyle(x).overflowY === 'auto' && x.scrollHeight > x.clientHeight + 1))
      .map((x) => `${x.tagName}.${x.className} ${x.scrollWidth}x${x.scrollHeight} in ${x.clientWidth}x${x.clientHeight}`),
  );
  expect(over).toEqual([]);
}

/** No part of the code anywhere it could stay. */
async function nowhere(page: Page, code: string) {
  const found = await page.evaluate((parts) => {
    const kept = [JSON.stringify({ ...localStorage }), JSON.stringify({ ...sessionStorage }), document.cookie, location.href, JSON.stringify(history.state)];
    const m = window.__poochMock!;
    const fields = [...document.querySelectorAll<HTMLInputElement>('input, textarea')].map((x) => x.value);
    const all = [...kept, ...fields, document.documentElement.outerHTML, document.title, JSON.stringify([m.prefs, m.calls, m.notifications, m.titles])];
    return parts.filter((p) => all.some((x) => x.toUpperCase().includes(p)));
  }, code.split('-'));
  expect(found).toEqual([]);
}

async function join(page: Page, query = '') {
  await page.goto(`/?fresh${query}`);
  await page.getByRole('button', { name: /Join with a link/ }).click();
  await page.getByLabel('Invite link').fill('https://pooch.chat/join#Zx8Qk2mP0aB7');
  await page.getByRole('button', { name: 'Join', exact: true }).click();
  await expect(show(page)).toBeVisible();
}

/** Up to the button that says what is typed is all. */
async function enter(page: Page, sheet: { code: string; address: string }) {
  await page.getByLabel('Community address or invite link').fill(sheet.address);
  await page.getByLabel('Your recovery code').fill(sheet.code);
  await page.getByRole('button', { name: 'Continue' }).click();
}

async function lost(page: Page, query = '') {
  await page.goto(`/?fresh${query}`);
  await page.getByRole('button', { name: 'Get back in with your code' }).click();
  return mock(page, (m) => m.lostSheet());
}

for (const size of [LARGE, SMALL]) {
  test.describe(`${size.width}x${size.height}`, () => {
    test.beforeEach(({ page }) => page.setViewportSize(size));

    test('after joining: save the code, by keyboard, and it is nowhere afterwards', async ({ page, context }) => {
      await context.grantPermissions(['clipboard-read', 'clipboard-write']);
      await join(page);
      const box = show(page);
      await expect(box).toContainText('If you lose all your devices, this code is the only way back into Climbing crew as you.');
      await expect(box).toContainText('Whoever has it can take over your account, so keep it like a house key.');
      await fits(page, box);
      const copy = box.getByRole('button', { name: 'Copy' });
      await expect(copy).toBeFocused();
      const code = (await box.locator('.code code').allTextContents()).join('-');
      expect(code).toMatch(/^[0-9A-Z]{4}(-[0-9A-Z]{4}){7}$/);

      await page.keyboard.press('Enter');
      await expect(box.getByRole('button', { name: 'Copied' })).toBeFocused();
      const clip = await page.evaluate(() => navigator.clipboard.readText());
      expect(clip).toContain(code);
      expect(clip).toMatch(/pooch-at:[0-9a-f]{64}/);
      await expect(box.getByText("Then copy something else, because Pooch can't clear your clipboard.")).toBeVisible();
      await fits(page, box);

      await page.keyboard.press('Tab');
      await page.keyboard.press('Enter');
      await expect(box.getByText('Saved as “Pooch recovery code for Climbing crew.txt” in /home/you/Downloads.')).toBeVisible();
      await expect(box.getByText('if you lose this computer, you lose the file too')).toBeVisible();
      await fits(page, box);
      await box.getByRole('button', { name: 'Writing it on paper?' }).click();
      await expect(box.getByText(/^pooch-at:/)).toBeVisible();
      await fits(page, box);

      await box.getByRole('button', { name: "I've saved it" }).press('Enter');
      const check = dialog(page, 'Check what you saved');
      await expect(check.getByLabel('Part 3 of 8')).toBeFocused();
      // It isn't on this screen to copy it from.
      await expect(check).not.toContainText(code.split('-')[2]);
      await page.keyboard.type('zzzz');
      await page.keyboard.press('Tab');
      await page.keyboard.type(code.split('-')[5]);
      await page.keyboard.press('Enter');
      await expect(check.getByRole('alert')).toHaveText("Part 3 doesn't match the code. Look at what you saved.");
      await expect(check.getByLabel('Part 3 of 8')).toBeFocused();
      await fits(page, check);
      await page.keyboard.press('Control+a');
      await page.keyboard.type(` ${code.split('-')[2].toLowerCase()} `);
      await page.keyboard.press('Enter');
      await expect(check).toHaveCount(0);
      await expect(page.getByText('The file is still in your Downloads folder')).toBeVisible();
      await expect(page.getByRole('button', { name: 'Save your recovery code' })).toHaveCount(0);
      await nowhere(page, code);
      await page.reload();
      await page.waitForFunction(() => !!window.__poochMock?.prefs);
      await nowhere(page, code);
    });

    test('going without is asked twice, with Later both times, and is final', async ({ page }) => {
      await join(page);
      await show(page).getByRole('button', { name: "I don't want a code" }).click();
      const first = dialog(page, 'Go without a recovery code?');
      await expect(first.getByRole('button', { name: 'Save it now' })).toBeFocused();
      await expect(first.getByRole('button', { name: 'Later' })).toBeVisible();
      await fits(page, first);
      await first.getByRole('button', { name: 'Go without a code' }).click();
      const second = dialog(page, 'Are you sure?');
      await expect(second).toContainText("This can't be undone.");
      // Pressing Enter by mistake puts it off.
      await expect(second.getByRole('button', { name: 'Decide later' })).toBeFocused();
      await fits(page, second);
      await page.keyboard.press('Enter');
      await expect(second).toHaveCount(0);
      expect(await mock(page, (m) => m.calls.filter((c) => c.cmd === 'skip_code').length)).toBe(0);

      await page.getByRole('button', { name: 'Settings', exact: true }).click();
      await dialog(page, 'Settings').getByRole('button', { name: 'Save my code' }).click();
      await show(page).getByRole('button', { name: "I don't want a code" }).click();
      await first.getByRole('button', { name: 'Go without a code' }).click();
      await second.getByRole('button', { name: 'Delete the code for good' }).click();
      await expect(second).toHaveCount(0);
      await page.getByRole('button', { name: 'Settings', exact: true }).click();
      const code = page.getByRole('group', { name: 'Recovery code for Climbing crew' });
      await expect(code).toContainText('You chose to go without one');
      await expect(code).toContainText("There can't be another for Climbing crew.");
      await expect(code.getByRole('button')).toHaveCount(0);
    });

    test("the owner can't go without, and invites wait for the code", async ({ page }) => {
      await page.goto('/?fresh');
      await page.getByRole('button', { name: /Start a community/ }).click();
      await page.getByLabel('Community name').fill('Friday games');
      await page.getByRole('button', { name: 'Start community' }).click();
      await page.getByRole('button', { name: 'Go to Friday games' }).click();
      const box = show(page);
      await expect(box).toContainText("You can't invite anybody to Friday games until you've saved it.");
      await expect(box).toContainText('The community itself runs on this computer.');
      await expect(box.getByRole('button', { name: "I don't want a code" })).toHaveCount(0);
      await fits(page, box);
      await box.getByRole('button', { name: 'Later' }).click();
      await expect(page.getByRole('dialog')).toHaveCount(0);

      await page.locator('#community-menu-button').click();
      await page.getByRole('menuitem', { name: 'Invite people' }).click();
      const invite = dialog(page, 'Invite friends to Friday games');
      await expect(invite).toContainText('Save your recovery code first.');
      await expect(invite.getByLabel('Invite link')).toHaveCount(0);
      await fits(page, invite);
      await expect(invite.getByRole('button', { name: 'Save my code' })).toBeFocused();
      await page.keyboard.press('Enter');
      await saveCode(page);
      await expect(invite.getByLabel('Invite link')).toHaveValue(/pooch\.chat/);
    });

    test('replacing: waiting, done and refused are told apart', async ({ page }) => {
      await openSeeded(page);
      const old = await mock(page, (m) => m.communities.get(m.order[0])!.recovery.code);
      await mock(page, (m) => void (m.holdReplacing = true));
      const settings = async () => {
        await page.getByRole('button', { name: 'Settings', exact: true }).click();
        return page.getByRole('group', { name: 'Recovery code for Pack' });
      };
      await expect(await settings()).toContainText("Saved It isn't on this device any more.");
      await page.getByRole('button', { name: 'Replace my code' }).click();
      const ask = dialog(page, 'Replace your recovery code');
      const field = ask.getByLabel('Your code now');
      await expect(field).toBeFocused();
      for (const [typed, said] of [
        ['', 'Type your recovery code.'],
        [old.slice(0, -2), 'This has 30, so 2 are missing.'],
        [old.replace(/.$/, (c) => (c === '7' ? '8' : '7')), "There's a typing mistake somewhere in the code."],
        [await mock(page, (m) => m.communities.get(m.order[1])!.recovery.code), "That isn't your current code for this community."],
      ]) {
        await field.fill(typed);
        await field.press('Enter');
        await expect(ask.getByRole('alert')).toContainText(said);
        await expect(field).toBeFocused();
        await fits(page, ask);
      }
      await field.fill(old);
      await field.press('Enter');
      const waiting = dialog(page, 'Waiting for Pack');
      await expect(waiting).toContainText('Keep your old code for now.');
      await fits(page, waiting);
      await nowhere(page, old);
      await waiting.getByRole('button', { name: 'Close' }).last().click();
      await expect(await settings()).toContainText('Being replaced');
      await page.getByRole('button', { name: 'Show', exact: true }).click();
      await expect(waiting).toBeVisible();

      await mock(page, (m) => m.settleReplacing(false));
      const refused = dialog(page, 'Your code was not replaced');
      await expect(refused.getByRole('alert')).toContainText("Pack didn't take the new code.");
      await expect(refused.getByRole('button', { name: 'Try again' })).toBeFocused();
      await fits(page, refused);
      await page.keyboard.press('Enter');
      await expect(field).toBeFocused();
      await field.fill(old);
      await field.press('Enter');
      await expect(waiting).toBeVisible();

      await mock(page, (m) => m.settleReplacing(true));
      const done = dialog(page, 'Your old code is replaced');
      await expect(done).toContainText("The old one doesn't work any more.");
      await expect(done.getByRole('button', { name: 'Save my new code' })).toBeFocused();
      await fits(page, done);
      await page.keyboard.press('Enter');
      await fits(page, dialog(page, 'Save your new recovery code'));
      await saveCode(page);
      await expect(await settings()).toContainText('Saved');
    });

    test('getting back in, by keyboard, up to undoing what a thief did', async ({ page }) => {
      const sheet = await lost(page);
      const card = page.locator('.card');
      await expect(page.getByLabel('Community address or invite link')).toBeFocused();
      await fits(page, card);
      await page.keyboard.type(sheet.address);
      await page.keyboard.press('Tab');
      await page.keyboard.type(sheet.code.replaceAll('-', '').toLowerCase());
      await expect(card.getByText('32 of 32 letters and digits.')).toBeVisible();
      await page.keyboard.press('Enter');

      await expect(page.getByRole('heading', { name: 'Get back into Pack' })).toBeVisible();
      const go = page.getByRole('button', { name: 'Get back in', exact: true });
      await expect(go).toBeFocused();
      const what = page.getByRole('region', { name: 'What will happen' });
      for (const words of [
        "You are Jo. You're an admin of Pack, and that stays as it is.",
        'device-41c09b your first device',
        /device-9be27a added on /,
        'This computer becomes your only device there.',
        'Old direct messages. They stay on your old devices.',
        'You see what a new member would see.',
        'Your devices changed 8 things in Pack.',
      ]) {
        await expect(what).toContainText(words);
      }
      await expect(card).toContainText("This can't be undone. Your code is used up by it, and you get a new one.");
      await fits(page, card);
      // Nothing has happened yet.
      expect(await mock(page, (m) => m.calls.filter((c) => c.cmd === 'recover_finish').length)).toBe(0);
      await page.keyboard.press('Enter');

      const fresh = dialog(page, "You're back in. Save your new code");
      await expect(fresh).toContainText("The code you used doesn't work any more. This is your new one.");
      await expect(fresh).not.toContainText(sheet.code.split('-')[0]);
      await fits(page, fresh);
      await saveCode(page);

      const changes = dialog(page, 'What your devices changed');
      const rows = changes.getByRole('listitem');
      await expect(rows).toHaveCount(8);
      await expect(rows.nth(0)).toContainText('Removed Theo');
      await expect(rows.nth(0)).toContainText('They need a new invite link to come back.');
      await expect(rows.nth(0).getByRole('button')).toHaveCount(0);
      await expect(rows.nth(1)).toContainText(/Banned Ana\s*device-9be27a, /);
      await expect(rows.nth(2)).toContainText('Only the owner can change the role of an admin.');
      await expect(changes).not.toContainText('`');
      await fits(page, changes);
      await changes.getByRole('button', { name: 'Undo: banned Ana' }).press('Enter');
      await expect(rows).toHaveCount(9);
      await expect(rows.nth(0)).toContainText(/Lifted the ban of Ana\s*This device, Today at/);
      await expect(rows.nth(2)).toContainText("It isn't like that any more.");
      await expect(changes.getByRole('region')).toBeFocused();
      await changes.getByRole('button', { name: 'Done' }).click();
      await expect(messages(page, '#general').getByText('Has anybody heard from Jo?')).toBeVisible();
      await nowhere(page, sheet.code);

      await page.getByRole('button', { name: 'Settings', exact: true }).click();
      const list = page.getByRole('region', { name: 'Your devices in Pack' });
      await expect(list.getByRole('listitem')).toHaveCount(1);
      await expect(list).toContainText('got back in with your recovery code on');
    });

    test('everything that can go wrong is said, and what was typed stays', async ({ page }) => {
      const sheet = await lost(page);
      const card = page.locator('.card');
      const alert = card.getByRole('alert');
      const code = page.getByLabel('Your recovery code');
      const address = page.getByLabel('Community address or invite link');
      await enter(page, { ...sheet, address: 'pooch-at:12' });
      await expect(alert).toContainText("That isn't a whole community address or invite link.");
      await expect(address).toBeFocused();
      await expect(address).toHaveAttribute('aria-invalid', 'true');
      for (const [typed, said] of [
        [sheet.code.slice(5), 'This has 28, so 4 are missing.'],
        [`U${sheet.code.slice(1)}`, "“U” isn't in any recovery code."],
        [sheet.code.replace(/.$/, (c) => (c === '7' ? '8' : '7')), "There's a typing mistake somewhere in the code."],
      ]) {
        await enter(page, { ...sheet, code: typed });
        await expect(alert).toContainText(said);
        await expect(code).toBeFocused();
        await fits(page, card);
      }
      // Up to here nobody was asked.
      expect(await mock(page, (m) => m.calls.filter((c) => c.cmd === 'recover_begin').length)).toBe(0);

      const refusals: [string, string, string][] = [
        ['recovery.unknown', "This code isn't for this community.", 'Every community has its own code.'],
        ['recovery.used', 'This code was already used or replaced.', 'use the newest one you saved'],
        ['member.banned', "You're banned from this community", 'has to lift the ban first'],
        ['member.removed', 'you need a new invite as well', 'Ask somebody there for a new invite link.'],
        ['invite.expired', "this invite link doesn't let you back in", 'Ask somebody there for a new one.'],
        ['app.too_old', 'This Pooch is too old for that community.', 'Update Pooch'],
        ['host.wrong_community', 'That address leads to a different community.', 'belong together'],
        ['host.too_old', 'has an older Pooch', 'Ask whoever runs it'],
        ['recovery.not_accepted', 'nothing was changed', 'Try again with the same code.'],
      ];
      for (const [name, text, next] of refusals) {
        await page.evaluate((c) => void (window.__poochMock!.recoverFails = { code: c, message: 'Raw words.', action: 'Run `pooch recovery use` again.' }), name);
        await enter(page, sheet);
        await expect(alert).toContainText(text);
        await expect(alert).toContainText(next);
        await expect(card).not.toContainText('`');
        await expect(code).toHaveValue(sheet.code);
        await fits(page, card);
      }
      // And after all that it still works.
      await mock(page, (m) => void (m.recoverFails = null));
      await enter(page, sheet);
      await expect(page.getByRole('button', { name: 'Get back in', exact: true })).toBeVisible();
      // Cancelling changes nothing.
      await page.getByRole('button', { name: 'Cancel' }).click();
      await expect(code).toHaveValue(sheet.code);
      await page.getByRole('button', { name: 'Back' }).click();
      await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
      await nowhere(page, sheet.code);
    });

    test("a device that was signed out says so, and what to do if it wasn't you", async ({ page }) => {
      await openSeeded(page);
      await page.getByRole('button', { name: /^Book club/ }).click();
      await mock(page, (m) => m.codeUsed({ community: m.order[1] }));
      const notice = page.getByRole('region', { name: 'This device was signed out of Book club' });
      await expect(notice).toContainText('Your recovery code was used on another device');
      await expect(notice).toContainText('If that was you, go on there.');
      await expect(page.getByLabel('Message #general')).toHaveCount(0);
      await expect(notice.getByRole('button', { name: /Check|Get back in/ })).toHaveCount(0);
      const wasnt = notice.getByRole('button', { name: "That wasn't me" });
      await expect(wasnt).toBeInViewport({ ratio: 1 });
      await wasnt.press('Enter');
      const advice = dialog(page, "If that wasn't you");
      await expect(advice).toContainText('Tell the others now, outside Pooch.');
      await expect(advice).toContainText('Ask the owner or an admin to ban your old account.');
      await expect(advice).toContainText('Look after your other communities.');
      await fits(page, advice);
      await page.keyboard.press('Escape');
      await expect(wasnt).toBeFocused();
    });
  });
}

test('the community is away: Pooch keeps trying until it answers or you stop', async ({ page }) => {
  await page.clock.install();
  await page.setViewportSize(SMALL);
  const sheet = await lost(page);
  const card = page.locator('.card');
  await mock(page, (m) => void (m.unreachable = true));
  await enter(page, sheet);
  await page.clock.runFor(200);
  await expect(card).toContainText("The community can't be reached right now. Pooch keeps trying.");
  await expect(card.getByRole('button', { name: 'Stop' })).toBeFocused();
  await fits(page, card);
  const asked = () => mock(page, (m) => m.calls.filter((c) => c.cmd === 'recover_begin').length);
  const before = await asked();
  for (let i = 0; i < 3; i++) await page.clock.runFor(5400);
  expect(await asked()).toBeGreaterThanOrEqual(before + 2);
  await card.getByRole('button', { name: 'Stop' }).click();
  const stopped = await asked();
  await page.clock.runFor(20_000);
  expect(await asked()).toBe(stopped);
  await expect(page.getByLabel('Your recovery code')).toHaveValue(sheet.code);

  await page.getByRole('button', { name: 'Continue' }).click();
  await page.clock.runFor(200);
  await expect(card).toContainText('Pooch keeps trying.');
  await mock(page, (m) => void (m.unreachable = false));
  await page.clock.runFor(5400);
  await expect(page.getByRole('button', { name: 'Get back in', exact: true })).toBeVisible();
});

for (const when of ['before', 'after'] as const) {
  test(`the line drops ${when} the community had it`, async ({ page }) => {
    await page.clock.install();
    const sheet = await lost(page);
    await page.evaluate((w) => void (window.__poochMock!.dropAnswer = w), when);
    await enter(page, sheet);
    await page.clock.runFor(200);
    const go = page.getByRole('button', { name: 'Get back in', exact: true });
    await go.click();
    await page.clock.runFor(200);
    await expect(page.locator('.card')).toContainText('The connection dropped before it was done. Pooch keeps trying.');
    await page.clock.runFor(5400);
    if (when === 'before') {
      await expect(page.locator('.card')).toContainText("The last try didn't get through, so nothing has changed yet.");
      await go.click();
      await page.clock.runFor(200);
    }
    await expect(dialog(page, "You're back in. Save your new code")).toBeVisible();
    expect(await mock(page, (m) => m.order.length)).toBe(1);
  });
}

test('somebody who was removed comes back with a new link, as an ordinary member', async ({ page }) => {
  const sheet = await lost(page);
  await mock(page, (m) => void (m.lost().me.role = 'removed'));
  await enter(page, sheet);
  await expect(page.getByRole('alert')).toContainText('You were removed from this community');
  await expect(page.getByLabel('Community address or invite link')).toBeFocused();
  await enter(page, { ...sheet, address: 'https://pooch.chat/join#Zx8Qk2mP0aB7' });
  await expect(page.getByRole('region', { name: 'What will happen' })).toContainText('With this invite link you come back as an ordinary member.');
});

test('the whole sheet pasted into one field fills both', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  const sheet = await lost(page);
  await page.evaluate((s) => navigator.clipboard.writeText(`Pooch recovery code for Pack\n${s.code}\n\nCommunity address (not secret)\n${s.address}\n`), sheet);
  await page.getByLabel('Your recovery code').focus();
  await page.keyboard.press('Control+v');
  await expect(page.getByLabel('Your recovery code')).toHaveValue(sheet.code);
  await expect(page.getByLabel('Community address or invite link')).toHaveValue(sheet.address);
});

test('a device that another one removed gets back in with only the code', async ({ page }) => {
  await openSeeded(page);
  const code = await mock(page, (m) => m.communities.get(m.order[0])!.recovery.code);
  await mock(page, (m) => m.deviceRemoved());
  await page.getByRole('region', { name: /^This device was removed/ }).getByRole('button', { name: 'Get back in with your code' }).click();
  const box = dialog(page, 'Get back in with your code');
  await expect(box.getByLabel('Community address or invite link')).toHaveValue(/^pooch-at:/);
  await expect(box.getByLabel('Your recovery code')).toBeFocused();
  await page.keyboard.type(code);
  await page.keyboard.press('Enter');
  await dialog(page, 'Get back into Pack').getByRole('button', { name: 'Get back in', exact: true }).click();
  await expect(dialog(page, "You're back in. Save your new code")).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog(page, 'What your devices changed')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByLabel('Message #general')).toBeVisible();
  await nowhere(page, code);
});

test('the reminder is one line, and Later puts it off', async ({ page }) => {
  await join(page);
  await page.keyboard.press('Escape');
  const line = page.getByRole('button', { name: 'Save your recovery code' });
  await expect(line).toHaveCount(0);
  // Four days later it is back, and says nothing by itself.
  await page.clock.setSystemTime(Date.now() + 4 * 86_400_000);
  await mock(page, (m) => m.youAre(null));
  await expect(line).toBeVisible();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  expect(await mock(page, (m) => m.notifications.length)).toBe(0);
  await page.getByRole('button', { name: 'Remind me later' }).click();
  await expect(line).toHaveCount(0);
});

test("an admin is told that the owner's code comes first", async ({ page }) => {
  await openSeeded(page);
  await page.getByRole('button', { name: /^Book club/ }).click();
  await mock(page, (m) => {
    m.yourRole('admin', { community: m.order[1] });
    m.ownerUnsaved = true;
  });
  await page.locator('#community-menu-button').click();
  await page.getByRole('menuitem', { name: 'Invite people' }).click();
  const invite = dialog(page, 'Invite friends to Book club');
  await expect(invite).toContainText('The owner of Book club has to save their recovery code first.');
  await mock(page, (m) => void (m.ownerUnsaved = false));
  await invite.getByRole('button', { name: 'Try again' }).click();
  await expect(invite.getByLabel('Invite link')).toHaveValue(/pooch\.chat/);
});

test('a device on its way out is marked in the list', async ({ page }) => {
  await openSeeded(page);
  await mock(page, (m) => m.deviceLeaving('device-9be27a'));
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const rows = page.getByRole('region', { name: 'Your devices in Pack' }).getByRole('listitem');
  await expect(rows.nth(1)).toContainText('Being removed, waiting for the community');
  await expect(rows.nth(0)).not.toContainText('Being removed');
});

test('the built app shows and checks a code under the real CSP', async ({ page }) => {
  await page.goto(`${BUILT}?fresh`);
  await page.getByRole('button', { name: /Join with a link/ }).click();
  await page.getByLabel('Invite link').fill('https://pooch.chat/join#Zx8Qk2mP0aB7');
  await page.getByRole('button', { name: 'Join', exact: true }).click();
  await saveCode(page);
  await expect(messages(page, '#general')).toBeVisible();
});

for (const theme of ['dark', 'light'] as const) {
  test.describe(`screens, ${theme}`, () => {
    const at = `&theme=${theme}`;
    test.beforeEach(({ page }) => page.clock.setSystemTime(new Date(2026, 11, 29, 20, 12)));
    const shot = async (page: Page, name: string) => {
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}recovery-${name}-${theme}.png` });
    };

    test('saving', async ({ page }) => {
      await join(page, at);
      await expect(page.locator('.code')).toBeVisible();
      await expect(page.getByText('You joined Climbing crew.')).toHaveCount(0, { timeout: 8000 });
      await shot(page, 'save');
      await page.getByRole('button', { name: 'Save as a file' }).click();
      await expect(page.getByText(/^Saved as/)).toBeVisible();
      await shot(page, 'save-file');
      await page.getByRole('button', { name: 'Writing it on paper?' }).click();
      await page.setViewportSize(SMALL);
      await shot(page, 'save-paper-small');
      await page.setViewportSize(LARGE);
      await page.getByRole('button', { name: "I've saved it" }).click();
      await page.getByLabel('Part 3 of 8').fill('7K2M');
      await page.getByLabel('Part 6 of 8').fill('X4T9');
      await page.keyboard.press('Enter');
      await expect(page.getByRole('alert')).toBeVisible();
      await shot(page, 'check');
      await page.getByRole('button', { name: 'Show the code again' }).click();
      await page.getByRole('button', { name: "I don't want a code" }).click();
      await shot(page, 'decline');
      await page.getByRole('button', { name: 'Go without a code' }).click();
      await shot(page, 'decline-sure');
    });

    test('the owner', async ({ page }) => {
      await page.goto(`/?fresh${at}`);
      await page.setViewportSize(SMALL);
      await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
      await fits(page, page.locator('.card'));
      await shot(page, 'welcome-small');
      await page.setViewportSize(LARGE);
      await page.getByRole('button', { name: /Start a community/ }).click();
      await page.getByLabel('Community name').fill('Friday games');
      await page.getByRole('button', { name: 'Start community' }).click();
      await page.getByRole('button', { name: 'Go to Friday games' }).click();
      await page.setViewportSize(SMALL);
      await expect(page.locator('.code')).toBeVisible();
      await shot(page, 'owner-small');
      await page.setViewportSize(LARGE);
      await page.keyboard.press('Escape');
      await page.clock.setSystemTime(new Date(2027, 0, 3, 20, 12));
      await page.locator('#community-menu-button').click();
      await page.getByRole('menuitem', { name: 'Invite people' }).click();
      await expect(page.getByText('Save your recovery code first.')).toBeVisible();
      await shot(page, 'invite');
    });

    test('settings and replacing', async ({ page }) => {
      await page.goto(`/?${at.slice(1)}`);
      await expect(messages(page, '#general').getByText('Around 6 works for me.')).toBeVisible();
      const old = await mock(page, (m) => {
        m.holdReplacing = true;
        m.deviceLeaving('device-9be27a');
        return m.communities.get(m.order[0])!.recovery.code;
      });
      const settings = async () => {
        await page.getByRole('button', { name: 'Settings', exact: true }).click();
        await page.getByRole('region', { name: 'Your devices in Pack' }).getByText('device-9be27a').scrollIntoViewIfNeeded();
        await page.getByRole('button', { name: 'What your devices changed' }).scrollIntoViewIfNeeded();
      };
      await settings();
      await shot(page, 'settings');
      await page.getByRole('button', { name: 'Replace my code' }).click();
      await page.getByLabel('Your code now').fill(old);
      await shot(page, 'replace');
      await page.keyboard.press('Enter');
      await expect(dialog(page, 'Waiting for Pack')).toBeVisible();
      await shot(page, 'replace-waiting');
      await mock(page, (m) => m.settleReplacing(false));
      await expect(dialog(page, 'Your code was not replaced')).toBeVisible();
      await shot(page, 'replace-refused');
      await page.keyboard.press('Enter');
      await page.getByLabel('Your code now').fill(old);
      await page.keyboard.press('Enter');
      await expect(dialog(page, 'Waiting for Pack')).toBeVisible();
      await mock(page, (m) => m.settleReplacing(true));
      await expect(dialog(page, 'Your old code is replaced')).toBeVisible();
      await shot(page, 'replace-done');
      await page.keyboard.press('Escape');
      await settings();
      await shot(page, 'settings-unsaved');
      await page.keyboard.press('Escape');
      await page.clock.setSystemTime(new Date(2027, 0, 3, 20, 12));
      // The line is worked out again when anything about the code changes.
      await mock(page, (m) => m.youAre(null));
      await expect(page.getByRole('button', { name: 'Save your recovery code' })).toBeVisible();
      await shot(page, 'reminder');
    });

    test('getting back in', async ({ page }) => {
      const sheet = await lost(page, at);
      await shot(page, 'enter');
      await enter(page, { ...sheet, code: sheet.code.replace(/.$/, (c) => (c === '7' ? '8' : '7')) });
      await expect(page.getByRole('alert')).toBeVisible();
      await page.setViewportSize(SMALL);
      await shot(page, 'typo-small');
      await page.setViewportSize(LARGE);
      await mock(page, (m) => void (m.unreachable = true));
      await enter(page, sheet);
      await expect(page.getByText('Pooch keeps trying.')).toBeVisible();
      await shot(page, 'away');
      await page.getByRole('button', { name: 'Stop' }).click();
      await mock(page, (m) => void (m.unreachable = false));
      await enter(page, sheet);
      const go = page.getByRole('button', { name: 'Get back in', exact: true });
      await expect(go).toBeVisible();
      await shot(page, 'look');
      await page.setViewportSize(SMALL);
      await shot(page, 'look-small');
      await page.setViewportSize(LARGE);
      await go.click();
      await expect(page.locator('.code')).toBeVisible();
      await shot(page, 'new-code');
      await page.getByRole('button', { name: 'Later', exact: true }).click();
      await expect(page.getByText('Banned Ana')).toBeVisible();
      await shot(page, 'changes');
      await page.setViewportSize(SMALL);
      await shot(page, 'changes-small');
    });

    test('signed out', async ({ page }) => {
      await page.goto(`/?${at.slice(1)}`);
      await expect(messages(page, '#general')).toBeVisible();
      await page.getByRole('button', { name: /^Book club/ }).click();
      await mock(page, (m) => m.codeUsed({ community: m.order[1] }));
      await expect(page.getByRole('region', { name: /^This device was signed out/ })).toBeVisible();
      await shot(page, 'signed-out');
      await page.getByRole('button', { name: "That wasn't me" }).click();
      await shot(page, 'signed-out-not-me');
    });
  });
}
