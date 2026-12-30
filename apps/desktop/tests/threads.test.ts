// Threads and tasks (spike 12): the words, dates and order, and with the
// pretend backend, what is offered and what happens to a thread that is
// written in before it is sent.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { dateOf, dueWords, fullDay, overdue, today } from '../src/lib/due';
import type { MockBackend } from '../src/lib/mock/backend';
import { boardOrder, byActivity, changeWords, isOldDone, replyWords, suggestTitle, threadUnread } from '../src/lib/threads';
import type { Person, Role, TaskChangeInfo, TaskInfo, ThreadInfo } from '../src/lib/types';

const DAY = 86_400_000;
const ana: Person = { id: 'a1', name: 'Ana' };
const you: Person = { id: 'b2', name: 'you' };

function task(over: Partial<TaskInfo> = {}): TaskInfo {
  return { status: 'open', assignee: null, due: null, changed_ts: 0, waiting: false, ...over };
}

function thread(over: Partial<ThreadInfo> = {}): ThreadInfo {
  return {
    id: 't1',
    channel: 'c1',
    root: { id: 'm1' },
    title: 'A thread',
    by: ana,
    ts: 0,
    task: null,
    replies: 0,
    last_by: null,
    last_ts: null,
    active_ts: 0,
    others_ts: null,
    mention_ts: null,
    waiting: false,
    was: null,
    ...over,
  };
}

describe('due dates', () => {
  const zone = process.env.TZ;
  afterEach(() => {
    if (zone === undefined) delete process.env.TZ;
    else process.env.TZ = zone;
  });

  // From 11 hours behind to 14 ahead, and places that change their clocks.
  const ZONES = ['Pacific/Pago_Pago', 'America/New_York', 'UTC', 'Europe/London', 'Asia/Kolkata', 'Pacific/Kiritimati'];

  it('keep their day in every time zone, also when the clocks change', () => {
    for (const tz of ZONES) {
      process.env.TZ = tz;
      for (const day of ['2027-01-05', '2027-03-14', '2027-03-28', '2027-10-31', '2028-02-29', '2027-12-31']) {
        const d = dateOf(day)!;
        expect([d.getFullYear(), d.getMonth() + 1, d.getDate()], `${day} in ${tz}`).toEqual(day.split('-').map(Number));
        expect(fullDay(day), tz).toContain(String(Number(day.slice(8))));
        expect(fullDay(day), tz).toContain(day.slice(0, 4));
      }
    }
  });

  it('are overdue once the day is over where the reader is', () => {
    // One moment: still the 5th in Pago Pago, the 6th in Kiritimati.
    const now = Date.UTC(2027, 0, 5, 23, 0);
    process.env.TZ = 'Pacific/Pago_Pago';
    expect(today(now)).toBe('2027-01-05');
    expect(overdue(task({ due: '2027-01-05' }), now)).toBe(false);
    process.env.TZ = 'Pacific/Kiritimati';
    expect(today(now)).toBe('2027-01-06');
    expect(overdue(task({ due: '2027-01-05' }), now)).toBe(true);
    expect(overdue(task({ due: '2027-01-05', status: 'done' }), now)).toBe(false);
    expect(overdue(task(), now)).toBe(false);
  });

  it('are said in few words', () => {
    const now = new Date(2027, 0, 5, 0, 30).getTime();
    expect(dueWords('2027-01-05', now)).toBe('today');
    expect(dueWords('2027-01-06', now)).toBe('tomorrow');
    expect(dueWords('2027-01-04', now)).toBe('yesterday');
    expect(dueWords('2027-01-08', now)).toBe(new Date(2027, 0, 8).toLocaleDateString(undefined, { weekday: 'long' }));
    // A week on, the weekday would be read as today.
    expect(dueWords('2027-01-12', now)).toMatch(/12/);
    expect(dueWords('2028-01-12', now)).toMatch(/2028/);
    expect(dueWords('2027-02-30', now)).toBe('2027-02-30');
  });
});

