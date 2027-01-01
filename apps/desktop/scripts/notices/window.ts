// Which npm packages are in the built window. It builds the window without
// writing it anywhere and asks the bundler, because package.json only says
// what was asked for. Run by itself, it prints the list.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

export type Package = { name: string; version: string; licence: string; dir: string };

const app = fileURLToPath(new URL('../../', import.meta.url));

/** The folder of the package that a module is from, or null for our own. */
function folder(id: string): string | null {
  // Helpers that the build tools write into the bundle themselves.
  const helper = /^\0(vite|rolldown)\//.exec(id)?.[1];
  if (helper === 'vite') return `${app}node_modules/vite`;
  if (helper) throw new Error(`The window now has code from ${helper} in it: teach scripts/notices/window.ts where its licence is.`);
  const path = id.replace(/^\0/, '').replaceAll('\\', '/');
  const inside = /^(.*\/node_modules\/(?:@[^/]+\/)?[^/]+)\//.exec(path);
  if (inside) return inside[1];
  if (id.startsWith('\0')) throw new Error(`The window has ${JSON.stringify(id)} in it, and nobody knows whose it is.`);
  return null;
}

export async function inWindow(): Promise<Package[]> {
  const dirs = new Set<string>();
  const add = (id: string) => {
    const dir = folder(id);
    if (dir) dirs.add(dir);
  };
  await build({
    root: app,
    configFile: `${app}vite.config.ts`,
    logLevel: 'error',
    build: { write: false },
    plugins: [
      {
        name: 'pooch-who-is-in',
        generateBundle(_options, bundle) {
          for (const file of Object.values(bundle)) {
            if (file.type === 'asset') file.originalFileNames.forEach(add);
            else for (const [id, m] of Object.entries(file.modules)) if (m.renderedLength) add(id);
          }
          // Styles, fonts and pictures leave nothing in the scripts.
          for (const id of this.getModuleIds()) if (/\.(css|woff2?|[ot]tf|svg|png|webp|jpe?g|gif|mp3|ogg|wav)(\?|$)/.test(id)) add(id);
        },
      },
    ],
  });
  return [...dirs]
    .map((dir) => {
      const p = JSON.parse(readFileSync(`${dir}/package.json`, 'utf8')) as { name: string; version: string; license?: string };
      return { name: p.name, version: p.version, licence: p.license ?? '', dir };
    })
    .sort((a, b) => (a.name < b.name ? -1 : 1));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  console.log(JSON.stringify((await inWindow()).map(({ name, version, licence }) => ({ name, version, licence })), null, 2));
}
