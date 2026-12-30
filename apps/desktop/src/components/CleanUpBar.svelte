<script lang="ts">
  // A banned person's messages being deleted (spike 10): how far it is, and
  // a way to stop. It goes on in the background, also after a restart.
  import { app } from '../lib/state.svelte';
  import type { CleanUp } from '../lib/types';

  let { cid, u }: { cid: string; u: CleanUp } = $props();

  const name = $derived(app.nameOf(cid, u.who));
  const all = $derived(u.done + u.left);
  const online = $derived(app.communities[cid]?.connection.state === 'online');
</script>

<section class="clean" aria-label={`Deleting messages by ${name}`}>
  <div class="text">
    <p>Deleting messages by {name}… {u.done} done, {u.left} to go</p>
    <progress max={Math.max(1, all)} value={u.done} aria-label={`Deleting messages by ${name}`}></progress>
    {#if !online}<p class="hint">Pooch carries on when you're connected.</p>{/if}
  </div>
  <button type="button" class="btn" onclick={() => void app.stopCleanUp(cid, u.who.id)}>Stop</button>
</section>

<style>
  .clean {
    flex: none;
    display: flex;
    align-items: center;
    gap: 16px;
    margin: 12px 16px 4px;
    padding: 10px 14px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-elev);
  }

  .text {
    flex: 1;
    min-width: 0;
  }

  p {
    margin: 0 0 6px;
    font-size: 14px;
    overflow-wrap: anywhere;
  }

  .hint {
    margin: 6px 0 0;
    font-size: 13px;
  }

  .btn {
    flex: none;
    min-height: 32px;
    padding: 5px 14px;
  }
</style>
