// Files (spike 9) in a real browser: attach with the button, paste and
// drop; progress, cancel and retry; the viewer; and cards.
import type { Page } from '@playwright/test';
import { DEV, expect, messages, openSeeded, test } from './fixtures';

/** A real PNG, drawn in the page. */
async function drawPng(page: Page, w = 1200, h = 800): Promise<Buffer> {
  const b64 = await page.evaluate(
    async ([w, h]) => {
      const c = document.createElement('canvas');
      c.width = w;
      c.height = h;
      const g = c.getContext('2d')!;
      g.fillStyle = '#7fb3d5';
      g.fillRect(0, 0, w, h);
      g.fillStyle = '#f4d03f';
      g.beginPath();
      g.arc(w * 0.7, h * 0.3, h * 0.12, 0, 7);
      g.fill();
      g.fillStyle = '#4e7d4f';
      g.fillRect(0, h * 0.65, w, h * 0.35);
      const blob = await new Promise<Blob>((r) => c.toBlob((b) => r(b!), 'image/png'));
      let s = '';
      for (const x of new Uint8Array(await blob.arrayBuffer())) s += String.fromCharCode(x);
      return btoa(s);
    },
    [w, h],
  );
  return Buffer.from(b64, 'base64');
}

const tray = (page: Page) => page.getByRole('list', { name: 'Files to send' });
const general = (page: Page) => messages(page, '#general');

/** Fires a paste or a drop with these files at the page. */
async function hand(page: Page, how: 'paste' | 'drop' | 'dragenter', files: { name: string; bytes: number[] }[]) {
  await page.evaluate(
    ([how, files]) => {
      const d = new DataTransfer();
      for (const f of files) d.items.add(new File([new Uint8Array(f.bytes)], f.name));
      const at = document.getElementById('composer-input')!;
      const init = { bubbles: true, cancelable: true };
      at.dispatchEvent(
        how === 'paste'
          ? new ClipboardEvent('paste', { ...init, clipboardData: d })
          : new DragEvent(how, { ...init, dataTransfer: d }),
      );
    },
    [how, files] as const,
  );
}

test('attach with the button: preview, description, send, enlarge, close', async ({ page }) => {
  await openSeeded(page);
  const buffer = await drawPng(page);
  const chooser = page.waitForEvent('filechooser');
  await page.getByRole('button', { name: 'Attach files' }).click();
  const files = await chooser;
  expect(files.isMultiple()).toBe(true);
  await files.setFiles([{ name: 'garden.png', mimeType: 'image/png', buffer }]);

  const item = tray(page).getByRole('listitem');
  await expect(item.getByText(/^Picture · /)).toBeVisible();
  await expect(item.getByText(/Hidden details, such as where it was taken, are removed/)).toBeVisible();
  // The preview really was drawn (its canvas isn't empty).
  const canvas = item.getByRole('img', { name: 'Preview of garden.png' }).locator('canvas');
  await expect(canvas).toHaveJSProperty('height', 112);
  const px = await canvas.evaluate((c: HTMLCanvasElement) => [...c.getContext('2d')!.getImageData(4, 4, 1, 1).data]);
  expect(px[3]).toBe(255);

  await item.getByPlaceholder('Description (optional)').fill('Our garden in the sun');
  await page.getByLabel('Message #general').fill('Look what grew!');
  await page.getByLabel('Message #general').press('Enter');
  await expect(tray(page)).toHaveCount(0);

  const thumb = general(page).getByRole('button', { name: 'Our garden in the sun. Press to enlarge' });
  await expect(thumb).toBeVisible();
  await expect(general(page).getByText(/Uploading|Sending/)).toHaveCount(0);
  await thumb.click();
  const viewer = page.getByRole('dialog', { name: 'garden.png' });
  const full = viewer.getByRole('img', { name: 'Our garden in the sun' });
  await expect(full).toBeVisible();
  expect(await full.getAttribute('src')).toMatch(/\/full$/);
  // Focus is inside, stays inside, and Escape gives it back.
  for (let i = 0; i < 4; i++) {
    await page.keyboard.press('Tab');
    expect(await viewer.evaluate((d) => d.contains(document.activeElement))).toBe(true);
  }
  await page.keyboard.press('Escape');
  await expect(viewer).toHaveCount(0);
  await expect(thumb).toBeFocused();
});

test('paste and drop; remove one; nothing leaves the page', async ({ page }) => {
  await openSeeded(page);
  const bytes = [...(await drawPng(page, 60, 40))];
  await hand(page, 'paste', [{ name: 'image.png', bytes }]);
  await expect(tray(page).getByText('image.png', { exact: true })).toBeVisible();

  await hand(page, 'dragenter', [{ name: 'x', bytes: [1] }]);
  await expect(page.getByText('Drop files to add them to your message in #general')).toBeVisible();
  await hand(page, 'drop', [{ name: 'plan.pdf', bytes: [...Buffer.from('%PDF-1.7 hello')] }]);
  await expect(page.getByText('Drop files to add them to your message in #general')).toHaveCount(0);
  await expect(tray(page).getByText('This file may include details such as where it was taken.')).toBeVisible();
  await expect(tray(page).getByRole('listitem')).toHaveCount(2);

  await page.getByRole('button', { name: 'Remove image.png' }).click();
  await expect(tray(page).getByRole('listitem')).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Remove plan.pdf' })).toBeFocused();
  expect(page.url()).toBe(DEV);
});

