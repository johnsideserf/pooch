// Pooch's message formatting: a small subset of Markdown plus spoilers,
// parsed into a tree that Markdown.svelte renders with text nodes only.
//
// Safe by construction: this never produces HTML. Everything a sender
// writes ends up as text in the page; the only "active" things are
// links (bare http/https URLs only, shown as buttons that copy the URL,
// never navigating the window) and mention pills.
//
// Supported: **bold**, *italic* / _italic_, ~~strike~~, ||spoiler||,
// `code`, ```code blocks```, "> " quotes, bare URLs, @member-3fa2c1
// mentions, and line breaks. Not supported on purpose: raw HTML,
// images, headings, and [masked](links) (they hide where a link goes).

export type Inline =
  | { t: 'text'; v: string }
  | { t: 'strong' | 'em' | 'strike' | 'spoiler'; c: Inline[] }
  | { t: 'code'; v: string }
  | { t: 'link'; href: string; v: string }
  | { t: 'mention'; v: string }
  | { t: 'br' };

export type Block = { t: 'p'; c: Inline[] } | { t: 'quote'; c: Inline[] } | { t: 'pre'; v: string };

/** Deepest nesting of styles; deeper markers stay as text. */
const MAX_DEPTH = 6;

/** A mention token: "@member-3fa2c1", "@owner-a763dc", "@agent-645e26". */
export const MENTION = /@((?:member|owner|agent)-[0-9a-f]{6})(?![0-9a-z])/y;

