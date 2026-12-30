<script lang="ts">
  // Files kept on this computer after sending or opening them (spike 11):
  // what they take, how much they may take, and a button to clear them.
  // This is never about what the community's server keeps, also when that
  // runs on this computer.
  import { onMount } from 'svelte';
  import { api } from '../lib/api';
  import { percent, sizeWords } from '../lib/files';
  import { app } from '../lib/state.svelte';
  import type { KeptFiles } from '../lib/types';

  let { cid, focus = false }: { cid: string; focus?: boolean } = $props();

  /** Someone came here for this part: show it, and put the focus there. */
  function arrive(heading: HTMLElement) {
    if (!focus) return;
    heading.focus({ preventScroll: true });
    heading.scrollIntoView?.({ block: 'start' });
  }

  const GB = 1024 ** 3;
  const CHOICES = [0.5, 1, 2, 5, 10, 20, 50].map((n) => n * GB);

  const name = $derived(app.communities[cid]?.info.name ?? 'the community');
  const out = $derived(app.out(cid));
  let kept = $state<KeptFiles | null>(null);
  let busy = $state(false);
  let cleared = $state(false);

  /** The usual sizes, and the one in use if it's another (`pooch files`). */
  const choices = $derived(kept && !CHOICES.includes(kept.limit) ? [...CHOICES, kept.limit].sort((a, b) => a - b) : CHOICES);

  async function run(act: () => Promise<KeptFiles>): Promise<boolean> {
    busy = true;
    try {
      kept = await act();
      return true;
    } catch (e) {
      app.error(e);
      return false;
    } finally {
      busy = false;
    }
  }

  onMount(() => void run(() => api.keptFiles(cid)));

  async function clear() {
    cleared = await run(() => api.clearFiles(cid));
  }
</script>

{#if kept}
  <fieldset>
    <legend tabindex="-1" {@attach arrive}>Downloaded files</legend>
    <p class="hint" id="kept-what">
      Files from {name} that you sent or opened are kept on this computer, so they open quickly next time.
    </p>
    <p class="used">{sizeWords(kept.used)} of {sizeWords(kept.limit)} used</p>
    <progress
      max="100"
      value={percent({ done: kept.used, total: kept.limit, complete: kept.used >= kept.limit })}
      aria-label="Space used by downloaded files"
    ></progress>
    <div class="row">
      <label>
        <span>Keep at most</span>
        <select
          class="input"
          disabled={busy}
          value={kept.limit}
          onchange={(e) => {
            const limit = Number(e.currentTarget.value);
            void run(() => api.setKeptLimit(cid, limit));
          }}
        >
          {#each choices as n (n)}<option value={n}>{sizeWords(n)}</option>{/each}
        </select>
      </label>
      <button type="button" class="btn" disabled={busy || !kept.used} aria-describedby="kept-clear" onclick={() => void clear()}
        >Clear downloaded files</button
      >
    </div>
    <p class="hint" id="kept-clear">
      {#if cleared}<span role="status">Cleared.</span>{/if}
      {#if out}
        You aren't in {name} any more, so files you clear can't be downloaded again.
      {:else}
        You can download files again while {name} still has them.
      {/if}
      Over the limit, the ones you haven't opened for longest go first.
    </p>
  </fieldset>
{/if}

<style>
  fieldset {
    border: 0;
    padding: 0;
    margin: 0 0 20px;
  }

  legend {
    margin-bottom: 6px;
    font-weight: 700;
    color: var(--heading);
  }

  .used {
    margin: 10px 0 0;
    font-size: 14px;
  }

  progress {
    margin: 6px 0 12px;
  }

  .row {
    display: flex;
    align-items: flex-end;
    gap: 10px;
    margin-bottom: 8px;
  }

  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--text-muted);
  }

  select {
    min-width: 140px;
    height: 36px;
    padding: 0 8px;
    color: var(--text);
  }
</style>
