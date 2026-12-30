// "Keyboard shortcuts": every key and what it does can be seen at once.
// (Once people had to scroll sideways to see what the keys do.)
import { fileURLToPath } from 'node:url';
import { expect, openSeeded, test } from './fixtures';

const DIR = fileURLToPath(new URL('../../../docs/ui/screens/', import.meta.url));

for (const theme of ['dark', 'light'] as const) {
  for (const [size, width, height] of [
    ['', 1240, 800],
    ['-small', 760, 500], // the smallest window
  ] as const) {
    test(`the shortcuts fit without scrolling, ${theme}${size}`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await openSeeded(page, `/?theme=${theme}`);
      await page.keyboard.press('Control+/');
      const dialog = page.getByRole('dialog', { name: 'Keyboard shortcuts' });
      await expect(dialog).toBeVisible();
      await expect(dialog.getByText('Send', { exact: true })).toBeVisible();

      const cut = await dialog.evaluate((d) => {
        const box = (d.querySelector('.body') as HTMLElement).getBoundingClientRect();
        const body = d.querySelector('.body') as HTMLElement;
        const out = [...d.querySelectorAll('dt, kbd')].filter((e) => {
          const r = e.getBoundingClientRect();
          return r.left < box.left || r.right > box.right || r.top < box.top || r.bottom > box.bottom;
        });
        // A description under the keys beside it can't be read either.
        const words = (dt: Element) => {
          const r = document.createRange();
          r.selectNodeContents(dt);
          return r.getBoundingClientRect().right;
        };
        const under = [...d.querySelectorAll('.row')].filter((r) => {
          return words(r.querySelector('dt') as Element) > (r.querySelector('kbd') as Element).getBoundingClientRect().left;
        });
        return {
          under: under.map((e) => e.querySelector('dt')?.textContent),
          out: out.map((e) => e.textContent),
          sideways: body.scrollWidth - body.clientWidth,
          down: body.scrollHeight - body.clientHeight,
        };
      });
      expect(cut).toEqual({ under: [], out: [], sideways: 0, down: 0 });
      await page.waitForTimeout(200);
      await page.screenshot({ path: `${DIR}shortcuts${size}-${theme}.png` });

      await page.keyboard.press('Escape');
      await expect(dialog).toBeHidden();
    });
  }
}
