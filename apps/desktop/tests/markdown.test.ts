import { describe, expect, it } from 'vitest';
import { emojiOnly, parse, parseInline, plainText, safeHref, type Block, type Inline } from '../src/lib/markdown';

/** All text a tree would put on screen, flattened. */
function text(nodes: Inline[]): string {
  return nodes
    .map((n) => {
      switch (n.t) {
        case 'text':
        case 'code':
        case 'link':
          return n.v;
        case 'mention':
          return `@${n.v}`;
        case 'br':
          return '\n';
        default:
          return text(n.c);
      }
    })
    .join('');
}

function links(blocks: Block[]): string[] {
  const out: string[] = [];
  const walk = (ns: Inline[]) => {
    for (const n of ns) {
      if (n.t === 'link') out.push(n.href);
      if ('c' in n) walk(n.c);
    }
  };
  for (const b of blocks) if (b.t !== 'pre') walk(b.c);
  return out;
}

describe('inline formatting', () => {
  it('parses bold, italic, strike, spoiler and code', () => {
    expect(parseInline('**b** *i* _u_ ~~s~~ ||x|| `c`')).toEqual([
      { t: 'strong', c: [{ t: 'text', v: 'b' }] },
      { t: 'text', v: ' ' },
      { t: 'em', c: [{ t: 'text', v: 'i' }] },
      { t: 'text', v: ' ' },
      { t: 'em', c: [{ t: 'text', v: 'u' }] },
      { t: 'text', v: ' ' },
      { t: 'strike', c: [{ t: 'text', v: 's' }] },
      { t: 'text', v: ' ' },
      { t: 'spoiler', c: [{ t: 'text', v: 'x' }] },
      { t: 'text', v: ' ' },
      { t: 'code', v: 'c' },
    ]);
  });

  it('nests styles', () => {
    expect(parseInline('**bold *and italic* too**')).toEqual([
      {
        t: 'strong',
        c: [{ t: 'text', v: 'bold ' }, { t: 'em', c: [{ t: 'text', v: 'and italic' }] }, { t: 'text', v: ' too' }],
      },
    ]);
  });

  it('leaves unmatched markers, snake_case and lone stars as text', () => {
    expect(text(parseInline('2 * 3 * 4'))).toBe('2 * 3 * 4');
    expect(parseInline('my_var_name')).toEqual([{ t: 'text', v: 'my_var_name' }]);
    expect(parseInline('**not closed')).toEqual([{ t: 'text', v: '**not closed' }]);
  });

  it('keeps escaped markers as text', () => {
    expect(parseInline('\\*not italic\\*')).toEqual([{ t: 'text', v: '*not italic*' }]);
  });

  it('does not format inside code', () => {
    expect(parseInline('`**x**`')).toEqual([{ t: 'code', v: '**x**' }]);
  });

  it('turns line breaks into breaks', () => {
    expect(parseInline('a\nb')).toEqual([{ t: 'text', v: 'a' }, { t: 'br' }, { t: 'text', v: 'b' }]);
  });

  it('finds mentions by handle', () => {
    expect(parseInline('hi @member-3fa2c1!')).toEqual([
      { t: 'text', v: 'hi ' },
      { t: 'mention', v: 'member-3fa2c1' },
      { t: 'text', v: '!' },
    ]);
    // Not inside an email address or a longer word.
    expect(parseInline('a@member-3fa2c1')).toEqual([{ t: 'text', v: 'a@member-3fa2c1' }]);
    expect(parseInline('@member-3fa2c1x')).toEqual([{ t: 'text', v: '@member-3fa2c1x' }]);
  });

  it('stops nesting at a depth limit', () => {
    const deep = '*'.repeat(40) + 'x' + '*'.repeat(40);
    // Doesn't throw or recurse without end; all text survives.
    const out = parseInline(deep);
    expect(text(out).replace(/\*/g, '')).toBe('x');
  });
});