const URL_START = /https?:\/\//y;
const URL_BODY = /https?:\/\/[^\s<>"'`\\]+/y;

/** A URL that may become a link: http or https, nothing else. */
export function safeHref(raw: string): string | null {
  try {
    const u = new URL(raw);
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return null;
    if (!u.hostname) return null;
    return u.href;
  } catch {
    return null;
  }
}

/** Trims trailing punctuation a sentence put after a URL. */
function trimUrl(u: string): string {
  let out = u;
  for (;;) {
    const last = out[out.length - 1];
    if (last === undefined) return out;
    if ('.,;:!?*_~|'.includes(last)) {
      out = out.slice(0, -1);
      continue;
    }
    if (last === ')') {
      const opens = (out.match(/\(/g) ?? []).length;
      const closes = (out.match(/\)/g) ?? []).length;
      if (closes > opens) {
        out = out.slice(0, -1);
        continue;
      }
    }
    return out;
  }
}

function isWordChar(c: string | undefined): boolean {
  return !!c && /[\p{L}\p{N}_]/u.test(c);
}

const PAIRS: Array<[string, 'strong' | 'strike' | 'spoiler' | 'em']> = [
  ['**', 'strong'],
  ['~~', 'strike'],
  ['||', 'spoiler'],
  ['*', 'em'],
  ['_', 'em'],
];

/** Parses one line-group of text into inline nodes. */
export function parseInline(s: string, depth = 0): Inline[] {
  const out: Inline[] = [];
  let buf = '';
  const flush = () => {
    if (buf) {
      out.push({ t: 'text', v: buf });
      buf = '';
    }
  };
  let i = 0;
  outer: while (i < s.length) {
    const c = s[i];
    // A backslash keeps the next marker as text.
    if (c === '\\' && i + 1 < s.length && '*_~|`\\>@'.includes(s[i + 1])) {
      buf += s[i + 1];
      i += 2;
      continue;
    }
    if (c === '\n') {
      flush();
      out.push({ t: 'br' });
      i++;
      continue;
    }
    if (c === '`') {
      const end = s.indexOf('`', i + 1);
      if (end > i + 1) {
        flush();
        out.push({ t: 'code', v: s.slice(i + 1, end) });
        i = end + 1;
        continue;
      }
    }
    if (c === 'h' && !isWordChar(s[i - 1])) {
      URL_START.lastIndex = i;
      if (URL_START.test(s)) {
        URL_BODY.lastIndex = i;
        const m = URL_BODY.exec(s);
        if (m) {
          const raw = trimUrl(m[0]);
          const href = safeHref(raw);
          if (href) {
            flush();
            out.push({ t: 'link', href, v: raw });
            i += raw.length;
            continue;
          }
        }
      }
    }
    if (c === '@' && !isWordChar(s[i - 1])) {
      MENTION.lastIndex = i;
      const m = MENTION.exec(s);
      if (m) {
        flush();
        out.push({ t: 'mention', v: m[1] });
        i += m[0].length;
        continue;
      }
    }
    if (depth < MAX_DEPTH) {
      for (const [mark, t] of PAIRS) {
        if (!s.startsWith(mark, i)) continue;
        const open = i + mark.length;
        // Content must start right after the marker (not a space).
        if (open >= s.length || /\s/.test(s[open])) continue;
        // "_" only at word boundaries, so snake_case stays text.
        if (mark === '_' && isWordChar(s[i - 1])) continue;
        let close = s.indexOf(mark, open);
        // For "*", skip a "**" that belongs to bold.
        while (mark === '*' && close !== -1 && s[close + 1] === '*') {
          close = s.indexOf(mark, close + 2);
        }
        if (close === -1 || close === open || /\s/.test(s[close - 1])) continue;
        if (mark === '_' && isWordChar(s[close + 1])) continue;
        flush();
        out.push({ t, c: parseInline(s.slice(open, close), depth + 1) });
        i = close + mark.length;
        continue outer;
      }
    }
    buf += c;
    i++;
  }
  flush();
  return out;
}

/** Parses a whole message. */
export function parse(text: string): Block[] {
  const blocks: Block[] = [];
  const fence = /```(?:[A-Za-z0-9_+-]*\n)?([\s\S]*?)```/g;
  let last = 0;
  for (let m = fence.exec(text); m; m = fence.exec(text)) {
    pushText(blocks, text.slice(last, m.index));
    blocks.push({ t: 'pre', v: m[1].replace(/\n$/, '') });
    last = m.index + m[0].length;
  }
  pushText(blocks, text.slice(last));
  return blocks;
}

function pushText(blocks: Block[], s: string) {
  const trimmed = s.replace(/^\n/, '').replace(/\n$/, '');
  if (!trimmed) return;
  const lines = trimmed.split('\n');
  let para: string[] = [];
  let quote: string[] = [];
  const endPara = () => {
    if (para.length) blocks.push({ t: 'p', c: parseInline(para.join('\n')) });
    para = [];
  };
  const endQuote = () => {
    if (quote.length) blocks.push({ t: 'quote', c: parseInline(quote.join('\n')) });
    quote = [];
  };
  for (const line of lines) {
    const q = /^> ?(.*)$/.exec(line);
    if (q) {
      endPara();
      quote.push(q[1]);
    } else {
      endQuote();
      para.push(line);
    }
  }
  endPara();
  endQuote();
}

/** A message as one line of plain text (for reply previews). `link` stands
 * in for every link, and `name` says what a mention is shown as. */
export function plainText(text: string, opts: { link?: string; name?: (token: string) => string | null } = {}): string {
  const flat = (ns: Inline[]): string =>
    ns
      .map((n) => {
        switch (n.t) {
          case 'text':
          case 'code':
            return n.v;
          case 'link':
            return opts.link ?? n.v;
          case 'mention':
            return `@${opts.name?.(n.v) ?? n.v}`;
          case 'br':
            return ' ';
          case 'spoiler':
            return '▒▒▒';
          default:
            return flat(n.c);
        }
      })
      .join('');
  return parse(text)
    .map((b) => (b.t === 'pre' ? b.v : flat(b.c)))
    .join(' ')
    .replace(/\s+/g, ' ')
    .trim();
}

/** Only emoji (up to 3, nothing else): shown large. */
export function emojiOnly(text: string): boolean {
  const t = text.trim();
  if (!t || t.length > 32) return false;
  const stripped = t.replace(/\s+/g, '');
  const emoji = /^(?:\p{Extended_Pictographic}(?:\uFE0F|\u200D\p{Extended_Pictographic}|[\u{1F3FB}-\u{1F3FF}])*){1,3}$/u;
  return emoji.test(stripped);
}
