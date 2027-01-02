<script lang="ts">
  // For a host whose router doesn't open the ports by itself: open them by
  // hand, and say here where people find this computer. Nobody here can
  // check that, so it says so.
  import { untrack } from 'svelte';
  import { app } from '../lib/state.svelte';
  import type { HostReach } from '../lib/types';

  let { cid, reach }: { cid: string; reach: HostReach } = $props();

  const kept = $derived(reach.public_address ?? '');
  let address = $state(untrack(() => reach.public_address ?? ''));
  let busy = $state(false);

  async function save(to: string | null) {
    busy = true;
    if (await app.setPublicAddress(cid, to)) {
      address = to ?? '';
      app.toast(to ? 'Saved. Make a new invite link for people outside your network.' : 'Removed.');
    }
    busy = false;
  }

  function submit(e: SubmitEvent) {
    e.preventDefault();
    void save(address.trim());
  }
</script>

<form onsubmit={submit}>
  <h4>Ports opened by hand</h4>
  <p class="hint">
    You can open both ports in your router's settings yourself, each to the same port on this computer, and enter the router's public
    address here. It goes into new invite links, and to everyone who is connected.
  </p>
  <p class="hint">Pooch can't check whether it works from outside. If the address changes, enter the new one.</p>
  {#if kept && reach.case !== 'address_entered'}
    <p class="hint">{kept} isn't used right now, because people can reach this computer without it.</p>
  {/if}
  <div class="row">
    <label>
      <span>Public address</span>
      <input class="input" bind:value={address} placeholder="81.2.3.4" autocomplete="off" spellcheck="false" />
    </label>
    <button type="submit" class="btn" disabled={busy || !address.trim() || address.trim() === kept}>Save</button>
    {#if kept}<button type="button" class="btn" disabled={busy} onclick={() => void save(null)}>Remove</button>{/if}
  </div>
</form>

<style>
  form {
    margin: 16px 0;
  }

  h4 {
    margin: 0 0 4px;
    font-size: 14px;
    color: var(--heading);
  }

  .hint {
    margin: 0 0 8px;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 10px;
  }

  label {
    flex: 1 1 160px;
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
</style>
