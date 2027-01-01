// Makes THIRD-PARTY-NOTICES.txt again: `pnpm --dir apps/desktop notices`.
//
// It asks cargo and the bundler what ends up in the app and in the `pooch`
// command, and takes the notices from the packages themselves. What they
// leave out, and what neither of them knows about, is in licences/. See
// docs/licences.md.

import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { fits, sourceNotices, write, type Found, type Product } from './text.ts';
import { inWindow } from './window.ts';

const root = fileURLToPath(new URL('../../../../', import.meta.url));
const read = (path: string) => readFileSync(path, 'utf8');

/** What ships: the crates to build, and the systems to build them for. The
 * same lists are in crates/pooch-cli/tests/notices.rs. */
const PRODUCTS: [Product, string][] = [
  ['app', 'pooch-desktop'],
  ['command', 'pooch-cli'],
];
const SYSTEMS: [string, string][] = [
  ['Linux', 'x86_64-unknown-linux-gnu'],
  ['Linux', 'aarch64-unknown-linux-gnu'],
  ['Windows', 'x86_64-pc-windows-msvc'],
  ['macOS', 'aarch64-apple-darwin'],
  ['macOS', 'x86_64-apple-darwin'],
];

type Other = Omit<Found, 'texts' | 'lines'> & {
  texts: string[];
  /** Why it is fine although its licence isn't on the list. */
  outside?: string;
  /** The package it came with, and the version somebody looked at. */
  with?: string;
};
type Lists = {
  /** Packages that come without their licence, and the texts to use. */
  missing: { packages: string[]; texts: string[]; from: string }[];
  /** Folders inside packages that aren't built into Pooch. */
  unused: Record<string, string>;
  /** Packages that bring C code or finished libraries, looked at by hand. */
  foreign: Record<string, string>;
  /** Notes to print beside packages. */
  notes: Record<string, string>;
  /** Parts that neither cargo nor the bundler knows about. */
  others: Other[];
};

const problems: string[] = [];
const lists = JSON.parse(read(`${root}licences/parts.json`)) as Lists;
const allowed = new Set(
  read(`${root}licences/allowed.txt`)
    .split(/\r?\n/)
    .map((l) => l.split('#')[0].trim())
    .filter(Boolean),
);

function cargo(...args: string[]): string {
  const r = spawnSync('cargo', ['--color', 'never', ...args], { cwd: root, encoding: 'utf8', maxBuffer: 1 << 29 });
  if (r.status !== 0) throw new Error(`cargo ${args.join(' ')} failed:\n${r.stderr}`);
  return r.stdout;
}

/** Every file in a package, as paths from its folder. */
function files(dir: string, under = ''): string[] {
  return readdirSync(`${dir}/${under}`, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? files(dir, `${under}${e.name}/`) : [`${under}${e.name}`],
  );
}

const NOT_BUILT = /(^|\/)(\.[^/]+|tests?|benches|benchmarks|examples?|samples|fuzz|scripts|node_modules|docs?|ci)\//i;
const NOTICE = /^(.*\/)?(un)?(licen[cs]e|copying|copyright|notices?|authors|third[-_]party)[^/]*$|^(.*\/)?[^/]*[-_.]licen[cs]e(\.(txt|md))?$/i;
const SOURCE = /\.(rs|c|cc|cpp|h|hpp|m|mm|s|asm|pl|js)$/i;
const FOREIGN = /\.(c|cc|cpp|m|mm|s|asm|lib|a|o|obj|dll|so|dylib|wasm|[ot]tf|woff2?)$/i;

/** The notices a package comes with. */
function inPackage(name: string, version: string, dir: string): Pick<Found, 'texts' | 'lines'> {
  const skip = lists.unused[name];
  const all = files(dir).filter((f) => !NOT_BUILT.test(f) && !(skip && f.startsWith(skip)));
  const texts = all
    .filter((f) => NOTICE.test(f) && !SOURCE.test(f) && !/\.(py|go|ya?ml|json|toml|html)$/i.test(f))
    .map((file) => ({ file, text: read(`${dir}/${file}`) }));
  if (!texts.some((t) => !/authors/i.test(t.file))) {
    const known = lists.missing.find((m) => m.packages.includes(name));
    if (known) texts.push(...known.texts.map((file) => ({ file, text: read(`${root}licences/texts/${file}`) })));
    else
      problems.push(
        `${name} ${version} comes without the text of its licence. Look for it where ${name} is developed, save it in licences/texts and name it in licences/parts.json, under "missing".`,
      );
  }
  if (all.some((f) => FOREIGN.test(f)) && !lists.foreign[name]) {
    problems.push(
      `${name} ${version} brings code in another language, or a finished library (${all.find((f) => FOREIGN.test(f))}). Look whose it is and under which licence, and write that in licences/parts.json, under "foreign".`,
    );
  }
  const lines = new Set<string>();
  for (const file of all.filter((f) => SOURCE.test(f) && !/(^|\/)tests?\.rs$/.test(f))) {
    const got = sourceNotices(read(`${dir}/${file}`));
    got.lines.forEach((l) => lines.add(l));
    got.texts.forEach((text, i) => texts.push({ file: `${file}${i ? ` (${i + 1})` : ''}`, text }));
  }
  return { texts, lines: [...lines] };
}

