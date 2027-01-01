// @vitest-environment node
// How THIRD-PARTY-NOTICES.txt is put together (scripts/notices), and that it
// names what is in the built window.

import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { fits, sourceNotices, split, write, type Found } from '../scripts/notices/text.ts';
import { everywhere, ships, type Meta } from '../scripts/notices/tree.ts';
import { readNotices } from '../src/lib/licences.ts';

const root = new URL('../../../', import.meta.url);
const read = (path: string) => readFileSync(new URL(path, root), 'utf8').replaceAll('\r\n', '\n');

const MIT = 'Permission is hereby granted, free of charge, to any person.\n\nTHE SOFTWARE IS PROVIDED "AS IS".';
const part = (name: string, files: string[], more: Partial<Found> = {}): Found => ({
  name,
  version: '1.0.0',
  kind: 'Rust crate',
  licence: 'MIT',
  used: { app: ['Linux'], command: [] },
  source: `https://crates.io/crates/${name}/1.0.0`,
  lines: [],
  texts: files.map((text) => ({ file: 'LICENSE', text })),
  ...more,
});

describe('which licences are allowed', () => {
  const allowed = new Set(['MIT', 'Apache-2.0', 'Apache-2.0 WITH LLVM-exception', 'ISC', 'Unicode-3.0']);

  it.each([
    ['MIT', true],
    ['MIT OR GPL-2.0', true],
    ['MIT/Apache-2.0', true],
    ['Apache-2.0 / MIT', true],
    ['Apache-2.0 AND ISC', true],
    ['(MIT OR Apache-2.0) AND Unicode-3.0', true],
    ['Apache-2.0 WITH LLVM-exception', true],
    ['GPL-2.0', false],
    ['MIT AND GPL-2.0', false],
    ['(MIT OR Apache-2.0) AND GPL-2.0', false],
    ['GPL-2.0 WITH Classpath-exception-2.0', false],
    ['', false],
  ])('%s', (expression, yes) => {
    expect(fits(expression, allowed)).toBe(yes);
  });
});

describe('a licence file', () => {
  it('is split into its copyright lines and the text', () => {
    const { lines, text } = split(`MIT License\r\n\r\nCopyright (c) 2017 Ana Example  \r\nCopyright 2019 Bob\r\n\r\n${MIT}\r\n`);
    expect(lines).toEqual(['Copyright (c) 2017 Ana Example', 'Copyright 2019 Bob']);
    expect(text).toBe(`MIT License\n\n${MIT}`);
  });

  it('keeps sentences that only talk about copyright', () => {
    const bsd = 'Redistributions must keep the above\ncopyright notice, this list of conditions.\nCopyright holders are not liable.';
    expect(split(bsd)).toEqual({ lines: [], text: bsd });
    const item = '(b) You must say so; and\n\n(c) You must retain all copyright notices.';
    expect(split(item)).toEqual({ lines: [], text: item });
    expect(split('(c) 2014 Ana').lines).toEqual(['(c) 2014 Ana']);
  });

  it('keeps a form that nobody filled in', () => {
    const form = 'APPENDIX\n\n   Copyright [yyyy] [name of copyright owner]';
    expect(split(form)).toEqual({ lines: [], text: form });
  });

  it('keeps the lines of later licences where they are', () => {
    const second = `Copyright (c) 2009 Go\n${MIT}\n\nCopyright (c) 2015 Chromium\n${MIT}`;
    const { lines, text } = split(`Copyright (c) 2001 First\n${'body\n'.repeat(30)}${second}`);
    expect(lines).toEqual(['Copyright (c) 2001 First']);
    expect(text).toContain('Copyright (c) 2009 Go');
    expect(text).toContain('Copyright (c) 2015 Chromium');
  });
});

