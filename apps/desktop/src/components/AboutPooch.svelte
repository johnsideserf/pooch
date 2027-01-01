<script lang="ts">
  // "About Pooch", at the end of Settings. Plain text: nothing here opens a
  // browser, uses the network or looks for updates.
  import { app } from '../lib/state.svelte';
  import PoochMark from './PoochMark.svelte';

  /** `focus`: someone comes back from "Licences", to where they were. */
  let { focus = false }: { focus?: boolean } = $props();
</script>

<section aria-labelledby="about-pooch">
  <PoochMark size={56} />
  <div>
    <h3 id="about-pooch">About Pooch</h3>
    <p>Pooch {app.version}</p>
    <p>The name also stands for Private Owner-Operated Community Hub.</p>
    <p>Copyright (C) 2026 John Sideserf and contributors</p>
    <p>Licence: GNU Affero General Public License, version 3 only, with additional terms (LICENSE-ADDITIONAL-TERMS.md)</p>
    <p>Source code, licence and terms: github.com/johnsideserf/pooch</p>
    <p>Pooch comes without any warranty.</p>
    <p>
      <button
        type="button"
        class="btn link"
        data-autofocus={focus ? '' : undefined}
        onclick={() => app.show({ kind: 'licences' })}>Licences</button
      >
    </p>
    <p class="where">Your data is in {app.dataDir}</p>
  </div>
</section>

<style>
  section {
    display: flex;
    align-items: flex-start;
    gap: 16px;
    padding-top: 16px;
    border-top: 1px solid var(--border);
  }

  h3 {
    margin: 0 0 6px;
    font-size: inherit;
    color: var(--heading);
  }

  p {
    margin: 0 0 4px;
    font-size: 13px;
    color: var(--text-muted);
  }

  .where {
    overflow-wrap: anywhere;
  }
</style>