describe('words and order', () => {
  it('suggests a title from the message', () => {
    expect(suggestTitle('**Garden** party?')).toBe('Garden party?');
    expect(suggestTitle('\n\n  First   line \nsecond')).toBe('First line');
    expect(suggestTitle('It ends with ||a wedding||')).not.toContain('wedding');
    expect(suggestTitle('')).toBe('');
    const long = suggestTitle('word '.repeat(40));
    expect([...long].length).toBeLessThanOrEqual(61);
    expect(long.endsWith('word…')).toBe(true);
    // Never half an emoji.
    expect(suggestTitle('🎲'.repeat(80))).toBe(`${'🎲'.repeat(60)}…`);
  });

  it('counts replies', () => {
    expect([0, 1, 2].map(replyWords)).toEqual(['No replies yet', '1 reply', '2 replies']);
  });

  it('says what was changed, a line for each thing', () => {
    const change = (over: Partial<TaskChangeInfo>): TaskChangeInfo => ({ id: 'x', by: ana, ts: 0, first: false, status: null, assigned: null, due: null, ...over });
    const words = (over: Partial<TaskChangeInfo>) => changeWords(change(over), (p) => (p.name === 'you' ? 'you' : p.name), new Date(2027, 0, 5, 12).getTime());
    expect(words({ first: true, status: 'open' })).toEqual(['Ana made this a task']);
    expect(words({ status: 'in progress' })).toEqual(['Ana started this']);
    expect(words({ status: 'blocked', by: you })).toEqual(['You marked this as blocked']);
    expect(words({ status: 'done' })).toEqual(['Ana marked this as done']);
    expect(words({ status: 'open' })).toEqual(['Ana moved this back to open']);
    expect(words({ assigned: { to: ana } })).toEqual(['Ana took this on']);
    expect(words({ assigned: { to: you } })).toEqual(['Ana assigned this to you']);
    expect(words({ assigned: { to: null } })).toEqual(['Ana assigned this to nobody']);
    expect(words({ due: { day: '2027-01-06' } })).toEqual(['Ana set this as due tomorrow']);
    expect(words({ due: { day: null } })).toEqual(['Ana removed the due date']);
    expect(words({ first: true, status: 'open', due: { day: '2027-01-05' } })).toHaveLength(2);
  });

  it('orders lists, columns and old done tasks', () => {
    const now = 100 * DAY;
    const list = [
      thread({ id: 'old', active_ts: now - 8 * DAY }),
      thread({ id: 'new', active_ts: now - 1 }),
      thread({ id: 'mid', active_ts: now - 6 * DAY }),
    ];
    const by = byActivity(list, now);
    expect(by.active.map((t) => t.id)).toEqual(['new', 'mid']);
    expect(by.older.map((t) => t.id)).toEqual(['old']);
    const cards = [
      thread({ id: 'none', ts: 1, task: task() }),
      thread({ id: 'late', ts: 3, task: task({ due: '2027-02-01' }) }),
      thread({ id: 'soon', ts: 2, task: task({ due: '2027-01-01' }) }),
      thread({ id: 'plain' }),
      thread({ id: 'done', task: task({ status: 'done', changed_ts: now - 8 * DAY }) }),
    ];
    expect(boardOrder('open', cards).map((t) => t.id)).toEqual(['soon', 'late', 'none']);
    expect(cards.filter((t) => isOldDone(t, now)).map((t) => t.id)).toEqual(['done']);
  });

  it('marks a thread unread for what others wrote after you looked', () => {
    expect(threadUnread(thread({ others_ts: 5 }), 4, false)).toMatchObject({ count: 1, mentions: 0 });
    expect(threadUnread(thread({ others_ts: 5, mention_ts: 5 }), 4, false)).toMatchObject({ count: 1, mentions: 1 });
    expect(threadUnread(thread({ others_ts: 5 }), 4, true)).toMatchObject({ mentions: 1 });
    expect(threadUnread(thread({ others_ts: 5 }), 5, false).count).toBe(0);
    expect(threadUnread(thread({ last_ts: 9 }), 5, false).count).toBe(0);
  });
});

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start(before?: (b: MockBackend, ids: Record<string, string>) => void) {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ fresh: false, delay: 5 });
  const pack = [...backend.communities.values()][0];
  const by = (name: string) => pack.members.find((m) => m.profile_name === name)?.person.id ?? '';
  const ids = { jo: by('Jo'), sam: by('Sam'), ana: by('Ana'), helper: pack.members.find((m) => m.is_agent)?.person.id ?? '' };
  before?.(backend, ids);
  const { default: App } = await import('../src/App.svelte');
  tl.render(App);
  const { screen, fireEvent, within } = tl;
  const list = await screen.findByRole('list', { name: 'Messages in #general' });
  await within(list).findByText('Yes! I can bring snacks.');
  const row = (text: string) => within(list).getByText(text).closest('li') as HTMLElement;
  const panel = (title: string) => screen.findByRole('complementary', { name: `Thread: ${title}` });
  const press = async (inside: HTMLElement, name: string | RegExp) => fireEvent.click(await within(inside).findByRole('button', { name }));
  const startOn = async (text: string, title: string) => {
    await press(row(text), 'Start a thread');
    const dialog = await screen.findByRole('dialog', { name: 'Start a thread' });
    await fireEvent.input(within(dialog).getByLabelText('Title'), { target: { value: title } });
    await press(dialog, 'Start thread');
    return panel(title);
  };
  const say = async (inside: HTMLElement, text: string) => {
    const box = within(inside).getByRole('textbox', { name: /^Reply in/ });
    await fireEvent.input(box, { target: { value: text } });
    await fireEvent.keyDown(box, { key: 'Enter' });
  };
  return { ...tl, backend, pack, ids, list, row, panel, press, startOn, say };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
});