describe('notices inside source files', () => {
  it('finds the copyright lines in comments, and not in code', () => {
    const src = '// Copyright 2014 Ana. See the COPYRIGHT file.\n\nconst A: &str = "// Copyright 2000 Nobody";\n';
    expect(sourceNotices(src)).toEqual({ lines: ['Copyright 2014 Ana. See the COPYRIGHT file.'], texts: [] });
  });

  it('takes the whole licence when one is written there', () => {
    const body = 'Permission is hereby granted, free of charge, to any person obtaining a copy. '.repeat(6).trim();
    const src = `/*\n * Copyright (c) 2014 Steve\n *\n * ${body}\n */\nfn main() {}\n`;
    const got = sourceNotices(src);
    expect(got.lines).toEqual([]);
    expect(got.texts).toEqual([`Copyright (c) 2014 Steve\n\n${body}`]);
  });

  it('takes a licence that stands apart from its copyright line', () => {
    const body = 'Permission to copy, modify, and distribute this work is hereby granted. '.repeat(6).trim();
    const src = `// Copyright © 2017 W3C®.\n// The licence is below.\n\n// --- LICENCE ---\n//\n// ${body}\n\nfn main() {}\n`;
    expect(sourceNotices(src)).toEqual({ lines: ['Copyright © 2017 W3C®.'], texts: [`--- LICENCE ---\n\n${body}`] });
  });
});

describe('which crates ship', () => {
  const meta = (edges: [string, string, string | null, (string | null)?][]): Meta => {
    const names = [...new Set(edges.flatMap(([a, b]) => [a, b]))];
    return {
      packages: names.map((name) => ({ id: `id of ${name}`, name, version: '1.0.0' })),
      resolve: {
        nodes: names.map((name) => ({
          id: `id of ${name}`,
          deps: edges
            .filter(([a]) => a === name)
            .map(([, b, target, kind = null]) => ({ pkg: `id of ${b}`, dep_kinds: [{ kind, target }] })),
        })),
      },
    };
  };
  const always = everywhere(
    meta([
      ['app', 'files', null],
      ['app', 'derive', null],
      ['files', 'windows', 'cfg(windows)'],
      ['derive', 'files', null],
      ['derive', 'swift', 'cfg(target_os = "macos")'],
      // (Its own tests use it everywhere.)
      ['files', 'windows', null, 'dev'],
      ['swift', 'base', null],
    ]),
  );
  const line = (depth: number, name: string, more = '') => `${depth}${name} v1.0.0${more}|MIT`;

  it('leaves out what a macro uses only on the computer that builds', () => {
    const app = line(0, 'app', ' (/src/app)');
    const linux = [app, line(1, 'derive', ' (proc-macro)'), line(2, 'files'), line(1, 'files')];
    const windows = [app, line(1, 'derive', ' (proc-macro)'), line(2, 'files'), line(3, 'windows'), line(1, 'files')];
    const mac = [app, line(1, 'derive', ' (proc-macro)'), line(2, 'files'), line(2, 'swift'), line(3, 'base'), line(1, 'files')];
    for (const tree of [linux, windows, mac]) {
      expect([...ships(tree.join('\r\n'), always)].sort()).toEqual([
        ['app 1.0.0', 'MIT'],
        ['derive 1.0.0', 'MIT'],
        ['files 1.0.0', 'MIT'],
      ]);
    }
  });

  it('keeps what the program itself uses on one system', () => {
    const tree = [line(0, 'app'), line(1, 'derive', ' (proc-macro)'), line(2, 'files'), line(1, 'files'), line(2, 'windows')];
    expect([...ships(tree.join('\n'), always).keys()].sort()).toEqual(['app 1.0.0', 'derive 1.0.0', 'files 1.0.0', 'windows 1.0.0']);
  });

  it('finds what a crate uses where cargo writes it down, also below something left out', () => {
    const more = new Set([...always, 'derive 1.0.0 > quote 1.0.0', 'base 1.0.0 > quote 1.0.0', 'quote 1.0.0 > ident 1.0.0']);
    const tree = [line(0, 'app'), line(1, 'derive', ' (proc-macro)'), line(2, 'swift'), line(3, 'base'), line(4, 'quote'), line(5, 'ident')];
    const names = [...ships([...tree, `${line(2, 'quote')} (*)`].join('\n'), more).keys()].sort();
    expect(names).toEqual(['app 1.0.0', 'derive 1.0.0', 'ident 1.0.0', 'quote 1.0.0']);
  });
});

