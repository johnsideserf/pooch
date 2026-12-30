// How a person or agent is shown, decided in one place: the name, whether
// their ID goes beside it, their avatar, and (spike 14) whether you compared
// numbers with them or should be careful. Components ask
// `app.who(cid, person)` or use <Avatar {cid} {person} /> and
// <NameMarks {w} />, so someone can't look different from one part of the
// window to the next.
//
// IDs:
// - People: only when their name looks like someone else's, always then.
// - Agents: only when flagged as a lookalike, or when another member's
//   name looks the same. An agent without a name goes by its ID.
// - Where one is needed to tell two apart it is the long one
//   ("member-3fa2c19b04d7e6a1"): a short one is copied in minutes.
//
// Lookalikes' avatars are their badge, whatever picture they chose: a
// picture or colour is easily copied; a badge takes deliberate work.

import { hueClass } from './colors';
import { looks } from './lookalikes';
import { initials, shownName } from './names';
import type { Badge, Caution, Check, MemberInfo, Person } from './types';

/** What `showPerson` needs to know about a community. */
export interface Directory {
  byId: Map<string, MemberInfo>;
  /** Whose names look like this (`looks`). */
  names: Map<string, Set<string>>;
  myName: string;
  myHandle: string;
}

export const NOBODY: Directory = { byId: new Map(), names: new Map(), myName: '', myHandle: '' };

/** Removed members count too: their old messages are still on screen. */
export function directory(members: MemberInfo[], me: MemberInfo): Directory {
  const d: Directory = {
    byId: new Map([me, ...members].map((m) => [m.person.id, m])),
    names: new Map(),
    myName: me.profile_name ?? '',
    myHandle: me.handle,
  };
  for (const m of d.byId.values()) {
    for (const key of looks(shownName(m.person, d.myName, d.myHandle).primary)) {
      const who = d.names.get(key);
      if (who) who.add(m.person.id);
      else d.names.set(key, new Set([m.person.id]));
    }
  }
  return d;
}

export interface Shown {
  person: Person;
  name: string;
  /** Their ID, for the person card and wherever it always shows. */
  id: string | null;
  /** The ID, when it has to be beside the name; else null. */
  tag: string | null;
  agent: boolean;
  lookalike: boolean;
  badge: Badge | null;
  /** The picture they chose: `hue:N` or an emoji. */
  avatar: string | null;
  /** You compared numbers with them. */
  check: Check | null;
  /** Why to be careful. */
  caution: Caution | null;
}

const ID = /^(?:member|owner|agent)-[0-9a-f]+/;

/** How to show `p`, going by what's known about them now (a message
 * carries its author's name as it was when it was loaded). */
export function showPerson(p: Person, d: Directory): Shown {
  const m = d.byId.get(p.id);
  const person = m?.person ?? p;
  const n = shownName(person, d.myName, d.myHandle);
  const short = ID.exec(person.key_name ?? '')?.[0] ?? n.secondary ?? ID.exec(n.primary)?.[0] ?? null;
  const agent = m?.is_agent ?? person.is_agent ?? !!short?.startsWith('agent-');
  // The Rust side puts a person's ID after their name only for lookalikes.
  const lookalike = !!m?.lookalike || (!agent && n.secondary !== null);
  const twin = agent && looks(n.primary).some((k) => [...(d.names.get(k) ?? [])].some((id) => id !== person.id));
  const apart = lookalike || twin;
  const id = (apart && person.long_id) || short;
  return {
    person,
    name: n.primary,
    id,
    tag: apart && short !== n.primary ? id : null,
    agent,
    lookalike,
    badge: person.badge ?? null,
    avatar: m?.avatar ?? null,
    check: m?.check ?? null,
    caution: m?.caution ?? null,
  };
}

export interface AvatarLook {
  /** The colour's class. */
  hue: string;
  kind: 'agent' | 'emoji' | 'initials';
  /** The emoji or initials. */
  text: string;
  /** It is their badge: two emoji. */
  badge?: boolean;
}

export function avatarLook(w: Shown): AvatarLook {
  const own = w.badge ? `hue-${w.badge.hue}` : hueClass(w.person.id);
  if (w.lookalike && w.badge) return { hue: own, kind: 'emoji', text: w.badge.emoji, badge: true };
  const hue = w.avatar?.startsWith('hue:') ? `hue-${w.avatar.slice(4)}` : own;
  if (w.agent) return { hue, kind: 'agent', text: '' };
  if (w.avatar && !w.avatar.startsWith('hue:')) return { hue, kind: 'emoji', text: w.avatar };
  return { hue, kind: 'initials', text: initials(w.name) };
}
