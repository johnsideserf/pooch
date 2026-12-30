// End-to-end tests: the real UI in Chromium, with the pretend backend
// (src/lib/mock) behind Tauri's mocked IPC.
//
// - The flows run against the Vite dev server in mock mode (port 1420).
// - The CSP check runs against the production build in mock mode, served
//   with the app's real Content-Security-Policy header (port 1421).
// - Ports taken by another copy? Set POOCH_E2E_PORT to another first
//   port (vite.config.ts reads it too).
import { defineConfig, devices } from '@playwright/test';

const port = Number(process.env.POOCH_E2E_PORT ?? 1420);

export default defineConfig({
  testDir: './e2e',
  fullyParallel: false,
  workers: 1,
  forbidOnly: !!process.env.CI,
  retries: 0,
  reporter: [['list']],
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    viewport: { width: 1240, height: 800 },
    trace: 'retain-on-failure',
    reducedMotion: 'reduce',
  },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'], viewport: { width: 1240, height: 800 } } }],
  webServer: [
    {
      command: 'pnpm dev:mock',
      url: `http://127.0.0.1:${port}`,
      reuseExistingServer: !process.env.CI,
      timeout: 60_000,
    },
    {
      command: 'pnpm build:mock && pnpm preview:mock',
      url: `http://127.0.0.1:${port + 1}`,
      reuseExistingServer: !process.env.CI,
      timeout: 120_000,
    },
  ],
});
