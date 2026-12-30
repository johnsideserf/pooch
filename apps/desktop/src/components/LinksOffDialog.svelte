<script lang="ts">
  // Turning off every open invite link, without removing anyone (spike 10).
  import { app } from '../lib/state.svelte';
  import type { UiError } from '../lib/types';
  import Modal from './Modal.svelte';

  let { cid }: { cid: string } = $props();

  let busy = $state(false);
  let error: UiError | null = $state(null);

  async function go() {
    busy = true;
    error = await app.turnOffLinks(cid);
    busy = false;
    if (!error) app.show(null);
  }
</script>

<Modal title="Turn off open invite links?" onclose={() => app.show(null)} describedby="links-off-what">
  <p id="links-off-what">
    Every invite link to {app.communities[cid]?.info.name} that still works stops working, whoever made it. People who
    already joined stay. You can make a new link at any time.
  </p>
  {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
  <div class="row">
    <button type="button" class="btn" data-autofocus onclick={() => app.show(null)}>Cancel</button>
    <button type="button" class="btn danger" disabled={busy} onclick={() => void go()}>Turn them off</button>
  </div>
</Modal>

<style>
  p {
    margin: 0 0 16px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
