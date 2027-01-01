// Puts THIRD-PARTY-NOTICES.txt together: what a licence file says, what is
// the same, and how it is written down. Nothing here reads a file or the
// network (that is in make.ts). See docs/licences.md.

export type Product = 'app' | 'command';

/** One part of Pooch that somebody else made, as it was found. */
export type Found = {
  name: string;
  version: string;
  kind: 'Rust crate' | 'npm package' | 'other';
  /** An SPDX expression, as the part itself gives it. */
  licence: string;
  /** The systems it is used on. */
  used: Record<Product, string[]>;
  /** Where its source code is. */
  source: string;
  /** Copyright lines from inside its source files. */
  lines: string[];
  /** The licence files and notices it comes with. */
  texts: { file: string; text: string }[];
  authors?: string[];
  note?: string;
};

/** Whether a licence expression can be met with the allowed licences alone. */
export function fits(expression: string, allowed: Set<string>): boolean {
  // Older packages write "MIT/Apache-2.0" for "MIT OR Apache-2.0".
  const words = expression.replaceAll('/', ' OR ').match(/[()]|[^\s()]+/g) ?? [];
  let at = 0;
  const either = (): boolean => {
    let yes = both();
    while (words[at] === 'OR') {
      at++;
      const next = both();
      yes ||= next;
    }
    return yes;
  };
  const both = (): boolean => {
    let yes = one();
    while (words[at] === 'AND') {
      at++;
      const next = one();
      yes &&= next;
    }
    return yes;
  };
  const one = (): boolean => {
    if (words[at] === '(') {
      at++;
      const yes = either();
      at++;
      return yes;
    }
    let name = words[at++] ?? '';
    if (words[at] === 'WITH') {
      name += ` WITH ${words[at + 1]}`;
      at += 2;
    }
    return allowed.has(name);
  };
  const yes = either();
  return yes && at === words.length;
}

/** A line that says who has the copyright. Not one that only talks about it
 * ("copyright notice, this list of …"), nor a form nobody filled in. */
function isCopyright(line: string): boolean {
  const t = line.trim();
  if (t.length > 300 || /[[{<](yyyy|year)[\]}>]/i.test(t)) return false;
  if (!/^\W*((some )?(portions|parts) )?(copyright|\(c\) ?\d{4}|©)/i.test(t)) return false;
  return /\d{4}|\(c\)|©/i.test(t) || /Copyright (?!Notice|Holder|Owner|License|Law)[A-Z]/.test(t);
}

function tidy(text: string): string {
  return text
    .replace(/^\uFEFF/, '')
    .replace(/\r\n?/g, '\n')
    .replace(/[ \t\f]+$/gm, '')
    .replace(/\n{3,}/g, '\n\n')
    .replace(/^\n+|\n+$/g, '');
}

/** A licence file without its copyright lines, and those lines. Lines that
 * belong to a second licence further down stay where they are. */
export function split(file: string): { lines: string[]; text: string } {
  const all = tidy(file).split('\n');
  const found = all.flatMap((l, i) => (isCopyright(l) ? [i] : []));
  const top = all.flatMap((l, i) => (l.trim() ? [i] : []))[15] ?? all.length;
  const head = found.filter((i) => i < top);
  // The Apache licence has its line at the very end.
  const out = new Set(found.length - head.length > 1 || (head.length && found.length > head.length) ? head : found);
  return {
    lines: [...new Set([...out].map((i) => all[i].trim()))],
    text: tidy(all.filter((_, i) => !out.has(i)).join('\n')),
  };
}

const GRANT = /permission is hereby granted|permission to (use|copy)|redistribution and use/i;
const LICENCE_WORDS = /you may (use|not use)|as[- ]is|this notice|without any warranty/i;

/** What the comments of a source file say about copyright: single lines, or
 * the whole comment if a licence is written out in it. */
