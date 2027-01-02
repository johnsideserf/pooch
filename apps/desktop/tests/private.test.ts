// Private conversations: what people see, and that no order of events can
// make it wrong.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, expect, it, vi } from 'vitest';
import type { MockBackend, Muddle } from '../src/lib/mock/backend';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;
let last: MockBackend | null = null;

async function start(on = true) {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = (last = installMock({ delay: 1, privately: on }));
  const { app } = await import('../src/lib/state.svelte');
  const { api } = await import('../src/lib/api');
  const { default: App } = await import('../src/App.svelte');
  tl.render(App);
  await tl.screen.findByRole('list', { name: 'Messages in #general' });
  return { ...tl, app, api, backend, cid: app.order[0] };
}
type Started = Awaited<ReturnType<typeof start>>;

afterEach(async () => {
  current?.cleanup();
  current = null;
  await last?.quiet();
  clearMocks();
  vi.restoreAllMocks();
});

const person = (b: MockBackend, name: string) => [...b.communities.values()][0].members.find((m) => m.profile_name === name)!;
const dmOf = (t: Started, n = 2) =>
  t.app.communities[t.cid].channels.find((c) => c.kind === 'dm' && !!c.private && c.members.length === n)!;

async function openDm(t: Started, n = 2) {
  const dm = dmOf(t, n);
  t.app.selectChannel(t.cid, dm.id);
  const list = await t.screen.findByRole('list', { name: `Messages in ${dm.label}` });
  return { dm, list };
}

const rows = (list: HTMLElement) =>
  [...list.querySelectorAll('li.msg .text')].map((e) => (e.textContent ?? '').replace('(edited)', '').trim());

// What happens, whatever the order in which the window hears of it.
for (const how of ['straight', 'twice', 'late', 'backwards', 'shuffled'] as Muddle[]) {
  it(`events that come ${how} end in the same picture`, async () => {
    const t = await start();
    const { dm, list } = await openDm(t);
    t.backend.muddle = how;
    const sam = person(t.backend, 'Sam').person.id;
    const one = t.backend.incoming({ channel: dm.id, from: sam, text: 'the red one' });
    const two = t.backend.incoming({ channel: dm.id, from: sam, text: 'oops' });
    await t.app.send(t.cid, dm.id, 'mine');
    t.backend.theyChange(one.id, 'the blue one');
    t.backend.theyDelete(two.id);
    await t.app.react(t.cid, dm.id, { id: one.id }, '👍', true);
    await t.waitFor(() => expect(rows(list).slice(-2)).toEqual(['the blue one', 'mine']));
    await t.backend.quiet();
    await t.waitFor(() => expect(rows(list).slice(-2)).toEqual(['the blue one', 'mine']));
    expect(rows(list).filter((x) => x === 'mine')).toHaveLength(1);
    expect(list.textContent).not.toContain('oops');
    expect(list.querySelectorAll('.reaction:not(.add)')).toHaveLength(1);
    // The tick, and nothing that still says it is being sent.
    expect(t.within(list).getAllByTitle('Sent').length).toBeGreaterThan(0);
    expect(list.textContent).not.toContain('Sending');
  });
}

it('somebody banned while you type: the text stays, and it says why', async () => {
  const t = await start();
  const { dm } = await openDm(t);
  const box = t.screen.getByLabelText<HTMLTextAreaElement>('Message Sam');
  await t.fireEvent.input(box, { target: { value: 'half a sentence' } });
  t.backend.banBy(person(t.backend, 'Sam').person.id);
  await t.screen.findByText("Sam isn't in this community any more, so you can't write here.");
  expect(box.value).toBe('half a sentence');
  expect(box.readOnly).toBe(true);
  const posts = () => t.backend.calls.filter((c) => c.cmd === 'post').length;
  const before = posts();
  await t.fireEvent.keyDown(box, { key: 'Enter' });
  expect(posts()).toBe(before);
  // What was written is still there, and back they are: on it goes.
  expect(dmOf(t).id).toBe(dm.id);
  t.backend.unbanBy(person(t.backend, 'Sam').person.id);
  await t.waitFor(() => expect(box.readOnly).toBe(false));
  expect(box.value).toBe('half a sentence');
});

