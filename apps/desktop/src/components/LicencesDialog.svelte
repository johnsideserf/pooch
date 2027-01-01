<script lang="ts">
  // "Licences", from "About Pooch": Pooch's own licence and where its source
  // code is, then the notices of everything by others that is in it. The
  // texts come with the app and are loaded when this opens; nothing here
  // uses the network. docs/licences.md says how the notices are made.
  import { onMount } from 'svelte';
  import { readNotices, type Notices } from '../lib/licences';
  import { app } from '../lib/state.svelte';
  import LicencePart from './LicencePart.svelte';
  import Modal from './Modal.svelte';

  const SOURCE = 'https://github.com/johnsideserf/pooch';

  let own = $state.raw<{ licence: string; terms: string } | null>(null);
  let notices = $state.raw<Notices | null>(null);
  let failed = $state(false);
  let looking = $state('');

  onMount(async () => {
    try {
      const [licence, terms, others] = await Promise.all([
        import('../../../../LICENSE?raw'),
        import('../../../../LICENSE-ADDITIONAL-TERMS.md?raw'),
        import('../../../../THIRD-PARTY-NOTICES.txt?raw'),
      ]);
      own = { licence: licence.default.trimEnd(), terms: terms.default.trimEnd() };
      notices = readNotices(others.default);
    } catch {
      failed = true;
    }
  });

  const found = $derived.by(() => {
    const words = looking.trim().toLowerCase();
    return (notices?.parts ?? []).filter((p) => `${p.name} ${p.version} ${p.licence}`.toLowerCase().includes(words));
  });

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      app.toast('Address copied.', 'info');
    } catch {
      app.toast("Couldn't copy the address. Select it and copy it yourself.", 'error');
    }
  }
</script>

<Modal title="Licences" onclose={() => app.show({ kind: 'settings', at: 'about' })} wide>
  <section aria-labelledby="licences-pooch">
    <h3 id="licences-pooch">Pooch</h3>
    <p>Pooch {app.version}<br />Copyright (C) 2026 John Sideserf and contributors</p>
    <p>
      You may use, change and share Pooch under the GNU Affero General Public License, version 3 only, with two additional terms. It comes
      without any warranty.
    </p>
    <p>
      The source code is at <span class="address">{SOURCE}</span>
      <button type="button" class="btn link" onclick={() => void copy(SOURCE)}>Copy address</button>
    </p>
    {#if own}
      <details>
        <summary>GNU Affero General Public License, version 3</summary>
        <pre class="licence-text">{own.licence}</pre>
      </details>
      <details>
        <summary>Additional terms</summary>
        <pre class="licence-text">{own.terms}</pre>
      </details>
    {/if}
  </section>

  <section aria-labelledby="licences-others">
    <h3 id="licences-others">Work by others</h3>
    <p>Many other people's work is part of Pooch. Thank you! Open a part to see who made it, its licence and where its source code is.</p>
    {#if notices}
      <label class="label" for="licences-find">Find a part</label>
      <input id="licences-find" class="input" type="search" bind:value={looking} placeholder="A name or a licence" autocomplete="off" />
      <p class="count" role="status">
        {#if found.length}{found.length} {found.length === 1 ? 'part' : 'parts'}{:else}No part has that name or licence.{/if}
      </p>
      <ul>
        {#each found as part (`${part.kind} ${part.name} ${part.version}`)}
          <li><LicencePart {part} texts={notices.texts} oncopy={copy} /></li>
        {/each}
      </ul>
    {:else if failed}
      <p role="alert">
        The list couldn't be opened. It is also in the file THIRD-PARTY-NOTICES.txt, which comes with Pooch.
      </p>
    {:else}
      <p role="status">Opening the list…</p>
    {/if}
  </section>
</Modal>

<style>
  summary {
    padding: 4px 0;
    cursor: pointer;
    overflow-wrap: anywhere;
  }

  section + section {
    margin-top: 20px;
    padding-top: 16px;
    border-top: 1px solid var(--border);
  }

  h3 {
    margin: 0 0 8px;
    font-size: 16px;
    color: var(--heading);
  }

  p {
    margin: 0 0 10px;
  }

  .address {
    overflow-wrap: anywhere;
    color: var(--heading);
  }

  .label {
    display: block;
    margin-bottom: 6px;
  }

  .count {
    margin: 8px 0;
    font-size: 13px;
    color: var(--text-muted);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
</style>
