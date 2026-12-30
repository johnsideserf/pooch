// The UI polish pass: quieter trust labels, lookalikes' avatars, approval
// cards, short IDs, empty states, one look per person, the rail's badges,
// and the person card staying in the window.
import type { Locator, Page } from '@playwright/test';
import { expect, messages, openSeeded, test } from './fixtures';

const membersOf = (page: Page) => page.getByRole('complementary', { name: 'Members' });
/** The message with this text (not replies that quote it). */
const rowOf = (page: Page, text: string) =>
  messages(page, '#general').locator('li.msg').filter({ has: page.locator('.text', { hasText: text }) });

/** Member IDs in Pack by name; "Kit" is the one who calls themself "Аna". */
function ids(page: Page) {
  return page.evaluate(() => {
    const m = window.__poochMock!;
    const c = m.communities.get(m.order[0])!;
    const by = (f: (x: (typeof c.members)[number]) => boolean) => c.members.find(f)!.person.id;
    return {
      sam: by((x) => x.profile_name === 'Sam'),
      kit: by((x) => x.profile_name === '\u0410na'),
      helper: by((x) => x.is_agent),
    };
  });
}

/** What an avatar shows: its text, or "icon", and its colour. */
function look(avatar: Locator) {
  return avatar.evaluate((el) => ({
    shows: el.querySelector('svg') ? 'icon' : (el.textContent ?? '').trim(),
    colour: getComputedStyle(el).backgroundColor,
  }));
}

/** Where everything in the list is, to check that nothing moves. */
function places(page: Page) {
  return page.locator('.scroller').evaluate((s) => ({
    height: s.scrollHeight,
    at: [...s.querySelectorAll('li.msg, .content > *, .md-link, .avatar')]
      .filter((el) => !el.matches('[role="group"]'))
      .map((el) => {
        const r = el.getBoundingClientRect();
        return [r.x, r.y, r.width, r.height].map(Math.round).join(' ');
      }),
  }));
}

/** How many times Chromium's own accessibility tree has this text. */
async function spoken(page: Page, text: string) {
  const cdp = await page.context().newCDPSession(page);
  const { nodes } = await cdp.send('Accessibility.getFullAXTree');
  await cdp.detach();
  return nodes.filter((n) => !n.ignored && n.role?.value === 'StaticText' && n.name?.value === text).length;
}

/** The lowest contrast of these elements' text against what's behind it. */
function contrast(els: Locator) {
  return els.evaluateAll((list) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const cx = canvas.getContext('2d', { willReadFrequently: true })!;
    const lum = (d: Uint8ClampedArray) => {
      const [r, g, b] = [d[0], d[1], d[2]].map((v) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4));
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const paint = (colours: string[]) => {
      for (const c of colours) {
        cx.fillStyle = c;
        cx.fillRect(0, 0, 1, 1);
      }
      return lum(cx.getImageData(0, 0, 1, 1).data);
    };
    return Math.min(
      ...list.map((el) => {
        const behind: string[] = [];
        for (let p: Element | null = el; p; p = p.parentElement) behind.unshift(getComputedStyle(p).backgroundColor);
        const bg = paint(behind);
        const fg = paint([getComputedStyle(el).color]);
        return (Math.max(bg, fg) + 0.05) / (Math.min(bg, fg) + 0.05);
      }),
    );
  });
}

