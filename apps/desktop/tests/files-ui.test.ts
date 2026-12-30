// Files in the window (spike 9), with the pretend backend: attach, check,
// send, show, save, and what's said about it all.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start() {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ fresh: false, delay: 5 });
  const { default: App } = await import('../src/App.svelte');
  const r = tl.render(App);
  const { screen, fireEvent, within } = tl;
  const box = (await screen.findByLabelText('Message #general')) as HTMLTextAreaElement;
  const list = await screen.findByRole('list', { name: 'Messages in #general' });
  await within(list).findByText('Yes! I can bring snacks.');
  const paste = (...files: File[]) => fireEvent.paste(box, { clipboardData: { files, types: ['Files'] } });
  const card = async (name: string) => (await screen.findByText(name, { selector: '.tray .name' })).closest('li') as HTMLElement;
  return { backend, box, list, paste, card, ...tl, ...r };
}

const PNG = [0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10, 0, 0, 0, 13];
const png = (name = 'cat.png') => new File([new Uint8Array(PNG)], name);
const pdf = (name = 'plan.pdf') => new File(['%PDF-1.7 and the rest'], name);

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
});

describe('attaching', () => {
  it('a pasted picture is checked, described and sent without its details', async () => {
    const { backend, box, list, paste, card, screen, fireEvent, within, waitFor } = await start();
    await paste(png());
    const item = await card('cat.png');
    await within(item).findByText('Picture · 12 bytes');
    expect(within(item).getByText(/Hidden details, such as where it was taken, are removed/)).toBeTruthy();
    const keep = within(item).getByRole('checkbox', { name: 'Keep original' }) as HTMLInputElement;
    expect(keep.checked).toBe(false);
    await fireEvent.input(within(item).getByLabelText(/Description of cat\.png/), { target: { value: 'My cat' } });
    // No text needed.
    await fireEvent.keyDown(box, { key: 'Enter' });
    const picture = await within(list).findByRole('button', { name: 'My cat. Press to enlarge' });
    const img = picture.querySelector('img') as HTMLImageElement;
    expect(img.alt).toBe('My cat');
    expect(img.getAttribute('src')).toMatch(/^\/pooch-file\/[0-9a-f]{64}\/(pending-\d+|[0-9a-f]{64})\/0\/preview$/);
    expect(backend.posted).toEqual([[{ attach: expect.any(String), keep_original: false, alt: 'My cat' }]]);
    await waitFor(() => expect(screen.queryByRole('list', { name: 'Files to send' })).toBeNull());
    expect(backend.handed.size).toBe(0);
  });

  it('keep original is off again for the next file', async () => {
    const { backend, box, paste, card, fireEvent, within, waitFor } = await start();
    await paste(png('one.png'));
    const one = await card('one.png');
    const keep = await within(one).findByRole('checkbox', { name: 'Keep original' });
    await fireEvent.click(keep);
    expect(within(one).getByText(/Sent exactly as it is\. It may include details/)).toBeTruthy();
    await fireEvent.keyDown(box, { key: 'Enter' });
    await waitFor(() => expect(backend.posted).toHaveLength(1));
    expect(backend.posted[0][0].keep_original).toBe(true);
    await paste(png('two.png'));
    const next = (await within(await card('two.png')).findByRole('checkbox', { name: 'Keep original' })) as HTMLInputElement;
    expect(next.checked).toBe(false);
  });

  it('warns about files whose details stay in, before they are sent', async () => {
    const { paste, card, within } = await start();
    await paste(pdf(), new File(['just words'], 'notes.txt'));
    const item = await card('plan.pdf');
    await within(item).findByText('This file may include details such as where it was taken.');
    expect(within(item).queryByRole('checkbox')).toBeNull();
    const notes = await card('notes.txt');
    await within(notes).findByText('Text · 10 bytes');
    expect(within(notes).queryByText(/may include details/)).toBeNull();
  });

  it('refuses empty and too big files in plain words, and blocks sending until that is settled', async () => {
    const { backend, box, paste, card, screen, fireEvent, within, waitFor } = await start();
    const c = [...backend.communities.values()][0];
    c.limits.max_file = 20;
    await paste(new File([], 'empty.txt'), pdf());
    await within(await card('empty.txt')).findByText(/That file is empty/);
    await within(await card('plan.pdf')).findByText(/This community takes files up to 20 bytes/);
    // Trying again wouldn't help, so it isn't offered.
    expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull();
    await fireEvent.keyDown(box, { key: 'Enter' });
    await screen.findByText(/One of your files couldn't be added/);
    expect(backend.posted).toEqual([]);

    await fireEvent.click(screen.getByRole('button', { name: 'Remove empty.txt' }));
    await fireEvent.click(screen.getByRole('button', { name: 'Remove plan.pdf' }));
    await paste(png());
    await within(await card('cat.png')).findByText(/^Picture/);
    await fireEvent.keyDown(box, { key: 'Enter' });
    await waitFor(() => expect(backend.posted).toHaveLength(1));
  });

  it('a file that could not be read can be tried again', async () => {
    const { paste, card, fireEvent, within } = await start();
    const f = pdf();
    const real = f.slice.bind(f);
    let broken = true;
    Object.defineProperty(f, 'slice', {
      value: (a: number, b: number) => (broken ? { arrayBuffer: () => Promise.reject(new Error('gone')) } : real(a, b)),
    });
    await paste(f);
    await within(await card('plan.pdf')).findByText(/Pooch couldn't read that file/);
    broken = false;
    await fireEvent.click(within(await card('plan.pdf')).getByRole('button', { name: 'Try again' }));
    await within(await card('plan.pdf')).findByText('PDF · 21 bytes');
  });

  it('takes ten files and says so about the eleventh', async () => {
    const { paste, screen, within } = await start();
    await paste(...Array.from({ length: 11 }, (_, i) => png(`${i}.png`)));
    await screen.findByText(/at most 10 files/);
    const tray = screen.getByRole('list', { name: 'Files to send' });
    expect(within(tray).getAllByRole('listitem')).toHaveLength(10);
  });

  it('removing a file lets go of it, and focus stays in the composer', async () => {
    const { backend, box, paste, card, screen, fireEvent, within, waitFor } = await start();
    await paste(png());
    await within(await card('cat.png')).findByText(/^Picture/);
    await waitFor(() => expect(backend.handed.size).toBe(1));
    await fireEvent.click(screen.getByRole('button', { name: 'Remove cat.png' }));
    await waitFor(() => expect(backend.handed.size).toBe(0));
    expect(screen.queryByRole('list', { name: 'Files to send' })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(box));
  });

  it('cancelling while a file is read stops reading it', async () => {
    const { backend, paste, screen, fireEvent, waitFor } = await start();
    const big = png('big.png');
    let go: (b: ArrayBuffer) => void = () => undefined;
    // A file whose first slice takes a while.
    Object.defineProperty(big, 'slice', {
      value: () => ({ arrayBuffer: () => new Promise<ArrayBuffer>((r) => (go = r)) }),
    });
    await paste(big);
    await waitFor(() => expect(backend.handed.size).toBe(1));
    await fireEvent.click(screen.getByRole('button', { name: 'Cancel big.png' }));
    go(new Uint8Array(PNG).buffer);
    await waitFor(() => expect(backend.handed.size).toBe(0));
    expect(screen.queryByRole('list', { name: 'Files to send' })).toBeNull();
  });

  it('dropped files are added; a folder is refused in words', async () => {
    const { card, screen, fireEvent } = await start();
    const f = pdf('dropped.pdf');
    const item = (isDirectory: boolean) => ({ kind: 'file', webkitGetAsEntry: () => ({ isDirectory }), getAsFile: () => f });
    const dataTransfer = { types: ['Files'], files: [f], items: [item(false), item(true)], dropEffect: 'none' };
    await fireEvent.dragEnter(window, { dataTransfer });
    await screen.findByText(/Drop files to add them to your message in #general/);
    await fireEvent.drop(window, { dataTransfer });
    expect(screen.queryByText(/Drop files to add them/)).toBeNull();
    await card('dropped.pdf');
    await screen.findByText(/Folders can't be sent/);
  });
});

describe('sending', () => {
  it('shows how far the upload is; cancel takes the message back', async () => {
    const { backend, box, list, paste, card, fireEvent, within, waitFor } = await start();
    backend.holdUploads = true;
    await paste(png());
    await within(await card('cat.png')).findByText(/^Picture/);
    await fireEvent.input(box, { target: { value: 'my cat' } });
    await fireEvent.keyDown(box, { key: 'Enter' });
    await within(list).findByText('Uploading 1 file… 0%');
    backend.uploadTo(0.5);
    await within(list).findByText('Uploading 1 file… 50%');
    expect(within(list).getByRole('progressbar', { name: 'Uploading' }).getAttribute('value')).toBe('50');
    // Other messages don't wait for it.
    await fireEvent.input(box, { target: { value: 'while you wait' } });
    await fireEvent.keyDown(box, { key: 'Enter' });
    await within(list).findByText('while you wait');
    await waitFor(() => expect(within(list).queryByText(/Sending/)).toBeNull());
    expect(within(list).getByText('Uploading 1 file… 50%')).toBeTruthy();
    await fireEvent.click(within(list).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(within(list).queryByText('my cat')).toBeNull());
  });

  it('a refused upload says why and can be tried again', async () => {
    const { backend, box, list, paste, card, fireEvent, within, waitFor } = await start();
    backend.holdUploads = true;
    await paste(png());
    await within(await card('cat.png')).findByText(/^Picture/);
    await fireEvent.keyDown(box, { key: 'Enter' });
    await within(list).findByText('Uploading 1 file… 0%');
    backend.failUploads("This community's file storage is full.");
    await within(list).findByText(/Not sent\. This community's file storage is full\./);
    backend.holdUploads = false;
    await fireEvent.click(within(list).getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(within(list).queryByText(/Not sent|Uploading|Sending/)).toBeNull());
    expect(within(list).getByRole('button', { name: 'cat.png. Press to enlarge' })).toBeTruthy();
  });

  it('written offline, it waits with its file and goes out later', async () => {
    const { backend, box, list, paste, card, fireEvent, within, waitFor } = await start();
    backend.networkDown();
    await paste(pdf());
    await within(await card('plan.pdf')).findByText(/^PDF/);
    await fireEvent.keyDown(box, { key: 'Enter' });
    await within(list).findByText('Sending… (waiting to connect)');
    backend.networkUp();
    await waitFor(() => expect(within(list).queryByText(/Sending|Uploading/)).toBeNull());
    expect(within(list).getByRole('button', { name: 'Save plan.pdf' })).toBeTruthy();
  });
});

describe('files on messages', () => {
  it('a file is a card with its real extension; saving says where it went', async () => {
    const { backend, list, fireEvent, within } = await start();
    backend.incoming({ text: 'open this', files: [{ name: 'photo.jpg.exe', kind: 'File', size: 2048 }] });
    const card = await within(list).findByRole('group', { name: 'photo.jpg.exe' });
    expect(within(card).getByText('File · 2 KB · .exe')).toBeTruthy();
    expect(card.querySelector('img')).toBeNull();
    await fireEvent.click(within(card).getByRole('button', { name: 'Save photo.jpg.exe' }));
    await within(card).findByText('Saved as photo.jpg.exe in /home/you/Downloads');
    await fireEvent.click(within(card).getByRole('button', { name: 'Save photo.jpg.exe' }));
    await within(card).findByText('Saved as photo.jpg (1).exe in /home/you/Downloads');
  });

  it('a download shows progress and can be cancelled', async () => {
    const { backend, list, screen, fireEvent, within, waitFor } = await start();
    backend.holdDownloads = true;
    backend.incoming({ text: 'big one', files: [{ name: 'film.mp4', kind: 'Video' }] });
    const card = await within(list).findByRole('group', { name: 'film.mp4' });
    await fireEvent.click(within(card).getByRole('button', { name: 'Save film.mp4' }));
    await waitFor(() => expect(within(card).getByRole('progressbar').getAttribute('value')).toBe('49'));
    await fireEvent.click(within(card).getByRole('button', { name: 'Cancel saving film.mp4' }));
    await within(card).findByRole('button', { name: 'Save film.mp4' });
    // You stopped it, so nothing complains.
    expect(screen.queryByText(/was stopped/)).toBeNull();
    expect(backend.downloads).toEqual([]);
  });

  it('SVG drawings and web pages are never shown, whatever they are called', async () => {
    const { list, backend, within } = await start();
    backend.incoming({
      text: 'nice picture',
      files: [
        { name: 'evil.png', kind: 'SVG drawing', picture: false },
        { name: 'page.gif', kind: 'Web page', picture: false },
      ],
    });
    const svg = await within(list).findByRole('group', { name: 'evil.png' });
    expect(within(svg).getByText(/^SVG drawing/)).toBeTruthy();
    const row = svg.closest('li.msg') as HTMLElement;
    expect(row.querySelectorAll('img')).toHaveLength(0);
    expect(within(row).queryByRole('button', { name: /Show/ })).toBeNull();
  });

  it('files of an unconfirmed message stay hidden until it is confirmed', async () => {
    const { backend, list, within, waitFor } = await start();
    const m = backend.unconfirmedPost('the receipt', { files: [{ name: 'receipt.png' }] });
    const row = (await within(list).findByText('the receipt')).closest('li') as HTMLElement;
    expect(within(row).getByText(/Pooch shows them once it has checked the message/)).toBeTruthy();
    expect(row.querySelectorAll('img')).toHaveLength(0);
    backend.settle(m.id, true);
    await within(row).findByRole('button', { name: 'receipt.png. Press to enlarge' });
    await waitFor(() => expect(within(row).queryByText(/once it has checked/)).toBeNull());
  });

  it('files of a flagged message stay hidden with it', async () => {
    const { backend, list, waitFor } = await start();
    const m = backend.incoming({ text: 'psst', files: [{ name: 'x.png' }], extra: { flagged: true } });
    await waitFor(() => expect(list.querySelectorAll('li.msg').length).toBeGreaterThan(0));
    await waitFor(() => expect(list.textContent).toMatch(/hidden|flagged|show/i));
    expect([...list.querySelectorAll('img')].filter((i) => i.src.includes(m.id))).toHaveLength(0);
  });

  it('a reply to a message with only a picture says so', async () => {
    const { backend, list, within } = await start();
    const m = backend.incoming({ text: '', files: [{ name: 'x.png' }] });
    backend.incoming({ text: 'lovely!', replyTo: m.id });
    const row = (await within(list).findByText('lovely!')).closest('li') as HTMLElement;
    expect(within(row).getByText('Sent a picture')).toBeTruthy();
    expect(row.textContent).not.toContain('deleted');
  });

  it('a picture that will not load becomes a card, and can be tried again', async () => {
    const { backend, list, fireEvent, within } = await start();
    backend.incoming({ text: 'look', files: [{ name: 'x.png' }] });
    const b = await within(list).findByRole('button', { name: 'x.png. Press to enlarge' });
    await fireEvent.error(b.querySelector('img') as HTMLImageElement);
    const card = await within(list).findByRole('group', { name: 'x.png' });
    expect(within(card).getByRole('button', { name: 'Save x.png' })).toBeTruthy();
    await fireEvent.click(within(card).getByRole('button', { name: 'Try again' }));
    await within(list).findByRole('button', { name: 'x.png. Press to enlarge' });
  });

  it('deleting says what happens to the files', async () => {
    const { backend, box, list, paste, card, screen, fireEvent, within, waitFor } = await start();
    await paste(pdf('a.pdf'), pdf('b.pdf'));
    await within(await card('b.pdf')).findByText(/^PDF/);
    await fireEvent.input(box, { target: { value: 'oops' } });
    await fireEvent.keyDown(box, { key: 'Enter' });
    await within(list).findByText('oops');
    await waitFor(() => expect(within(list).queryByText(/Uploading|Sending/)).toBeNull());
    const row = within(list).getByText('oops').closest('li') as HTMLElement;
    await fireEvent.click(within(row).getByRole('button', { name: 'More' }));
    await fireEvent.click(within(row).getByRole('menuitem', { name: 'Delete message' }));
    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toMatch(/Its 2 files are deleted.*not from where someone already saved them/s);
    await fireEvent.click(within(dialog).getByRole('button', { name: /^Delete/ }));
    await waitFor(() => expect(within(list).queryByRole('group', { name: 'a.pdf' })).toBeNull());
    const c = [...backend.communities.values()][0];
    await waitFor(() => expect(c.messages.get(c.channels[0].id)?.at(-1)?.files).toEqual([]));
  });
});

describe('permissions and limits', () => {
  it('says what an agent sees, and lets you allow it files', async () => {
    const { backend, screen, fireEvent, within, waitFor } = await start();
    const members = await screen.findByRole('complementary', { name: 'Members' });
    await fireEvent.click(await within(members).findByRole('button', { name: /^helper, / }));
    const card = within(members).getByRole('group', { name: "helper's card" });
    expect(within(card).getByText(/It only sees "has attachments you can't read"/)).toBeTruthy();
    await fireEvent.click(within(card).getByRole('button', { name: 'Let it open files' }));
    await within(card).findByText('It can open files people send where it can read.');
    const helper = backend.communities.get(backend.order[0])?.members.find((m) => m.is_agent);
    expect(helper?.files).toEqual({ owner: true, admins: true });
    await fireEvent.click(within(card).getByRole('button', { name: "Don't let it open files" }));
    await waitFor(() => expect(helper?.files).toEqual({ owner: false, admins: false }));
  });

  it('an admin alone is told the owner still has to allow it', async () => {
    const { backend, screen, fireEvent, within } = await start();
    const c = backend.communities.get(backend.order[0]);
    const sam = c?.members.find((m) => m.profile_name === 'Sam')?.person.id;
    backend.agentJoins('scout', { owner: sam });
    const members = await screen.findByRole('complementary', { name: 'Members' });
    await fireEvent.click(await within(members).findByRole('button', { name: /^scout, / }));
    const card = within(members).getByRole('group', { name: "scout's card" });
    await fireEvent.click(within(card).getByRole('button', { name: 'Let it open files' }));
    await within(card).findByText(/its owner has to allow it too/);
  });

  it('the host changes the limits', async () => {
    const { backend, screen, fireEvent, within, waitFor } = await start();
    await fireEvent.click(screen.getByRole('button', { name: 'Pack' }));
    await fireEvent.click(await screen.findByRole('menuitem', { name: 'Connection' }));
    const file = (await screen.findByLabelText('Biggest file (MB)')) as HTMLInputElement;
    const form = file.closest('form') as HTMLFormElement;
    expect(file.value).toBe('100');
    expect(within(form).getByText('0 bytes of 10 GB used on this computer.')).toBeTruthy();
    const save = within(form).getByRole('button', { name: 'Save' }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    await fireEvent.input(file, { target: { value: '99999' } });
    await within(form).findByText(/can't be allowed more than all files together/);
    expect(save.disabled).toBe(true);
    await fireEvent.input(file, { target: { value: '250' } });
    await fireEvent.click(save);
    await waitFor(() => expect(backend.communities.get(backend.order[0])?.limits.max_file).toBe(250 * 1024 * 1024));
    await screen.findByText(/The new limits count from now on/);
  });
});
