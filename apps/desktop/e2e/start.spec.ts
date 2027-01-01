// Starting Pooch while another Pooch window or command has your communities
// open: it says so, offers to try again, and doesn't greet you as somebody
// new.
import { fileURLToPath } from 'node:url';
import { expect, messages, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));

for (const theme of ['dark', 'light'] as const) {
  test(`already open somewhere else, by keyboard, in a small window (${theme})`, async ({ page }) => {
    await page.setViewportSize({ width: 800, height: 600 });
    await page.addInitScript(() => {
      type Handle = (cmd: string, args: Record<string, unknown>) => Promise<unknown>;
      type Mock = { handle: Handle };
      const w = window as unknown as { __locked: boolean };
      w.__locked = true;
      let mock: Mock | undefined;
      Object.defineProperty(window, '__poochMock', {
        get: () => mock,
        set: (m: Mock) => {
          const handle = m.handle.bind(m);
          m.handle = async (cmd, args) => {
            if (cmd === 'open_community' && w.__locked) {
              throw {
                code: 'store.locked',
                message:
                  'Another Pooch program is already using /home/you/.local/share/pooch/communities/3fa2c1d09b7e4c6f8a1b2c3d4e5f60718293a4b5c6d7e8f9000a1b2c3d4e5f60/me. Close it, or wait for it to finish.',
                action: 'Close the other Pooch window or command, then try again.',
              };
            }
            return handle(cmd, args);
          };
          mock = m;
        },
      });
    });
    await page.goto(`/?theme=${theme}`);
    await expect(page.getByRole('heading', { name: "Pooch couldn't open your communities" })).toBeVisible();
    await expect(page.getByRole('alert')).toContainText('Close the other Pooch window or command, then try again.');
    // A community's folder has a name as long as this.
    expect(await page.getByRole('alert').evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
    await page.screenshot({ path: `${DIR}already-open-${theme}.png` });

    const again = page.getByRole('button', { name: 'Try again' });
    // Still open there: it says the same again.
    await again.press('Enter');
    await expect(again).toBeVisible();
    await page.evaluate(() => ((window as unknown as { __locked: boolean }).__locked = false));
    await again.press('Enter');
    await expect(messages(page, '#general')).toBeVisible();
  });
}
