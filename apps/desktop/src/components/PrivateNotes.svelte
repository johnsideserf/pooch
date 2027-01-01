<script lang="ts">
  // What happened to private messages that isn't in any conversation: some
  // were lost, or this device can't open them at all. One quiet line in the
  // sidebar leads here; nothing is said twice.
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  let { cid }: { cid: string } = $props();

  const notes = $derived(app.communities[cid]?.private ?? null);
  const trouble = $derived(notes?.trouble ?? null);
  let busy = $state(false);

  async function close() {
    const c = cid;
    app.show(null);
    if (notes?.lines.length && !trouble) await app.privateDo(c, { do: 'read', channel: null });
  }

  async function anew() {
    const c = cid;
    busy = true;
    if (await app.privateDo(c, { do: 'start_anew' })) {
      app.show(null);
      app.toast('Private messages work again. What could still be read is here.');
    }
    busy = false;
  }
</script>

<Modal title="Private messages" onclose={() => app.show(null)} describedby="private-notes">
  <div id="private-notes">
    {#if trouble}
      <p>{trouble.message}</p>
      <p>{trouble.action}</p>
    {:else}
      {#each notes?.lines ?? [] as line (line)}<p>{line}</p>{/each}
    {/if}
  </div>
  <div class="row">
    {#if trouble?.can_start_anew}
      <button type="button" class="btn" data-autofocus onclick={() => app.show(null)}>Not now</button>
      <button type="button" class="btn primary" disabled={busy} onclick={() => void anew()}>Start anew</button>
    {:else}
      <button type="button" class="btn primary" data-autofocus onclick={() => void close()}>OK</button>
    {/if}
  </div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
