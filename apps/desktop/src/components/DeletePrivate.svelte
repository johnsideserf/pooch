<script lang="ts">
  // Deleting a message in a private conversation. There are two ways: for
  // everybody (only your own), and on this device only. What the second one
  // means depends on who has it already, so that is asked first.
  import { api } from '../lib/api';
  import { refOf, type ViewMessage } from '../lib/outbox';
  import { app } from '../lib/state.svelte';
  import type { DeleteHere } from '../lib/types';
  import Modal from './Modal.svelte';

  let { cid, channel, m }: { cid: string; channel: string; m: ViewMessage } = $props();

  /** Null while it is being asked. Without an ID it never went out. */
  let means: DeleteHere | null = $state(null);
  $effect(() => {
    const id = m.id;
    if (!id) {
      means = 'never_sent';
      return;
    }
    void api
      .privateAsk(cid, channel, id)
      .then((x) => (means = x))
      .catch((e) => {
        app.show(null);
        app.error(e);
      });
  });

  const unsent = $derived(means === 'never_sent');
  const here: Record<DeleteHere, string> = {
    never_sent: "Nobody has this yet. It won't be sent.",
    on_its_way: 'the others may still get it, or a change to it.',
    on_its_way_to_yours: 'your other devices may still get it.',
    // (Sent means that the server has it. Who has it already, nobody is told.)
    only_here: 'the others keep it, or still get it.',
  };

  // Closing the dialog takes these with it, so they are read first.
  async function everybody() {
    const ref = refOf(m);
    const at = [cid, channel] as const;
    app.modal = null;
    if (ref) await app.remove(...at, ref);
  }

  async function onlyHere() {
    if (!m.id) return everybody();
    const what = { do: 'delete_here', channel, message: m.id } as const;
    const c = cid;
    app.modal = null;
    await app.privateDo(c, what);
  }
</script>

<Modal title="Delete this message?" onclose={() => app.show(null)} describedby="delete-what">
  <div id="delete-what">
    {#if !m.mine}
      <p>It goes from this device only. The others keep it.</p>
    {:else if unsent}
      <p>{here.never_sent}</p>
    {:else if means}
      <p>
        <strong>For everybody:</strong> it disappears for everyone here as soon as their Pooch hears of it. People who
        already read it may still have a copy.
      </p>
      <p><strong>Only here:</strong> {here[means]}</p>
    {:else}
      <p>One moment…</p>
    {/if}
  </div>
  {#if m.text.trim()}<blockquote>{m.text}</blockquote>{/if}
  <div class="row">
    <button type="button" class="btn" data-autofocus onclick={() => app.show(null)}>Cancel</button>
    {#if !m.mine}
      <button type="button" class="btn danger" disabled={!means} onclick={() => void onlyHere()}>Delete</button>
    {:else if unsent}
      <button type="button" class="btn danger" onclick={() => void onlyHere()}>Delete</button>
    {:else}
      <button type="button" class="btn" disabled={!means} onclick={() => void onlyHere()}>Only here</button>
      <button type="button" class="btn danger" disabled={!means} onclick={() => void everybody()}>For everybody</button>
    {/if}
  </div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  strong {
    font-weight: 600;
  }

  blockquote {
    margin: 0 0 16px;
    padding: 8px 12px;
    background: var(--bg-elev);
    border-radius: 6px;
    max-height: 160px;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
