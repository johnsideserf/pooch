// @vitest-environment node
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// What packaging/linux/build.sh relies on. The packages themselves are only
// made and tried by hand.
const root = new URL('../../../', import.meta.url);
const read = (path: string) => readFileSync(new URL(path, root), 'utf8').replaceAll('\r\n', '\n');
const json = (path: string) => JSON.parse(read(path));

describe('the Linux package', () => {
  const linux = () => json('apps/desktop/src-tauri/tauri.linux.conf.json');

  it('is a .deb and nothing else', () => {
    // An AppImage would contain libraries by others without their source
    // code (docs/licences.md), and nobody has tried an .rpm.
    expect(linux().bundle.targets).toEqual(['deb']);
  });

  it('has the pooch command beside the app', () => {
    const { files } = linux().bundle.linux.deb;
    expect(files['/usr/bin/pooch']).toBe('../../../target/release/pooch');
    expect(linux().build.beforeBundleCommand).toContain('-p pooch-cli');
  });

  it('leaves the licence files where they are', () => {
    expect(linux().bundle).not.toHaveProperty('resources');
    expect(linux().bundle.linux.deb.files).not.toHaveProperty('/usr/share/doc/pooch/copyright');
  });

  it('has one version everywhere', () => {
    const version = /^version = "(.+)"$/m.exec(read('Cargo.toml'))?.[1];
    expect(version).toMatch(/^\d+\.\d+\.\d+$/);
    expect(json('apps/desktop/src-tauri/tauri.conf.json').version).toBe(version);
    expect(json('apps/desktop/package.json').version).toBe(version);
  });

  it('is built with the Rust and the pnpm that the repository names', () => {
    const image = read('packaging/linux/Containerfile');
    const { others } = json('licences/parts.json') as { others: { name: string; version: string }[] };
    const rust = others.find((o) => o.name === 'Rust standard library')?.version;
    expect(rust).toBeTruthy();
    // Its notices are for exactly this version.
    expect(image).toContain(`library/rust:${rust}-`);
    expect(image).toContain(json('apps/desktop/package.json').packageManager);
    for (const line of image.match(/^FROM .+$/gm) ?? []) expect(line).toMatch(/@sha256:[0-9a-f]{64}/);
  });
});
