// Keeping a community in order (spike 10), with the pretend backend: what
// each role is offered, what the dialogs say and do, and what everyone
// else, and the person affected, sees.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { connectionWords } from '../src/lib/connection';
import { aRole, cleanUpWords, DELETE_CHOICES, deleteWords, endedWords, linksWords } from '../src/lib/moderation';
import { MockBackend } from '../src/lib/mock/backend';
import type { Role } from '../src/lib/types';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

async function start(before?: (b: MockBackend, ids: Record<string, string>) => void) {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  const backend = installMock({ fresh: false, delay: 5 });
  const pack = [...backend.communities.values()][0];
  const by = (name: string) => pack.members.find((m) => (m.profile_name ?? m.person.key_name) === name)?.person.id ?? '';
  const ids = { jo: by('Jo'), sam: by('Sam'), ana: by('Ana'), kit: by('Аna'), helper: pack.members.find((m) => m.is_agent)?.person.id ?? '' };
  before?.(backend, ids);
  const { default: App } = await import('../src/App.svelte');
  const r = tl.render(App);
  const { screen, fireEvent, within } = tl;
  const list = await screen.findByRole('list', { name: 'Messages in #general' });
  const members = await screen.findByRole('complementary', { name: 'Members' });
  await within(list).findByText('Yes! I can bring snacks.');

  const row = (text: string | RegExp) => within(list).getByText(text).closest('li') as HTMLElement;
  /** Opens someone's card; answers with it. */
  const card = async (name: string) => {
    if (!within(members).queryByRole('group', { name: `${name}'s card` })) {
      await fireEvent.click(await within(members).findByRole('button', { name: new RegExp(`^${name}, `) }));
    }
    return within(members).getByRole('group', { name: `${name}'s card` });
  };
  /** The moderation buttons on a card. */
  const offered = async (name: string) => {
    const box = within(await card(name)).queryByRole('group', { name: `Moderation: ${name}` });
    return box ? within(box).getAllByRole('button').map((b) => b.textContent?.trim()) : [];
  };
  /** The "More" menu of a message, as words. */
  const more = async (text: string | RegExp) => {
    await fireEvent.click(within(row(text)).getByRole('button', { name: 'More' }));
    return within(row(text)).getAllByRole('menuitem').map((b) => b.textContent?.trim());
  };
  const dialog = (name?: RegExp) => screen.findByRole('dialog', name ? { name } : undefined);
  const press = (inside: HTMLElement, name: string | RegExp) => fireEvent.click(within(inside).getByRole('button', { name }));
  const member = (id: string) => pack.members.find((m) => m.person.id === id);
  return { backend, pack, ids, list, members, row, card, offered, more, dialog, press, member, ...tl, ...r };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
});

