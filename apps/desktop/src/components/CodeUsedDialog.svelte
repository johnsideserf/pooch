<script lang="ts">
  // Somebody else used your recovery code (spike 17): what to do, calmly.
  // This device can't stop them: a code beats every device.
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  const name = $derived(c?.info.name ?? '');
  const owner = $derived(c?.me.role === 'owner');
  const several = $derived(app.order.length > 1);
</script>

<Modal title="If that wasn't you" onclose={() => app.show(null)} wide>
  <p>Somebody has your recovery code, and now your account in {name} too. Pooch can't take it back from here.</p>
  <ol>
    <li><strong>Tell the others now, outside Pooch.</strong> Call them or see them in person. Messages from your account aren't from you any more.</li>
    {#if owner}
      <li>
        <strong>Start a new community together.</strong> You were the owner, so nobody can remove your old account from {name}.
      </li>
    {:else}
      <li><strong>Ask the owner or an admin to ban your old account.</strong> That stops whoever has it.</li>
      <li><strong>Join again with a new invite link.</strong> You will be somebody new there.</li>
    {/if}
    {#if several}
      <li>
        <strong>Look after your other communities.</strong> Each has its own code. If you kept them in the same place, replace them in
        Settings.
      </li>
    {/if}
  </ol>
  <div class="end"><button type="button" class="btn primary" onclick={() => app.show(null)}>OK</button></div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  ol {
    margin: 0;
    padding-left: 22px;
  }

  li {
    margin-bottom: 8px;
  }

  .end {
    display: flex;
    justify-content: flex-end;
    margin-top: 16px;
  }
</style>