export function sourceNotices(source: string): { lines: string[]; texts: string[] } {
  const lines = new Set<string>();
  const texts = new Set<string>();
  if (!/copyright|\(c\)|©/i.test(source)) return { lines: [], texts: [] };
  let block: string[] = [];
  let open = false;
  const close = () => {
    const mine = block.filter(isCopyright).map((l) => l.trim());
    const text = tidy(block.join('\n'));
    if (text.length > 400 && (GRANT.test(text) || (mine.length && LICENCE_WORDS.test(text)))) texts.add(text);
    else mine.forEach((l) => lines.add(l));
    block = [];
  };
  for (const raw of source.replace(/\r\n?/g, '\n').split('\n')) {
    const t = raw.trim();
    const starts = t.startsWith('/*');
    if (!open && !starts && !/^(\/\/|#(?!\[|!\[|include|define|if|endif|else|pragma)|;)/.test(t)) {
      if (block.length) close();
      continue;
    }
    if (starts) open = true;
    const ends = open && t.includes('*/');
    block.push(t.replace(/\*\/.*$/, '').replace(/^(\/\*+!?|\/\/+!?|[#;]+|\*+)(?= |\t|$|\w)/, '').replace(/^ ?(\/\/|\*(?= )) ?/, '').replace(/^ /, ''));
    if (ends) {
      open = false;
      close();
    }
  }
  close();
  return { lines: [...lines], texts: [...texts] };
}

/** By code point, so that it is the same on every computer. */
const order = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

function list(words: string[]): string {
  return words.length < 2 ? words.join('') : `${words.slice(0, -1).join(', ')} and ${words.at(-1)}`;
}

export const INTRO = `THIRD-PARTY NOTICES

Pooch contains work by many other people, and this file says thank you and
passes on their notices. It lists every part, who has the copyright, which
licence it comes under and where its source code is, and then each licence in
full. The numbers at "Texts" say which ones belong to a part.

You can get the source code of every part free of charge at the address
next to it. That includes the parts under the Mozilla Public License.
Pooch uses all of them unchanged.

Pooch itself is under the GNU Affero General Public License, version 3
only, with additional terms: see LICENSE and LICENSE-ADDITIONAL-TERMS.md.

This file is made by a program. Please don't change it by hand: see
docs/licences.md in Pooch's source code.
`;

/** The whole file. */
export function write(found: Found[]): string {
  const parts = [...found].sort((a, b) => order(a.name, b.name) || order(a.version, b.version) || order(a.kind, b.kind));
  const numbers = new Map<string, number>();
  const texts: { text: string; from: string; users: number }[] = [];
  const out = [INTRO, '', 'PARTS', '=====', ''];
  for (const p of parts) {
    const copyright = new Set<string>();
    const mine = new Set<number>();
    for (const { file, text: whole } of [...p.texts].sort((a, b) => order(a.file, b.file))) {
      const { lines, text } = split(whole);
      lines.forEach((l) => copyright.add(l));
      if (!text) continue;
      // Only the layout may differ.
      const same = text.replace(/\s+/g, ' ');
      let n = numbers.get(same);
      if (!n) {
        texts.push({ text, from: `${file} from ${p.name}`, users: 0 });
        n = texts.length;
        numbers.set(same, n);
      }
      if (!mine.has(n)) texts[n - 1].users++;
      mine.add(n);
    }
    [...p.lines].sort(order).forEach((l) => copyright.add(l));
    const used = (['app', 'command'] as const)
      .filter((w) => p.used[w].length)
      .map((w) => `${w} on ${list(p.used[w])}`)
      .join('; ');
    out.push(`${p.name} ${p.version}`, `  Kind: ${p.kind}`, `  Licence: ${p.licence}`, `  Used by: ${used}`, `  Source: ${p.source}`);
    if (p.note) out.push(`  Note: ${p.note}`);
    if (copyright.size) out.push('  Copyright:', ...[...copyright].map((l) => `    ${l}`));
    else if (p.authors?.length) out.push('  Authors:', ...p.authors.map((l) => `    ${l}`));
    out.push(`  Texts: ${[...mine].sort((a, b) => a - b).join(', ')}`, '');
  }
  out.push('', 'TEXTS', '=====', '');
  texts.forEach((t, i) => {
    const more = t.users > 1 ? `, also for ${t.users - 1} more` : '';
    out.push(`=== Text ${i + 1}: ${t.from}${more} ===`, '', t.text, '', '');
  });
  return `${out.join('\n').trimEnd()}\n`;
}
