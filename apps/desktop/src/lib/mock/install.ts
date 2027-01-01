// Puts the pretend backend (backend.ts) behind Tauri's IPC, so the app
// runs in a plain browser: `pnpm dev:mock`, Playwright and component
// tests. `?fresh` in the URL starts with no communities (first run);
// `?theme=light` starts in the light theme; `?long` gives #games a long
// history to scroll back through; `?private` turns private conversations on.

import { emit } from '@tauri-apps/api/event';
import { mockIPC } from '@tauri-apps/api/mocks';
import { EVENT } from '../api';
import type { UiEvent } from '../types';
import { MockBackend } from './backend';

declare global {
  interface Window {
    __poochMock?: MockBackend;
  }
}

interface Internals {
  invoke: (cmd: string, args?: unknown, options?: { headers?: HeadersInit }) => Promise<unknown>;
  convertFileSrc: (path: string, scheme: string) => string;
}

export function installMock(opts: { fresh?: boolean; delay?: number; privately?: boolean } = {}): MockBackend {
  const params = new URLSearchParams(typeof location !== 'undefined' ? location.search : '');
  const fresh = opts.fresh ?? params.has('fresh');
  const backend = new MockBackend((e: UiEvent) => {
    void emit(EVENT, e);
  });
  if (opts.delay !== undefined) backend.delay = opts.delay;
  backend.tray = params.has('tray');
  backend.privately = opts.privately ?? params.has('private');
  if (!fresh) backend.seed({ long: params.has('long') });
  const theme = params.get('theme');
  if (theme === 'dark' || theme === 'light') backend.prefs.theme = theme;
  // Answers are copies, as over the real IPC: the window must hear of
  // later changes from events, not by sharing the model.
  const copy = (v: unknown) => (v instanceof ArrayBuffer || v === undefined ? v : JSON.parse(JSON.stringify(v)));
  mockIPC(async (cmd, payload) => copy(await backend.handle(cmd, (payload ?? {}) as Record<string, unknown>)), {
    shouldMockEvents: true,
  });
  // Spike 9: mockIPC drops a call's options, and attach_data has its
  // handle and offset there (its body is raw bytes). Pictures come from
  // the dev server instead of the app's own scheme (see art.ts).
  const internals = (window as unknown as { __TAURI_INTERNALS__: Internals }).__TAURI_INTERNALS__;
  const inner = internals.invoke;
  internals.invoke = async (cmd, args, options) =>
    cmd === 'attach_data'
      ? backend.attachData(new Headers(options?.headers), args as Uint8Array)
      : inner(cmd, args, options);
  internals.convertFileSrc = (path, scheme) => `/${scheme}/${encodeURIComponent(path)}`;
  window.__poochMock = backend;
  return backend;
}
