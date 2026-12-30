// The Connection panel's check-up (first test round): on Windows it
// stayed on "Checking…" for good.

import { clearMocks } from '@tauri-apps/api/mocks';
import { afterEach, expect, it, vi } from 'vitest';
import type { DoctorFinding } from '../src/lib/types';

type TL = typeof import('@testing-library/svelte');
let current: TL | null = null;

/** Opens the panel of the community hosted here; `doctor` answers it. */
async function start(doctor: () => Promise<DoctorFinding[]>) {
  vi.resetModules();
  const tl = (current = await import('@testing-library/svelte'));
  const { installMock } = await import('../src/lib/mock/install');
  installMock({ delay: 1 });
  const { api } = await import('../src/lib/api');
  const { app } = await import('../src/lib/state.svelte');
  const { default: App } = await import('../src/App.svelte');
  const asked = vi.spyOn(api, 'doctor').mockImplementation(doctor);
  tl.render(App);
  await tl.screen.findByRole('list', { name: 'Messages in #general' });
  const open = () => app.show({ kind: 'connection' });
  open();
  await tl.waitFor(() => expect(asked).toHaveBeenCalled());
  return { ...tl, app, asked, open };
}

afterEach(() => {
  current?.cleanup();
  current = null;
  clearMocks();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const note = (code: string, message: string): DoctorFinding => ({ code, level: 'note', message, action: null }) as DoctorFinding;

it('shows findings that say the same, and the button works again', async () => {
  // One per secret (device.key, transport.key), as Windows gave them at
  // first, but with something to do, so that both are on show.
  const same = { ...note('keys.exposed', 'Other people using this computer could read your secret for you in Pack.'), action: 'Fix it.' };
  const t = await start(async () => [same, { ...same }]);
  const again = await t.screen.findByRole('button', { name: 'Check again' });
  expect((again as HTMLButtonElement).disabled).toBe(false);
  expect(t.screen.getAllByText(/could read your secret for you in Pack/)).toHaveLength(2);
});

it('a note with nothing to do about it is not a problem', async () => {
  const secrets = note('keys.not_checked', "This system doesn't let Pooch double-check who else can read them.");
  const t = await start(async () => [secrets, { ...secrets }]);
  await t.screen.findByText('Everything looks fine.');
  expect(t.screen.getByText('What was checked (2)')).toBeTruthy();
});

it('a check-up that never answers ends in words, and a late answer changes nothing', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const answers: ((f: DoctorFinding[]) => void)[] = [];
  const t = await start(() => new Promise((r) => answers.push(r)));
  const button = () => t.screen.getByRole('button', { name: /^(Checking…|Check again)$/ }) as HTMLButtonElement;
  expect(button().disabled).toBe(true);
  await vi.advanceTimersByTimeAsync(15_000);
  await t.waitFor(() => expect(button().disabled).toBe(false));
  expect(t.screen.getByRole('alert').textContent).toContain("The check-up didn't finish.");
  expect(t.screen.queryByText('Everything looks fine.')).toBeNull();

  // The next one; meanwhile the first answers after all.
  await t.fireEvent.click(button());
  answers[0]([{ ...note('old', 'An old answer.'), level: 'problem' }]);
  await vi.advanceTimersByTimeAsync(10);
  expect(button().disabled).toBe(true);
  expect(t.screen.queryByText('An old answer.')).toBeNull();
  answers[1]([note('new', 'A new answer.')]);
  await t.screen.findByText('Everything looks fine.');

  // Closing it half-way and opening it again starts anew.
  await t.fireEvent.click(button());
  t.app.show(null);
  await t.waitFor(() => expect(t.screen.queryByRole('dialog')).toBeNull());
  t.open();
  await t.waitFor(() => expect(answers).toHaveLength(4));
  answers[2]([{ ...note('old', 'An old answer.'), level: 'problem' }]);
  answers[3]([note('new', 'A new answer.')]);
  await t.screen.findByText('Everything looks fine.');
  expect(t.screen.queryByText('An old answer.')).toBeNull();
});
