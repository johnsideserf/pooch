// Writes licences/texts/rust-library.txt: whose work is in Rust's standard
// library, which is part of every Rust program. It comes from the files that
// Rust itself brings along (`rustup component add rust-src`). Run it with the
// version of Rust that builds what people download, then put that version in
// licences/parts.json:
//
//   node apps/desktop/scripts/notices/rust.ts
//
// It needs Linux: Rust for Linux contains every package that Rust for Windows
// or macOS does, and Rust for Windows fewer.

import { spawnSync } from 'node:child_process';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { fits, split } from './text.ts';

const ask = (...args: string[]) => spawnSync('rustc', args, { encoding: 'utf8' }).stdout.trim();
const rust = ask('--print', 'sysroot');
const host = /host: (\S+)/.exec(ask('-vV'))?.[1];
if (!host?.includes('linux')) throw new Error("Please run this on Linux. Rust's library can have fewer packages on another system, and some would be missing.");
const read = (path: string) => readFileSync(`${rust}/${path}`, 'utf8');

const page = read('share/doc/rust/COPYRIGHT-library.html');
const words = (html: string) =>
  html
    .replace(/<[^>]+>/g, '')
    .replace(/&#(\d+);/g, (_, n: string) => String.fromCodePoint(Number(n)))
    .replaceAll('&quot;', '"')
    .replaceAll('&lt;', '<')
    .replaceAll('&gt;', '>')
    .replaceAll('&amp;', '&');

// What the library was built from, and not what its tests and tools use.
const inside = new Set(
  readdirSync(`${rust}/lib/rustlib/${host}/lib`).flatMap((f) => /^lib(.+)-[0-9a-f]+\.rlib$/.exec(f)?.[1].replaceAll('_', '-') ?? []),
);
const lock = [...read('lib/rustlib/src/rust/library/Cargo.lock').matchAll(/name = "(.+)"\nversion = "(.+)"\nsource/g)]
  .map(([, name, version]) => ({ name, version }))
  .filter(({ name }) => inside.has(name.replaceAll('_', '-')));

const out = [
  'The Rust standard library is the work of the Rust Project Developers (see',
  'https://thanks.rust-lang.org) and is under the Apache License, Version 2.0,',
  'or the MIT licence, at your option. Some of its files come from others:',
  '',
];
const own = page.slice(page.indexOf('<h2 id="in-tree-files">'), page.indexOf('<h2 id="out-of-tree-dependencies">'));
for (const l of words(own.slice(own.indexOf('<div'))).split('\n')) {
  const t = l.trim();
  if (/^File\/Directory:/.test(t)) out.push('', t);
  else if (/^(License|Copyright):/.test(t)) out.push(`  ${t}`);
}
out.push('', 'It also contains these packages, used here under the MIT licence:', '');
for (const { name, version } of lock) {
  const dir = `lib/rustlib/src/rust/library/vendor/${name}-${version}`;
  const licence = /^license = "(.*)"/m.exec(read(`${dir}/Cargo.toml`))?.[1] ?? '';
  if (!fits(licence, new Set(['MIT']))) throw new Error(`${name} is under ${licence}: look at it by hand.`);
  const files = readdirSync(`${rust}/${dir}`).filter((f) => /^(licen[cs]e|copyright|notice)/i.test(f));
  const lines = new Set(files.sort().flatMap((f) => split(read(`${dir}/${f}`)).lines));
  out.push(`${name} ${version} (${licence})`, ...[...lines].map((l) => `  ${l}`));
}
for (const file of ['MIT', 'Apache-2.0', 'LLVM-exception', 'Unicode-3.0', 'BSD-2-Clause']) {
  out.push('', '', `--- ${file} ---`, '', read(`share/doc/rust/licenses/${file}.txt`).trim());
}
const path = fileURLToPath(new URL('../../../../licences/texts/rust-library.txt', import.meta.url));
writeFileSync(path, `${out.join('\n').replace(/\n{4,}/g, '\n\n\n')}\n`);
console.log(`Written for ${ask('--version')}, with ${lock.length} packages. Now put the version in licences/parts.json and run: pnpm --dir apps/desktop notices`);
