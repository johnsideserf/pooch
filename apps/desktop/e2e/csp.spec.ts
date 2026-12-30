// The production build (with the pretend backend) under the app's real
// Content-Security-Policy: using the UI must not break a single rule.
// The shared fixture fails the test on any violation.
import { BUILT, expect, messages, test } from './fixtures';

test('the built UI works under the real CSP', async ({ page }) => {
  const res = await page.goto(BUILT);
  const csp = res?.headers()['content-security-policy'] ?? '';
  expect(csp).toContain("default-src 'self'");
  expect(csp).toContain("script-src 'self'");
  expect(csp).toContain("style-src 'self'");
  expect(csp).not.toContain('unsafe-inline');
  expect(csp).not.toContain('unsafe-eval');

  await expect(messages(page, '#general')).toBeVisible();
  // Styles from the stylesheet apply (the theme's colours are in use).
  const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  expect(bg).not.toBe('rgba(0, 0, 0, 0)');

  // Exercise what sets styles or builds DOM at run time.
  const box = page.getByLabel('Message #general');
  await box.fill('a\nb\nc\nd **bold** https://example.org');
  await box.press('Enter');
  await box.pressSequentially('@');
  await expect(page.getByRole('listbox', { name: 'People to mention' })).toBeVisible();
  await box.press('Escape');
  await box.fill('');

  const row = messages(page, '#general').locator('li.msg', { hasText: 'Yes! I can bring snacks.' });
  await row.hover();
  await row.getByRole('toolbar', { name: 'Message actions' }).getByRole('button', { name: 'Add a reaction' }).click();
  await row.getByRole('button', { name: 'React with 👍' }).click();

  await page.keyboard.press('Control+k');
  await page.keyboard.type('gam');
  await page.keyboard.press('Enter');
  await expect(messages(page, '#games')).toBeVisible();
  await page.getByRole('button', { name: 'Spoiler: press to show' }).click();

  await page.getByRole('button', { name: /^Pack$/ }).click();
  await page.getByRole('menuitem', { name: 'Invite people' }).click();
  await expect(page.getByLabel('Invite link')).toHaveValue(/pooch\.chat/);
  await page.keyboard.press('Escape');

  await page.getByRole('button', { name: 'Settings' }).click();
  await page.getByText('Light', { exact: true }).click();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  await page.keyboard.press('Escape');

  // Spike 12: a thread, the board, a card dragged and its menu.
  await page.evaluate(() => window.__poochMock!.threads());
  await page.keyboard.press('Control+k');
  await page.keyboard.type('gen');
  await page.keyboard.press('Enter');
  await page.getByRole('button', { name: 'Task board' }).click();
  const board = page.getByRole('region', { name: 'Tasks in #general' });
  const card = board.locator('.card', { hasText: 'Buy the expansion' });
  await card.dragTo(board.locator('.column[data-status="done"]'));
  await card.getByRole('button', { name: /^Move/ }).click();
  await page.keyboard.press('Escape');
  await card.locator('.open').click();
  await expect(messages(page, 'Buy the expansion')).toBeVisible();
});

test('pictures may come from one more place, and files work under that', async ({ page }) => {
  const res = await page.goto(BUILT);
  const csp = res?.headers()['content-security-policy'] ?? '';
  const img = csp.split(';').map((d) => d.trim()).filter((d) => d.startsWith('img-src'));
  // Exactly this: no blob:, data:, http: or https:.
  expect(img).toEqual(["img-src 'self' pooch-file:"]);
  expect(csp.match(/pooch-file/g)).toHaveLength(1);

  await expect(messages(page, '#general')).toBeVisible();
  // A real picture, so its preview is drawn (from bytes, not a blob: URL).
  await page.evaluate(async () => {
    const c = document.createElement('canvas');
    c.width = 90;
    c.height = 60;
    c.getContext('2d')!.fillRect(0, 0, 90, 60);
    const blob = await new Promise<Blob>((r) => c.toBlob((b) => r(b!), 'image/png'));
    const d = new DataTransfer();
    d.items.add(new File([blob], 'image.png'));
    document
      .getElementById('composer-input')!
      .dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: d }));
  });
  await expect(page.getByRole('img', { name: 'Preview of image.png' }).locator('canvas')).toHaveJSProperty('width', 90);
  await page.getByLabel('Message #general').press('Enter');
  await messages(page, '#general').getByRole('button', { name: 'image.png. Press to enlarge' }).click();
  await expect(page.getByRole('dialog', { name: 'image.png' }).getByRole('img', { name: 'image.png' })).toBeVisible();
  await page.keyboard.press('Escape');
});

test('no remote requests: everything comes from the app itself', async ({ page }) => {
  const outside: string[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (`${u.origin}/` !== BUILT && u.protocol !== 'data:') outside.push(r.url());
  });
  await page.goto(BUILT);
  await expect(messages(page, '#general')).toBeVisible();
  await page.getByLabel('Message #general').fill('https://example.org/should-not-load.png');
  await page.getByLabel('Message #general').press('Enter');
  await expect(messages(page, '#general').getByRole('button', { name: 'https://example.org/should-not-load.png' })).toBeVisible();
  expect(outside).toEqual([]);
});
