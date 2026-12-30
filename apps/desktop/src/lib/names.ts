// How people are named on screen.
//
// Spike 7: people choose a display name per community (a signed profile
// everyone sees; not unique). The Rust side decides what to show and
// sends it as `Person.name`: your private nickname for them, else their
// chosen name, else their key name ("member-3fa2c1"). When a chosen name
// looks like someone else's it comes with a longer ID after it ("Ana
// (member-3fa2c19b04d7e6a1)"), and every name carries a badge made from
// their identity (`Person.badge`), which helps tell them apart. Agents can't
// choose names: theirs is "agent-645e26 (helper)", helper being what
// their owner called them.
//
// This file splits those names up. Whether the ID is shown, and what the
// avatar looks like, is decided in people.ts.

import type { MemberInfo, Person, TrustTag } from './types';

export interface ShownName {
  /** The main name. */
  primary: string;
  /** A smaller tag after it (an agent's or lookalike's key name), if any. */
  secondary: string | null;
}

// The ID has 16 digits where somebody else's name looks the same (spike 14).
const AGENT = /^(agent-[0-9a-f]{6}(?:[0-9a-f]{10})?) \((.+)\)$/;
const LOOKALIKE = /^(.+) \(((?:member|owner)-[0-9a-f]{16})\)$/;

/**
 * The name to show for `p`. `myName` is the name you chose here;
 * `myHandle` is what others call you.
 */
export function shownName(p: Person, myName?: string, myHandle?: string): ShownName {
  if (p.name === 'you') {
    return { primary: myName?.trim() || myHandle || 'you', secondary: null };
  }
  const m = AGENT.exec(p.name);
  if (m) return { primary: m[2], secondary: m[1] };
  const l = LOOKALIKE.exec(p.name);
  if (l) return { primary: l[1], secondary: l[2] };
  return { primary: p.name, secondary: null };
}

/** How one of your agents treats a message, in a few words (the tag is
 * decided by the Rust side from signatures and the owner's rules). */
export function trustWords(tag: TrustTag): string {
  switch (tag) {
    case 'owner_verified':
      return 'your words';
    case 'delegated_command':
      return 'may instruct';
    case 'delegated_ask':
      return 'may ask';
    case 'untrusted':
      return 'not trusted';
  }
}

/** Presence in words. */
export function presenceWords(p: 'online' | 'idle' | 'offline' | undefined): string {
  return p === 'online' ? 'online' : p === 'idle' ? 'idle' : 'offline';
}

/** Up to two letters for an avatar. */
export function initials(name: string): string {
  const clean = name.replace(/^(member|owner|agent)-/, '').trim();
  const words = clean.split(/[\s_-]+/).filter(Boolean);
  if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
  return (clean.slice(0, 2) || '?').toUpperCase();
}

/** A role in plain words. */
export function roleName(m: Pick<MemberInfo, 'role' | 'is_agent'>): string {
  if (m.is_agent) return 'Agent';
  switch (m.role) {
    case 'owner':
      return 'Owner';
    case 'admin':
      return 'Admin';
    case 'mod':
      return 'Moderator';
    case 'member':
      return 'Member';
    case 'removed':
      return 'Removed';
  }
}

/** Can this member manage channels (create, rename, change members)? */
export function canManage(m: Pick<MemberInfo, 'role'> | null | undefined): boolean {
  return !!m && (m.role === 'owner' || m.role === 'admin');
}

/** Can this member make invite links? */
export function canInvite(m: Pick<MemberInfo, 'role'> | null | undefined): boolean {
  return !!m && (m.role === 'owner' || m.role === 'admin' || m.role === 'mod');
}
