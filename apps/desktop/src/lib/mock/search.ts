// The pretend backend's search (spike 11), a simplified version of
// pooch-core's `search`: words from their start, phrases, the three
// filters, newest first. It sees what a reader sees: deleted messages
// aren't there, pending ones without their files, folded ones without what
// they say.

import { looks } from '../lookalikes';
import type {
  ChannelInfo,
  MemberInfo,
  MessageItem,
  Person,
  Piece,
  SearchFilter,
  SearchHit,
  SearchPage,
  SearchQuery,
} from '../types';

const fold = (s: string) => s.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/\s+/g, ' ');

/** `s` folded, and where each folded character came from. */
function folded(s: string): { text: string; from: number[] } {
  let text = '';
  const from: number[] = [];
  let at = 0;
  for (const ch of s) {
    const f = /\s/.test(ch) ? ' ' : fold(ch);
    text += f;
    for (let i = 0; i < f.length; i++) from.push(at);
    at += ch.length;
  }
  from.push(at);
  return { text, from };
}

interface Term {
  text: string;
  whole: boolean;
}

function find(term: Term, text: string, start = 0): number {
  const word = (c: string | undefined) => !!c && /[\p{L}\p{N}]/u.test(c);
  for (let at = text.indexOf(term.text, start); at >= 0; at = text.indexOf(term.text, at + 1)) {
    const end = at + term.text.length;
    if (word(text[at - 1]) && word(text[at])) continue;
    if (term.whole && word(text[end - 1]) && word(text[end])) continue;
    return at;
  }
  return -1;
}

function mark(s: string, terms: Term[]): Piece[] {
  const f = folded(s);
  const hit = new Array<boolean>(s.length).fill(false);
  for (const t of terms) {
    for (let at = find(t, f.text); at >= 0; at = find(t, f.text, at + 1)) {
      hit.fill(true, f.from[at], f.from[at + t.text.length]);
    }
  }
  const out: Piece[] = [];
  for (let i = 0; i < s.length; i++) {
    const last = out[out.length - 1];
    if (last?.hit === hit[i]) last.text += s[i];
    else out.push({ text: s[i], hit: hit[i] });
  }
  return out;
}

/** Hidden parts covered, and no marks for bold, struck and code. */
const asShown = (s: string) =>
  s.replace(/\|\|.+?\|\|/g, '▒▒▒').replace(/(\*\*|~~|`)(\S|\S.*?\S)\1/g, '$2');

interface Typed {
  kind: SearchFilter['kind'];
  value: string;
  rest: string;
}

function parse(text: string): { terms: Term[]; typed: Typed[] } {
  const terms: Term[] = [];
  const typed: Typed[] = [];
  for (const m of text.matchAll(/(from|in|has):(?:"([^"]*)"?|(\S*))|"([^"]*)("?)|(\S+)/gi)) {
    const key = m[1]?.toLowerCase();
    const rest = `${text.slice(0, m.index).trim()} ${text.slice(m.index + m[0].length).trim()}`.trim();
    const value = (m[2] ?? m[3] ?? '').trim();
    if (key === 'has') {
      if (/^files?$/i.test(value)) typed.push({ kind: 'has_file', value, rest });
    } else if (key) {
      if (value) typed.push({ kind: key as 'from' | 'in', value, rest });
    } else {
      const t = fold(m[4] ?? m[6] ?? '').trim();
      if (t) terms.push({ text: t, whole: m[5] === '"' });
    }
  }
  return { terms, typed };
}

export interface Searched {
  me: MemberInfo;
  members: MemberInfo[];
  channels: ChannelInfo[];
  messages: Map<string, MessageItem[]>;
}

/** Exact names first, else those that start like it. */
function best<T>(all: T[], names: (t: T) => (string | null | undefined)[], typed: string): T[] {
  const want = looks(typed).filter(Boolean);
  const fits = (f: (n: string, w: string) => boolean) =>
    all.filter((t) => names(t).some((n) => !!n && looks(n).some((l) => want.some((w) => f(l, w)))));
  const exact = fits((n, w) => n === w);
  return exact.length ? exact : fits((n, w) => n.startsWith(w));
}

export function search(
  c: Searched,
  q: SearchQuery,
  person: (m: MemberInfo) => Person,
  gaps: { unreadable: number; missing: boolean },
): SearchPage {
  const { terms, typed } = parse(q.text);
  const from = new Set(q.from);
  const channels = new Set(q.channels);
  let files = q.files;
  const labelOf = (ch: ChannelInfo) => (ch.kind === 'dm' ? `@${ch.label}` : ch.label);
  const filters = typed.map((t): SearchFilter => {
    const f: SearchFilter = { ...t, clear: true, people: [], channels: [] };
    if (t.kind === 'has_file') {
      files = true;
    } else if (t.kind === 'from') {
      const who =
        t.value.toLowerCase() === 'me'
          ? [c.me]
          : best(c.members, (m) => [m.profile_name, m.nickname, m.person.key_name, /\((.+)\)$/.exec(m.person.key_name ?? '')?.[1]], t.value.replace(/^@/, ''));
      f.people = who.map(person);
      f.clear = who.length === 1;
      if (f.clear) from.add(who[0].person.id);
    } else {
      const found = best(c.channels, (ch) => [ch.kind === 'dm' || ch.kind === 'thread' ? null : ch.name], t.value.replace(/^#/, ''));
      f.channels = found.map((ch) => ({ id: ch.id, label: labelOf(ch) }));
      f.clear = found.length === 1;
      if (f.clear) channels.add(found[0].id);
    }
    return f;
  });
  const page: SearchPage = { hits: [], found: 0, next: null, unreadable: 0, missing: false, filters, searched: false };
  if (filters.some((f) => !f.clear) || !(terms.length || from.size || channels.size || files)) return page;

  const hits: SearchHit[] = [];
  for (const ch of c.channels) {
    if (channels.size && !channels.has(ch.parent ?? ch.id)) continue;
    for (const m of c.messages.get(ch.id) ?? []) {
      const names = m.pending ? [] : (m.files ?? []).map((f) => f.name);
      if (m.deleted || (from.size && !from.has(m.author.id)) || (files && !names.length)) continue;
      const all = [m.text, ...names].map((s) => folded(s).text);
      if (!terms.every((t) => all.some((s) => find(t, s) >= 0))) continue;
      const who = c.members.find((x) => x.person.id === m.author.id);
      hits.push({
        id: m.id,
        channel: { id: ch.id, label: labelOf(ch), parent: ch.parent ?? null },
        author: who ? person(who) : m.author,
        ts: m.ts,
        text: m.flagged ? [] : mark(asShown(m.text), terms),
        files: m.flagged ? [] : names.map((n) => mark(n, terms)),
        edited: m.edited,
        flagged: m.flagged,
        pending: !!m.pending,
      });
    }
  }
  hits.sort((a, b) => b.ts - a.ts || (a.id < b.id ? 1 : -1));
  const before = q.before;
  const rest = before ? hits.filter((h) => h.ts < before.ts || (h.ts === before.ts && h.id < before.id)) : hits;
  const shown = rest.slice(0, q.limit);
  const last = shown[shown.length - 1];
  return {
    ...page,
    ...gaps,
    hits: shown,
    found: hits.length,
    next: rest.length > shown.length ? { ts: last.ts, id: last.id } : null,
    searched: true,
  };
}
