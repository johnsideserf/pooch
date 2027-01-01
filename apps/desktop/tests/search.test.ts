// Search, the closing question and downloaded files in the window
// (spike 11), with the pretend backend.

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
  const { app } = await import('../src/lib/state.svelte');
  const r = tl.render(App);
  const { screen, fireEvent, within } = tl;
  const box = (await screen.findByLabelText('Message #general')) as HTMLTextAreaElement;
  await screen.findByText('Yes! I can bring snacks.', { selector: '.text *' });
  const pack = backend.communities.get(backend.order[0])!;
  const open = async () => {
    await fireEvent.keyDown(window, { key: 'f', ctrlKey: true });
    const panel = await screen.findByRole('complementary', { name: 'Search' });
    const input = within(panel).getByRole('textbox', { name: 'Search messages' }) as HTMLInputElement;
    await tl.waitFor(() => expect(document.activeElement).toBe(input));
    const type = (value: string) => fireEvent.input(input, { target: { value } });
    /** What the results say, newest first. */
    const texts = () => [...panel.querySelectorAll('.hit .text')].map((e) => e.textContent?.trim());
    return { panel, input, type, texts };
  };
  return { backend, app, pack, box, open, ...tl, ...r };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
});

describe('search', () => {
  it('opens with Ctrl+F or Cmd+F, and Esc closes it and gives the focus back', async () => {
    const { box, open, screen, fireEvent, waitFor } = await start();
    box.focus();
    const { input } = await open();
    await fireEvent.keyDown(input, { key: 'Escape' });
    expect(screen.queryByRole('complementary', { name: 'Search' })).toBeNull();
    expect(document.activeElement).toBe(box);
    await fireEvent.keyDown(window, { key: 'f', metaKey: true });
    await screen.findByRole('complementary', { name: 'Search' });
    // The button does both too, and Ctrl+K is still something else.
    await fireEvent.click(screen.getByRole('button', { name: 'Search messages (Ctrl+F)' }));
    await waitFor(() => expect(screen.queryByRole('complementary', { name: 'Search' })).toBeNull());
    await fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    await screen.findByRole('dialog', { name: 'Jump to' });
  });

  it('shows who, where and when, with the words marked', async () => {
    const { open, waitFor, within } = await start();
    const { panel, type, texts } = await open();
    within(panel).getByText(/Nobody can see what you look for/);
    await type('snack');
    await waitFor(() => expect(texts()).toEqual(['Yes! I can bring snacks.']));
    expect([...panel.querySelectorAll('mark')].map((m) => m.textContent)).toEqual(['snack']);
    const hit = within(panel).getByRole('button', { name: /^Sam, #general, .*: Yes! I can bring snacks\.$/ });
    expect(hit.querySelector('.key-badge')?.textContent).toBeTruthy();
    within(panel).getByRole('heading', { name: '1 message' });
    await type('zebra');
    await within(panel).findByText('Nothing found.');
  });

  it('leaves nothing behind: no saved words, and an empty box next time', async () => {
    const { backend, app, open, screen, fireEvent, waitFor } = await start();
    const { input, type, texts } = await open();
    await type('cake saturday');
    await waitFor(() => expect(texts()).toHaveLength(1));
    app.savePrefs();
    await new Promise((r) => setTimeout(r, 350));
    expect(JSON.stringify(backend.prefs)).not.toContain('cake');
    await fireEvent.keyDown(input, { key: 'Escape' });
    expect(screen.queryByText('cake saturday')).toBeNull();
    const again = await open();
    expect(again.input.value).toBe('');
    expect(again.texts()).toEqual([]);
  });

  it('asks which of two people with the same name is meant', async () => {
    const { pack, open, within, fireEvent, waitFor } = await start();
    const { panel, input, type, texts } = await open();
    await type('from:ana saturday');
    await within(panel).findByText('Which “ana” do you mean?');
    const choices = within(panel).getAllByRole('button', { name: /member-/ });
    expect(choices).toHaveLength(2);
    expect(texts()).toEqual([]);
    const ana = pack.members.find((m) => m.profile_name === 'Ana')!;
    await fireEvent.click(choices.find((b) => b.textContent?.includes(ana.person.long_id!))!);
    await waitFor(() => expect(texts()).toEqual(['I am, but only Saturday.']));
    expect(input.value).toBe('saturday');
    const from = within(panel).getByRole('combobox', { name: 'From' }) as HTMLSelectElement;
    expect(from.value).toBe(ana.person.id);
    await fireEvent.change(from, { target: { value: '' } });
    await type('from:zoe');
    await within(panel).findByText('Nobody here is called “zoe”.');
    await type('in:nowhere');
    await within(panel).findByText(/no channel called “nowhere” that you can read/);
  });

  it('filters by channel and by having a file, typed or chosen', async () => {
    const { backend, open, within, fireEvent, waitFor } = await start();
    backend.incoming({ text: 'the plan', files: [{ name: 'Crème plan.pdf' }] });
    const { panel, type, texts } = await open();
    await type('in:plans');
    await waitFor(() => expect(texts()).toEqual(['Surprise for Ana: cake on Saturday?']));
    within(panel).getByText('#plans', { selector: '.as .name' });
    await type('creme');
    await waitFor(() => expect(texts()).toEqual(['the plan']));
    expect(panel.querySelector('.file mark')?.textContent).toBe('Crème');
    await type('');
    await within(panel).findByText(/Find messages/);
    await fireEvent.click(within(panel).getByRole('checkbox', { name: 'Has a file' }));
    await waitFor(() => expect(texts()).toEqual(['the plan']));
  });

  it('follows edits, deletions and new messages', async () => {
    const { backend, pack, open, waitFor } = await start();
    const { type, texts } = await open();
    await type('snacks');
    await waitFor(() => expect(texts()).toHaveLength(1));
    backend.incoming({ text: 'more snacks' });
    await waitFor(() => expect(texts()).toEqual(['more snacks', 'Yes! I can bring snacks.']));
    backend.edits('more snacks', 'more drinks');
    await waitFor(() => expect(texts()).toEqual(['Yes! I can bring snacks.']));
    const sam = pack.members.find((m) => m.profile_name === 'Sam')!.person.id;
    const m = [...pack.messages.values()].flat().find((x) => x.text === 'Yes! I can bring snacks.')!;
    backend.moderatorRemoves(m.id, sam);
    await waitFor(() => expect(texts()).toEqual([]));
  });

  it("says what wasn't searched, and only then", async () => {
    const { backend, open, within, waitFor } = await start();
    const { panel, type, texts } = await open();
    await type('snacks');
    await waitFor(() => expect(texts()).toHaveLength(1));
    expect(within(panel).queryByText(/searched/)).toBeNull();
    backend.gaps = { unreadable: 3, missing: true };
    await type('snack');
    await within(panel).findByText("3 messages can't be read on this computer, so they weren't searched.");
    within(panel).getByText(/haven't reached this computer yet/);
  });

  it('is all plain words', async () => {
    const { open, within } = await start();
    const { panel, type } = await open();
    const jargon = /\b(keys?|index|MLS|peers?|queries|query|cache)\b/i;
    expect(panel.textContent).not.toMatch(jargon);
    await type('zebra');
    await within(panel).findByText('Nothing found.');
    expect(panel.textContent).not.toMatch(jargon);
  });
});

describe('files that were not sent', () => {
  const pdf = (name = 'plan.pdf') => new File(['%PDF-1.7 and the rest'], name);

  it('stay in their channel while you look elsewhere', async () => {
    const { app, pack, backend, box, screen, fireEvent, waitFor } = await start();
    await fireEvent.paste(box, { clipboardData: { files: [pdf()], types: ['Files'] } });
    await screen.findByText('plan.pdf', { selector: '.tray .name' });
    const [general, games] = pack.channels;
    app.selectChannel(pack.info.id, games.id);
    await screen.findByLabelText('Message #games');
    expect(screen.queryByText('plan.pdf')).toBeNull();
    app.selectCommunity(backend.order[1]);
    await waitFor(() => expect(app.current).toBe(backend.order[1]));
    app.selectChannel(pack.info.id, general.id);
    await screen.findByText('plan.pdf', { selector: '.tray .name' });
  });

  it('are asked about before the window closes, and staying is the default', async () => {
    const { backend, box, screen, fireEvent, waitFor, within } = await start();
    await backend.handle('stop_hosting', { community: backend.order[0] }); // (A host is asked about that first.)
    await fireEvent.paste(box, { clipboardData: { files: [pdf(), pdf('b.pdf')], types: ['Files'] } });
    await waitFor(() => expect(backend.unsent).toBe(true));
    backend.closing();
    const dialog = await screen.findByRole('dialog', { name: 'Close Pooch?' });
    within(dialog).getByText(/You added 2 files in #general \(Pack\) that haven't been sent\./);
    const stay = within(dialog).getByRole('button', { name: 'Stay' });
    await waitFor(() => expect(document.activeElement).toBe(stay));
    await fireEvent.click(stay);
    expect(backend.closed).toBe(false);
    screen.getByText('b.pdf', { selector: '.tray .name' });
    backend.closing();
    await fireEvent.click(await screen.findByRole('button', { name: 'Close anyway' }));
    await waitFor(() => expect(backend.closed).toBe(true));
  });

  it('once sent or taken out, closing asks nothing', async () => {
    const { backend, box, screen, fireEvent, waitFor } = await start();
    await backend.handle('stop_hosting', { community: backend.order[0] });
    await fireEvent.paste(box, { clipboardData: { files: [pdf()], types: ['Files'] } });
    await waitFor(() => expect(backend.unsent).toBe(true));
    await fireEvent.click(await screen.findByRole('button', { name: /Remove plan\.pdf/ }));
    await waitFor(() => expect(backend.unsent).toBe(false));
    backend.closing();
    expect(backend.closed).toBe(true);
  });
});

describe('downloaded files', () => {
  it('shows what they take, changes the limit and clears them', async () => {
    const { backend, app, pack, screen, fireEvent, waitFor, within } = await start();
    const MB = 1024 * 1024;
    backend.incoming({ text: 'big', files: [{ name: 'a.zip', size: 700 * MB, here: true }] });
    app.show({ kind: 'settings' });
    const box = (await screen.findByRole('group', { name: 'Downloaded files' })) as HTMLElement;
    within(box).getByText('700 MB of 2 GB used');
    await fireEvent.change(within(box).getByRole('combobox', { name: 'Keep at most' }), { target: { value: String(5 * 1024 * MB) } });
    await within(box).findByText('700 MB of 5 GB used');
    expect(pack.keep).toBe(5 * 1024 * MB);
    within(box).getByText(/You can download files again while Pack still has them/);
    await fireEvent.click(within(box).getByRole('button', { name: 'Clear downloaded files' }));
    await within(box).findByText('0 bytes of 5 GB used');
    await within(box).findByText('Cleared.');
    await waitFor(() => expect((within(box).getByRole('button', { name: 'Clear downloaded files' }) as HTMLButtonElement).disabled).toBe(true));
  });

  it("doesn't promise downloads to someone who was removed", async () => {
    const { backend, app, screen, within } = await start();
    backend.youAre('removed');
    await screen.findByText(/You've been removed from/);
    app.show({ kind: 'settings' });
    const box = await screen.findByRole('group', { name: 'Downloaded files' });
    within(box).getByText(/can't be downloaded again/);
  });
});