describe('the file', () => {
  it('has each text once, and everybody\'s copyright line', () => {
    const file = write([
      part('b', [`Copyright (c) 2020 Bob\n\n${MIT}`]),
      part('a', [`Copyright (c) 2017 Ana\n\n${MIT.replace('granted, free', 'granted,\n   free')}`]),
    ]);
    const { parts, texts } = readNotices(file);
    expect(parts.map((p) => p.name)).toEqual(['a', 'b']);
    expect(parts.map((p) => p.copyright)).toEqual([['Copyright (c) 2017 Ana'], ['Copyright (c) 2020 Bob']]);
    expect(texts).toHaveLength(1);
    expect(parts.map((p) => p.texts)).toEqual([[1], [1]]);
    expect(file.match(/Permission is hereby/g)).toHaveLength(1);
  });

  it('keeps two texts apart if a single word differs', () => {
    const file = write([part('a', [MIT]), part('b', [MIT.replace('any person', 'any dog')])]);
    expect(readNotices(file).texts).toHaveLength(2);
  });

  it('keeps the first line where it stood', () => {
    const file = write([part('a', ['        Apache License\n   Version 2.0'])]);
    expect(readNotices(file).texts[0].text).toBe('        Apache License\n   Version 2.0');
  });

  it('names the authors if nobody wrote a copyright line', () => {
    const file = write([part('a', [MIT], { authors: ['Ana <ana@example.org>'] })]);
    expect(readNotices(file).parts[0]).toMatchObject({ copyright: [], authors: ['Ana <ana@example.org>'] });
  });

  it('is the same whatever order the parts are found in', () => {
    const some = ['c', 'a', 'b'].map((n) => part(n, [`Copyright 2020 ${n}\n${MIT}`, `${n}\n${MIT}`]));
    expect(write([...some].reverse())).toBe(write(some));
  });

  it('can be read back', () => {
    const file = write([
      part('a', [MIT], {
        licence: 'MIT AND ISC',
        used: { app: ['Linux', 'macOS'], command: ['Linux'] },
        note: 'Only the loader.',
      }),
    ]);
    expect(readNotices(file).parts[0]).toEqual({
      name: 'a',
      version: '1.0.0',
      kind: 'Rust crate',
      licence: 'MIT AND ISC',
      used: 'app on Linux and macOS; command on Linux',
      source: 'https://crates.io/crates/a/1.0.0',
      note: 'Only the loader.',
      copyright: [],
      authors: [],
      texts: [1],
    });
  });
});