describe('what each role is offered', () => {
  const ALL = ['Change role', 'Remove', 'Ban'];
  const OUT = ['Remove', 'Ban'];
  // You are …, and may do this about an admin, a moderator, a member and an
  // agent (never about the owner or yourself).
  const TABLE: [Exclude<Role, 'removed'>, string[], string[], string[], string[]][] = [
    ['owner', ALL, ALL, ALL, OUT],
    ['admin', ALL, ALL, ALL, OUT],
    ['mod', [], OUT, OUT, OUT],
    ['member', [], [], [], []],
  ];
  it.each(TABLE)('as %s', async (you, admin, mod, plain, agent) => {
    const t = await start((b, ids) => {
      b.yourRole(you);
      b.personRole(ids.sam, 'admin');
      b.personRole(ids.ana, 'mod');
      b.memberRenames(ids.kit, 'Kit');
    });
    expect(await t.offered('Sam')).toEqual(admin);
    expect(await t.offered('Ana')).toEqual(mod);
    expect(await t.offered('Kit')).toEqual(plain);
    expect(await t.offered('helper')).toEqual(agent);
    expect(await t.offered('Jo')).toEqual([]);
    // The menu on a message offers the same, and deleting it.
    const words = await t.more(/what time\?/);
    const name = 'Kit';
    expect(words).toEqual([
      'Start a thread',
      'Copy text',
      'Copy message ID',
      ...(you === 'member' ? [] : ['Delete message']),
      `Compare numbers with ${name}`,
      ...plain.map((w) => ({ 'Change role': `Change role of ${name}`, Remove: `Remove ${name}`, Ban: `Ban ${name}` })[w]),
    ]);
  });

  it('never about the owner, whoever you are', async () => {
    for (const you of ['admin', 'mod', 'member'] as const) {
      const t = await start((b, ids) => {
        b.yourRole(you);
        b.personRole(ids.sam, 'owner');
      });
      expect(await t.offered('Sam'), you).toEqual([]);
      t.cleanup();
      clearMocks();
    }
  });

  it('the banned list and the log are for moderators and up; new powers show at once', async () => {
    const t = await start((b, ids) => {
      b.yourRole('member');
      b.memberBanned(ids.kit, { by: ids.sam });
    });
    const menu = async () => {
      await t.fireEvent.click(t.screen.getByRole('button', { name: 'Pack' }));
      const words = t.screen.getAllByRole('menuitem').map((i) => i.textContent?.trim());
      await t.fireEvent.click(t.screen.getByRole('button', { name: 'Pack' }));
      return words;
    };
    expect(await menu()).not.toContain('Moderation log');
    expect(t.within(t.members).queryByRole('button', { name: /^Banned/ })).toBeNull();
    t.backend.yourRole('mod');
    await t.within(t.members).findByRole('button', { name: /^Banned — 1/ });
    await t.screen.findByText("You're now a moderator in Pack.");
    expect(await menu()).toContain('Moderation log');
    t.backend.yourRole('member');
    await t.waitFor(() => expect(t.within(t.members).queryByRole('button', { name: /^Banned/ })).toBeNull());
  });

  it("in a DM nobody can delete the other's messages", async () => {
    const t = await start();
    await t.fireEvent.click(t.screen.getByRole('button', { name: /^Direct message with Sam/ }));
    const dm = await t.screen.findByRole('list', { name: 'Messages in Sam' });
    const row = (await t.within(dm).findByText('Do you still have my copy of Azul?')).closest('li') as HTMLElement;
    await t.fireEvent.click(t.within(row).getByRole('button', { name: 'More' }));
    const words = t.within(row).getAllByRole('menuitem').map((i) => i.textContent);
    expect(words).not.toContain('Delete message');
    expect(words).toContain('Remove Sam');
    await t.fireEvent.keyDown(row, { key: 'Delete' });
    expect(t.screen.queryByRole('dialog')).toBeNull();
    // And it's refused if the window asks anyway.
    const ch = t.pack.channels.find((c) => c.kind === 'dm');
    const id = t.pack.messages.get(ch?.id ?? '')?.[0].id;
    await expect(
      t.backend.handle('delete_message', { community: t.pack.info.id, channel: ch?.id, target: { id } }),
    ).rejects.toMatchObject({ message: 'In a DM, only the person who wrote a message can delete it.' });
  });
});

