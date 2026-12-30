import { describe, expect, it } from 'vitest';
import {
  composerKey,
  findMentions,
  insertMention,
  mentionQuery,
  mentionToken,
  suggest,
  type ComposerContext,
  type KeyInfo,
} from '../src/lib/composer';
import { ANA, ME, SAM, member } from './fixtures';

function key(k: string, mods: Partial<KeyInfo> = {}): KeyInfo {
  return { key: k, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, isComposing: false, ...mods };
}
const ctx = (over: Partial<ComposerContext> = {}): ComposerContext => ({
  text: '',
  suggesting: false,
  replying: false,
  editing: false,
  ...over,
});

describe('composer keys', () => {
  it('Enter sends, Shift+Enter is a new line', () => {
    expect(composerKey(key('Enter'), ctx({ text: 'hi' }))).toBe('send');
    expect(composerKey(key('Enter', { shiftKey: true }), ctx({ text: 'hi' }))).toBeNull();
  });

  it('Enter belongs to an input method while it composes', () => {
    expect(composerKey(key('Enter', { isComposing: true }), ctx({ text: 'に' }))).toBeNull();
  });

  it('Up in an empty box edits your last message, not otherwise', () => {
    expect(composerKey(key('ArrowUp'), ctx())).toBe('edit-last');
    expect(composerKey(key('ArrowUp'), ctx({ text: 'draft' }))).toBeNull();
    expect(composerKey(key('ArrowUp', { shiftKey: true }), ctx())).toBeNull();
  });

  it('Esc cancels a reply, or an edit', () => {
    expect(composerKey(key('Escape'), ctx({ replying: true }))).toBe('cancel-reply');
    expect(composerKey(key('Escape'), ctx({ editing: true }))).toBe('cancel-edit');
    expect(composerKey(key('Escape'), ctx())).toBeNull();
  });

  it('in an edit box, Enter saves', () => {
    expect(composerKey(key('Enter'), ctx({ editing: true, text: 'x' }))).toBe('save');
  });

  it('while suggesting, arrows move and Enter or Tab picks', () => {
    const s = ctx({ suggesting: true, text: '@me' });
    expect(composerKey(key('ArrowDown'), s)).toBe('next');
    expect(composerKey(key('ArrowUp'), s)).toBe('prev');
    expect(composerKey(key('Enter'), s)).toBe('pick');
    expect(composerKey(key('Tab'), s)).toBe('pick');
    expect(composerKey(key('Escape'), s)).toBe('close-suggestions');
  });
});

describe('mentions', () => {
  const members = [
    member(ME),
    member(SAM),
    member(ANA),
    member({ id: 'bot00000', name: 'agent-645e26 (helper)' }, { is_agent: true }),
    member({ id: 'gone0000', name: 'member-999999' }, { role: 'removed' }),
  ];

  it('uses the ID part of an agent handle as its token', () => {
    expect(mentionToken(members[3])).toBe('agent-645e26');
  });

  it('finds the "@query" before the caret', () => {
    expect(mentionQuery('hi @mem', 7)).toEqual({ start: 3, query: 'mem' });
    expect(mentionQuery('@', 1)).toEqual({ start: 0, query: '' });
    expect(mentionQuery('mail a@b', 8)).toBeNull();
    expect(mentionQuery('hi @mem there', 13)).toBeNull();
  });

  it('suggests members (not you, not removed) by token or shown name', () => {
    const shown = (m: (typeof members)[number]) => (m.is_agent ? 'helper' : m.handle);
    expect(suggest(members, '', shown).map((m) => m.person.id)).toEqual(['sam00000', 'ana00000', 'bot00000']);
    expect(suggest(members, 'help', shown).map((m) => m.person.id)).toEqual(['bot00000']);
    expect(suggest(members, '7d0', shown).map((m) => m.person.id)).toEqual(['ana00000']);
  });

  it('inserts a picked mention with a trailing space', () => {
    expect(insertMention('hi @me later', 3, 6, members[1])).toEqual({ text: 'hi @member-3fa2c1  later', caret: 18 });
  });

  it('works out who a message mentions from its text', () => {
    expect(findMentions('hey @member-3fa2c1 and @agent-645e26!', members)).toEqual(['sam00000', 'bot00000']);
    // Not inside other words, not removed people, not you.
    expect(findMentions('x@member-3fa2c1 @member-3fa2c1x @member-999999 @owner-a763dc', members)).toEqual([]);
  });
});
