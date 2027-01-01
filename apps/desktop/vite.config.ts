// Vite config for the Pooch desktop frontend.
//
// - `pnpm dev` is what `pnpm tauri dev` runs (port 1420, as tauri.conf.json
//   expects).
// - `pnpm dev:mock` (mode "mock") runs the same UI in a plain browser
//   against an in-page fake backend; Playwright uses it.
// - `vite preview` serves the production build with the app's real CSP as
//   a header, so the e2e suite can check the built UI breaks no CSP rule
//   (`build:mock` builds it with the fake backend into dist-mock/).
/// <reference types="vitest/config" />
import { readFileSync } from 'node:fs';
import { defineConfig, type Connect, type Plugin } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { art, ART_PATH } from './src/lib/mock/art.ts';

const tauriConf = JSON.parse(readFileSync(new URL('./src-tauri/tauri.conf.json', import.meta.url), 'utf8'));
const csp: string = tauriConf.app.security.csp;
/** Another first port for the e2e tests, so two copies can run them at
 * the same time. The app itself always uses 1420. */
const port = Number(process.env.POOCH_E2E_PORT ?? 1420);

/** Pictures for the pretend backend, in the dev and preview servers only
 * (nothing of this is in a build). */
function mockPictures(): Plugin {
  const serve: Connect.NextHandleFunction = (req, res, next) => {
    if (!req.url?.startsWith(ART_PATH)) return next();
    res.setHeader('Content-Type', 'image/svg+xml');
    res.setHeader('Cache-Control', 'no-store');
    res.end(art(req.url));
  };
  return {
    name: 'pooch-mock-pictures',
    configureServer: (s) => void s.middlewares.use(serve),
    configurePreviewServer: (s) => void s.middlewares.use(serve),
  };
}

export default defineConfig(() => ({
  plugins: [svelte(), mockPictures()],
  clearScreen: false,
  envPrefix: ['VITE_', 'TAURI_ENV_'],
  server: {
    host: '127.0.0.1',
    port,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**'] },
    // The "Licences" page shows three files from the top of the repository,
    // and asks for them with `?raw`.
    fs: { allow: ['.', ...['LICENSE', 'LICENSE-ADDITIONAL-TERMS.md', 'THIRD-PARTY-NOTICES.txt'].map((f) => `../../${f}?raw`)] },
  },
  preview: {
    host: '127.0.0.1',
    port: port + 1,
    strictPort: true,
    headers: { 'Content-Security-Policy': csp },
  },
  build: {
    target: 'es2022',
    sourcemap: false,
    // Keep the bundle self-contained: no remote anything.
    assetsInlineLimit: 0,
    // The licence notices are about 750 kB, loaded when somebody opens them.
    chunkSizeWarningLimit: 1000,
  },
  resolve: process.env.VITEST ? { conditions: ['browser'] } : undefined,
  test: {
    environment: 'jsdom',
    include: ['tests/**/*.test.ts'],
    setupFiles: ['tests/setup.ts'],
    // The first test that opens the whole window also pays for loading it:
    // about 5 s on the Windows machines in CI, which is the usual limit.
    testTimeout: 20_000,
  },
}));
