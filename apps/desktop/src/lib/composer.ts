// The composer's keys and mentions, as plain functions.
//
// Keys: Enter sends, Shift+Enter is a new line, Up in an
// empty box edits your last message, Esc cancels a reply or an edit.
// While the @-mention list is open, Up/Down move in it and Enter or Tab
// picks.

import type { MemberInfo, Person } from './types';

export interface KeyInfo {
  key: string;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  /** An input method (IME) is composing: Enter belongs to it. */
  isComposing: boolean;
}

export interface ComposerContext {
  text: string;
  /** The @-mention list is showing. */
  suggesting: boolean;
  /** Replying to a message. */
  replying: boolean;
  /** Editing a message (inline edit box). */
  editing: boolean;
}

export type KeyAction =
  | 'send'
  | 'save'
  | 'pick'
  | 'next'
  | 'prev'
  | 'close-suggestions'
  | 'edit-last'
  | 'cancel-reply'
  | 'cancel-edit'
  | null;

export function composerKey(k: KeyInfo, c: ComposerContext): KeyAction {
  if (k.isComposing) return null;
  const plain = !k.shiftKey && !k.ctrlKey && !k.altKey && !k.metaKey;
  if (c.suggesting) {
    if (k.key === 'ArrowDown') return 'next';
    if (k.key === 'ArrowUp') return 'prev';
    if ((k.key === 'Enter' && plain) || (k.key === 'Tab' && !k.shiftKey)) return 'pick';
    if (k.key === 'Escape') return 'close-suggestions';
  }
  if (k.key === 'Enter' && plain) return c.editing ? 'save' : 'send';
  if (k.key === 'Escape') {
    if (c.editing) return 'cancel-edit';
    if (c.replying) return 'cancel-reply';
    return null;
  }
  if (k.key === 'ArrowUp' && plain && !c.editing && c.text.length === 0) return 'edit-last';
  return null;
}

/** Who a mention token can name: a member's key name and handle. */
export type Mentionable = Pick<MemberInfo, 'handle'> & { person?: Pick<Person, 'key_name'> };

/** What a mention of `m` looks like in text: "@member-3fa2c1". */
export function mentionToken(m: Mentionable): string {
  // The key name, never the chosen one: chosen names aren't unique and
  // may have spaces (spike 7). An agent's key name carries its name
  // ("agent-645e26 (helper)"); the token is the ID part, so it stays one
  // word.
  return (m.person?.key_name || m.handle).split(' ')[0];
}

/** The "@query" being typed just before the caret, if any. */
export function mentionQuery(text: string, caret: number): { start: number; query: string } | null {
  const before = text.slice(0, caret);
  const m = /(^|\s)@([\p{L}\p{N}_-]*)$/u.exec(before);
  if (!m) return null;
  return { start: caret - m[2].length - 1, query: m[2].toLowerCase() };
}

/** Members matching a typed "@query" (by token or by shown name). */
export function suggest(
  members: MemberInfo[],
  query: string,
  shown: (m: MemberInfo) => string,
  limit = 8,
): MemberInfo[] {
  const q = query.toLowerCase();
  return members
    .filter((m) => m.role !== 'removed' && !m.is_you)
    .filter((m) => !q || mentionToken(m).toLowerCase().includes(q) || shown(m).toLowerCase().includes(q))
    .slice(0, limit);
}

/** Replaces the "@query" at `start` with a member's token. */
export function insertMention(
  text: string,
  start: number,
  caret: number,
  m: Mentionable,
): { text: string; caret: number } {
  const token = `@${mentionToken(m)} `;
  const out = text.slice(0, start) + token + text.slice(caret);
  return { text: out, caret: start + token.length };
}

/** IDs of the members a message mentions (each "@token" in its text). */
export function findMentions(text: string, members: MemberInfo[]): string[] {
  const out: string[] = [];
  for (const m of members) {
    if (m.role === 'removed' || m.is_you) continue;
    const token = mentionToken(m).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    if (new RegExp(`(^|[^\\p{L}\\p{N}_])@${token}(?![\\p{L}\\p{N}_-])`, 'u').test(text)) {
      out.push(m.person.id);
    }
  }
  return out;
}
