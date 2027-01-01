// The "Licences" page when its texts can't be loaded. Everything else about
// it is tested in a real browser: e2e/licences.spec.ts.

import { clearMocks } from '@tauri-apps/api/mocks';
import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import LicencesDialog from '../src/components/LicencesDialog.svelte';

vi.mock('../../../THIRD-PARTY-NOTICES.txt?raw', () => {
  throw new Error('gone');
});

afterEach(() => {
  cleanup();
  clearMocks();
});

it('says where else the notices are, and still names the licence and the source', async () => {
  render(LicencesDialog);
  expect((await screen.findByRole('alert')).textContent).toContain('THIRD-PARTY-NOTICES.txt');
  expect(screen.queryByText('Opening the list…')).toBeNull();
  expect(screen.getByText(/GNU Affero General Public License, version 3 only/)).toBeTruthy();
  expect(screen.getByText('https://github.com/johnsideserf/pooch')).toBeTruthy();
});