describe('removing and banning', () => {
  it('a removal: who, what happens, Cancel first, links offered but not ticked', async () => {
    const t = await start((b, ids) => void b.agentJoins('scout', { owner: ids.sam }));
    await t.press(await t.card('Sam'), 'Remove');
    const d = await t.dialog(/^Remove Sam from Pack\?$/);
    expect(document.activeElement?.textContent).toBe('Cancel');
    expect(d.textContent).toContain(t.member(t.ids.sam)?.person.badge?.emoji);
    expect(d.textContent).toMatch(/They can come back with a new invite link/);
    expect(d.textContent).toMatch(/Their agent scout stops too/);
    expect(d.textContent).not.toMatch(/looks the same/);
    const links = t.within(d).getByRole('checkbox', { name: 'Also turn off open invite links' }) as HTMLInputElement;
    expect(links.checked).toBe(false);
    expect(t.within(d).queryByRole('combobox')).toBeNull();
    // Cancel changes nothing.
    await t.press(d, 'Cancel');
    expect(t.member(t.ids.sam)?.role).toBe('admin');

    await t.press(await t.card('Sam'), 'Remove');
    await t.press(await t.dialog(), 'Remove');
    await t.screen.findByText('Removed Sam.');
    expect(t.member(t.ids.sam)).toMatchObject({ role: 'removed', banned: false });
    expect(t.pack.openLinks).toBe(1);
    await t.waitFor(() => expect(t.within(t.members).queryByRole('button', { name: /^Sam, / })).toBeNull());
    // Their agent is shown as stopped, with nothing left to pause.
    const scout = await t.within(t.members).findByRole('button', { name: /^scout, .*, stopped, .*offline$/ });
    expect(t.within(scout).getByText('Stopped')).toBeTruthy();
    expect((await t.card('scout')).textContent).toMatch(/It stopped because Sam isn't in Pack any more/);
    expect(t.within(await t.card('scout')).queryByRole('button', { name: /Pause|Mute|Send a message/ })).toBeNull();
  });

  it('a ban: links ticked, nothing deleted unless chosen, a lookalike told apart', async () => {
    const t = await start();
    await t.press(await t.card('Аna'), 'Ban');
    const d = await t.dialog(/^Ban Аna from Pack\?$/);
    expect(document.activeElement?.textContent).toBe('Cancel');
    const kit = t.member(t.ids.kit)?.person;
    expect(d.textContent).toMatch(/Someone else here has a name that looks the same/);
    expect(d.textContent).toContain(`This one's badge is ${kit?.badge?.emoji} and the ID is ${kit?.long_id}`);
    const links = t.within(d).getByRole('checkbox', { name: 'Also turn off open invite links' }) as HTMLInputElement;
    expect(links.checked).toBe(true);
    const del = t.within(d).getByRole('combobox', { name: 'Delete their messages' }) as HTMLSelectElement;
    expect([...del.options].map((o) => o.textContent)).toEqual(DELETE_CHOICES.map((c) => c.label));
    expect(del.selectedOptions[0].textContent).toBe("Don't delete any");
    expect(d.textContent).toMatch(/What they wrote stays here/);
    await t.press(d, 'Ban');
    await t.screen.findByText('Turned off 1 open invite link.');
    expect(t.member(t.ids.kit)?.banned).toBe(true);
    expect(t.pack.cleanUps.size).toBe(0);
    // What they wrote is still there.
    expect(t.row(/what time\?/)).toBeTruthy();
  });

  it("deletes what they wrote, shows how far it is, and says when it's done", async () => {
    const t = await start((b, ids) => {
      b.posts(ids.kit, 40);
      b.holdCleanUps = true;
    });
    await t.press(await t.card('Аna'), 'Ban');
    const d = await t.dialog();
    await t.fireEvent.change(t.within(d).getByRole('combobox'), { target: { value: t.within(d).getByRole('option', { name: 'From the last hour' }).getAttribute('value') ?? '' } });
    await t.waitFor(() => expect(d.textContent).toMatch(/last hour in channels are deleted for everyone, files too\. This can't be undone/));
    await t.press(d, 'Ban');
    const bar = await t.screen.findByRole('region', { name: /^Deleting messages by Аna/ });
    expect(bar.textContent).toMatch(/0 done, 41 to go/);
    t.backend.releaseCleanUps();
    await t.screen.findByText(/^Deleted 41 messages by Аna/);
    await t.waitFor(() => expect(t.screen.queryByRole('region', { name: /^Deleting messages/ })).toBeNull());
    // One quiet line, not 40 (Sam wrote between those and the first).
    const marks = await t.within(t.list).findAllByText(/^A moderator removed 40 messages by Аna/);
    expect(marks).toHaveLength(1);
    expect(t.within(t.list).getAllByText(/^A moderator removed/)).toHaveLength(2);
    expect(t.within(t.list).queryByText(/Buy now!/)).toBeNull();
  });

  it('a clean-up can be stopped, and shows again after a restart', async () => {
    const t = await start((b, ids) => {
      b.posts(ids.kit, 40);
      b.holdCleanUps = true;
      void b.handle('ban_member', { community: b.order[0], member: ids.kit, delete: 'all', linksOff: false });
    });
    const bar = await t.screen.findByRole('region', { name: /^Deleting messages by Аna/ });
    await t.press(bar, 'Stop');
    await t.screen.findByText(/^Stopped after deleting 0 messages by Аna/);
    expect(t.screen.queryByRole('region', { name: /^Deleting messages/ })).toBeNull();
    expect(t.pack.cleanUps.size).toBe(0);
  });

  it('offline: says that the links are still on', async () => {
    const t = await start();
    t.backend.networkDown();
    await t.screen.findByRole('button', { name: 'Not connected' });
    await t.press(await t.card('Sam'), 'Ban');
    await t.press(await t.dialog(), 'Ban');
    await t.screen.findByText(/^Banned Sam\. The open invite links are still on\. Pooch turns them off when you're connected\.$/);
    t.backend.networkUp();
    await t.screen.findByText('Turned off 1 open invite link.');
  });

  it('a refusal stays in the dialog, in plain words', async () => {
    const t = await start();
    await t.press(await t.card('Sam'), 'Remove');
    const d = await t.dialog();
    // Someone else was quicker.
    t.pack.members.find((m) => m.person.id === t.ids.sam)!.can = { remove: false, ban: false, unban: false, roles: [] };
    await t.press(d, 'Remove');
    expect((await t.within(d).findByRole('alert')).textContent).toMatch(/You can't do that/);
    expect(t.member(t.ids.sam)?.role).toBe('admin');
  });

  it('an agent: no talk of invite links', async () => {
    const t = await start();
    await t.press(await t.card('helper'), 'Ban');
    const d = await t.dialog(/^Ban helper from Pack\?$/);
    expect(d.textContent).toMatch(/Agent run by Jo/);
    expect(t.within(d).queryByRole('checkbox')).toBeNull();
  });

  it('someone already removed can still be banned, from their messages', async () => {
    const t = await start((b, ids) => {
      void b.handle('remove_member', { community: b.order[0], member: ids.kit, linksOff: false });
    });
    expect(await t.more(/what time\?/)).toContainEqual(expect.stringMatching(/^Ban Аna/));
    await t.fireEvent.click(t.within(t.row(/what time\?/)).getByRole('menuitem', { name: /^Ban/ }));
    const d = await t.dialog();
    expect(d.textContent).toMatch(/They're out already\. No invite link lets them back in until someone\s+lifts the ban/);
    await t.press(d, 'Ban');
    await t.waitFor(() => expect(t.member(t.ids.kit)?.banned).toBe(true));
  });

  it('the banned list: who, by whom, and Unban', async () => {
    const t = await start((b, ids) => void b.memberBanned(ids.kit, { by: ids.sam }));
    await t.fireEvent.click(await t.within(t.members).findByRole('button', { name: /^Banned — 1/ }));
    const list = t.within(t.members).getByRole('list', { name: 'Banned people' });
    expect(list.textContent).toMatch(/by Sam, today/);
    await t.press(list, /^Unban Аna/);
    const d = await t.dialog(/^Lift the ban on Аna\?$/);
    expect(document.activeElement?.textContent).toBe('Cancel');
    expect(d.textContent).toMatch(/They aren't back by that\. They need a new invite link/);
    await t.press(d, 'Lift the ban');
    await t.screen.findByText(/^Lifted the ban on Аna/);
    await t.waitFor(() => expect(t.within(t.members).queryByRole('button', { name: /^Banned/ })).toBeNull());
    expect(t.member(t.ids.kit)).toMatchObject({ banned: false, role: 'removed' });
  });

  it('changing a role: only the ones you may give, and what each may do', async () => {
    const t = await start();
    await t.press(await t.card('Ana'), 'Change role');
    const d = await t.dialog(/^Change Ana's role$/);
    expect(document.activeElement?.textContent).toBe('Cancel');
    const radios = t.within(d).getAllByRole('radio') as HTMLInputElement[];
    expect(radios.map((r) => r.closest('label')?.querySelector('strong')?.textContent)).toEqual(['Member', 'Moderator', 'Admin']);
    expect(radios.map((r) => r.checked)).toEqual([true, false, false]);
    const save = t.within(d).getByRole('button', { name: 'Change role' }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    await t.fireEvent.click(radios[1]);
    await t.fireEvent.click(save);
    await t.screen.findByText(/^Ana.* is now a moderator\.$/);
    expect(t.member(t.ids.ana)?.role).toBe('mod');
  });

  it('turns off the links on their own, from the invite dialog', async () => {
    const t = await start();
    await t.fireEvent.click(t.screen.getByRole('button', { name: 'Pack' }));
    await t.fireEvent.click(t.screen.getByRole('menuitem', { name: 'Invite people' }));
    await t.fireEvent.click(await t.screen.findByRole('button', { name: 'Turn off all open invite links' }));
    const d = await t.dialog(/^Turn off open invite links\?$/);
    expect(document.activeElement?.textContent).toBe('Cancel');
    await t.press(d, 'Turn them off');
    await t.screen.findByText(/^Turned off \d+ open invite links?\.$/);
    expect(t.pack.openLinks).toBe(0);
  });
});

describe("deleting someone else's message", () => {
  it('names them, says what people will see, and leaves a mark', async () => {
    const t = await start();
    await t.more('Yes! I can bring snacks.');
    await t.fireEvent.click(t.within(t.row('Yes! I can bring snacks.')).getByRole('menuitem', { name: 'Delete message' }));
    const d = await t.dialog(/^Delete this message by Sam\?$/);
    expect(document.activeElement?.textContent).toBe('Cancel');
    expect(d.textContent).toMatch(/People see that a moderator removed it, and the moderation log says it\s+was you/);
    await t.press(d, 'Delete');
    const mark = await t.within(t.list).findByText('A moderator removed a message by Sam');
    expect(mark.closest('li')?.getAttribute('data-key')).toBeTruthy();
    expect(t.within(t.list).queryByText('Yes! I can bring snacks.')).toBeNull();
    // Your own just goes.
    await t.more(/Same here/);
    await t.fireEvent.click(t.within(t.row(/Same here/)).getByRole('menuitem', { name: 'Delete message' }));
    const own = await t.dialog(/^Delete message$/);
    expect(own.textContent).not.toMatch(/moderator/);
    await t.press(own, 'Delete');
    await t.waitFor(() => expect(t.within(t.list).queryByText(/Same here/)).toBeNull());
    expect(t.within(t.list).queryByText(/removed your message/)).toBeNull();
  });

  it('an ordinary member sees the mark too, and is told when it was theirs', async () => {
    // Ana's two messages are a minute apart, 25 hours ago: at noon, so that
    // no midnight comes between them.
    vi.useFakeTimers({ now: new Date(2026, 11, 27, 12, 0), toFake: ['Date'] });
    onTestFinished(() => void vi.useRealTimers());
    const t = await start((b) => b.yourRole('member'));
    const general = t.pack.messages.get(t.pack.channels[0].id) ?? [];
    const mine = general.find((m) => m.mine);
    const anas = general.filter((m) => m.author.id === t.ids.ana);
    for (const m of [mine, ...anas]) t.backend.moderatorRemoves(m?.id ?? '', t.ids.sam);
    await t.within(t.list).findByText('A moderator removed your message');
    await t.within(t.list).findByText(/^A moderator removed 2 messages by Ana/);
    // A reply to it says the same.
    expect(t.row('Yes! I can bring snacks.').textContent).toMatch(/A moderator removed this message/);
  });
});

describe('the log', () => {
  it('says who did what to whom, and that it is no secret', async () => {
    const t = await start((b, ids) => {
      b.personRole(ids.ana, 'mod');
      b.memberBanned(ids.kit, { by: ids.sam });
    });
    const general = t.pack.messages.get(t.pack.channels[0].id) ?? [];
    for (const m of general.filter((x) => x.author.id === t.ids.kit)) t.backend.moderatorRemoves(m.id, t.ids.ana);
    await t.press(await t.card('Sam'), 'Change role');
    const role = await t.dialog();
    await t.fireEvent.click(t.within(role).getByRole('radio', { name: /^Member/ }));
    await t.press(role, 'Change role');
    await t.screen.findByText('Sam is now an ordinary member.');
    await t.fireEvent.click(t.screen.getByRole('button', { name: 'Pack' }));
    await t.fireEvent.click(t.screen.getByRole('menuitem', { name: 'Moderation log' }));
    const d = await t.dialog(/^Moderation log$/);
    await t.within(d).findByRole('list');
    const lines = t.within(d).getAllByRole('listitem').map((l) => l.querySelector('.what')?.textContent?.replace(/\s+/g, ' ').trim());
    expect(lines).toHaveLength(3);
    expect(lines[0]).toMatch(/^Jo\S* made Sam\S* an ordinary member \(before: admin\)$/u);
    expect(lines[1]).toMatch(/^Ana.* deleted a message by Аna.* in #general$/u);
    expect(lines[2]).toMatch(/^Sam\S* banned Аna/u);
    expect(d.textContent).toMatch(/it isn't a secret: what it's made from is on every member's device/);
    expect(d.textContent).not.toMatch(/only moderators/i);
  });
});

describe('what waits for the owner', () => {
  it('the owner decides about each', async () => {
    const t = await start((b, ids) => b.memberRenames(ids.kit, 'Ben'));
    t.backend.quarrel(t.ids.ana, t.ids.kit);
    const box = await t.screen.findByRole('region', { name: 'Waiting for you to decide' });
    expect(box.textContent).toMatch(/banned each other while disconnected\. Both are ordinary members until you decide\./);
    // Nothing else is offered about them meanwhile.
    expect(await t.offered('Ana')).toEqual([]);
    await t.press(box, 'Dismiss: Ana stays');
    await t.screen.findByText('Ana stays.');
    expect(t.member(t.ids.ana)?.role).toBe('member');
    await t.press(t.screen.getByRole('region', { name: 'Waiting for you to decide' }), 'Uphold the ban on Ben');
    const d = await t.dialog(/^Ban Ben from Pack\?$/);
    expect(document.activeElement?.textContent).toBe('Cancel');
    await t.press(d, 'Ban');
    await t.screen.findByText('Ben is banned.');
    await t.waitFor(() => expect(t.screen.queryByRole('region', { name: 'Waiting for you to decide' })).toBeNull());
    expect(t.member(t.ids.kit)?.banned).toBe(true);
  });

  it('a removal is upheld as a removal', async () => {
    const t = await start((b, ids) => b.memberRenames(ids.kit, 'Ben'));
    t.backend.quarrel(t.ids.ana, t.ids.kit, { remove: true });
    await t.press(await t.screen.findByRole('region', { name: 'Waiting for you to decide' }), 'Uphold the removal of Ana');
    await t.press(await t.dialog(/^Remove Ana from Pack\?$/), 'Remove');
    await t.screen.findByText('Ana is removed.');
    expect(t.member(t.ids.ana)).toMatchObject({ role: 'removed', banned: false });
  });

  it('moderators see it without the choices; other members not at all', async () => {
    const t = await start((b) => b.yourRole('mod'));
    t.backend.quarrel(t.ids.ana, t.ids.kit);
    const box = await t.screen.findByRole('region', { name: 'Waiting for the owner to decide' });
    expect(t.within(box).queryByRole('button')).toBeNull();
    t.backend.yourRole('member');
    await t.waitFor(() => expect(t.screen.queryByRole('region', { name: /to decide$/ })).toBeNull());
  });
});

describe('the person affected', () => {
  it('removed: told plainly, still reads, nothing to do but use a new invite', async () => {
    const t = await start();
    t.backend.youAre('removed');
    const box = await t.screen.findByRole('region', { name: "You've been removed from Pack" });
    expect(box.textContent).toMatch(/You can still read what's on this device/);
    expect(box.textContent).toMatch(/Your agent helper has stopped here too/);
    // History stays; the message box and everything that would post is gone.
    expect(t.within(t.list).getByText('Yes! I can bring snacks.')).toBeTruthy();
    expect(t.screen.queryByLabelText('Message #general')).toBeNull();
    for (const name of [/^React/, 'Add a reaction', 'Reply', 'Edit', 'Create channel', 'Message someone', /^Topic: .*Change/, 'Approve']) {
      expect(t.screen.queryAllByRole('button', { name }), String(name)).toEqual([]);
    }
    expect(await t.more('Yes! I can bring snacks.')).toEqual(['Copy text', 'Copy message ID']);
    await t.within(t.members).findByRole('button', { name: /^helper, .*, stopped, Agent$/ });
    // Not a network fault, anywhere.
    expect(document.body.textContent).not.toMatch(/offline|not connected|can't reach|try again/i);
    await t.fireEvent.click(t.screen.getByRole('button', { name: /^Pack, you were removed/ }));
    await t.fireEvent.click(t.screen.getByRole('button', { name: 'Pack' }));
    await t.fireEvent.click(t.screen.getByRole('menuitem', { name: 'Connection' }));
    const conn = await t.dialog(/^Connection$/);
    expect(conn.textContent).toMatch(/You've been removed from Pack/);
    expect(conn.textContent).not.toMatch(/offline|check-up|reach the/i);
    await t.press(conn, 'Close');

    // An old link is refused in plain words, a new one works.
    await t.press(box, 'Use a new invite link');
    const link = t.within(box).getByLabelText('New invite link');
    expect(document.activeElement).toBe(link);
    await t.press(box, 'Join again');
    expect((await t.within(box).findByRole('alert')).textContent).toMatch(/Paste the invite link/);
    await t.fireEvent.input(link, { target: { value: 'https://pooch.chat/join#old-link-12345' } });
    await t.press(box, 'Join again');
    await t.waitFor(() => expect(t.within(box).getByRole('alert').textContent).toMatch(/made before you were removed/));
    await t.fireEvent.input(link, { target: { value: 'https://pooch.chat/join#fresh-link-12345' } });
    await t.press(box, 'Join again');
    await t.screen.findByText("You're back in Pack.");
    await t.screen.findByLabelText('Message #general');
    expect(t.screen.queryByRole('region', { name: /^You've been/ })).toBeNull();
  });

  it('banned: no way in is offered; asking again finds out if that changed', async () => {
    const t = await start((b) => b.youAre('banned'));
    const box = await t.screen.findByRole('region', { name: "You've been banned from Pack" });
    expect(box.textContent).toMatch(/won't let you back in unless someone there lifts the ban first/);
    expect(t.within(box).queryByRole('button', { name: /invite link/ })).toBeNull();
    await t.press(box, 'Check if this has changed');
    // While it asks, nothing flips back to an ordinary window.
    expect(t.screen.queryByLabelText('Message #general')).toBeNull();
    await t.screen.findByText('Nothing has changed.');
    // Unbanned meanwhile: removed is what's left.
    t.backend.youAre('removed', { quiet: true });
    await t.press(box, 'Check if this has changed');
    await t.screen.findByRole('region', { name: "You've been removed from Pack" });
    await t.screen.findByRole('button', { name: 'Use a new invite link' });
  });

  it('a removed device says so, keeps its history and offers no way back', async () => {
    const t = await start();
    t.backend.deviceRemoved();
    const box = await t.screen.findByRole('region', { name: 'This device was removed from your account in Pack' });
    expect(box.textContent).toMatch(/can still read what's on it/);
    // You're still a member, so nothing says your agent stopped.
    expect(box.textContent).not.toMatch(/agent/);
    // The recovery code is the only way back (spike 17).
    expect(t.within(box).getAllByRole('button').map((b) => b.textContent)).toEqual(['Get back in with your code']);
    expect(t.screen.queryByLabelText('Message #general')).toBeNull();
    expect(t.within(t.screen.getByRole('list', { name: 'Messages in #general' })).getByText('Yes! I can bring snacks.')).toBeTruthy();
    t.screen.getByRole('button', { name: /^Pack, this device was removed/ });
  });

  it('other communities go on as before', async () => {
    const t = await start((b) => b.youAre('removed'));
    await t.screen.findByRole('region', { name: "You've been removed from Pack" });
    await t.fireEvent.click(t.screen.getByRole('button', { name: /^Book club/ }));
    await t.screen.findByLabelText('Message #general');
    expect(t.screen.queryByRole('region', { name: /^You've been/ })).toBeNull();
  });
});

describe('the words', () => {
  it('links, clean-ups, roles and endings', () => {
    expect(linksWords({ state: 'none' })).toBeNull();
    expect(linksWords({ state: 'done', count: 0 })).toBe('There were no open invite links.');
    expect(linksWords({ state: 'done', count: 2 })).toBe('Turned off 2 open invite links.');
    expect(linksWords({ state: 'refused', reason: 'No.' })).toMatch(/still on: No\./);
    expect(cleanUpWords({ done: 3, state: 'working' }, 'Ana')).toBeNull();
    expect(cleanUpWords({ done: 0, state: 'finished' }, 'Ana')).toBe('There were no messages by Ana to delete.');
    expect(cleanUpWords({ done: 1, state: 'stopped' }, 'Ana')).toBe('Stopped after deleting 1 message by Ana.');
    expect(aRole('mod')).toBe('a moderator');
    expect(connectionWords({ status: { state: 'ended', how: 'removed', message: 'Out.' }, name: 'Pack' })).toMatchObject({
      text: 'Out.',
      tone: 'ended',
    });
  });

  it('no jargon', () => {
    const all = [
      ...DELETE_CHOICES.map((d) => `${d.label} ${deleteWords(d.value)}`),
      ...(['removed', 'banned', 'agent_stopped', 'device_removed'] as const).map((h) => Object.values(endedWords(h, 'Pack')).join(' ')),
      linksWords({ state: 'waiting' }),
    ].join(' ');
    expect(all).not.toMatch(/\bkeys?\b|MLS|peer|epoch|server|kick|revoke/i);
  });
});
