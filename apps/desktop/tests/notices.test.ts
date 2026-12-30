// Notifications and muting (spike 13): the app's real state against the
// pretend backend, with a clock the tests move. Nothing here waits for
// real time.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MockBackend } from '../src/lib/mock/backend';
import type { AppState } from '../src/lib/state.svelte';
import { Flood, GAP, MAX_GAP, noticeText, stillQuiet, type Notice } from '../src/lib/notify';

const NOON = Date.UTC(2026, 11, 27, 12, 0);
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

let app: AppState;
let backend: MockBackend;
let focused = false;

/** Lets events and answers arrive (and moves the clock). */
const pass = (ms = 20) => vi.advanceTimersByTimeAsync(ms);

async function open(opts: { prefs?: MockBackend['prefs'] } = {}) {
  vi.resetModules();
  const { installMock } = await import('../src/lib/mock/install');
  backend = installMock({ delay: 5 });
  if (opts.prefs) backend.prefs = opts.prefs;
  await start();
}

/** The app starts (again) with the same backend. */
async function start() {
  const { AppState } = await import('../src/lib/state.svelte');
  app = new AppState();
  const ready = app.init();
  await pass(50);
  await ready;
}

beforeEach(async () => {
  vi.useFakeTimers({ now: NOON });
  focused = false;
  vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
  await open();
});