it('in a group only the one who is gone is named, and writing goes on', async () => {
  const t = await start();
  await openDm(t, 3);
  t.backend.banBy(person(t.backend, 'Sam').person.id);
  await t.screen.findByText("Sam isn't in this community any more and gets nothing.");
  expect(t.screen.getByRole<HTMLTextAreaElement>('textbox', { name: /^Message Sam and Ana/ }).readOnly).toBe(false);
});

it('a write that fails: the text is back in the box', async () => {
  const t = await start();
  const { list } = await openDm(t);
  t.backend.failWrites = 1;
  const box = t.screen.getByLabelText<HTMLTextAreaElement>('Message Sam');
  await t.fireEvent.input(box, { target: { value: 'keep me' } });
  await t.fireEvent.keyDown(box, { key: 'Enter' });
  await t.screen.findByText(/can't open or save the private messages/);
  await t.waitFor(() => expect(box.value).toBe('keep me'));
  expect(rows(list)).not.toContain('keep me');
  await t.fireEvent.keyDown(box, { key: 'Enter' });
  await t.waitFor(() => expect(rows(list)).toContain('keep me'));
});

it('what arrived is unread, also if it was written long ago', async () => {
  const t = await start();
  const dm = dmOf(t);
  t.app.markRead(t.cid, dm.id);
  await t.waitFor(() => expect(t.app.unread(t.cid, dm.id).count).toBe(0));
  const old = Date.now() - 3 * 86_400_000;
  t.backend.incoming({ channel: dm.id, text: 'from the train', extra: { ts: old } });
  await t.waitFor(() => expect(t.app.unread(t.cid, dm.id).count).toBe(1));
  const button = t.screen.getByRole('button', { name: /Direct message with Sam, 1 unread/ });
  await t.fireEvent.click(button);
  await t.screen.findByText('from the train');
});

it('what was taken back before you heard of it is not announced', async () => {
  const t = await start();
  const dm = dmOf(t);
  const told = vi.spyOn(t.app.notices, 'message');
  t.backend.muddle = 'late';
  const m = t.backend.incoming({ channel: dm.id, text: 'never mind' });
  t.backend.theyDelete(m.id);
  const n = t.backend.incoming({ channel: dm.id, text: 'hello' });
  await t.backend.quiet();
  await t.waitFor(() => expect(told).toHaveBeenCalled());
  expect(told.mock.calls.map((c) => c[2].id)).toEqual([n.id]);
});

it('what happens while it looks is not missed', async () => {
  const t = await start();
  const { dm, list } = await openDm(t);
  const real = t.api.messages;
  let slow = true;
  vi.spyOn(t.api, 'messages').mockImplementation(async (...a) => {
    const page = await real(...a);
    if (slow && a[1] === dm.id) {
      // The answer is on its way, and meanwhile something else happens.
      slow = false;
      t.backend.incoming({ channel: dm.id, text: 'the second' });
      await new Promise((r) => setTimeout(r, 30));
    }
    return page;
  });
  t.backend.incoming({ channel: dm.id, text: 'the first' });
  await t.waitFor(() => expect(rows(list).slice(-2)).toEqual(['the first', 'the second']));
});

it('told twice, said once', async () => {
  const t = await start();
  const dm = dmOf(t);
  const told = vi.spyOn(t.app.notices, 'message');
  t.backend.muddle = 'twice';
  const m = t.backend.incoming({ channel: dm.id, text: 'hello' });
  await t.backend.quiet();
  await t.waitFor(() => expect(told).toHaveBeenCalled());
  expect(told.mock.calls.map((c) => c[2].id)).toEqual([m.id]);
});

it('one that could not be sent can be tried again or deleted', async () => {
  const t = await start();
  const { list } = await openDm(t);
  t.backend.sendFails('Nobody could take it for 90 days.');
  const box = t.screen.getByLabelText<HTMLTextAreaElement>('Message Sam');
  await t.fireEvent.input(box, { target: { value: 'try me' } });
  await t.fireEvent.keyDown(box, { key: 'Enter' });
  await t.within(list).findByText('Not sent. Nobody could take it for 90 days.');
  const row = t.within(list).getByText('try me').closest('li')!;
  expect(t.within(row).queryByTitle('Sent')).toBeNull();
  await t.fireEvent.click(t.within(row).getByRole('button', { name: 'Retry' }));
  await t.within(row).findByTitle('Sent');
  expect(t.within(row).queryByText(/Not sent/)).toBeNull();
});

const openDelete = async (t: Started, list: HTMLElement, text: string) => {
  const row = (await t.within(list).findByText(text)).closest('li')!;
  row.focus();
  await t.fireEvent.keyDown(row, { key: 'Delete' });
  return t.screen.findByRole('dialog');
};

it('deleting says what it means, and both ways work', async () => {
  const t = await start();
  const { dm, list } = await openDm(t);
  await t.app.send(t.cid, dm.id, 'one');
  await t.app.send(t.cid, dm.id, 'two');
  await t.waitFor(() => expect(t.within(list).getAllByTitle('Sent')).toHaveLength(2));
  let box = await openDelete(t, list, 'one');
  await t.within(box).findByText(/the others keep it, or still get it/);
  await t.fireEvent.click(t.within(box).getByRole('button', { name: 'For everybody' }));
  await t.waitFor(() => expect(rows(list)).not.toContain('one'));
  expect(t.backend.calls.filter((c) => c.cmd === 'delete_message')).toHaveLength(1);
  box = await openDelete(t, list, 'two');
  await t.fireEvent.click(await t.within(box).findByRole('button', { name: 'Only here' }));
  await t.waitFor(() => expect(rows(list)).not.toContain('two'));
  // Somebody else's: only here.
  box = await openDelete(t, list, 'Do you still have my copy of Azul?');
  expect(t.within(box).queryByRole('button', { name: 'For everybody' })).toBeNull();
  await t.within(box).findByText(/The others keep it/);
  await t.fireEvent.click(t.within(box).getByRole('button', { name: 'Delete' }));
  await t.waitFor(() => expect(rows(list)).not.toContain('Do you still have my copy of Azul?'));
});

it('one that nobody has is simply not sent', async () => {
  const t = await start();
  const { dm, list } = await openDm(t);
  t.backend.networkDown();
  await t.app.send(t.cid, dm.id, 'too early');
  const row = (await t.within(list).findByText('too early')).closest('li')!;
  // Nothing that needs somebody else to have it.
  expect(t.within(row).queryByRole('button', { name: 'Reply' })).toBeNull();
  expect(t.within(row).queryByRole('button', { name: 'Add a reaction' })).toBeNull();
  const box = await openDelete(t, list, 'too early');
  await t.within(box).findByText("Nobody has this yet. It won't be sent.");
  expect(t.within(box).getAllByRole('button').map((b) => b.textContent?.trim())).not.toContain('For everybody');
  await t.fireEvent.click(t.within(box).getByRole('button', { name: 'Delete' }));
  await t.waitFor(() => expect(rows(list)).not.toContain('too early'));
});

it('what was lost is said once, and damage has a way out', async () => {
  const t = await start();
  expect(t.screen.queryByRole('button', { name: /Private messages:/ })).toBeNull();
  t.backend.privateNews({ lines: ['3 private messages waited too long for this device and are gone.'], trouble: null });
  await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Private messages: something was lost' }));
  let box = await t.screen.findByRole('dialog', { name: 'Private messages' });
  t.within(box).getByText('3 private messages waited too long for this device and are gone.');
  await t.fireEvent.click(t.within(box).getByRole('button', { name: 'OK' }));
  await t.waitFor(() => expect(t.screen.queryByRole('button', { name: /Private messages:/ })).toBeNull());

  // (Without the one with the agent, which stays.)
  const agents = t.app.communities[t.cid].channels.filter((c) => c.kind === 'dm' && !c.private);
  const c = [...t.backend.communities.values()][0];
  c.channels = c.channels.filter((x) => !agents.some((a) => a.id === x.id));
  t.app.communities[t.cid].channels = t.app.communities[t.cid].channels.filter((x) => !agents.includes(x));
  t.backend.damage();
  await t.fireEvent.click(await t.screen.findByRole('button', { name: "Private messages can't be opened" }));
  await t.waitFor(() => expect(t.app.communities[t.cid].channels.some((x) => x.kind === 'dm')).toBe(false));
  // There may well be some.
  expect(t.screen.queryByText('No direct messages yet.')).toBeNull();
  box = await t.screen.findByRole('dialog', { name: 'Private messages' });
  t.within(box).getByText(/Nothing was deleted/);
  await t.fireEvent.click(t.within(box).getByRole('button', { name: 'Start anew' }));
  await t.waitFor(() => expect(t.screen.queryByRole('button', { name: /^Private messages/ })).toBeNull());
  await t.screen.findByRole('button', { name: /^Direct message with Sam(, \d+ unread)?$/ });
});

it('with an agent in it, it says who can read along', async () => {
  const t = await start();
  await t.app.openDm(t.cid, [person(t.backend, 'Sam').person.id, [...t.backend.communities.values()][0].members.find((m) => m.is_agent)!.person.id]);
  await t.screen.findByText(/You run helper\. Other members can see that this conversation exists, but not what is in it\./);
  const { list } = await openDm(t);
  expect(t.screen.queryByText(/can see that this conversation exists/)).toBeNull();
  expect(list).toBeTruthy();
});

it('picking people: at most ten, and the agent is named before you start', async () => {
  const t = await start();
  for (let i = 0; i < 9; i++) t.backend.somebodyJoins(`Guest ${i}`);
  t.app.show({ kind: 'new-dm' });
  const box = await t.screen.findByRole('dialog', { name: 'Message someone' });
  await t.within(box).findByLabelText(/Guest 8/);
  await t.fireEvent.click(t.within(box).getByLabelText(/helper/));
  t.within(box).getByText(/can see that this conversation exists/);
  await t.fireEvent.click(t.within(box).getByLabelText(/helper/));
  for (let i = 0; i < 9; i++) await t.fireEvent.click(t.within(box).getByLabelText(new RegExp(`Guest ${i}`)));
  const go = t.within(box).getByRole<HTMLButtonElement>('button', { name: 'Start group message' });
  expect(go.disabled).toBe(false);
  await t.fireEvent.click(t.within(box).getByLabelText(/^.*Sam/));
  expect(go.disabled).toBe(true);
  t.within(box).getByText('A group can have at most 10 people, you included.');
});

it('a file goes nowhere, and says so', async () => {
  const t = await start();
  const { dm } = await openDm(t);
  expect(t.screen.queryByRole('button', { name: 'Attach files' })).toBeNull();
  t.app.attach(t.cid, dm.id, [new File(['x'], 'x.txt')]);
  await t.screen.findByText(/Files can't go into a private conversation yet/);
  expect(t.app.attached[`${t.cid}/${dm.id}`]).toBeUndefined();
});

it('nobody asks for threads in a private conversation', async () => {
  const t = await start();
  const all = t.app.communities[t.cid].channels;
  await t.app.loadThreads(t.cid);
  const asked = new Set(t.backend.calls.filter((c) => c.cmd === 'threads').map((c) => c.args.channel));
  expect(all.filter((c) => asked.has(c.id) && c.private)).toEqual([]);
  expect(asked.has(all.find((c) => c.kind === 'open')!.id)).toBe(true);
});

it('with the switch off nothing of this is there', async () => {
  const t = await start(false);
  expect(t.app.communities[t.cid].channels.some((c) => c.private)).toBe(false);
  expect(t.backend.calls.some((c) => c.cmd.startsWith('private_'))).toBe(false);
  const dm = t.app.communities[t.cid].channels.find((c) => c.kind === 'dm')!;
  t.app.selectChannel(t.cid, dm.id);
  await t.screen.findByRole('list', { name: 'Messages in Sam' });
  t.screen.getByRole('button', { name: 'Attach files' });
  await t.app.send(t.cid, dm.id, 'as always');
  await t.screen.findByText('as always');
  expect(t.screen.queryByTitle('Sent')).toBeNull();
  // The dialog for a new one is as it was, for screen readers too.
  t.app.show({ kind: 'new-dm' });
  const box = await t.screen.findByRole('dialog', { name: 'Message someone' });
  expect(t.within(box).getAllByRole('status')).toHaveLength(1);
});