function crates(): Found[] {
  type Meta = { name: string; version: string; authors: string[]; manifest_path: string; source: string | null };
  const meta = new Map(
    (JSON.parse(cargo('metadata', '--locked', '--format-version', '1')) as { packages: Meta[] }).packages.map((p) => [
      `${p.name} ${p.version}`,
      p,
    ]),
  );
  const found = new Map<string, Found>();
  for (const [product, pkg] of PRODUCTS) {
    for (const [system, target] of SYSTEMS) {
      const tree = cargo('tree', '--locked', '-p', pkg, '-e', 'normal', '--target', target, '--prefix', 'none', '--format', '{p}|{l}');
      for (const line of new Set(tree.split(/\r?\n/).filter(Boolean))) {
        const [what, licence] = line.replace(/ \(\*\)$/, '').split('|');
        const [name, v] = what.split(' ');
        const version = v.slice(1);
        const id = `${name} ${version}`;
        const m = meta.get(id);
        if (!m) throw new Error(`cargo metadata doesn't know ${id}.`);
        if (!m.source && name.startsWith('pooch-')) continue;
        let f = found.get(id);
        if (!f) {
          f = {
            name,
            version,
            kind: 'Rust crate',
            licence,
            used: { app: [], command: [] },
            source: `https://crates.io/crates/${name}/${version}`,
            authors: m.authors,
            ...inPackage(name, version, m.manifest_path.replace(/[\\/]Cargo\.toml$/, '')),
          };
          if (!m.source?.startsWith('registry+https://github.com/rust-lang/crates.io-index')) {
            problems.push(`${id} doesn't come from crates.io, so scripts/notices/make.ts can't say where its source is.`);
          }
          found.set(id, f);
        }
        if (!f.used[product].includes(system)) f.used[product].push(system);
      }
    }
  }
  return [...found.values()];
}

async function packages(): Promise<Found[]> {
  const all = ['Linux', 'Windows', 'macOS'];
  return (await inWindow()).map(({ name, version, licence, dir }) => {
    const got = inPackage(name, version, dir);
    if (name === 'vite') {
      // The rest of the file is about what Vite itself is built from.
      for (const t of got.texts) t.text = t.text.split('# Licenses of bundled dependencies')[0];
      got.texts = got.texts.filter((t) => t.file === 'LICENSE.md');
      got.lines = [];
    }
    return {
      name,
      version,
      kind: 'npm package' as const,
      licence,
      used: { app: all, command: [] },
      source: `https://www.npmjs.com/package/${name}/v/${version}`,
      ...got,
    };
  });
}

function others(): Found[] {
  return lists.others.map(({ outside, with: _with, ...o }) => {
    if (!outside && !fits(o.licence, allowed)) problems.push(`${o.name} is under "${o.licence}", which isn't in licences/allowed.txt.`);
    return {
      ...o,
      kind: 'other' as const,
      used: { app: o.used.app ?? [], command: o.used.command ?? [] },
      lines: [],
      texts: o.texts.map((file) => ({ file, text: read(`${root}licences/texts/${file}`) })),
    };
  });
}

const found = [...crates(), ...(await packages())];
for (const f of found) {
  if (!fits(f.licence, allowed)) {
    problems.push(
      `${f.name} ${f.version} is under "${f.licence}", which isn't in licences/allowed.txt. Read what it asks for first: docs/licences.md says how.`,
    );
  }
  f.note = lists.notes[f.name];
}
const names = new Set(found.map((f) => f.name));
const listed = [...lists.missing.flatMap((m) => m.packages), ...Object.keys(lists.unused), ...Object.keys(lists.foreign), ...Object.keys(lists.notes)];
for (const name of new Set(listed)) {
  if (!names.has(name)) problems.push(`licences/parts.json still talks about ${name}, which Pooch doesn't use any more.`);
}
for (const file of readdirSync(`${root}licences/texts`)) {
  if (![...lists.missing, ...lists.others].some((m) => m.texts.includes(file))) problems.push(`Nothing uses licences/texts/${file}.`);
}
found.push(...others());

if (problems.length) {
  console.error(`The notices weren't made:\n\n- ${problems.join('\n- ')}`);
  process.exit(1);
}
const path = `${root}THIRD-PARTY-NOTICES.txt`;
const text = write(found);
const changed = !existsSync(path) || read(path) !== text;
writeFileSync(path, text);
console.log(`THIRD-PARTY-NOTICES.txt has ${found.length} parts${changed ? '' : ' and is as it was'}.`);