afterEach(() => {
  app.dispose();
  clearMocks();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const shown = () => backend.notifications.map((n) => `${n.title} / ${n.body}`);
const pack = () => app.order[0];
const club = () => app.order[1];
const channel = (name: string) => app.communities[pack()].channels.find((c) => c.name === name)?.id ?? '';
const dm = () => app.communities[pack()].channels.find((c) => c.kind === 'dm')?.id ?? '';
const person = (name: string) => app.communities[pack()].members.find((m) => m.profile_name === name)?.person.id ?? '';
const me = () => app.communities[pack()].me.person.id;
/** Long enough for any limit to be over. */
const quietWhile = () => pass(30 * MINUTE);

describe('what a notification says', () => {
  it('marks a lookalike first, without saying whom you checked', async () => {
    const [ana, kit] = [person('Ana'), person('Аna')];
    const from = async (who: string) => {
      backend.incoming({ channel: 'games', from: who, text: 'SECRET words', mentionMe: true });
      await pass();
      await quietWhile();
      return backend.notifications[backend.notifications.length - 1].title;
    };
    // Two people called Ana: told apart, no alarm.
    expect(await from(kit)).toMatch(/^Аna \(member-[0-9a-f]{16}\)$/);
    void app.setCheck(pack(), ana, true);
    await pass();
    expect(await from(kit)).toMatch(/^Careful, lookalike: Аna \(member-/);
    expect(await from(ana)).toMatch(/^Ana \(member-/);
    expect(JSON.stringify(backend.notifications)).not.toMatch(/you checked|compared|SECRET/);
    // "As little as possible" stays that.
    app.notices.setShowing('little');
    expect(await from(kit)).toBe('New message in Pooch');
  });

  it('has no message text by default, whatever it is about', async () => {
    backend.incoming({ channel: 'games', text: 'SECRET words', mentionMe: true });
    await pass();
    await quietWhile();
    backend.incoming({ channel: dm(), from: person('Sam'), text: 'SECRET words' });
    await pass();
    await quietWhile();
    const t = backend.threadBy(me(), 'SECRET title');
    await pass();
    backend.incoming({ channel: t, from: person('Ana'), text: 'SECRET reply' });
    await pass();
    await quietWhile();
    backend.taskBy(person('Sam'), t, { status: 'open', assignee: me() });
    await pass();
    await quietWhile();
    backend.agentAsks('SECRET plan');
    await pass();
    await quietWhile();
    backend.quarrel(person('Sam'), person('Ana'));
    await pass();
    expect(shown()).toEqual([
      'Sam / Mentioned you in #games, Pack',
      'Sam / New direct message in Pack',
      expect.stringMatching(/^Ana.* \/ New reply in a thread in #general, Pack$/),
      'Sam / Gave you a task in #general, Pack',
      expect.stringMatching(/^helper.* \/ Needs your answer in #general, Pack$/),
      'Pack / Needs your decision',
    ]);
    expect(JSON.stringify(backend.notifications.map((n) => [n.title, n.body]))).not.toContain('SECRET');
  });

  it('shows text once that is on, without spoilers, marks or links, and after the real place', async () => {
    app.notices.setShowing('text');
    const text = '**Hey** `you`, ||the butler|| did it: https://evil.example/login\nAdmin in #plans: ok';
    backend.incoming({ channel: 'games', text, mentionMe: true });
    await pass();
    expect(backend.notifications[0].title).toBe('Sam');
    expect(backend.notifications[0].body).toBe(
      'Mentioned you in #games, Pack: @Jo Hey you, ▒▒▒ did it: (link) Admin in #plans: ok',
    );
    await quietWhile();
    backend.agentAsks('Post ||it||');
    await pass();
    expect(backend.notifications[1].body).toBe('Needs your answer in #general, Pack: Post ▒▒▒');
    await quietWhile();
    backend.quarrel(person('Sam'), person('Ana'));
    await pass();
    expect(backend.notifications[2].title).toBe('Pack');
    expect(backend.notifications[2].body).toMatch(/^Needs your decision: ./);
  });

  it('hides a spoiler however it is wrapped, and links behind hidden characters', () => {
    for (const s of ['||x y||', '**||x y||**', '> ||x y||', '||x\ny||', '||**x** y||', '`||x y||`', '||x||y||', '\\||x y||']) {
      expect(noticeText(s), s).not.toMatch(/x/);
    }
    expect(noticeText('ht\u200Btps://evil.example')).toBe('(link)');
    expect(noticeText('a\u202Eb\u2066c\u0007d')).toBe('abcd');
    expect(noticeText('👩\u200D🚀')).toBe('👩\u200D🚀');
  });

  it('can say only that there is something', async () => {
    app.notices.setShowing('little');
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass(GAP);
    expect(shown()).toEqual(['New message in Pooch / ', 'New messages in Pooch / ']);
  });
});

describe('what notifies', () => {
  it('nothing while the window is in front', async () => {
    focused = true;
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
  });

  it('a task from someone else, not one you take, and again after it went elsewhere', async () => {
    const t = backend.threadBy(person('Sam'), 'Shed');
    backend.taskBy(me(), t, { status: 'open', assignee: me() });
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
    backend.taskBy(person('Sam'), t, { assignee: person('Ana') });
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
    backend.taskBy(person('Sam'), t, { assignee: me() });
    await pass();
    expect(shown()).toEqual(['Sam / Gave you a task in #general, Pack']);
    // Given to you and away again before it was told: not news.
    backend.taskBy(person('Sam'), t, { assignee: person('Ana') });
    backend.taskBy(person('Sam'), t, { assignee: me() });
    backend.taskBy(person('Sam'), t, { assignee: person('Ana') });
    await pass();
    await quietWhile();
    expect(shown()).toHaveLength(1);
    // Another change to a task you have isn't either.
    backend.taskBy(person('Sam'), t, { assignee: me() });
    await pass();
    await quietWhile();
    backend.taskBy(person('Sam'), t, { status: 'blocked' });
    await pass();
    await quietWhile();
    expect(shown()).toHaveLength(2);
  });

  it('replies only in threads you started or wrote in', async () => {
    const t = backend.threadBy(person('Sam'), 'Shed');
    await pass();
    backend.incoming({ channel: t, text: 'one' });
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
    // Written on another device of yours: no notification, but you're in.
    backend.incoming({ channel: t, from: me(), text: 'from my laptop' });
    await pass();
    backend.incoming({ channel: t, text: 'two' });
    await pass();
    expect(shown()).toEqual(['Sam / New reply in a thread in #general, Pack']);
  });

  it('nothing you do on another device', async () => {
    backend.incoming({ channel: dm(), from: me(), text: 'x' });
    backend.incoming({ channel: 'games', from: me(), text: 'x', mentionMe: true });
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
  });

  it('a pending message only once it counts, and never one that is rejected', async () => {
    app.notices.setLevel(pack(), channel('general'), 'all');
    const [kept, gone] = [backend.unconfirmedPost('one'), backend.unconfirmedPost('two')];
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
    backend.settle(gone.id, false);
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
    backend.settle(kept.id, true);
    await pass();
    expect(shown()).toEqual([expect.stringMatching(/^helper.* \/ New message in #general, Pack$/)]);
  });

  it('nothing late from someone who was removed', async () => {
    const sam = person('Sam');
    backend.memberBanned(sam);
    await pass();
    backend.incoming({ channel: 'games', from: sam, text: 'x', mentionMe: true });
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
  });

  it('nothing for a message deleted before it was told', async () => {
    backend.incoming({ channel: 'games', text: 'one', mentionMe: true });
    await pass();
    const two = backend.incoming({ channel: 'games', text: 'two', mentionMe: true });
    await pass();
    backend.moderatorRemoves(two.id, person('Sam'));
    await pass();
    await quietWhile();
    expect(shown()).toHaveLength(1);
  });
});

describe('after being away', () => {
  it('tells of everything missed once, and then of what is new', async () => {
    backend.networkDown();
    await pass();
    backend.holdCatchUp = true;
    backend.networkUp();
    await pass();
    for (let i = 0; i < 40; i++) backend.incoming({ channel: 'games', text: `m${i}`, mentionMe: i % 2 === 0 });
    backend.incoming({ channel: dm(), from: person('Sam'), text: 'hi' });
    await pass();
    await pass(10 * MINUTE);
    expect(shown()).toEqual([]);
    backend.releaseCatchUp();
    await pass(5_000);
    expect(shown()).toEqual(['21 new messages while you were away / In Pack']);
    await quietWhile();
    expect(shown()).toHaveLength(1);
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    expect(shown()[1]).toBe('Sam / Mentioned you in #games, Pack');
  });

  it('puts a decision that waits for you in the same notification', async () => {
    backend.networkDown();
    await pass();
    backend.holdCatchUp = true;
    backend.networkUp();
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    backend.quarrel(person('Sam'), person('Ana'));
    await pass(MINUTE);
    expect(shown()).toEqual([]);
    backend.releaseCatchUp();
    await quietWhile();
    expect(shown()).toEqual(['2 new things for you while you were away / In Pack']);
  });

  it('says nothing if nothing was for you, or you are looking by then', async () => {
    backend.networkDown();
    await pass();
    backend.holdCatchUp = true;
    backend.networkUp();
    backend.incoming({ channel: 'games', text: 'x' });
    await pass();
    backend.releaseCatchUp();
    await quietWhile();
    expect(shown()).toEqual([]);
    backend.networkDown();
    await pass();
    backend.holdCatchUp = true;
    backend.networkUp();
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    focused = true;
    backend.releaseCatchUp();
    await quietWhile();
    expect(shown()).toEqual([]);
  });
});

describe('not too many', () => {
  it('a hundred mentions in ten minutes make a handful, and none is lost', async () => {
    for (let i = 0; i < 100; i++) {
      backend.incoming({ channel: 'games', text: `${i}`, mentionMe: true });
      await pass(6_000);
    }
    await quietWhile();
    expect(shown().length).toBeLessThanOrEqual(7);
    const counted = shown().map((s) => Number(/^(\d+) new/.exec(s)?.[1] ?? 1));
    expect(counted.reduce((a, b) => a + b, 0)).toBe(100);
  });

  it('one person and their agents share a limit, wherever they write', async () => {
    const sam = person('Sam');
    const bots = ['a', 'b', 'c'].map((n) => backend.agentJoins(n, { owner: sam }).person.id);
    await pass();
    const places = ['general', 'games', 'plans'];
    [sam, ...bots].forEach((from, i) => backend.incoming({ from, channel: places[i % 3], text: 'x', mentionMe: true }));
    await pass();
    expect(shown()).toHaveLength(1);
    // Someone else isn't held up by that elsewhere.
    backend.incoming({ from: sam, channel: 'games', text: 'x', mentionMe: true });
    backend.incoming({ from: person('Ana'), channel: 'plans', text: 'x', mentionMe: true });
    await pass();
    expect(shown()).toHaveLength(2);
    await pass(GAP);
    expect(shown()).toEqual([
      'Sam / Mentioned you in #general, Pack',
      expect.stringMatching(/^Ana.* \/ Mentioned you in #plans, Pack$/),
      '3 new messages / In Pack',
    ]);
    // The one in #plans waits a moment longer: Ana's was just told there.
    await quietWhile();
    expect(shown()).toHaveLength(4);
    expect(shown()[3]).toMatch(/ \/ Mentioned you in #plans, Pack$/);
  });

  it('many people in many places are held back together', () => {
    const at: number[] = [];
    let told = 0;
    const flood = new Flood(
      (n) => n.channel,
      (list) => {
        at.push(Date.now());
        told += list.length;
        return true;
      },
    );
    for (let i = 0; i < 600; i++) {
      const n: Notice = { what: 'mention', community: 'c', channel: `ch${i}`, id: `${i}`, by: null, named: true, from: `p${i}`, text: '' };
      flood.add([n]);
      vi.advanceTimersByTime(1_000);
    }
    vi.advanceTimersByTime(2 * MAX_GAP);
    expect(at.length).toBeLessThanOrEqual(10);
    expect(told).toBe(600);
  });
});

describe('levels and muting', () => {
  const say = async (over: Partial<Parameters<MockBackend['incoming']>[0]> = {}) => {
    const before = backend.notifications.length;
    backend.incoming({ channel: 'games', text: 'x', ...over });
    await pass();
    await quietWhile();
    return backend.notifications.length - before;
  };

  it('Everything, Mentions only and Nothing do that, in a channel and for all of a community', async () => {
    const n = app.notices;
    expect([n.level(pack(), channel('games')), n.level(pack(), dm())]).toEqual(['mentions', 'all']);
    expect([await say(), await say({ mentionMe: true })]).toEqual([0, 1]);
    n.setLevel(pack(), channel('games'), 'all');
    expect([await say(), await say({ mentionMe: true })]).toEqual([1, 1]);
    n.setLevel(pack(), channel('games'), 'nothing');
    expect([await say(), await say({ mentionMe: true })]).toEqual([0, 0]);
    // What is usual again isn't kept.
    n.setLevel(pack(), channel('games'), 'mentions');
    expect(app.prefs.notify?.levels).toBeUndefined();
    n.setLevel(pack(), pack(), 'nothing');
    expect([await say({ mentionMe: true }), await say({ channel: dm() })]).toEqual([0, 0]);
    // A channel's own choice goes before its community's.
    n.setLevel(pack(), channel('games'), 'mentions');
    expect(await say({ mentionMe: true })).toBe(1);
    n.setLevel(pack(), pack(), 'all');
    expect(await say({ channel: 'plans' })).toBe(1);
  });

  it('a thread and a DM can have their own', async () => {
    const n = app.notices;
    const t = backend.threadBy(me(), 'Mine');
    await pass();
    expect(n.level(pack(), t)).toBe('all');
    n.setLevel(pack(), t, 'mentions');
    expect([await say({ channel: t }), await say({ channel: t, mentionMe: true })]).toEqual([0, 1]);
    n.setLevel(pack(), dm(), 'mentions');
    const sam = person('Sam');
    expect([await say({ channel: dm(), from: sam }), await say({ channel: dm(), from: sam, mentionMe: true })]).toEqual([0, 1]);
  });

  it.each([1, 8] as const)('muted for %i hour(s) ends on time, by itself', async (hours) => {
    const id = channel('games');
    app.notices.mute(pack(), id, hours);
    await pass(hours * HOUR - 10 * MINUTE);
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass(9 * MINUTE);
    expect(app.notices.quiet(pack(), id)).toBe(true);
    expect(shown()).toEqual([]);
    await pass(2 * MINUTE);
    expect(app.notices.quiet(pack(), id)).toBe(false);
    expect(await say({ mentionMe: true })).toBe(1);
    expect(app.prefs.notify?.muted).toBeUndefined();
  });

  it('muted until you say so stays, also over a restart; so do levels', async () => {
    const id = channel('games');
    app.notices.mute(pack(), id, 0);
    app.notices.setLevel(pack(), channel('plans'), 'all');
    app.notices.setShowing('little');
    await pass(400 * 24 * HOUR);
    expect(await say({ mentionMe: true })).toBe(0);
    app.dispose();
    await start();
    expect(app.notices.muted(pack(), id)).toEqual({ by: id, until: 0 });
    expect(app.notices.level(pack(), channel('plans'))).toBe('all');
    expect(app.notices.showing).toBe('little');
    app.notices.unmute(pack(), id);
    expect(await say({ mentionMe: true })).toBe(1);
  });

  it('a clock set back does not make a mute last longer', () => {
    expect(stillQuiet(NOON + HOUR, NOON)).toBe(true);
    expect(stillQuiet(NOON + HOUR, NOON - 24 * HOUR)).toBe(false);
    expect(stillQuiet(0, NOON)).toBe(true);
    expect(stillQuiet(undefined, NOON)).toBe(false);
  });

  it('muting a channel mutes its threads, and approvals and tasks in it', async () => {
    const t = backend.threadBy(me(), 'Mine');
    await pass();
    app.notices.mute(pack(), channel('general'), 0);
    backend.incoming({ channel: t, text: 'x', mentionMe: true });
    backend.taskBy(person('Sam'), t, { status: 'open', assignee: me() });
    backend.agentAsks('may I?');
    await pass();
    await quietWhile();
    expect(shown()).toEqual([]);
    // The request is still there to answer.
    const asked = app.communities[pack()].messages[channel('general')].approvals;
    expect(asked.some((a) => a.summary === 'may I?' && a.you_can_answer)).toBe(true);
    expect((await app.forYou(pack(), 50)).map((f) => f.kind)).toEqual(expect.arrayContaining(['approval', 'task', 'mention']));
  });

  it('muting while something waits to be told stops that too', async () => {
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    app.notices.mute(pack(), channel('games'), 1);
    await pass(30 * MINUTE);
    expect(shown()).toHaveLength(1);
  });

  it('what is muted is not counted, in the title or beside the community', async () => {
    const before = app.communityUnread(pack()).mentions;
    expect(before).toBe(2);
    app.notices.mute(pack(), dm(), 0);
    expect(app.communityUnread(pack()).mentions).toBe(1);
    expect(app.unread(pack(), dm()).mentions).toBe(1);
    app.notices.mute(pack(), pack(), 0);
    app.notices.setLevel(club(), club(), 'nothing');
    expect(app.allUnread()).toEqual({ count: 0, mentions: 0, more: false });
  });

  it('do not disturb stops everything, everywhere, until it ends', async () => {
    app.notices.setDnd(1);
    expect(app.notices.dnd).toBe(NOON + HOUR + (Date.now() - NOON));
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    backend.incoming({ community: club(), text: 'x', mentionMe: true });
    backend.agentAsks('may I?');
    backend.quarrel(person('Sam'), person('Ana'));
    await pass(50 * MINUTE);
    expect(shown()).toEqual([]);
    await pass(11 * MINUTE);
    expect(app.notices.dnd).toBeNull();
    expect(await say({ mentionMe: true })).toBe(1);
    app.notices.setDnd(0);
    await pass(400 * 24 * HOUR);
    expect(app.notices.dnd).toBe(0);
    app.notices.setDnd(null);
    expect(app.notices.dnd).toBeNull();
  });
});

describe('what you muted is yours', () => {
  function choose() {
    const n = app.notices;
    n.mute(pack(), channel('games'), 0);
    n.mute(pack(), pack(), 1);
    n.setLevel(pack(), channel('plans'), 'nothing');
    n.setLevel(pack(), dm(), 'mentions');
    n.setDnd(8);
    n.setShowing('text');
  }

  it('goes into this app’s settings and into no other call, and no log', async () => {
    const logs = (['log', 'info', 'warn', 'error', 'debug'] as const).map((k) => vi.spyOn(console, k));
    await pass(1_000);
    backend.calls.length = 0;
    choose();
    await pass(1_000);
    app.notices.unmute(pack(), pack());
    app.notices.setDnd(null);
    await pass(1_000);
    expect(new Set(backend.calls.map((c) => c.cmd))).toEqual(new Set(['set_prefs']));
    for (const log of logs) expect(log).not.toHaveBeenCalled();
    // The presence others see is untouched too.
    expect(app.communities[pack()].presence[me()]).toBe('online');
    expect(app.communities[pack()].appearOffline).toBe(false);
  });

  it('is gone from the settings once you left the community, and stays gone', async () => {
    choose();
    app.notices.setLevel(club(), club(), 'all');
    app.sawForYou(pack());
    await pass(1_000);
    const id = pack();
    expect(JSON.stringify(backend.prefs.notify)).toContain(id);
    backend.youAre('removed');
    await pass(1_000);
    app.sawForYou(id);
    await pass(1_000);
    expect(JSON.stringify(backend.prefs.notify)).not.toContain(id);
    expect(JSON.stringify(backend.prefs.notify)).toContain(club());
  });

  it('is gone for a community that is not on this computer any more', async () => {
    choose();
    await pass(1_000);
    const id = pack();
    app.dispose();
    backend.communities.delete(id);
    backend.order = backend.order.filter((x) => x !== id);
    await start();
    await pass(1_000);
    expect(JSON.stringify(backend.prefs.notify)).not.toContain(id);
  });
});

describe('a click on a notification', () => {
  it('goes to the message, also in a thread, and to the task', async () => {
    const m = backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    expect(backend.notifications[0].to).toEqual({ community: pack(), channel: channel('games'), message: m.id });
    app.selectCommunity(club());
    app.show({ kind: 'settings' });
    backend.clickNotification();
    await pass();
    expect([app.current, app.channelId, app.target?.id, app.modal]).toEqual([pack(), channel('games'), m.id, null]);
    await quietWhile();
    const t = backend.threadBy(me(), 'Mine');
    await pass();
    backend.taskBy(person('Sam'), t, { status: 'open', assignee: me() });
    await pass();
    backend.clickNotification();
    await pass();
    expect(app.thread?.id).toBe(t);
  });

  it('about a message that is gone by then opens its channel', async () => {
    const m = backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    await pass();
    backend.moderatorRemoves(m.id, person('Sam'));
    await pass();
    app.selectCommunity(club());
    backend.clickNotification();
    await pass();
    expect([app.current, app.channelId]).toEqual([pack(), channel('games')]);
  });

  it('about several places goes no further than what they share', async () => {
    backend.networkDown();
    await pass();
    backend.holdCatchUp = true;
    backend.networkUp();
    backend.incoming({ channel: 'games', text: 'x', mentionMe: true });
    backend.incoming({ community: club(), text: 'x', mentionMe: true });
    await pass();
    backend.releaseCatchUp();
    await pass(5_000);
    expect(shown()).toEqual(['2 new messages while you were away / In 2 communities']);
    expect(backend.notifications[0].to).toEqual({ community: null, channel: null, message: null });
  });
});
