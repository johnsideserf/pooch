// The quiet lines about people in a conversation: who joined,
// was removed, banned, and so on. They aren't messages: nothing here counts
// as unread or notifies.
//
// Each goes after the last message written before it, by time (other
// people's clocks, like the messages'). Three or more in a row become one
// line that opens.

import { placeApprovals } from './approvals';
import { aRole } from './moderation';
import type { PeopleLine, Person } from './types';

/** So many in a row are folded. */
export const FOLD_FROM = 3;

/** A person's place in a sentence, or words. */
export type Part = string | { person: Person };

/** The sentence: "Ana banned Sam". `me`: your own ID, for "You". */
export function lineParts(l: PeopleLine, me: string | null): Part[] {
  const [first, ...rest] = parts(l, me);
  const mark = l.void ? [' (declared void by the owner)'] : [];
  return [first === 'you' ? 'You' : first, ...rest, ...mark];
}

function parts(l: PeopleLine, me: string | null): Part[] {
  const you = l.who.id === me;
  const who: Part = you ? 'you' : { person: l.who };
  const by: Part[] = [!l.by ? 'Somebody' : l.by.id === me ? 'you' : { person: l.by }];
  switch (l.what.kind) {
    case 'joined':
      return l.who.is_agent && l.by ? [...by, ' added the agent ', who] : [who, ' joined'];
    case 'came_back':
      return [who, ' came back'];
    case 'removed':
      return l.who.is_agent ? [...by, ' removed the agent ', who] : [...by, ' removed ', who];
    case 'banned':
      return [...by, ' banned ', who];
    case 'unbanned':
      return [...by, you ? ' lifted your ban' : ' lifted the ban on ', ...(you ? [] : [who])];
    case 'role':
      return [...by, ' made ', who, ` ${aRole(l.what.to)}`];
    case 'added':
      return [...by, ' added ', who];
    case 'taken_out':
      return [...by, ' took ', who, ' out of this channel'];
    case 'declared_void': {
      const signer = l.signed_by;
      const own = !!signer && signer.id === l.by?.id;
      const yours = !!signer && signer.id === me;
      if (l.what.was === 'role') {
        const they: Part = yours ? 'you' : own ? 'they' : signer ? { person: signer } : 'somebody';
        return [...by, ' declared the lower role that ', they, ' gave ', who, ' void'];
      }
      const whose: Part[] = yours ? [own ? 'your own' : 'your'] : own ? ['their own'] : signer ? [{ person: signer }, "'s"] : ["somebody's"];
      return [...by, ' declared ', ...whose, ` ${l.what.was} of `, who, ' void'];
    }
  }
}

/** Lines that stand together. */
export interface Lines {
  id: string;
  lines: PeopleLine[];
  /** What to say for all of them; null if they are shown one by one. */
  folded: string | null;
}

function fold(lines: PeopleLine[]): Lines[] {
  if (lines.length < FOLD_FROM) return lines.map((l) => ({ id: l.id, lines: [l], folded: null }));
  const all = (kinds: string[]) => lines.every((l) => kinds.includes(l.what.kind));
  const people = new Set(lines.map((l) => l.who.id)).size;
  // It can bring somebody back as an admin, so it doesn't hide in here.
  const word = lines.some((l) => l.what.kind === 'declared_void');
  const folded =
    all(['joined', 'came_back']) && people === lines.length
      ? lines.some((l) => l.who.is_agent)
        ? `${people} joined`
        : `${people} people joined`
      : `${lines.length} changes to who is here${word ? ', with something declared void by the owner' : ''}`;
  return [{ id: lines[0].id, lines, folded }];
}

/** Where the lines go among the messages `msgs` (oldest first). Only those
 * from `from` to `to` belong to what is loaded. */
export function placeLines(
  msgs: { key: string; ts: number }[],
  lines: PeopleLine[],
  from = -Infinity,
  to = Infinity,
): { before: Lines[]; after: Map<string, Lines[]> } {
  const placed = placeApprovals(
    msgs,
    lines.filter((l) => l.ts >= from && l.ts <= to),
  );
  return {
    before: fold(placed.before),
    after: new Map([...placed.after].map(([k, list]) => [k, fold(list)])),
  };
}