describe('links', () => {
  it('links bare http and https URLs, trimming sentence punctuation', () => {
    const b = parse('see https://example.org/a_(b). and http://x.test/path?q=1, ok');
    expect(links(b)).toEqual(['https://example.org/a_(b)', 'http://x.test/path?q=1']);
  });

  it('never links other schemes', () => {
    for (const s of [
      'javascript:alert(1)',
      'JaVaScRiPt:alert(1)',
      'data:text/html,<script>alert(1)</script>',
      'vbscript:msgbox(1)',
      'file:///etc/passwd',
      'tauri://localhost/',
      'ipc://localhost/post',
    ]) {
      expect(links(parse(s))).toEqual([]);
      expect(safeHref(s)).toBeNull();
    }
  });

  it('has no masked links', () => {
    const b = parse('[click me](javascript:alert(1)) [ok](https://example.org)');
    // The text stays as typed; only the bare https URL is a link, shown as itself.
    expect(links(b)).toEqual(['https://example.org/']);
    const p = b[0];
    expect(p.t === 'p' && text(p.c)).toBe('[click me](javascript:alert(1)) [ok](https://example.org)');
  });

  it('does not link a URL glued to a word', () => {
    expect(links(parse('xhttps://example.org'))).toEqual([]);
  });

  it('safeHref normalises what it allows', () => {
    expect(safeHref('https://EXAMPLE.org')).toBe('https://example.org/');
    expect(safeHref('https://')).toBeNull();
  });
});

describe('blocks', () => {
  it('parses quotes, code blocks and paragraphs', () => {
    expect(parse('hello\n> quoted\n> more\nafter\n```js\nlet x = 1;\n```')).toEqual([
      { t: 'p', c: [{ t: 'text', v: 'hello' }] },
      { t: 'quote', c: [{ t: 'text', v: 'quoted' }, { t: 'br' }, { t: 'text', v: 'more' }] },
      { t: 'p', c: [{ t: 'text', v: 'after' }] },
      { t: 'pre', v: 'let x = 1;' },
    ]);
  });

  it('keeps code block content verbatim', () => {
    expect(parse('```\n<b>**not bold**</b>\n```')).toEqual([{ t: 'pre', v: '<b>**not bold**</b>' }]);
  });

  it('flattens a message to one plain line for reply previews', () => {
    expect(plainText('**bold** and _it_\n> quote ||secret|| `x`')).toBe('bold and it quote ▒▒▒ x');
    expect(plainText('<b>not html</b>')).toBe('<b>not html</b>');
  });

  it('recognises emoji-only messages', () => {
    expect(emojiOnly('🎉')).toBe(true);
    expect(emojiOnly('👍🏽 ❤️')).toBe(true);
    expect(emojiOnly('🎉 yay')).toBe(false);
    expect(emojiOnly('')).toBe(false);
  });
});

describe('XSS attempts stay text', () => {
  const attacks = [
    '<script>alert(1)</script>',
    '<img src=x onerror=alert(1)>',
    '<a href="javascript:alert(1)">x</a>',
    '<svg/onload=alert(1)>',
    '<iframe src="https://evil.example"></iframe>',
    '"><script>alert(document.cookie)</script>',
    '<style>body{display:none}</style>',
    '<math><mtext><table><mglyph><style><img src=x onerror=alert(1)>',
    '&lt;script&gt;alert(1)&lt;/script&gt;',
    '**<img src=x onerror=alert(1)>**',
    '`<script>`',
    '> <b onmouseover=alert(1)>hi</b>',
    '||<script>||',
    'https://example.org/"><script>alert(1)</script>',
    'https://example.org/<img/src/onerror=alert(1)>',
  ];

  it.each(attacks)('%s', (attack) => {
    const blocks = parse(attack);
    // The parser has no HTML node type at all: it only makes the kinds below.
    const kinds = new Set<string>();
    const walk = (ns: Inline[]) => {
      for (const n of ns) {
        kinds.add(n.t);
        if ('c' in n) walk(n.c);
      }
    };
    for (const b of blocks) {
      kinds.add(b.t);
      if (b.t !== 'pre') walk(b.c);
    }
    for (const k of kinds) {
      expect(['p', 'quote', 'pre', 'text', 'strong', 'em', 'strike', 'spoiler', 'code', 'link', 'br', 'mention']).toContain(k);
    }
    // Every link is a plain http(s) URL with no markup in it.
    for (const href of links(blocks)) {
      expect(href).toMatch(/^https?:\/\//);
      expect(href).not.toMatch(/[<>"]/);
    }
  });
});
