// The pretend backend tells the window about lookalikes as the Rust side
// does (crates/pooch-client/tests/lookalikes.rs): everyone whose flag
// changed, and nobody else.

import { beforeEach, describe, expect, it } from 'vitest';
import { MockBackend } from '../src/lib/mock/backend';
import type { MemberInfo } from '../src/lib/types';

describe('lookalikes in the pretend backend', () => {
  let backend: MockBackend;
  let heard: MemberInfo[];
  const id = (name: string) => {
    const m = backend.communities.get(backend.order[0])?.members.find((x) => x.profile_name === name);
    if (!m) throw new Error(`nobody called ${name}`);
    return m.person.id;
  };
  /** Who the window heard about since the last time, and their flags. */
  const news = async () => {
    await Promise.resolve();
    return Object.fromEntries(heard.splice(0).map((m) => [m.person.id, m.lookalike]));
  };

  beforeEach(async () => {
    heard = [];
    backend = new MockBackend((e) => {
      if (e.kind === 'community' && e.event.type === 'member_changed') heard.push(e.event.member);
    });
    backend.seed();
    await news();
  });

  it('a rename flags both, and renaming away clears both', async () => {
    const [sam, ana, kit] = [id('Sam'), id('Ana'), id('Аna')];
    backend.memberRenames(kit, 'Ѕam');
    expect(await news()).toEqual({ [kit]: true, [sam]: true, [ana]: false });
    backend.memberRenames(kit, 'Kit');
    expect(await news()).toEqual({ [kit]: false, [sam]: false });
  });

  it('your own rename counts too', async () => {
    const [sam, jo] = [id('Sam'), id('Jo')];
    const community = backend.order[0];
    await backend.handle('set_profile', { community, name: 'Sаm', avatar: null });
    expect(await news()).toEqual({ [jo]: true, [sam]: true });
  });

  it('a ban clears the one who is left', async () => {
    const [ana, kit] = [id('Ana'), id('Аna')];
    backend.memberBanned(kit);
    expect(await news()).toEqual({ [kit]: true, [ana]: false });
  });

  it('joining with a name, or an agent given one, flags whoever has it', async () => {
    const sam = id('Sam');
    const twin = backend.memberJoins(undefined, 'Sam').person.id;
    expect(await news()).toEqual({ [twin]: true, [sam]: true });
    const ana = id('Ana');
    backend.memberRenames(ana, 'scout');
    await news();
    const agent = backend.agentJoins('scout').person.id;
    expect(await news()).toEqual({ [agent]: false, [ana]: true });
  });

  it('an unrelated change says nothing about anyone else', async () => {
    const sam = id('Sam');
    backend.memberRenames(sam, 'Samuel');
    expect(await news()).toEqual({ [sam]: false });
    const joined = backend.memberJoins().person.id;
    expect(await news()).toEqual({ [joined]: false });
  });
});
