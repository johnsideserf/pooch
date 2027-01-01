// Reads THIRD-PARTY-NOTICES.txt for the "Licences" page. The file is
// made by scripts/notices: see docs/licences.md.

export type Part = {
  name: string;
  version: string;
  kind: string;
  licence: string;
  /** "app on Linux and macOS; command on Linux" */
  used: string;
  source: string;
  note: string | null;
  copyright: string[];
  /** From its package, if nobody wrote a copyright line. */
  authors: string[];
  /** Numbers of texts, from 1. */
  texts: number[];
};

export type Notices = { parts: Part[]; texts: { title: string; text: string }[] };

export function readNotices(file: string): Notices {
  const [, rest = ''] = file.replaceAll('\r\n', '\n').split('\nPARTS\n=====\n');
  const at = rest.indexOf('\nTEXTS\n=====\n');
  const parts = rest
    .slice(0, at)
    .split(/\n(?=\S)/)
    .filter((b) => b.trim())
    .map(readPart);
  const texts = rest
    .slice(at)
    .split(/\n(?==== Text \d+: .* ===\n)/)
    .slice(1)
    .map((b) => {
      const end = b.indexOf('\n');
      return { title: b.slice(0, end).replace(/^=== Text \d+: | ===$/g, ''), text: b.slice(end).replace(/^\n+|\s+$/g, '') };
    });
  return { parts, texts };
}

function readPart(block: string): Part {
  const [head, ...lines] = block.trim().split('\n');
  const space = head.lastIndexOf(' ');
  const one: Record<string, string> = {};
  const many: Record<string, string[]> = {};
  let label = '';
  for (const l of lines) {
    if (l.startsWith('    ')) (many[label] ??= []).push(l.slice(4));
    else {
      const colon = l.indexOf(':');
      label = l.slice(2, colon);
      one[label] = l.slice(colon + 1).trim();
    }
  }
  return {
    name: head.slice(0, space),
    version: head.slice(space + 1),
    kind: one.Kind ?? '',
    licence: one.Licence ?? '',
    used: one['Used by'] ?? '',
    source: one.Source ?? '',
    note: one.Note ?? null,
    copyright: many.Copyright ?? [],
    authors: many.Authors ?? [],
    texts: (one.Texts ?? '').split(', ').filter(Boolean).map(Number),
  };
}
