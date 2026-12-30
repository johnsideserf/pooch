// Shared set-up for the e2e tests: the page runs with Object.prototype
// frozen (as the app does with Tauri's freezePrototype), and any page
// error or CSP violation fails the test.
import { test as base, expect, type Page } from '@playwright/test';

export const test = base.extend<{ problems: string[] }>({
  problems: [
    async ({ page }, use) => {
    const problems: string[] = [];
    await page.addInitScript(() => {
      Object.freeze(Object.prototype);
      document.addEventListener('securitypolicyviolation', (e) => {
        (window as unknown as { __csp: string[] }).__csp ??= [];
        (window as unknown as { __csp: string[] }).__csp.push(`${e.violatedDirective} ${e.blockedURI}`);
      });
    });
    page.on('pageerror', (e) => problems.push(`page error: ${e.message}`));
    page.on('console', (m) => {
      if (m.type() === 'error') problems.push(`console error: ${m.text()}`);
    });
    await use(problems);
    const csp = await page.evaluate(() => (window as unknown as { __csp?: string[] }).__csp ?? []).catch(() => []);
    expect([...problems, ...csp.map((c) => `CSP: ${c}`)]).toEqual([]);
    },
    { auto: true },
  ],
});

export { expect };

/** The dev server, and the built app with its real CSP. */
const port = Number(process.env.POOCH_E2E_PORT ?? 1420);
export const DEV = `http://127.0.0.1:${port}/`;
export const BUILT = `http://127.0.0.1:${port + 1}/`;

/** The message list for a channel label ("#general"). */
export function messages(page: Page, label: string) {
  return page.getByRole('list', { name: `Messages in ${label}` });
}

/** Saves the recovery code that is on screen, as somebody who wrote it down
 * would (spike 17). */
export async function saveCode(page: Page) {
  const box = page.getByRole('dialog', { name: /^Save your|Save your new code$/ });
  await expect(box.getByRole('list', { name: /^Your recovery code/ })).toBeVisible();
  const parts = await box.locator('.code code').allTextContents();
  await box.getByRole('button', { name: "I've saved it" }).click();
  const check = page.getByRole('dialog', { name: 'Check what you saved' });
  await expect(check.getByLabel(/Part \d of 8/)).toHaveCount(2);
  for (const field of await check.getByLabel(/Part \d of 8/).all()) {
    const label = await field.evaluate((el) => (el as HTMLInputElement).labels?.[0]?.textContent ?? '');
    await field.fill(parts[Number(/\d/.exec(label)?.[0]) - 1]);
  }
  await check.getByRole('button', { name: 'Done' }).click();
  await expect(check).toHaveCount(0);
}

/** Opens the app with the seeded pretend data and waits for #general. */
export async function openSeeded(page: Page, base = '/') {
  await page.goto(base);
  await expect(messages(page, '#general')).toBeVisible();
}