describe('THIRD-PARTY-NOTICES.txt', () => {
  const HOW = 'The licence notices are out of date. To make them again, run: pnpm --dir apps/desktop notices';
  const notices = readNotices(read('THIRD-PARTY-NOTICES.txt'));
  const allowed = new Set(
    read('licences/allowed.txt')
      .split('\n')
      .map((l) => l.split('#')[0].trim())
      .filter(Boolean),
  );

  it('names every package in the built window', () => {
    // In a process of its own: Vitest builds with other settings.
    const env = { ...process.env };
    delete env.VITEST;
    delete env.NODE_ENV;
    const script = fileURLToPath(new URL('apps/desktop/scripts/notices/window.ts', root));
    const made = spawnSync(process.execPath, [script], { encoding: 'utf8', env });
    expect(made.status, made.stderr).toBe(0);
    const inWindow = (JSON.parse(made.stdout) as { name: string; version: string; licence: string }[])
      .map((p) => `${p.name} ${p.version}, ${p.licence}`)
      .sort();
    expect(inWindow.length).toBeGreaterThan(1);
    const named = notices.parts.filter((p) => p.kind === 'npm package').map((p) => `${p.name} ${p.version}, ${p.licence}`);
    const wrong = [...inWindow.filter((p) => !named.includes(p)), ...named.filter((p) => !inWindow.includes(p))];
    expect(wrong, `${HOW}\nOnly in the window or only in the notices: ${wrong.join('; ')}`).toEqual([]);
    for (const p of notices.parts.filter((q) => q.kind === 'npm package')) {
      expect(fits(p.licence, allowed), `${p.name}: ${p.licence} isn't in licences/allowed.txt. See docs/licences.md.`).toBe(true);
    }
  }, 60_000);

  it('has what was added by hand, as it is in licences/parts.json', () => {
    const { others } = JSON.parse(read('licences/parts.json')) as {
      others: { name: string; version: string; licence: string; texts: string[] }[];
    };
    const flat = (s: string) => s.replace(/\s+/g, ' ').trim();
    for (const o of others) {
      const p = notices.parts.find((q) => q.name === o.name && q.version === o.version);
      expect(p?.licence, `${o.name}: ${HOW}`).toBe(o.licence);
      const mine = p!.texts.map((n) => flat(notices.texts[n - 1].text));
      for (const file of o.texts) {
        const { lines, text } = split(read(`licences/texts/${file}`));
        expect(mine.includes(flat(text)), `${file}: ${HOW}`).toBe(true);
        for (const l of lines) expect(p!.copyright, `${file}: ${HOW}`).toContain(l);
      }
    }
  });

  it('goes into every package, with the licence and the additional terms', () => {
    const conf = (file: string) => JSON.parse(read(`apps/desktop/src-tauri/${file}`)).bundle ?? {};
    const { resources, linux } = conf('tauri.conf.json');
    for (const file of ['LICENSE', 'LICENSE-ADDITIONAL-TERMS.md', 'THIRD-PARTY-NOTICES.txt']) {
      expect(read(file).length).toBeGreaterThan(1000);
      expect(resources?.[`../../../${file}`]).toBe(file);
    }
    // What one system changes mustn't take them out again.
    expect(conf('tauri.windows.conf.json')).not.toHaveProperty('resources');
    // Debian looks for this one.
    const debian = linux.deb.files['/usr/share/doc/pooch/copyright'];
    expect(read(`apps/desktop/src-tauri/${debian}`)).toContain('/usr/lib/Pooch/THIRD-PARTY-NOTICES.txt');
  });

  it('was looked at again when the tool that makes the installers changed', () => {
    // That tool puts things of its own beside Pooch, and nothing lists them.
    const { others } = JSON.parse(read('licences/parts.json')) as { others: { name: string; with?: string }[] };
    const { devDependencies } = JSON.parse(read('apps/desktop/package.json')) as { devDependencies: Record<string, string> };
    const now = new Set([
      ...Object.entries(devDependencies).map(([name, version]) => `${name} ${version}`),
      ...notices.parts.map((p) => `${p.name} ${p.version}`),
    ]);
    const some = others.filter((o) => o.with);
    expect(some.length).toBeGreaterThan(3);
    for (const o of some) {
      expect(now.has(o.with!), `${o.name} came with ${o.with}, which has changed. See "The installers" in docs/licences.md.`).toBe(true);
    }
  });

  it('gives every part a text, and uses every text', () => {
    expect(notices.parts.length).toBeGreaterThan(500);
    const used = new Set(notices.parts.flatMap((p) => p.texts));
    expect(notices.parts.filter((p) => !p.texts.length).map((p) => p.name)).toEqual([]);
    expect([...used].sort((a, b) => a - b)).toEqual(notices.texts.map((_, i) => i + 1));
  });
});
