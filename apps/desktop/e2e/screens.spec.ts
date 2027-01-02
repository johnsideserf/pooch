// Screenshots of the main screens in both themes, to look at (nothing
// compares them; docs/ui/screens/ isn't in the repository). The data is the
// pretend backend's.
import { fileURLToPath } from 'node:url';
import { expect, messages, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));

for (const theme of ['dark', 'light'] as const) {
  test.describe(`${theme} theme`, () => {
    // Always the same evening, so a new run changes only what changed.
    test.beforeEach(({ page }) => page.clock.setSystemTime(new Date(2026, 11, 21, 20, 12)));

    test('welcome', async ({ page }) => {
      await page.goto(`/?fresh&theme=${theme}`);
      await expect(page.getByRole('heading', { name: 'Welcome to Pooch' })).toBeVisible();
      await page.screenshot({ path: `${DIR}welcome-${theme}.png` });
      await page.getByRole('button', { name: /Start a community/ }).click();
      await page.getByLabel('Community name').fill('Friday games');
      await page.screenshot({ path: `${DIR}start-${theme}.png` });
    });

    test('chat', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      const list = messages(page, '#general');
      await expect(list).toBeVisible();
      await expect(list.getByText('Around 6 works for me.')).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}chat-${theme}.png` });

      // Hover actions and an outbox state.
      await page.evaluate(() => window.__poochMock?.networkDown());
      const box = page.getByLabel('Message #general');
      await box.fill('Leaving now, see you soon!');
      await box.press('Enter');
      await box.fill('Can someone grab ice on the way?');
      await box.press('Enter');
      await page.evaluate(() => window.__poochMock?.expireWaiting());
      await box.fill('Running a bit late');
      await box.press('Enter');
      await expect(list.getByText('Sending… (waiting to connect)')).toBeVisible();
      await list.locator('li.msg', { hasText: 'Around 6 works for me.' }).hover();
      await page.screenshot({ path: `${DIR}outbox-${theme}.png` });
    });

    // Trust labels: always there on messages to your agent, the rest on
    // hover; and a post that isn't confirmed yet (spike 8).
    test('trust labels and a pending message', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      const list = messages(page, '#general');
      await expect(list.getByText('Around 6 works for me.')).toBeVisible();
      await page.evaluate(() => {
        const m = window.__poochMock!;
        const c = m.communities.get(m.order[0])!;
        const helper = c.members.find((x) => x.is_agent)!.person.id;
        m.agentJoins('scout');
        m.incoming({ text: 'can you book a table for 6?', mention: [helper] });
        m.incoming({ text: 'Bring a coat, it gets cold on the balcony.' });
      });
      const last = list.locator('li.msg').last();
      await expect(last).toContainText('Bring a coat');
      await last.hover();
      await page.screenshot({ path: `${DIR}trust-hover-${theme}.png` });
      await list.locator('li.msg', { hasText: 'can you book a table' }).hover();
      await page.screenshot({ path: `${DIR}trust-addressed-hover-${theme}.png` });

      await page.evaluate(() => window.__poochMock!.unconfirmedPost('I booked the table for 6 at Jo’s.'));
      await expect(list.getByText('Pending', { exact: true })).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}pending-${theme}.png` });
    });

    // Who can read what, and what an approval does and doesn't do; the same
    // with text twice as large.
    for (const large of [false, true]) {
      test(`who can read it${large ? ', with large text' : ''}`, async ({ page }) => {
        const shot = async (name: string) => {
          if (large) {
            await page.evaluate(() => {
              const all = [...document.querySelectorAll<HTMLElement>('body *')];
              for (const e of all.filter((e) => e.dataset.large)) e.style.fontSize = '';
              const sizes = all.map((e) => parseFloat(getComputedStyle(e).fontSize));
              all.forEach((e, n) => {
                e.style.fontSize = `${2 * sizes[n]}px`;
                e.dataset.large = 'yes';
              });
            });
          }
          await page.mouse.move(0, 0);
          await page.screenshot({ path: `${DIR}${name}${large ? '-large' : ''}-${theme}.png` });
        };
        await page.goto(`/?theme=${theme}`);
        const approval = messages(page, '#general').getByRole('listitem', { name: /helper asks for approval/ });
        await expect(approval).toContainText("Pooch can't stop an agent that doesn't keep to it.");
        await shot('approval-words');
        await approval.scrollIntoViewIfNeeded();
        await shot('approval-words');
        // Nothing sticks out of the card.
        expect(await approval.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);

        await page.goto(`/?theme=${theme}`);
        await page.getByRole('button', { name: 'Create channel' }).click();
        const dlg = page.getByRole('dialog');
        await dlg.getByLabel('Name').fill('secret-plans');
        await dlg.getByText('Only some people').click();
        await expect(dlg.getByText(/Only the people you choose and whoever runs the server can read it\./)).toBeVisible();
        await shot('restricted-new');
        await dlg.getByRole('button', { name: 'Create' }).click();
        await expect(page.getByText('Only the people in this channel and whoever runs the server can read it.')).toBeVisible();
        await shot('restricted-start');

        await page.goto(`/?theme=${theme}`);
        const nav = page.getByRole('navigation', { name: 'Channels and direct messages' });
        await nav.getByRole('button', { name: /^Direct message with Sam/ }).click();
        await page.locator('.scroller').evaluate((el) => (el.scrollTop = 0));
        await expect(page.getByText('Only the people in this conversation can read it.')).toBeVisible();
        await shot('dm-start');

        await page.getByRole('button', { name: 'Settings' }).click();
        const hidden = page.getByText('(you stay connected; others see you as offline)');
        await hidden.scrollIntoViewIfNeeded();
        await shot('appear-offline');
      });
    }

    test('empty states and rail badges', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general')).toBeVisible();
      await page.locator('.scroller').evaluate((el) => (el.scrollTop = 0));
      await expect(page.getByRole('heading', { name: 'Welcome to #general!' })).toBeInViewport();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}channel-start-${theme}.png` });

      await page.getByRole('button', { name: /^Book club/ }).click();
      await expect(page.getByText('No direct messages yet.')).toBeVisible();
      await page.evaluate(() => {
        for (let i = 0; i < 100; i++) window.__poochMock!.incoming({ channel: 'games', text: `${i}`, mentionMe: true });
      });
      await expect(page.locator('.rail').getByText('99+')).toBeVisible();
      await page.screenshot({ path: `${DIR}empty-dms-${theme}.png` });

      await page.getByRole('button', { name: /^Pack/ }).first().click();
      await page.getByRole('button', { name: 'Create channel' }).click();
      await page.getByLabel('Channel name').fill('photos');
      await page.getByRole('dialog').getByRole('button', { name: 'Create channel' }).click();
      await expect(page.getByText('No messages yet. Say hello!')).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}empty-channel-${theme}.png` });
    });

    test('dialogs', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general')).toBeVisible();
      await page.keyboard.press('Control+k');
      await page.screenshot({ path: `${DIR}switcher-${theme}.png` });
      await page.keyboard.press('Escape');

      await page.getByRole('button', { name: /^Pack$/ }).click();
      await page.screenshot({ path: `${DIR}menu-${theme}.png` });
      await page.getByRole('menuitem', { name: 'Invite people' }).click();
      await expect(page.getByLabel('Invite link')).toHaveValue(/pooch\.chat/);
      await page.screenshot({ path: `${DIR}invite-${theme}.png` });
      await page.keyboard.press('Escape');

      await page.getByRole('button', { name: /^Pack$/ }).click();
      await page.getByRole('menuitem', { name: 'Message someone' }).click();
      await expect(page.getByRole('dialog', { name: 'Message someone' })).toBeVisible();
      await page.screenshot({ path: `${DIR}message-someone-${theme}.png` });
      await page.keyboard.press('Escape');

      await page.getByRole('button', { name: /^Pack$/ }).click();
      await page.getByRole('menuitem', { name: 'Connection' }).click();
      await expect(page.getByText('Everything looks fine.')).toBeVisible();
      await page.screenshot({ path: `${DIR}connection-${theme}.png` });
    });

    // Files (spike 9).
    test('files', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      const list = messages(page, '#general');
      await expect(list.getByText('Around 6 works for me.')).toBeVisible();

      // The composer, with a picture, a PDF and one that's too big.
      await page.evaluate(async () => {
        const c = document.createElement('canvas');
        c.width = 1200;
        c.height = 800;
        const g = c.getContext('2d')!;
        g.fillStyle = '#7fb3d5';
        g.fillRect(0, 0, 1200, 800);
        g.fillStyle = '#4e7d4f';
        g.fillRect(0, 520, 1200, 280);
        g.fillStyle = '#c0392b';
        g.fillRect(420, 300, 340, 260);
        const blob = await new Promise<Blob>((r) => c.toBlob((b) => r(b!), 'image/png'));
        const big = new File(['x'], 'holiday-film.mp4');
        Object.defineProperty(big, 'size', { value: 300 * 1024 * 1024 });
        const files = [new File([blob], 'cabin.png'), new File(['%PDF-1.7 plan'], 'route-and-packing-list.pdf'), big];
        const d = new DataTransfer();
        for (const f of files) d.items.add(f);
        // The size set above lives on the object, so hand over the array.
        const e = new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: d });
        Object.defineProperty(e, 'clipboardData', { value: { files, types: ['Files'] } });
        document.getElementById('composer-input')!.dispatchEvent(e);
      });
      const tray = page.getByRole('list', { name: 'Files to send' });
      await expect(tray.getByText(/too big/)).toBeVisible();
      await tray.getByRole('checkbox', { name: 'Keep original' }).focus();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}files-composer-${theme}.png` });

      // On the way.
      await page.getByRole('button', { name: 'Remove holiday-film.mp4' }).click();
      await page.evaluate(() => (window.__poochMock!.holdUploads = true));
      const box = page.getByLabel('Message #general');
      await box.fill('The cabin, and how to get there');
      await box.press('Enter');
      await expect(list.getByText('Uploading 2 files… 0%')).toBeVisible();
      await page.evaluate(() => window.__poochMock!.uploadTo(0.4));
      await expect(list.getByText(/Uploading 2 files… (39|40)%/)).toBeVisible();
      await expect(list.locator('img').first()).toBeVisible();
      await page.screenshot({ path: `${DIR}files-uploading-${theme}.png` });
      await page.evaluate(() => window.__poochMock!.releaseUploads());
      await expect(list.getByText(/Uploading|Sending/)).toHaveCount(0);

      // Received: pictures, cards, a saved one, and one still being got.
      await page.evaluate(() => {
        const m = window.__poochMock!;
        m.incoming({
          text: 'From last weekend',
          files: [{ name: 'hills.jpg', alt: 'Hills in the evening' }, { name: 'lake.jpg' }],
        });
        m.incoming({
          text: '',
          files: [
            { name: 'game-scores.xlsx', kind: 'Office document', size: 48_231 },
            { name: 'photo.jpg.exe', kind: 'File', size: 2_411_000 },
            { name: 'the-whole-evening.mp4', kind: 'Video', size: 73_400_320 },
          ],
        });
      });
      await list.getByRole('button', { name: 'Save game-scores.xlsx' }).click();
      await expect(list.getByText(/^Saved as game-scores\.xlsx/)).toBeVisible();
      await page.evaluate(() => (window.__poochMock!.holdDownloads = true));
      await list.getByRole('button', { name: 'Save the-whole-evening.mp4' }).click();
      await expect(list.getByRole('progressbar')).toHaveJSProperty('value', 50);
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}files-messages-${theme}.png` });

      await list.getByRole('button', { name: 'Hills in the evening. Press to enlarge' }).click();
      const viewer = page.getByRole('dialog', { name: 'hills.jpg' });
      await expect(viewer.getByRole('img', { name: 'Hills in the evening' })).toBeVisible();
      await page.screenshot({ path: `${DIR}files-viewer-${theme}.png` });
      await page.keyboard.press('Escape');

      // Dropping.
      await page.evaluate(() => {
        const d = new DataTransfer();
        d.items.add(new File(['x'], 'x'));
        document.body.dispatchEvent(new DragEvent('dragenter', { bubbles: true, cancelable: true, dataTransfer: d }));
      });
      await expect(page.getByText(/^Drop files to add them/)).toBeVisible();
      await page.screenshot({ path: `${DIR}files-drop-${theme}.png` });
      await page.evaluate(() => {
        const d = new DataTransfer();
        d.items.add(new File(['x'], 'x'));
        document.body.dispatchEvent(new DragEvent('dragleave', { bubbles: true, dataTransfer: d }));
      });

      // Deleting a message with files, and the host's limits.
      const row = list.locator('li.msg', { hasText: 'The cabin, and how to get there' });
      await row.hover();
      await row.getByRole('button', { name: 'More' }).click();
      await page.getByRole('menuitem', { name: /^Delete/ }).click();
      await expect(page.getByRole('dialog')).toContainText('Its 2 files are deleted');
      await page.screenshot({ path: `${DIR}files-delete-${theme}.png` });
      await page.keyboard.press('Escape');
      await page.getByRole('button', { name: /^Pack$/ }).click();
      await page.getByRole('menuitem', { name: 'Connection' }).click();
      const total = page.getByLabel('All files together (GB)');
      await total.scrollIntoViewIfNeeded();
      await expect(total).toHaveValue('10');
      await page.screenshot({ path: `${DIR}files-limits-${theme}.png` });
    });

    // People and agents.
    test('people and agents', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      const list = messages(page, '#general');
      const approval = list.getByRole('listitem', { name: /helper asks for approval/ });
      await expect(approval).toBeVisible();
      await approval.getByText('Details').click();
      await approval.scrollIntoViewIfNeeded();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}approval-${theme}.png` });

      const members = page.getByRole('complementary', { name: 'Members' });
      await members.getByRole('button', { name: /^helper, / }).click({ button: 'right' });
      await expect(members.getByRole('group', { name: "helper's card" })).toBeVisible();
      await page.screenshot({ path: `${DIR}agent-card-${theme}.png` });
      await members.getByRole('button', { name: /^helper, / }).click();

      await members.getByRole('button', { name: /^Аna, / }).click();
      const card = members.getByRole('group', { name: "Аna's card" });
      await card.getByRole('button', { name: 'Show safety number' }).click();
      await expect(card.getByText(/^\d{5}/)).toBeVisible();
      await page.screenshot({ path: `${DIR}lookalike-${theme}.png` });
      await page.setViewportSize({ width: 1000, height: 560 });
      await expect(card.getByText(/^\d{5}/)).toBeInViewport({ ratio: 1 });
      await page.screenshot({ path: `${DIR}lookalike-small-${theme}.png` });
      await page.setViewportSize({ width: 1240, height: 800 });
      await members.getByRole('button', { name: /^Аna, / }).click();

      await page.getByRole('button', { name: /^Topic: / }).click();
      await page.getByLabel('Channel topic').fill('Board games at Jo’s on Saturday');
      await page.screenshot({ path: `${DIR}topic-${theme}.png` });
      await page.getByLabel('Channel topic').press('Escape');

      await page.getByRole('button', { name: 'Settings' }).click();
      await expect(page.getByRole('dialog', { name: 'Settings' })).toBeVisible();
      await page.screenshot({ path: `${DIR}profile-${theme}.png` });
      await page.keyboard.press('Escape');

      const nav = page.getByRole('navigation', { name: 'Channels and direct messages' });
      await nav.getByRole('button', { name: /^#games/ }).hover();
      await nav.getByRole('button', { name: 'Edit #games' }).click();
      const dlg = page.getByRole('dialog', { name: 'Edit #games' });
      await dlg.getByText('Only some people').click();
      await dlg.getByRole('checkbox', { name: /Sam/ }).check();
      await page.screenshot({ path: `${DIR}restrict-${theme}.png` });
    });

    // Keeping order (spike 10).
    test('moderation', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      const list = messages(page, '#general');
      await expect(list.getByText('Around 6 works for me.')).toBeVisible();
      const ids = await page.evaluate(() => {
        const m = window.__poochMock!;
        const c = m.communities.get(m.order[0])!;
        const by = (name: string) => c.members.find((x) => x.profile_name === name)!.person.id;
        const ids = { sam: by('Sam'), ana: by('Ana'), kit: by('\u0410na') };
        m.agentJoins('scout', { owner: ids.kit });
        return ids;
      });
      const members = page.getByRole('complementary', { name: 'Members' });
      const dialog = page.getByRole('dialog');

      // The card, and the menu on a message.
      await members.getByRole('button', { name: /^Sam, / }).click();
      const card = members.getByRole('group', { name: "Sam's card" });
      await expect(card.getByRole('button', { name: 'Ban' })).toBeInViewport({ ratio: 1 });
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}moderation-card-${theme}.png` });
      const row = list.locator('li.msg', { hasText: 'Count me in' });
      await row.hover();
      await row.getByRole('button', { name: 'More' }).click();
      await page.screenshot({ path: `${DIR}moderation-menu-${theme}.png` });
      await page.keyboard.press('Escape');

      await card.getByRole('button', { name: 'Change role' }).click();
      await page.screenshot({ path: `${DIR}moderation-role-${theme}.png` });
      await page.keyboard.press('Escape');
      await card.getByRole('button', { name: 'Remove' }).click();
      await page.screenshot({ path: `${DIR}moderation-remove-${theme}.png` });
      await page.keyboard.press('Escape');
      await members.getByRole('button', { name: /^Sam, / }).click();

      // Deleting someone else's message.
      const snacks = list.locator('li.msg', { hasText: 'Yes! I can bring snacks.' });
      await snacks.focus();
      await page.keyboard.press('Delete');
      await expect(dialog).toContainText('People see that a moderator removed it');
      await page.screenshot({ path: `${DIR}moderation-delete-${theme}.png` });
      await dialog.getByRole('button', { name: 'Delete' }).click();
      await expect(list.getByText('A moderator removed a message by Sam')).toBeVisible();

      // Banning a lookalike, deleting what they wrote.
      await page.evaluate((id) => {
        const m = window.__poochMock!;
        m.posts(id, 60);
        m.delay = 5;
      }, ids.kit);
      await expect(list.getByText('Buy now! 60')).toBeVisible();
      await members.getByRole('button', { name: /^Аna, / }).click();
      await members.getByRole('button', { name: 'Ban', exact: true }).click();
      await dialog.getByLabel('Delete their messages').selectOption('From the last 24 hours');
      await dialog.getByRole('button', { name: 'Cancel' }).focus();
      await page.screenshot({ path: `${DIR}moderation-ban-${theme}.png` });
      await page.evaluate(() => {
        // Two steps, then it waits.
        const m = window.__poochMock!;
        setTimeout(() => {
          const timer = setInterval(() => {
            if ([...m.communities.values()].some((c) => [...c.cleanUps.values()].some((j) => j.done >= 16))) {
              m.holdCleanUps = true;
              clearInterval(timer);
            }
          }, 0);
        });
      });
      await dialog.getByRole('button', { name: 'Ban', exact: true }).click();
      await expect(page.getByRole('region', { name: /^Deleting messages by/ })).toBeVisible();
      await expect(page.getByText('Turned off 1 open invite link.')).toBeVisible();
      await page.waitForTimeout(400);
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}moderation-cleanup-${theme}.png` });
      await page.evaluate(() => window.__poochMock!.releaseCleanUps());
      await expect(page.getByText(/^Deleted 61 messages by/)).toBeVisible();
      await expect(list.getByText(/^A moderator removed 60 messages/)).toBeVisible();
      await page.evaluate(() => {
        for (const b of document.querySelectorAll<HTMLElement>('.toast .close')) b.click();
      });
      await expect(page.locator('.toast')).toHaveCount(0);

      // Who's banned, and their agent.
      await members.getByRole('button', { name: /^Banned/ }).click();
      await members.getByRole('button', { name: /^scout, / }).click();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}moderation-banned-${theme}.png` });
      await members.getByRole('button', { name: /^scout, / }).click();
      await members.getByRole('button', { name: /^Unban/ }).click();
      await page.screenshot({ path: `${DIR}moderation-unban-${theme}.png` });
      await page.keyboard.press('Escape');

      // What waits for the owner, and the log.
      await page.evaluate(({ sam, ana }) => window.__poochMock!.quarrel(ana, sam), ids);
      await expect(page.getByRole('region', { name: 'Waiting for you to decide' })).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}moderation-review-${theme}.png` });
      await page.getByRole('button', { name: 'Pack', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Moderation log' }).click();
      await expect(dialog.getByRole('listitem').first()).toBeVisible();
      await page.screenshot({ path: `${DIR}moderation-log-${theme}.png` });
      await page.keyboard.press('Escape');
    });

    // Searching, closing with files that weren't sent, and downloaded files
    // (spike 11).
    test('search', async ({ page }) => {
      await page.goto(`/?long&theme=${theme}`);
      await expect(messages(page, '#general').getByText('Around 6 works for me.')).toBeVisible();
      await page.evaluate(() => {
        const m = window.__poochMock!;
        m.incoming({ text: 'The games list, with prices', files: [{ name: 'Game night list.pdf', size: 91_000 }] });
      });
      await page.keyboard.press('Control+f');
      const panel = page.getByRole('complementary', { name: 'Search' });
      const input = panel.getByRole('textbox', { name: 'Search messages' });
      await expect(input).toBeFocused();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}search-${theme}.png` });
      await input.fill('game');
      await expect(panel.locator('.hit')).toHaveCount(3);
      await page.screenshot({ path: `${DIR}search-results-${theme}.png` });
      await input.fill('from:ana saturday');
      await expect(panel.getByText('Which “ana” do you mean?')).toBeVisible();
      await page.screenshot({ path: `${DIR}search-which-${theme}.png` });
      await input.fill('xylophone');
      await page.evaluate(() => (window.__poochMock!.gaps = { unreadable: 3, missing: true }));
      await expect(panel.getByText('Nothing found.')).toBeVisible();
      await page.screenshot({ path: `${DIR}search-nothing-${theme}.png` });
      await input.fill('"old message 40"');
      await panel.locator('.hit').first().click();
      const found = messages(page, '#games').locator('li.msg.found');
      await expect(found).toBeInViewport();
      await page.screenshot({ path: `${DIR}search-jump-${theme}.png` });
    });

    // Threads and the task board (spike 12).
    test('threads and tasks', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      const list = messages(page, '#general');
      await expect(list.getByText('Around 6 works for me.')).toBeVisible();
      await page.evaluate(() => {
        const m = window.__poochMock!;
        const c = m.communities.get(m.order[0])!;
        const sam = c.members.find((x) => x.profile_name === 'Sam')!.person.id;
        m.agentJoins('scout', { owner: sam });
        m.threads();
      });
      const snacks = list.locator('li.msg', { hasText: 'Yes! I can bring snacks.' });
      await expect(snacks.locator('.thread-chip')).toBeVisible();
      await page.evaluate(() => window.__poochMock!.incoming({ channel: 'Who brings what', text: 'Napkins too, please' }));
      await expect(page.getByRole('button', { name: 'Thread: Who brings what, unread' })).toBeVisible();
      await snacks.scrollIntoViewIfNeeded();
      await snacks.hover();
      await page.screenshot({ path: `${DIR}threads-chips-${theme}.png` });

      await list.locator('li.msg', { hasText: 'Around 6 works for me.' }).focus();
      await page.keyboard.press('t');
      await expect(page.getByRole('dialog', { name: 'Start a thread' })).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}thread-start-${theme}.png` });
      await page.keyboard.press('Escape');

      await snacks.locator('.thread-chip').click();
      await expect(messages(page, 'Who brings what').getByText('Napkins too, please')).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}thread-${theme}.png` });
      await page.keyboard.press('Escape');

      await page.getByRole('button', { name: 'Threads', exact: true }).click();
      await expect(page.getByRole('complementary', { name: 'Threads', exact: true })).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}thread-list-${theme}.png` });
      await page.keyboard.press('Escape');

      await page.getByRole('button', { name: 'Task board' }).click();
      const board = page.getByRole('region', { name: 'Tasks in #general' });
      await expect(board.getByText('Buy the expansion')).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}board-${theme}.png` });
      await board.getByRole('button', { name: 'Move Buy the expansion' }).click();
      await page.screenshot({ path: `${DIR}board-move-${theme}.png` });
      await page.keyboard.press('Escape');

      await board.getByRole('button', { name: /^Buy the expansion/ }).click();
      const panel = page.getByRole('complementary', { name: 'Thread: Buy the expansion' });
      await expect(messages(page, 'Buy the expansion').getByText('The shop has two left.')).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}task-${theme}.png` });
      await panel.getByRole('button', { name: /^Assigned to/ }).click();
      const who = page.getByRole('dialog', { name: 'Who does this?' });
      await expect(who.getByRole('button', { name: /^scout/ })).toBeVisible();
      await page.screenshot({ path: `${DIR}task-assign-${theme}.png` });
      await who.getByRole('button', { name: /^scout/ }).click();
      await expect(panel.getByText("scout is Sam's agent. Sam decides whether it acts on this.")).toBeVisible();
      await panel.getByRole('button', { name: /^Overdue/ }).click();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}task-agent-due-${theme}.png` });
      await page.keyboard.press('Escape');

      // The message it was started on is deleted.
      await page.evaluate(() => {
        const m = window.__poochMock!;
        const c = m.communities.get(m.order[0])!;
        const sam = c.members.find((x) => x.profile_name === 'Sam')!.person.id;
        const root = c.messages.get(c.channels[0].id)!.find((x) => x.text.includes('board games'))!;
        m.moderatorRemoves(root.id, sam);
      });
      await expect(panel.getByText(/was deleted/)).toBeVisible();
      await page.screenshot({ path: `${DIR}thread-root-deleted-${theme}.png` });
    });

    test('threads and tasks in a small window', async ({ page }) => {
      await page.setViewportSize({ width: 800, height: 600 });
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general')).toBeVisible();
      await page.evaluate(() => window.__poochMock!.threads());
      await page.getByRole('button', { name: 'Task board' }).click();
      const board = page.getByRole('region', { name: 'Tasks in #general' });
      await expect(board.getByText('Buy the expansion')).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}board-small-${theme}.png` });
      await board.getByRole('button', { name: /^Buy the expansion/ }).click();
      await expect(messages(page, 'Buy the expansion').getByText('The shop has two left.')).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}thread-small-${theme}.png` });
    });

    test('search in a small window', async ({ page }) => {
      await page.setViewportSize({ width: 800, height: 600 });
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general')).toBeVisible();
      await page.keyboard.press('Control+f');
      const panel = page.getByRole('complementary', { name: 'Search' });
      await panel.getByRole('textbox', { name: 'Search messages' }).fill('sam');
      await panel.getByRole('textbox', { name: 'Search messages' }).fill('works from:sam');
      await expect(panel.locator('.hit')).toHaveCount(1);
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}search-small-${theme}.png` });
    });

    test('closing with files that were not sent, and downloaded files', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general').getByText('Around 6 works for me.')).toBeVisible();
      await page
        .locator('input[type=file]')
        .setInputFiles({ name: 'Picnic plan.pdf', mimeType: '', buffer: Buffer.from('%PDF-1.7 x') });
      await expect.poll(() => page.evaluate(() => window.__poochMock!.unsent)).toBe(true);
      // (A host is asked about that first.)
      await page.evaluate(async () => {
        const m = window.__poochMock!;
        for (const community of m.order) await m.handle('stop_hosting', { community });
      });
      await page.evaluate(() => window.__poochMock!.closing());
      await expect(page.getByRole('button', { name: 'Stay' })).toBeFocused();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}closing-${theme}.png` });
      await page.keyboard.press('Enter');
      await page.evaluate(() =>
        window.__poochMock!.incoming({ text: 'Photos', files: [{ name: 'photos.zip', size: 734_003_200, here: true }] }),
      );
      await page.getByRole('button', { name: 'Settings' }).first().click();
      const box = page.getByRole('group', { name: 'Downloaded files' });
      await box.scrollIntoViewIfNeeded();
      await expect(box.getByText('700 MB of 2 GB used')).toBeVisible();
      await page.screenshot({ path: `${DIR}downloaded-files-${theme}.png` });
    });

    test('notifications, muting and For you', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general').getByText('Around 6 works for me.')).toBeVisible();
      await page.evaluate(() => {
        window.__poochMock!.threads();
        window.__poochMock!.incoming({ channel: 'games', text: 'bring dice?', mentionMe: true });
      });
      const games = page.getByRole('button', { name: /^#games/ });
      await games.click({ button: 'right' });
      await expect(page.getByRole('menu', { name: 'Notifications for #games' })).toBeVisible();
      await page.screenshot({ path: `${DIR}notices-menu-${theme}.png` });
      await page.getByRole('menuitem', { name: 'Mute for 8 hours' }).click();
      await page.getByRole('button', { name: 'Do not disturb', exact: true }).click();
      await page.screenshot({ path: `${DIR}notices-dnd-menu-${theme}.png` });
      await page.getByRole('menuitem', { name: 'For 1 hour' }).click();
      await page.getByRole('button', { name: 'For you', exact: true }).click();
      const panel = page.getByRole('complementary', { name: 'For you' });
      await expect(panel.locator('.item').first()).toBeFocused();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}for-you-${theme}.png` });
      await page.setViewportSize({ width: 800, height: 600 });
      await page.screenshot({ path: `${DIR}for-you-small-${theme}.png` });
      await page.setViewportSize({ width: 1240, height: 800 });
      await page.getByRole('button', { name: 'Settings', exact: true }).click();
      await expect(page.getByRole('radiogroup', { name: 'Notifications show' })).toBeVisible();
      await page.screenshot({ path: `${DIR}notices-settings-${theme}.png` });
    });

    test('your devices changed', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general').getByText('Around 6 works for me.')).toBeVisible();
      await page.evaluate(() => void window.__poochMock!.devicesAdded());
      const notice = page.getByRole('region', { name: 'Your devices changed' });
      await expect(notice).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}device-added-${theme}.png` });
      await notice.getByRole('button', { name: "That wasn't me" }).click();
      await page.screenshot({ path: `${DIR}device-not-me-${theme}.png` });
      await page.keyboard.press('Escape');
      await page.setViewportSize({ width: 800, height: 600 });
      await page.screenshot({ path: `${DIR}device-added-small-${theme}.png` });
      await notice.getByRole('button', { name: "That wasn't me" }).click();
      await page.screenshot({ path: `${DIR}device-not-me-small-${theme}.png` });
      await page.keyboard.press('Escape');
      await page.evaluate(() => void window.__poochMock!.devicesAdded({ count: 199 }));
      await expect(notice).toContainText('200 added');
      await page.screenshot({ path: `${DIR}device-many-small-${theme}.png` });
      await page.setViewportSize({ width: 1240, height: 800 });
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general')).toBeVisible();
      await page.evaluate(() => void window.__poochMock!.devicesAdded());
      await page.getByRole('button', { name: 'Settings', exact: true }).click();
      const list = page.getByRole('region', { name: 'Your devices in Pack' });
      await expect(list.getByText('device-3fa2c1')).toBeVisible();
      await list.scrollIntoViewIfNeeded();
      await page.screenshot({ path: `${DIR}device-list-${theme}.png` });
    });

    test('removed or banned', async ({ page }) => {
      await page.goto(`/?theme=${theme}`);
      await expect(messages(page, '#general').getByText('Around 6 works for me.')).toBeVisible();
      await page.evaluate(() => window.__poochMock!.youAre('removed'));
      const box = page.getByRole('region', { name: "You've been removed from Pack" });
      await expect(box).toBeVisible();
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${DIR}removed-${theme}.png` });
      await box.getByRole('button', { name: 'Use a new invite link' }).click();
      await box.getByLabel('New invite link').fill('https://pooch.chat/join#old-link-1234567');
      await box.getByRole('button', { name: 'Join again' }).click();
      await expect(box.getByRole('alert')).toBeVisible();
      await page.screenshot({ path: `${DIR}removed-invite-${theme}.png` });
      await page.evaluate(() => window.__poochMock!.youAre('banned'));
      await expect(page.getByRole('region', { name: "You've been banned from Pack" })).toBeVisible();
      await page.screenshot({ path: `${DIR}banned-${theme}.png` });
    });
  });
}