test.describe('who is who', () => {
  for (const theme of ['dark', 'light']) {
    test(`the words of caution are readable (${theme})`, async ({ page }) => {
      await openSeeded(page, `/?theme=${theme}`);
      await page.evaluate(async () => {
        const m = window.__poochMock!;
        const people = m.communities.get(m.order[0])!.members;
        const id = (name: string) => people.find((x) => x.profile_name === name)!.person.id;
        await m.handle('set_check', { community: m.order[0], member: id('Ana'), matched: true });
        await m.handle('set_check', { community: m.order[0], member: id('Sam'), matched: false });
      });
      const members = page.getByRole('complementary', { name: 'Members' });
      await expect(members.locator('.careful')).toHaveCount(2);
      await members.getByRole('button', { name: /^Аna, / }).click();
      const words = page.locator('.caution, .careful, .card .warn, .sub.whole');
      expect(await words.count()).toBeGreaterThanOrEqual(6);
      expect(await contrast(words)).toBeGreaterThanOrEqual(4.5);
      // The mark: the shape against what's behind it, and the tick on it.
      const mark = page.locator('.checked').first();
      const [shape, tick] = await mark.evaluate((el) => [
        getComputedStyle(el.querySelector('.shape')!).fill,
        getComputedStyle(el.querySelector('.tick')!).stroke,
      ]);
      await mark.evaluate((el, c) => void (el.style.color = c), shape);
      expect(await contrast(mark)).toBeGreaterThanOrEqual(3);
      await mark.evaluate((el, [bg, c]) => void ((el.style.backgroundColor = bg), (el.style.color = c)), [shape, tick]);
      expect(await contrast(mark)).toBeGreaterThanOrEqual(3);
    });
  }
});