test('the newest message stays in view when files take room', async ({ page }) => {
  await openSeeded(page);
  const last = general(page).getByText('Around 6 works for me.');
  await expect(last).toBeInViewport({ ratio: 1 });
  await hand(page, 'paste', [{ name: 'plan.pdf', bytes: [...Buffer.from('%PDF-1.7 hello')] }]);
  await expect(tray(page).getByText(/^PDF/)).toBeVisible();
  // Really in view: the tray isn't over it.
  await expect
    .poll(async () => {
      const m = (await last.boundingBox())!;
      const t = (await tray(page).boundingBox())!;
      return m.y + m.height <= t.y;
    })
    .toBe(true);
  // A card that grows (a download starts) stays in view too.
  await page.evaluate(() => {
    const m = window.__poochMock!;
    m.holdDownloads = true;
    m.incoming({ text: '', files: [{ name: 'film.mp4', kind: 'Video' }] });
  });
  await general(page).getByRole('button', { name: 'Save film.mp4' }).click();
  await expect(general(page).getByRole('progressbar')).toBeInViewport({ ratio: 1 });
  await expect(page.getByText(/You're viewing older messages/)).toHaveCount(0);
});

test('a scroll event that comes just after a resize is not someone scrolling up', async ({ page }) => {
  await openSeeded(page);
  const last = general(page).getByText('Around 6 works for me.');
  await expect(last).toBeInViewport({ ratio: 1 });
  // The order a browser uses within one frame: the size has changed, a
  // scroll event from before is delivered, and only then the resize.
  await general(page).evaluate((list) => {
    const scroller = list.parentElement!;
    const smaller = scroller.offsetHeight - 120;
    scroller.style.boxSizing = 'border-box';
    scroller.style.flex = `0 0 ${smaller}px`;
    scroller.dispatchEvent(new Event('scroll'));
  });
  await expect(last).toBeInViewport({ ratio: 1 });
  await expect(page.getByText(/You're viewing older messages/)).toHaveCount(0);
  // Really scrolling up still counts.
  await general(page).evaluate((list) => (list.parentElement!.scrollTop -= 100));
  await expect(page.getByText(/You're viewing older messages/)).toBeVisible();
});

test('pasted text is still text', async ({ page }) => {
  await openSeeded(page);
  const box = page.getByLabel('Message #general');
  await box.focus();
  const stopped = await page.evaluate(() => {
    const d = new DataTransfer();
    d.setData('text/plain', 'hello');
    const e = new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: d });
    document.getElementById('composer-input')!.dispatchEvent(e);
    return e.defaultPrevented;
  });
  expect(stopped).toBe(false);
  await expect(tray(page)).toHaveCount(0);
});

test('upload progress, cancel, and retry after a refusal', async ({ page }) => {
  await openSeeded(page);
  await page.evaluate(() => (window.__poochMock!.holdUploads = true));
  const bytes = [...(await drawPng(page, 60, 40))];
  const box = page.getByLabel('Message #general');
  const send = async (text: string) => {
    await hand(page, 'paste', [{ name: 'image.png', bytes }]);
    await expect(tray(page).getByText(/^Picture/)).toBeVisible();
    await box.fill(text);
    await box.press('Enter');
    await expect(general(page).getByText(text)).toBeVisible();
  };
  await send('first try');
  await page.evaluate(() => window.__poochMock!.uploadTo(0.6));
  await expect(general(page).getByText(/Uploading 1 file… (59|60)%/)).toBeVisible();
  await general(page).getByRole('button', { name: 'Cancel' }).click();
  await expect(general(page).getByText('first try')).toHaveCount(0);

  await send('second try');
  await page.evaluate(() => window.__poochMock!.failUploads("This community's file storage is full."));
  await expect(general(page).getByText(/Not sent\. This community's file storage is full\./)).toBeVisible();
  await page.evaluate(() => (window.__poochMock!.holdUploads = false));
  await general(page).getByRole('button', { name: 'Retry' }).click();
  await expect(general(page).getByText(/Not sent|Uploading|Sending/)).toHaveCount(0);
  await expect(general(page).getByRole('button', { name: 'image.png. Press to enlarge' })).toBeVisible();
});

test('a picture that is not one becomes a card; the viewer says so too', async ({ page }) => {
  // What the app answers when the content isn't what was claimed.
  await page.route('**/pooch-file/**/preview', (r) => r.fulfill({ status: 200, contentType: 'text/plain', body: 'no' }));
  await page.route('**/pooch-file/**/full', (r) => r.fulfill({ status: 200, contentType: 'text/plain', body: 'no' }));
  await openSeeded(page);
  await page.evaluate(() => window.__poochMock!.incoming({ text: 'look', files: [{ name: 'odd.png' }] }));
  const card = general(page).getByRole('group', { name: 'odd.png' });
  await expect(card.getByText("The preview couldn't be shown.")).toBeVisible();
  await card.getByRole('button', { name: 'Show odd.png' }).click();
  const viewer = page.getByRole('dialog', { name: 'odd.png' });
  await expect(viewer.getByRole('alert')).toContainText("Pooch can't show this picture");
  await page.unroute('**/pooch-file/**/full');
  await viewer.getByRole('button', { name: 'Try again' }).click();
  await expect(viewer.getByRole('img', { name: 'odd.png' })).toBeVisible();
});

test('only previews are fetched until you ask for more', async ({ page }) => {
  const asked: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/pooch-file/')) asked.push(new URL(r.url()).pathname.split('/').slice(-2).join('/'));
  });
  await openSeeded(page);
  await page.evaluate(() => {
    const m = window.__poochMock!;
    m.incoming({ text: 'two files', files: [{ name: 'a.png' }, { name: 'b.pdf', kind: 'PDF' }] });
    m.unconfirmedPost('not yet', { files: [{ name: 'c.png' }] });
  });
  await expect(general(page).getByRole('button', { name: 'a.png. Press to enlarge' })).toBeVisible();
  await expect(general(page).getByText('not yet')).toBeVisible();
  await expect.poll(() => asked).toEqual(['0/preview']);
});
