<script lang="ts">
  // How much files may take on the computer that hosts a community, for
  // the person hosting it.
  import { untrack } from 'svelte';
  import { percent, sizeWords } from '../lib/files';
  import { app } from '../lib/state.svelte';
  import type { FileLimits } from '../lib/types';

  let { cid, limits, used }: { cid: string; limits: FileLimits; used: number } = $props();

  const MB = 1024 * 1024;
  const GB = 1024 * MB;
  /** Bytes in a unit, without needless decimals. */
  const show = (bytes: number, unit: number) => Math.round((bytes / unit) * 100) / 100;

  let file = $state(untrack(() => show(limits.max_file, MB)));
  let total = $state(untrack(() => show(limits.max_total, GB)));
  let busy = $state(false);

  const wrong = $derived(
    !(file > 0 && total > 0)
      ? 'Both need a number above zero.'
      : file * MB > total * GB
        ? "One file can't be allowed more than all files together."
        : null,
  );
  const changed = $derived(file !== show(limits.max_file, MB) || total !== show(limits.max_total, GB));

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (wrong) return;
    busy = true;
    if (await app.setFileLimits(cid, { max_file: Math.round(file * MB), max_total: Math.round(total * GB) })) {
      app.toast('Saved. The new limits count from now on.');
    }
    busy = false;
  }
</script>

<form class="limits" onsubmit={(e) => void save(e)}>
  <h4>Files this community stores here</h4>
  <p class="hint">
    Everybody's files in {app.communities[cid]?.info.name ?? 'the community'} are kept on this computer, because it hosts. A file goes when
    its message is deleted.
  </p>
  <p class="hint">{sizeWords(used)} of {sizeWords(limits.max_total)} used on this computer.</p>
  <progress
    max="100"
    value={percent({ done: used, total: limits.max_total, complete: used >= limits.max_total })}
    aria-label="Storage used by files"
  ></progress>
  <div class="row">
    <label>
      <span>Biggest file (MB)</span>
      <input class="input" type="number" min="0" step="any" bind:value={file} />
    </label>
    <label>
      <span>All files together (GB)</span>
      <input class="input" type="number" min="0" step="any" bind:value={total} />
    </label>
    <button type="submit" class="btn" disabled={busy || !changed || !!wrong}>Save</button>
  </div>
  {#if wrong}<p class="error-text" role="alert">{wrong}</p>{/if}
</form>
<!-- (No button here clears the community's files: they would be gone for
     everyone.) -->
<p class="own">
  <span>Your own downloaded copies are separate.</span>
  <button type="button" class="btn" onclick={() => app.show({ kind: 'settings', at: 'downloaded' })}>Manage downloaded files</button>
</p>

<style>
  .own {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin: 14px 0 0;
    font-size: 14px;
  }

  .limits {
    margin-top: 16px;
  }

  h4 {
    margin: 0 0 4px;
    font-size: 14px;
    color: var(--heading);
  }

  progress {
    margin: 6px 0 12px;
  }

  .row {
    display: flex;
    align-items: flex-end;
    gap: 10px;
  }

  label {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--text-muted);
  }

  .input {
    padding: 7px 10px;
    color: var(--text);
  }

  .error-text {
    margin-top: 6px;
  }
</style>
