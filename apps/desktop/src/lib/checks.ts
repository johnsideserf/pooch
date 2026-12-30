// The words about whom you compared numbers with, and whom to be careful
// about (spike 14). Rust decides which apply (`MemberInfo.check` and
// `.caution`); nothing here is ever sent.

import type { Caution, Check } from './types';

/** "27 December", with the year if it isn't this one. */
export function onDay(ts: number, now: number = Date.now()): string {
  const d = new Date(ts);
  const year = d.getFullYear() === new Date(now).getFullYear() ? undefined : 'numeric';
  return d.toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year });
}

/** Two or three words for beside a name. They never have a name in them, so
 * nobody can choose what they say. */
export function cautionFlag(c: Caution): string {
  switch (c.kind) {
    case 'differs':
      return "Numbers didn't match";
    case 'like_checked':
      return 'Not the one you checked';
    case 'like_you':
      return 'Not you';
    case 'like_owner':
      return 'Not the owner';
    case 'like_admin':
      return 'Not the admin';
    case 'misleading':
      return 'Misleading name';
  }
}

/** The whole of it, for a card or a dialog. */
export function cautionWords(c: Caution): string {
  const name = c.name ?? 'person';
  switch (c.kind) {
    case 'differs':
      return "You compared numbers with them, and they didn't match. They may not be who they seem.";
    case 'like_checked':
      return `This is not the ${name} you checked. Only the name looks the same.`;
    case 'like_you':
      return "This is somebody else whose name looks like yours.";
    case 'like_owner':
      return `This is not ${name}, the owner. Only the name looks the same.`;
    case 'like_admin':
      return `This is not ${name}, the admin. Only the name looks the same.`;
    case 'misleading':
      return 'Part of this name looks like something Pooch says. They wrote it themselves.';
  }
}

/** Worth stopping for? Somebody with your own name isn't posing as anyone to
 * you. */
export function serious(c: Caution | null | undefined): boolean {
  return !!c && c.kind !== 'like_you';
}

/** What a screen reader says after a name: ", checked by you". */
export function spoken(w: { check: Check | null; caution: Caution | null }): string {
  return `${w.check?.matched ? ', checked by you' : ''}${w.caution ? `, ${cautionFlag(w.caution)}` : ''}`;
}