describe('threads in the window', () => {
  it('starts one with the suggested title; it is no task until someone says so', async () => {
    const t = await start();
    await t.press(t.row('Yes! I can bring snacks.'), 'Start a thread');
    const dialog = await t.screen.findByRole('dialog', { name: 'Start a thread' });
    expect((t.within(dialog).getByLabelText('Title') as HTMLInputElement).value).toBe('Yes! I can bring snacks.');
    await t.press(dialog, 'Start thread');
    const panel = await t.panel('Yes! I can bring snacks.');
    expect(t.within(panel).queryByRole('group', { name: 'Task' })).toBeNull();
    await t.press(panel, 'Make this a task');
    const box = await t.within(panel).findByRole('group', { name: 'Task' });
    expect(t.within(box).getByRole('button', { name: 'Status: Open' })).toBeTruthy();
    await t.within(panel).findByText('You made this a task');
    // There is no way back in the protocol, so none is offered.
    expect(t.within(panel).queryByRole('button', { name: /plain/i })).toBeNull();
  });

  it('a thread started offline is written in before it is sent, and stays the same one', async () => {
    const t = await start((b) => b.networkDown());
    const panel = await t.startOn('Yes! I can bring snacks.', 'Snacks');
    await t.say(panel, 'Olives');
    await t.press(panel, 'Make this a task');
    await t.within(panel).findByRole('group', { name: 'Task' });
    expect([...t.pack.threads.values()][0].waiting).toBe(true);
    // Half a sentence, while it is sent.
    const box = t.within(panel).getByRole('textbox', { name: /^Reply in/ }) as HTMLTextAreaElement;
    await t.fireEvent.input(box, { target: { value: 'and some che' } });
    t.backend.networkUp();
    await t.waitFor(() => expect([...t.pack.threads.values()][0].waiting).toBe(false));
    await t.within(t.list).findByRole('button', { name: /Snacks.*1 reply/ });
    await t.within(panel).findByText('You made this a task');
    expect(box.isConnected).toBe(true);
    expect(box.value).toBe('and some che');
    expect(t.within(panel).getAllByText('Olives')).toHaveLength(1);
  });

  it('one that could not be sent says so, and goes with what was in it', async () => {
    const t = await start((b) => b.networkDown());
    const panel = await t.startOn('Yes! I can bring snacks.', 'Snacks');
    await t.say(panel, 'Olives');
    await t.within(panel).findByText('Olives');
    t.backend.expireWaiting();
    await t.within(panel).findByText(/This thread wasn't started/);
    await t.fireEvent.click(t.within(panel.querySelector('header') as HTMLElement).getByRole('button', { name: 'Discard' }));
    await t.waitFor(() => expect(t.screen.queryByRole('complementary', { name: 'Thread: Snacks' })).toBeNull());
    expect(t.pack.outbox).toHaveLength(0);
    expect(t.within(t.list).queryByRole('button', { name: /^Snacks/ })).toBeNull();
  });

  it('two threads on one message are two chips', async () => {
    const t = await start((b, ids) => {
      b.threadBy(ids.sam, 'First', { on: 'snacks' });
      b.threadBy(ids.ana, 'Second', { on: 'snacks' });
    });
    const row = t.row('Yes! I can bring snacks.');
    await t.within(row).findByRole('button', { name: /^First/ });
    await t.press(row, /^Second/);
    await t.panel('Second');
  });

  it('a deleted first message leaves the thread usable, with a note', async () => {
    const t = await start((b, ids) => {
      b.threadBy(ids.ana, 'Snacks', { on: 'snacks' });
    });
    await t.press(t.row('Yes! I can bring snacks.'), /^Snacks/);
    const panel = await t.panel('Snacks');
    await t.within(panel).findByText('Yes! I can bring snacks.');
    const id = t.pack.messages.get(t.pack.channels[0].id)!.find((m) => m.text.includes('snacks'))!.id;
    t.backend.moderatorRemoves(id, t.ids.sam);
    await t.within(panel).findByText(/was deleted\. The thread is still here/);
    await t.say(panel, 'Still going');
    await t.within(panel).findByText('Still going');
  });

  it("someone else's agent: its owner decides, said before and after choosing", async () => {
    const t = await start((b, ids) => {
      b.agentJoins('scout', { owner: ids.sam });
      b.threadBy(ids.sam, 'Book a table', { on: 'snacks' });
      b.taskBy(ids.sam, 'Book a table', { status: 'open' });
    });
    await t.press(t.row('Yes! I can bring snacks.'), /^Book a table/);
    const panel = await t.panel('Book a table');
    const assign = async (who: RegExp) => {
      await t.press(panel, /^Assign/);
      const dialog = await t.screen.findByRole('dialog', { name: 'Who does this?' });
      const button = await t.within(dialog).findByRole('button', { name: who });
      const words = button.textContent;
      await t.fireEvent.click(button);
      return words;
    };
    expect(await assign(/^scout/)).toContain('Sam decides whether it acts.');
    await t.within(panel).findByText("scout is Sam's agent. Sam decides whether it acts on this.");
    expect(await assign(/^helper/)).toContain('Your agent');
    await t.waitFor(() => expect(t.within(panel).queryByText(/decides whether it acts/)).toBeNull());
  });

  it.each(['owner', 'admin', 'mod', 'member'] as Exclude<Role, 'removed'>[])('as %s you may start threads and change tasks', async (role) => {
    const t = await start((b) => b.yourRole(role));
    const panel = await t.startOn('Yes! I can bring snacks.', 'Snacks');
    await t.press(panel, 'Make this a task');
    await t.within(panel).findByRole('button', { name: 'Status: Open' });
    // Deleting what someone else wrote in it is for moderators.
    await t.waitFor(() => expect([...t.pack.threads.values()][0].waiting).toBe(false));
    t.backend.incoming({ channel: 'Snacks', text: 'mine' });
    const theirs = (await t.within(panel).findByText('mine')).closest('li') as HTMLElement;
    await t.press(theirs, 'More');
    expect(!!t.within(theirs).queryByRole('menuitem', { name: 'Delete message' })).toBe(role !== 'member');
    expect(t.within(theirs).queryByRole('menuitem', { name: 'Start a thread' })).toBeNull();
  });

  it('in a DM nobody deletes what the other wrote in a thread', async () => {
    const t = await start((b, ids) => {
      const dm = b.communities.get(b.order[0])!.channels.find((c) => c.kind === 'dm')!;
      b.threadBy(ids.sam, 'Azul', { channel: dm.id });
      b.incoming({ channel: 'Azul', text: 'The blue one' });
    });
    await t.fireEvent.click(t.screen.getByRole('button', { name: /^Direct message with Sam/ }));
    await t.fireEvent.click(await t.screen.findByRole('button', { name: /^Thread: Azul/ }));
    const panel = await t.panel('Azul');
    const theirs = (await t.within(panel).findByText('The blue one')).closest('li') as HTMLElement;
    await t.press(theirs, 'More');
    expect(t.within(theirs).queryByRole('menuitem', { name: 'Delete message' })).toBeNull();
  });

  it('removed: threads and the board can be read, nothing can be changed', async () => {
    const t = await start((b) => {
      b.threads();
      b.youAre('removed');
    });
    expect(t.within(t.row('Yes! I can bring snacks.')).queryByRole('button', { name: 'Start a thread' })).toBeNull();
    await t.fireEvent.click(t.screen.getByRole('button', { name: 'Task board' }));
    const board = await t.screen.findByRole('region', { name: 'Tasks in #general' });
    await t.within(board).findByText('Buy the expansion');
    expect(t.within(board).queryAllByRole('button', { name: /^Move / })).toHaveLength(0);
    expect(board.querySelectorAll('[draggable="true"]')).toHaveLength(0);
    await t.press(board, /^Buy the expansion/);
    const panel = await t.panel('Buy the expansion');
    for (const b of t.within(t.within(panel).getByRole('group', { name: 'Task' })).getAllByRole('button')) {
      expect((b as HTMLButtonElement).disabled).toBe(true);
    }
    expect(t.within(panel).queryByRole('textbox')).toBeNull();
  });
});
