// The main flows, as a person would do them.
import { expect, messages, openSeeded, saveCode, test } from './fixtures';

test('a new community for the network at home starts without an alarm', async ({ page }) => {
  await page.goto('/?fresh');
  await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
  await page.evaluate(() => {
    window.__poochMock!.reachOfNew = {
      case: 'same_network_only',
      summary: 'Only people on your own network can join right now.',
      outside_can_join: false,
    };
  });
  await page.getByRole('button', { name: /Start a community/ }).click();
  await page.getByLabel('Community name').fill('Friday games');
  await page.getByRole('button', { name: 'Start community' }).click();
  await expect(page.getByText('People on your own network can join.')).toBeVisible();
  await expect(page.getByText(/For friends elsewhere, your router has to let them in\. Connection/)).toBeVisible();
  await expect(page.getByText(/UPnP|Only people/)).toHaveCount(0);
});

test('first run: start a community and get an invite link', async ({ page }) => {
  await page.goto('/?fresh');
  await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
  await page.getByRole('button', { name: /Start a community/ }).click();
  // The first question has focus.
  await expect(page.getByLabel('Community name')).toBeFocused();
  await page.getByLabel('Community name').fill('Friday games');
  await page.getByRole('radio', { name: 'Picture 🎲' }).click();
  await page.getByLabel('Your name (optional)').fill('Jo');
  await page.getByRole('button', { name: 'Start community' }).click();

  await expect(page.getByText('Friday games is ready')).toBeVisible();
  await expect(page.getByText(/friends can join from anywhere/)).toBeVisible();
  await page.getByRole('button', { name: 'Go to Friday games' }).click();
  await saveCode(page);

  const invite = page.getByRole('dialog', { name: 'Invite friends to Friday games' });
  await expect(invite).toBeVisible();
  await expect(invite.getByLabel('Invite link')).toHaveValue(/^https:\/\/pooch\.chat\/join#/);
  await expect(invite.getByText('Works for 7 days, for 5 people.')).toBeVisible();
  await invite.getByLabel('How many people').selectOption({ label: '1 person' });
  await expect(invite.getByText('Works for 7 days, for 1 person.')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(invite).toBeHidden();

  await expect(page.getByRole('heading', { name: 'Welcome to #general!' })).toBeVisible();
  await expect(messages(page, '#general')).toBeAttached();
  await expect(page.getByRole('complementary', { name: 'Friday games channels' }).getByText('Jo', { exact: true })).toBeVisible();

  // Spike 7: that name is your profile everyone sees, not a local label.
  const members = page.getByRole('complementary', { name: 'Members' });
  await expect(members.getByRole('button', { name: /^Jo, badge .+, Owner, online$/ })).toBeVisible();
  await page.getByRole('button', { name: 'Settings' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings.getByLabel('Your name')).toHaveValue('Jo');
  await expect(settings.getByText(/Everyone in Friday games sees it/)).toBeVisible();
  expect(await page.evaluate(() => [...(window.__poochMock?.communities.values() ?? [])].map((c) => c.me.profile_name))).toEqual(['Jo']);
});

test('presence: people come and go; idle; appear offline', async ({ page }) => {
  await openSeeded(page);
  const members = page.getByRole('complementary', { name: 'Members' });
  await expect(members.getByRole('heading', { name: 'Online — 4' })).toBeVisible();
  await expect(members.getByRole('button', { name: /^Sam, badge .+, Admin, online$/ })).toBeVisible();
  await expect(members.getByRole('button', { name: /^Ana, badge .+, Member, idle$/ })).toBeVisible();

  await page.evaluate(() => window.__poochMock?.presenceChange('offline'));
  await expect(members.getByRole('button', { name: /^Sam, badge .+, Admin, offline$/ })).toBeVisible();
  await expect(members.getByRole('heading', { name: 'Offline — 2' })).toBeVisible();
  await page.evaluate(() => window.__poochMock?.presenceChange('online'));
  await expect(members.getByRole('button', { name: /^Sam, badge .+, Admin, online$/ })).toBeVisible();

  // Appear offline, from your own card: others stop seeing you.
  await members.getByRole('button', { name: /^Jo, / }).click();
  await members.getByRole('group', { name: "Jo's card" }).getByLabel('Appear offline').check();
  await expect(page.getByText('Appearing offline')).toBeVisible();
  await expect(members.getByRole('button', { name: /^Jo, .*, offline$/ })).toBeVisible();
  const here = await page.evaluate(() => {
    const m = window.__poochMock;
    const c = m?.communities.get(m.order[0]);
    return c ? [...c.presence.keys()].includes(c.me.person.id) : null;
  });
  expect(here).toBe(false);
});

test('names: people with one name are told apart, without a warning', async ({ page }) => {
  await openSeeded(page);
  const members = page.getByRole('complementary', { name: 'Members' });
  const ana = members.getByRole('button', { name: /^Ana, / });
  const kit = members.getByRole('button', { name: /^Аna, / });
  for (const one of [ana, kit]) {
    await expect(one).toContainText(/member-[0-9a-f]{16}/);
    await expect(one).toHaveAccessibleName(/same name as someone else/);
    await expect(one.locator('.careful')).toHaveCount(0);
  }
  const badge = async (b: typeof ana) => (await b.getAttribute('aria-label'))?.split(', ')[1];
  expect(await badge(ana)).not.toEqual(await badge(kit));

  // A private nickname, only on this computer.
  await kit.click();
  const card = members.getByRole('group', { name: "Аna's card" });
  await card.getByLabel(/Your nickname for them/).fill('Kit');
  await card.getByRole('button', { name: 'Save' }).click();
  await expect(members.getByRole('button', { name: /^Kit, / })).toBeVisible();
  // The card now goes by your nickname, and still shows the name they chose.
  const renamed = members.getByRole('group', { name: "Kit's card" });
  await expect(renamed.getByText(/calls themself Аna/)).toBeVisible();
  await renamed.getByRole('button', { name: 'Show safety number' }).click();
  await expect(renamed.getByText(/^\d{5}( \d{5}){11}$/)).toBeVisible();
});

test('topic: an admin edits it in the top bar', async ({ page }) => {
  await openSeeded(page);
  await page.getByRole('button', { name: /^Topic: Anything goes/ }).click();
  const input = page.getByLabel('Channel topic');
  await expect(input).toBeFocused();
  await input.fill('Board games at Jo’s on Saturday');
  await input.press('Enter');
  await expect(page.getByRole('button', { name: /^Topic: Board games at Jo’s on Saturday/ })).toBeVisible();
  // Esc leaves it as it was.
  await page.getByRole('button', { name: /^Topic: Board games/ }).click();
  await page.getByLabel('Channel topic').fill('nope');
  await page.getByLabel('Channel topic').press('Escape');
  await expect(page.getByRole('button', { name: /^Topic: Board games at Jo’s on Saturday/ })).toBeVisible();
});

test('restrict an open channel, then open it again', async ({ page }) => {
  await openSeeded(page);
  const nav = page.getByRole('navigation', { name: 'Channels and direct messages' });
  // The gear shows on hover.
  await nav.getByRole('button', { name: /^#games/ }).hover();
  await nav.getByRole('button', { name: 'Edit #games' }).click();
  const dlg = page.getByRole('dialog', { name: 'Edit #games' });
  await dlg.getByText('Only some people').click();
  await expect(dlg.getByRole('note')).toContainText("it's locked again without them, so they can't read anything new");
  await expect(dlg.getByRole('note')).toContainText("What they've already read stays on their devices");
  await dlg.getByRole('checkbox', { name: /Sam/ }).check();
  await dlg.getByRole('button', { name: 'Save' }).click();
  await expect(nav.getByRole('button', { name: '#games, only some people' })).toBeVisible();

  await nav.getByRole('button', { name: /^#games/ }).hover();
  await nav.getByRole('button', { name: 'Edit #games' }).click();
  await dlg.getByText('Everyone', { exact: true }).click();
  await expect(dlg.getByRole('note')).toContainText('history setting');
  await dlg.getByRole('button', { name: 'Save' }).click();
  await expect(nav.getByRole('button', { name: '#games', exact: true })).toBeVisible();
});

test('approve an agent request from its card', async ({ page }) => {
  await openSeeded(page);
  const list = messages(page, '#general');
  const card = list.getByRole('listitem', { name: /helper asks for approval: Post the game list/ });
  await expect(card).toBeVisible();
  await expect(card.getByText(/Waiting for Jo/)).toBeVisible();
  await card.getByRole('button', { name: 'Approve' }).click();
  await expect(list.getByRole('listitem', { name: /Approved by Jo/ })).toBeVisible();
  await expect(card.getByRole('button', { name: 'Approve' })).toHaveCount(0);

  // A request for someone else: you see it, without buttons.
  await page.evaluate(() => window.__poochMock?.agentAsks('Rename #games', { askOthers: true }));
  const other = list.getByRole('listitem', { name: /Rename #games\. Waiting for Sam/ });
  await expect(other).toBeVisible();
  await expect(other.getByRole('button')).toHaveCount(0);
});

test('pause an agent from the member list (right-click)', async ({ page }) => {
  await openSeeded(page);
  const members = page.getByRole('complementary', { name: 'Members' });
  await members.getByRole('button', { name: /^helper, / }).click({ button: 'right' });
  const card = members.getByRole('group', { name: "helper's card" });
  await expect(card.getByText(/it can still\s+read, but nothing it posts is accepted/)).toBeVisible();
  await card.getByRole('button', { name: 'Pause' }).click();
  await expect(members.getByRole('button', { name: /^helper, .*, paused, / })).toBeVisible();
  await expect(page.getByText('Paused. It can still read, but not post.')).toBeVisible();
  await card.getByRole('button', { name: 'Resume' }).click();
  await expect(page.getByText('Running again.')).toBeVisible();
  await expect(members.getByRole('button', { name: /^helper, / })).not.toHaveAttribute('aria-label', /paused/);
});

test('join with a link', async ({ page }) => {
  await page.goto('/?fresh');
  await page.getByRole('button', { name: /Join with a link/ }).click();
  await page.getByLabel('Invite link').fill('  pooch.chat/join#abc  ');
  await page.getByRole('button', { name: 'Join' }).click();
  await expect(page.getByRole('alert')).toContainText("That invite link isn't complete.");
  await page.getByLabel('Invite link').fill('https://pooch.chat/join#Zx8Qk2mP0aB7');
  await page.getByRole('button', { name: 'Join' }).click();
  await expect(messages(page, '#general')).toBeVisible();
  await expect(page.getByText('Welcome! 🧗')).toBeVisible();
});

test('send a message with Enter; Shift+Enter makes a new line', async ({ page }) => {
  await openSeeded(page);
  const box = page.getByLabel('Message #general');
  await expect(box).toBeFocused();
  await box.fill('first line');
  await box.press('Shift+Enter');
  await box.pressSequentially('second **line**');
  await box.press('Enter');
  await expect(box).toHaveValue('');
  const list = messages(page, '#general');
  const sent = list.locator('li.msg').last();
  await expect(sent).toContainText('first line');
  await expect(sent.locator('strong')).toHaveText('line');
  await expect(sent.locator('br')).toHaveCount(1);
  await expect(list.getByText(/Sending/)).toHaveCount(0);
});

test('mention someone with the @ list', async ({ page }) => {
  await openSeeded(page);
  const box = page.getByLabel('Message #general');
  await box.pressSequentially('hey @');
  const options = page.getByRole('listbox', { name: 'People to mention' });
  await expect(options).toBeVisible();
  await box.press('Enter');
  await box.pressSequentially('see you');
  await box.press('Enter');
  await expect(messages(page, '#general').locator('li.msg').last().locator('.md-mention')).toHaveCount(1);
});

test('start a DM from the member list and send in it', async ({ page }) => {
  await openSeeded(page);
  const members = page.getByRole('complementary', { name: 'Members' });
  const someone = members.getByRole('button', { name: /^Sam, / });
  const handle = (await someone.getAttribute('aria-label'))?.split(',')[0] ?? '';
  await someone.click();
  await members.getByRole('button', { name: 'Send a message' }).click();
  const list = messages(page, handle);
  // (Empty, so it has no height yet.)
  await expect(list).toBeAttached();
  await expect(page.getByText(`This is the start of your conversation with ${handle}.`)).toBeVisible();
  const box = page.getByLabel(`Message @${handle}`);
  await box.fill('just us');
  await box.press('Enter');
  await expect(list.getByText('just us')).toBeVisible();
  await expect(
    page.getByRole('navigation', { name: 'Channels and direct messages' }).getByRole('button', { name: `Direct message with ${handle}` }),
  ).toBeVisible();
});

test('edit with Up, then edit again from the hover bar', async ({ page }) => {
  await openSeeded(page);
  const box = page.getByLabel('Message #general');
  await box.fill('helo');
  await box.press('Enter');
  const list = messages(page, '#general');
  await expect(list.getByText('helo')).toBeVisible();
  await expect(list.getByText(/Sending/)).toHaveCount(0);

  await box.press('ArrowUp');
  const edit = page.getByLabel('Edit message');
  await expect(edit).toBeFocused();
  await edit.fill('hello');
  await edit.press('Enter');
  const mine = list.locator('li.msg').last();
  await expect(mine).toContainText('hello');
  await expect(mine.getByText('(edited)')).toBeVisible();

  await mine.hover();
  await mine.getByRole('button', { name: 'Edit' }).click();
  await page.getByLabel('Edit message').press('Escape');
  await expect(page.getByLabel('Edit message')).toBeHidden();
});

test('react from the hover bar, and take it back', async ({ page }) => {
  await openSeeded(page);
  const row = messages(page, '#general').locator('li.msg', { hasText: 'Yes! I can bring snacks.' });
  await row.hover();
  await row.getByRole('toolbar', { name: 'Message actions' }).getByRole('button', { name: 'Add a reaction' }).click();
  await row.getByRole('button', { name: 'React with 🎉' }).click();
  const mine = row.getByRole('button', { name: /^🎉 1, press to take yours away/ });
  await expect(mine).toBeVisible();
  await expect(mine).toHaveAttribute('aria-pressed', 'true');
  await mine.click();
  await expect(row.getByRole('button', { name: /^🎉/ })).toHaveCount(0);
});

test('reply to a message', async ({ page }) => {
  await openSeeded(page);
  const row = messages(page, '#general').locator('li.msg', { hasText: 'Around 6 works for me.' });
  await row.hover();
  await row.getByRole('button', { name: 'Reply' }).click();
  await expect(page.getByText(/^Replying to/)).toBeVisible();
  const box = page.getByLabel('Message #general');
  await expect(box).toBeFocused();
  await box.fill('6 is perfect');
  await box.press('Enter');
  const last = messages(page, '#general').locator('li.msg').last();
  await expect(last.locator('.reply-preview')).toContainText('Around 6 works for me.');
});

test('offline: sending…, then not sent, then retry', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => window.__poochMock?.networkDown());
  await expect(page.getByRole('button', { name: 'Not connected' })).toBeVisible();
  const box = page.getByLabel('Message #general');
  await box.fill('are you there?');
  await box.press('Enter');
  const row = messages(page, '#general').locator('li.msg').last();
  await expect(row).toContainText('are you there?');
  await expect(row.getByText('Sending… (waiting to connect)')).toBeVisible();
  await expect(page.getByText('Messages are saved here and sent later.')).toBeVisible();

  await page.evaluate(() => window.__poochMock?.expireWaiting());
  await expect(row.getByRole('alert')).toContainText("Not sent. It couldn't be sent within 7 days.");

  await page.evaluate(() => window.__poochMock?.networkUp());
  await row.getByRole('button', { name: 'Retry' }).click();
  await expect(row.getByText(/Not sent|Sending/)).toHaveCount(0);
  await expect(messages(page, '#general').locator('li.msg').last()).toContainText('are you there?');
});

test('offline: discard a message that was not sent', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => window.__poochMock?.networkDown());
  const box = page.getByLabel('Message #general');
  await box.fill('never mind');
  await box.press('Enter');
  await page.evaluate(() => window.__poochMock?.expireWaiting());
  const row = messages(page, '#general').locator('li.msg', { hasText: 'never mind' });
  await row.getByRole('button', { name: 'Discard' }).click();
  await expect(row).toHaveCount(0);
});

test('Ctrl+K quick switcher, Alt+Up/Down and Esc', async ({ page }) => {
  await openSeeded(page);
  await page.keyboard.press('Control+k');
  const input = page.getByRole('combobox', { name: 'Where would you like to go?' });
  await expect(input).toBeFocused();
  await input.fill('gam');
  await page.keyboard.press('Enter');
  await expect(messages(page, '#games')).toBeVisible();

  await page.keyboard.press('Control+k');
  await page.keyboard.type('*book');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1, name: 'general' })).toBeVisible();
  await expect(page.getByRole('complementary', { name: 'Book club channels' })).toBeVisible();

  await page.keyboard.press('Control+k');
  await expect(input).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(input).toBeHidden();

  // Back to Pack, which remembers #games; then down and up a channel.
  await page.keyboard.press('Control+Alt+ArrowUp');
  await expect(page.getByRole('complementary', { name: 'Pack channels' })).toBeVisible();
  await expect(messages(page, '#games')).toBeVisible();
  await page.keyboard.press('Alt+ArrowDown');
  await expect(messages(page, '#plans')).toBeVisible();
  await page.keyboard.press('Alt+ArrowUp');
  await page.keyboard.press('Alt+ArrowUp');
  await expect(messages(page, '#general')).toBeVisible();
});

test('scrolling up loads older history, page by page', async ({ page }) => {
  await page.goto('/?long');
  await expect(messages(page, '#general')).toBeVisible();
  await page.getByRole('button', { name: /^#games/ }).click();
  const list = messages(page, '#games');
  await expect(list.getByText('New expansion is out')).toBeVisible();
  // The first page holds the newest 50; the oldest aren't loaded yet.
  await expect(list.getByText('Old message 1', { exact: true })).toHaveCount(0);
  const scroller = page.locator('.scroller');
  for (let i = 0; i < 6; i++) {
    await scroller.evaluate((el) => (el.scrollTop = 0));
    await page.waitForTimeout(150);
  }
  await expect(list.getByText('Old message 1', { exact: true })).toBeAttached();
  await expect(page.getByRole('heading', { name: 'Welcome to #games!' })).toBeAttached();
  await expect(page.getByRole('button', { name: /Jump to present/ })).toBeVisible();
  await page.getByRole('button', { name: /Jump to present/ }).click();
  await expect(list.getByText('New expansion is out')).toBeInViewport();
});

test('channels: create a restricted one with people in it', async ({ page }) => {
  await openSeeded(page);
  await page.getByRole('button', { name: 'Create channel' }).click();
  const dlg = page.getByRole('dialog', { name: 'Create a channel' });
  await dlg.getByLabel('Channel name').fill('secret plans');
  await dlg.getByText('Only some people').click();
  await dlg.getByRole('checkbox').first().check();
  await dlg.getByRole('button', { name: 'Create channel' }).click();
  await expect(messages(page, '#secret-plans')).toBeAttached();
  await expect(page.getByLabel('Message #secret-plans')).toBeFocused();
  await expect(page.getByRole('button', { name: '#secret-plans, only some people' })).toBeVisible();
  await expect(page.getByText('Only the people in this channel and whoever runs the server can read it.')).toBeVisible();
});

test('the connection panel speaks plainly', async ({ page }) => {
  await openSeeded(page);
  await page.getByRole('button', { name: /^Pack$/ }).click();
  await page.getByRole('menuitem', { name: 'Connection' }).click();
  const dlg = page.getByRole('dialog', { name: 'Connection' });
  await expect(dlg.getByText('Connected', { exact: true })).toBeVisible();
  await expect(dlg.getByText(/friends can join from anywhere/)).toBeVisible();
  await expect(dlg.getByText('Everything looks fine.')).toBeVisible();
  await page.evaluate(() => window.__poochMock?.networkDown());
  await dlg.getByRole('button', { name: 'Check again' }).click();
  await expect(dlg.getByText("Can't reach the community's host.")).toBeVisible();
  await expect(dlg.getByText(/check your own internet connection/)).toBeVisible();
});

test('a mention arriving in the background counts in the title and notifies', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => {
    document.hasFocus = () => false;
    window.__poochMock?.incoming({ channel: 'games', text: 'over here', mentionMe: true });
  });
  await expect.poll(() => page.evaluate(() => window.__poochMock?.notifications.length)).toBe(1);
  await expect(page).toHaveTitle(/^\(\d+\) Pooch/);
  await expect(page.getByRole('button', { name: /^#games, 1 mentions/ })).toBeVisible();
});