test.describe('trust labels', () => {
  test('hidden until hover or focus, without moving anything; always there for screen readers', async ({ page }) => {
    await openSeeded(page);
    await page.mouse.move(0, 0);
    const row = rowOf(page, 'Around 6 works for me.');
    const other = rowOf(page, 'Yes! I can bring snacks.');
    const label = row.locator('.trust');
    await expect(label).toHaveText('helper: may ask');
    await expect(label).toHaveCSS('opacity', '0');
    await expect(row.getByRole('group', { name: 'How your agents treat this' })).toHaveCount(1);
    const before = await places(page);
    const heard = await spoken(page, 'helper: may ask');
    expect(heard).toBeGreaterThanOrEqual(2);

    await row.hover();
    await expect(label).toHaveCSS('opacity', '1');
    await expect(other.locator('.trust')).toHaveCSS('opacity', '0');
    expect(await places(page)).toEqual(before);
    expect(await spoken(page, 'helper: may ask')).toBe(heard);
    // It clears the buttons, and stays in the pane.
    const box = (await label.boundingBox())!;
    const tools = (await row.getByRole('toolbar').boundingBox())!;
    expect(box.x + box.width).toBeLessThanOrEqual(tools.x);

    await page.mouse.move(0, 0);
    await expect(label).toHaveCSS('opacity', '0');

    // Keyboard: from the message box back into the last message.
    await expect(page.getByLabel('Message #general')).toBeFocused();
    // (the button to attach files is in between).
    await page.keyboard.press('Shift+Tab');
    await expect(page.getByRole('button', { name: 'Attach files' })).toBeFocused();
    await page.keyboard.press('Shift+Tab');
    expect(await row.evaluate((el) => el.contains(document.activeElement))).toBe(true);
    await expect(label).toHaveCSS('opacity', '1');
    expect(await places(page)).toEqual(before);
    // On to the message itself, then up two: the label goes with it.
    await row.focus();
    await page.keyboard.press('ArrowUp');
    await expect(label).toHaveCSS('opacity', '0');
    await expect(rowOf(page, 'Count me in').locator('.trust')).toHaveCSS('opacity', '1');
  });

  test('stay while the row is active (its menu is open)', async ({ page }) => {
    await openSeeded(page);
    const row = rowOf(page, 'Around 6 works for me.');
    await row.hover();
    await row.getByRole('button', { name: 'More' }).click();
    await page.mouse.move(0, 0);
    await page.evaluate(() => (document.activeElement as HTMLElement).blur());
    await expect(row.locator('.trust')).toHaveCSS('opacity', '1');
  });

  test('always shown on messages to my agent: only that agent’s, until hover', async ({ page }) => {
    await openSeeded(page);
    const { helper, kit } = await ids(page);
    await page.evaluate(
      ({ helper, kit }) => {
        const m = window.__poochMock!;
        const c = m.communities.get(m.order[0])!;
        const general = c.messages.get(c.channels[0].id)!;
        const list = general.find((x) => x.author.id === helper)!.id;
        m.agentJoins('scout');
        m.incoming({ text: 'can you book a table?', mention: [helper] });
        m.incoming({ text: 'add Wingspan too', from: kit, replyTo: list });
        m.incoming({ text: 'nobody in particular' });
      },
      { helper, kit },
    );
    for (const [text, says] of [
      ['can you book a table?', 'may ask'],
      ['add Wingspan too', 'not trusted'],
    ]) {
      const row = rowOf(page, text);
      await expect(row.locator('.trust')).toHaveCount(2);
      const mine = row.locator('.trust', { hasText: `helper: ${says}` });
      const rest = row.locator('.trust', { hasText: `scout: ${says}` });
      await page.mouse.move(0, 0);
      await expect(mine).toHaveCSS('opacity', '1');
      await expect(mine).toHaveText(`helper: ${says}`);
      await expect(rest).toHaveCSS('opacity', '0');
      const before = await places(page);
      await row.hover();
      await expect(mine).toHaveCSS('opacity', '1');
      await expect(rest).toHaveCSS('opacity', '1');
      expect(await places(page)).toEqual(before);
    }
    await page.mouse.move(0, 0);
    const plain = rowOf(page, 'nobody in particular').locator('.trust');
    await expect(plain.locator('.trust-chip')).toHaveText(['helper: may ask', 'scout: may ask']);
    await expect(plain).toHaveCSS('opacity', '0');
  });

  test('always shown while the message replied to isn’t loaded, then only if it was my agent’s', async ({ page }) => {
    await page.goto('/?long');
    await page.getByRole('button', { name: /^#games/ }).click();
    const list = messages(page, '#games');
    await expect(list.getByText('New expansion is out')).toBeVisible();
    // A reply to the oldest message, which isn't in the first page.
    await page.evaluate(() => {
      const m = window.__poochMock!;
      const c = m.communities.get(m.order[0])!;
      const games = c.channels.find((x) => x.name === 'games')!;
      m.agentJoins('scout');
      m.incoming({ channel: 'games', text: 'go ahead with that', replyTo: c.messages.get(games.id)![0].id });
    });
    const row = list.locator('li.msg').filter({ has: page.locator('.text', { hasText: 'go ahead with that' }) });
    await page.mouse.move(0, 0);
    await expect(row.locator('.reply-preview')).toHaveText('Replying to an earlier message');
    await expect(row.locator('.trust')).toHaveCount(1);
    await expect(row.locator('.trust')).toHaveCSS('opacity', '1');
    await expect(row.locator('.trust-chip')).toHaveText(['helper: may ask', 'scout: may ask']);

    // Once it's loaded it turns out to be Ana's, so they go quiet again.
    const oldest = list.getByText('Old message 1', { exact: true });
    await expect(async () => {
      await page.locator('.scroller').evaluate((el) => (el.scrollTop = 0));
      await expect(row.locator('.reply-preview')).toContainText('Old message 1', { timeout: 200 });
    }).toPass();
    await expect(oldest.first()).toBeAttached();
    await expect(row.locator('.trust')).toHaveCSS('opacity', '0');
  });
});

test.describe('one look per person', () => {
  test('the same picture and colour everywhere; lookalikes show their badge', async ({ page }) => {
    await openSeeded(page);
    const { sam, kit, helper } = await ids(page);
    const members = membersOf(page);
    const nav = page.getByRole('navigation', { name: 'Channels and direct messages' });
    const badge = await page.evaluate((id) => {
      const m = window.__poochMock!;
      return m.communities.get(m.order[0])!.members.find((x) => x.person.id === id)!.person.badge!.emoji;
    }, kit);

    // Replies to each of them, for the reply previews; a DM with Kit.
    await page.evaluate(
      ({ sam, kit, helper }) => {
        const m = window.__poochMock!;
        const c = m.communities.get(m.order[0])!;
        const by = (id: string) => c.messages.get(c.channels[0].id)!.filter((x) => x.author.id === id).at(-1)!.id;
        for (const id of [sam, kit, helper, c.me.person.id]) m.incoming({ text: `re ${id}`, from: sam, replyTo: by(id) });
        void m.handle('open_dm', { community: c.info.id, people: [kit] });
      },
      { sam, kit, helper },
    );
    const me = await page.evaluate(() => window.__poochMock!.communities.get(window.__poochMock!.order[0])!.me.person.id);
    const reply = (id: string) => rowOf(page, `re ${id}`).locator('.reply-preview .avatar');
    await expect(reply(me)).toBeVisible();
    await expect(nav.getByRole('button', { name: /^Direct message with Аna \(member-[0-9a-f]{16}\)/ })).toBeVisible();

    const seen: Record<string, Record<string, Locator>> = {
      Sam: {
        list: members.getByRole('button', { name: /^Sam, / }).locator('.avatar'),
        message: rowOf(page, 'Around 6 works for me.').locator('.gutter .avatar'),
        reply: reply(sam),
        dm: nav.getByRole('button', { name: /^Direct message with Sam/ }).locator('.avatar'),
      },
      Kit: {
        list: members.getByRole('button', { name: /^Аna, / }).locator('.avatar'),
        message: rowOf(page, 'Count me in').locator('.gutter .avatar'),
        reply: reply(kit),
        dm: nav.getByRole('button', { name: /^Direct message with Аna/ }).locator('.avatar'),
      },
      helper: {
        list: members.getByRole('button', { name: /^helper, / }).locator('.avatar'),
        message: rowOf(page, 'I made a list').locator('.gutter .avatar'),
        reply: reply(helper),
        approval: messages(page, '#general').locator('li.approval .avatar'),
      },
      Jo: {
        list: members.getByRole('button', { name: /^Jo, / }).locator('.avatar'),
        message: rowOf(page, 'Same here. Shall we do').locator('.gutter .avatar'),
        reply: reply(me),
        you: page.locator('.sidebar .me .avatar'),
      },
    };
    const looks: Record<string, Awaited<ReturnType<typeof look>>> = {};
    for (const [name, places] of Object.entries(seen)) {
      looks[name] = await look(places.list);
      for (const [place, avatar] of Object.entries(places)) expect(await look(avatar), `${name}: ${place}`).toEqual(looks[name]);
    }
    expect(looks.Sam.shows).toBe('🐻');
    expect(looks.Kit.shows).toBe(badge);
    expect(looks.helper.shows).toBe('icon');
    expect(looks.Jo.shows).toBe('JO');

    // The person card.
    await members.getByRole('button', { name: /^Аna, / }).click();
    expect(await look(members.getByRole('group', { name: "Аna's card" }).locator('.avatar'))).toEqual(looks.Kit);
    await members.getByRole('button', { name: /^Аna, / }).click();

    // The mention list, the quick switcher and the dialogs.
    const box = page.getByLabel('Message #general');
    await box.fill('');
    await box.pressSequentially('@');
    const options = page.getByRole('listbox', { name: 'People to mention' });
    expect(await look(options.getByRole('option', { name: /^\s*Sam / }).locator('.avatar'))).toEqual(looks.Sam);
    expect(await look(options.getByRole('option', { name: /Аna / }).locator('.avatar'))).toEqual(looks.Kit);
    expect(await look(options.getByRole('option', { name: /helper / }).locator('.avatar'))).toEqual(looks.helper);
    await box.press('Escape');
    await box.fill('');

    await page.keyboard.press('Control+k');
    await page.keyboard.type('@');
    const results = page.getByRole('listbox', { name: 'Results' });
    expect(await look(results.getByRole('option', { name: /Sam/ }).locator('.avatar'))).toEqual(looks.Sam);
    const kitResult = results.getByRole('option', { name: /Аna/ });
    expect(await look(kitResult.locator('.avatar'))).toEqual(looks.Kit);
    await expect(kitResult).toContainText(/member-[0-9a-f]{6}/);
    await page.keyboard.press('Escape');

    await nav.getByRole('button', { name: 'Message someone' }).or(page.getByRole('button', { name: 'Message someone' })).first().click();
    const dlg = page.getByRole('dialog', { name: 'Message someone' });
    expect(await look(dlg.locator('li', { hasText: 'Sam' }).locator('.avatar'))).toEqual(looks.Sam);
    expect(await look(dlg.locator('li', { hasText: 'Аna' }).locator('.avatar'))).toEqual(looks.Kit);
    await expect(dlg.locator('li', { hasText: 'Аna' })).toContainText(/member-[0-9a-f]{6}/);
    await page.keyboard.press('Escape');

    await page.getByRole('button', { name: 'Settings' }).click();
    expect(await look(page.getByRole('dialog', { name: 'Settings' }).locator('.avatar'))).toEqual(looks.Jo);
  });

  test('short IDs: not for one agent, always for lookalikes and twins', async ({ page }) => {
    await openSeeded(page);
    const { sam, helper } = await ids(page);
    const members = membersOf(page);
    const ID = /agent-[0-9a-f]{6}/;
    const post = rowOf(page, 'I made a list');
    const listed = members.getByRole('button', { name: /^helper, / });
    await page.evaluate((id) => {
      const m = window.__poochMock!;
      const c = m.communities.get(m.order[0])!;
      m.incoming({ text: 'nice list', replyTo: c.messages.get(c.channels[0].id)!.find((x) => x.author.id === id)!.id });
    }, helper);
    const reply = rowOf(page, 'nice list').locator('.reply-preview');
    await expect(reply).toContainText('helper');

    // One helper: no ID, but the tag, who runs it, and the ID on its card.
    for (const el of [post.locator('.meta'), listed, reply]) await expect(el).not.toContainText(ID);
    await expect(post.locator('.meta')).toContainText('Agent run by Jo');
    await expect(listed).toContainText('run by Jo');
    await listed.click();
    await expect(members.getByRole('group', { name: "helper's card" })).toContainText(ID);
    await listed.click();

    // A lookalike person keeps theirs, everywhere.
    await expect(rowOf(page, 'Count me in').locator('.meta')).toContainText(/member-[0-9a-f]{6}/);
    await expect(members.getByRole('button', { name: /^Аna, .*same name as someone else/ })).toContainText(/member-[0-9a-f]{16}/);

    // Sam's agent has the same name: both show their IDs.
    await page.evaluate((owner) => window.__poochMock!.agentJoins('helper', { owner }), sam);
    await expect(listed).toHaveCount(2);
    for (const el of [post.locator('.meta'), listed.first(), listed.last(), reply]) await expect(el).toContainText(ID);
    expect(await listed.first().textContent()).not.toEqual(await listed.last().textContent());
  });

  test('a flagged agent keeps its flag and ID; one without a name goes by its ID', async ({ page }) => {
    await openSeeded(page);
    const { helper } = await ids(page);
    const members = membersOf(page);
    await page.evaluate((id) => {
      window.__poochMock!.flag(id);
      window.__poochMock!.agentJoins('');
    }, helper);
    const listed = members.getByRole('button', { name: /^helper, / });
    await expect(listed).toHaveAccessibleName(/same name as someone else/);
    await expect(listed).toContainText(/agent-[0-9a-f]{6}/);
    await expect(rowOf(page, 'I made a list').locator('.meta')).toContainText(/agent-[0-9a-f]{6}/);
    expect((await look(listed.locator('.avatar'))).shows).not.toBe('icon');
    const bare = members.getByRole('button', { name: /^agent-[0-9a-f]{6}, / });
    await expect(bare).toBeVisible();
    expect((await bare.textContent())?.match(/agent-/g)).toHaveLength(1);
  });
});

test('approval card: a calm Deny, a short deadline, the code behind Details', async ({ page }) => {
  await openSeeded(page);
  const card = messages(page, '#general').getByRole('listitem', { name: /Post the game list/ });
  await expect(card.getByText('Post the game list to #plans and pin it')).toBeVisible();
  await expect(card).toContainText("is asked to run only this action. Pooch can't stop an agent that doesn't keep to it.");
  const code = card.getByText(/^[0-9a-f]{12}$/);
  await expect(code).toBeHidden();
  await card.getByText('Details').focus();
  await page.keyboard.press('Enter');
  await expect(code).toBeVisible();

  const deny = card.getByRole('button', { name: 'Deny' });
  await expect(deny).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await expect(deny).toHaveCSS('border-top-width', '1px');
  await expect(card.getByRole('button', { name: 'Approve' })).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await expect(card).toContainText(/until .*\d{1,2}:\d{2}/);
  await expect(card.locator('.meta time')).toHaveAttribute('title', /\d{4}/);

  // Two days off: the day is there too. And a long unbroken request is
  // all there to read, not cut off at the edge.
  const long = `Run ${'very-long-command-'.repeat(20)}end`;
  await page.evaluate((s) => window.__poochMock!.agentAsks(s, { minutes: 2 * 24 * 60 }), long);
  const next = messages(page, '#general').locator('li.approval').last();
  await expect(next.locator('.summary')).toHaveText(long);
  const day = String(new Date(Date.now() + 2 * 86_400_000).getDate());
  await expect(next.locator('.meta')).toContainText(new RegExp(`until .*\\b${day}\\b.*\\d{1,2}:\\d{2}`));
  expect(await next.locator('.summary').evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test('empty states have the pup; a chat in progress does not', async ({ page }) => {
  await openSeeded(page);
  await expect(messages(page, '#general').locator('li.msg').last()).toBeInViewport();
  await expect(page.locator('.sidebar img')).toHaveCount(0);
  await expect(page.locator('.scroller img')).not.toBeInViewport();

  await page.getByRole('button', { name: 'Create channel' }).click();
  await page.getByLabel('Channel name').fill('quiet');
  await page.getByRole('dialog').getByRole('button', { name: 'Create channel' }).click();
  const pup = page.locator('.scroller img');
  await expect(pup).toBeInViewport();
  await expect(pup).toHaveAttribute('alt', '');
  expect(await pup.evaluate((el: HTMLImageElement) => el.complete && el.naturalWidth > 0)).toBe(true);
  expect((await pup.boundingBox())!.height).toBeLessThanOrEqual(72);
  await expect(page.getByText('No messages yet. Say hello!')).toBeVisible();
  const box = page.getByLabel('Message #quiet');
  await box.fill('hello');
  await box.press('Enter');
  await expect(messages(page, '#quiet').getByText('hello')).toBeVisible();
  await expect(page.getByText('No messages yet. Say hello!')).toHaveCount(0);
});

test('an empty DM list has a small pup', async ({ page }) => {
  await openSeeded(page);
  await page.getByRole('button', { name: /^Book club/ }).click();
  const empty = page.locator('.sidebar li', { hasText: 'No direct messages yet.' });
  await expect(empty.locator('img')).toBeVisible();
  expect((await empty.locator('img').boundingBox())!.height).toBeLessThanOrEqual(32);
});

test('unread badges leave the initials readable, even "99+"', async ({ page }) => {
  await openSeeded(page);
  const rail = page.getByRole('navigation', { name: 'Communities' });
  await rail.getByRole('button', { name: 'Start or join a community' }).click();
  await page.getByRole('button', { name: /Start a community/ }).click();
  await page.getByLabel('Community name').fill('Wild West Walkers');
  await page.getByRole('button', { name: 'Start community' }).click();
  await page.getByRole('button', { name: 'Go to Wild West Walkers' }).click();
  await page.keyboard.press('Escape');
  await rail.getByRole('button', { name: /^Pack/ }).click();
  await page.evaluate(() => {
    const m = window.__poochMock!;
    const id = m.order.at(-1)!;
    m.memberJoins(id);
    for (let i = 0; i < 100; i++) m.incoming({ community: id, text: `${i}`, mentionMe: true });
  });
  await expect(rail.getByText('99+')).toBeVisible();

  const items = await rail.locator('li:has(.icon)').evaluateAll((lis) =>
    lis.map((li) => {
      const box = (el: Element | null) => {
        if (!el) return null;
        const r = el.getBoundingClientRect();
        return { top: r.top, bottom: r.bottom, left: r.left, right: r.right };
      };
      return { icon: box(li.querySelector('.icon'))!, initials: box(li.querySelector('.initials')), badge: box(li.querySelector('.badge')) };
    }),
  );
  expect(items.filter((i) => i.badge && i.initials)).toHaveLength(3);
  items.forEach((i, n) => {
    if (!i.badge || !i.initials) return;
    expect(i.badge.top).toBeGreaterThanOrEqual(i.initials.bottom);
    expect(i.badge.right).toBeLessThanOrEqual(72);
    expect(i.badge.bottom).toBeLessThanOrEqual(items[n + 1].icon.top);
  });
});

test.describe('the person card stays in the window', () => {
  for (const size of [
    { width: 1240, height: 800 },
    { width: 1000, height: 560 },
  ]) {
    test(`${size.width}x${size.height}, with the safety number open`, async ({ page }) => {
      await page.setViewportSize(size);
      await openSeeded(page);
      // More people than fit, so the last one starts out of sight.
      await page.evaluate(() => {
        for (let i = 0; i < 12; i++) window.__poochMock!.memberJoins();
      });
      const members = membersOf(page);
      await expect(members.getByRole('heading', { name: 'Offline — 13' })).toBeAttached();

      const inside = async (card: Locator) => {
        await expect(card).toBeInViewport({ ratio: 1 });
        const r = (await card.boundingBox())!;
        expect(r.y).toBeGreaterThanOrEqual(48);
        expect(r.y + r.height).toBeLessThanOrEqual(size.height);
      };

      for (const who of [members.getByRole('button', { name: /^Аna, / }), members.getByRole('button').last()]) {
        // By keyboard all the way.
        await who.focus();
        await page.keyboard.press('Enter');
        const card = members.getByRole('group', { name: /'s card$/ });
        await inside(card);
        const show = card.getByRole('button', { name: 'Show safety number' });
        for (let i = 0; i < 6 && !(await show.evaluate((el) => el === document.activeElement)); i++) await page.keyboard.press('Tab');
        await expect(show).toBeFocused();
        await page.keyboard.press('Enter');
        const number = card.getByText(/^\d{5}( \d{5}){11}$/);
        await expect(number).toBeInViewport({ ratio: 1 });
        await expect(card.getByRole('group', { name: 'Safety number' })).toBeFocused();
        await inside(card);
        // Esc closes it, back on their row.
        await page.keyboard.press('Escape');
        await expect(card).toHaveCount(0);
        await expect(who).toBeFocused();
      }

      // The agent's card too, down to its last line.
      await members.getByRole('button', { name: /^helper, / }).click();
      const card = members.getByRole('group', { name: "helper's card" });
      await inside(card);
      await card.focus();
      await page.keyboard.press('End');
      await expect.poll(() => card.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
      await expect(card.getByText(/nothing it posts is accepted/)).toBeInViewport({ ratio: 1 });
    });
  }

  test('also when the window shrinks around it', async ({ page }) => {
    await openSeeded(page);
    const members = membersOf(page);
    await members.getByRole('button', { name: /^Аna, / }).click();
    const card = members.getByRole('group', { name: "Аna's card" });
    await card.getByRole('button', { name: 'Show safety number' }).click();
    await page.setViewportSize({ width: 1000, height: 500 });
    await expect(card).toBeInViewport({ ratio: 1 });
    await expect(card.getByText(/^\d{5}( \d{5}){11}$/)).toBeInViewport({ ratio: 1 });
  });
});

for (const theme of ['dark', 'light'] as const) {
  test(`text that changed is easy to read (${theme})`, async ({ page }) => {
    await openSeeded(page, `/?theme=${theme}`);
    const row = rowOf(page, 'Count me in');
    await row.hover();
    const members = membersOf(page);
    // Kit is offline, which fades their row but not their card.
    await members.getByRole('button', { name: /^Аna, / }).click();
    await members.getByRole('button', { name: 'Show safety number' }).click();
    await expect(members.getByRole('group', { name: 'Safety number' })).toBeVisible();
    for (const [what, els] of Object.entries({
      'person card': members.locator('.card p, .card .btn, .card .label'),
      'trust labels': row.locator('.trust-chip'),
      'IDs in messages': page.locator('li.msg .meta .tag, li.msg .meta .owner'),
      'approval card': page.locator('li.approval .summary, li.approval .meta, li.approval time, li.approval .tag, li.approval summary, li.approval button'),
      'member list': members.locator('.primary, .sub, .flag, .badge'),
      'rail badges': page.locator('.rail .badge, .rail .initials'),
    })) {
      expect(await els.count(), what).toBeGreaterThan(0);
      expect(await contrast(els), what).toBeGreaterThanOrEqual(4.5);
    }
  });
}
