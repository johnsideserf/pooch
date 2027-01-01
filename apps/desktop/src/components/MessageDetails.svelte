<script lang="ts">
  // More about a private message, for whoever asks.
  import { fullTime } from '../lib/format';
  import type { ViewMessage } from '../lib/outbox';
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  let { cid, m }: { cid: string; m: ViewMessage } = $props();

  const more = $derived([m.mark?.warning, m.mark?.note, ...(m.mark?.details ?? [])].filter((x) => !!x));
</script>

<Modal title="Message details" onclose={() => app.show(null)}>
  <dl>
    <dt>From</dt>
    <dd>{app.nameOf(cid, m.author)}</dd>
    <dt>Written</dt>
    <dd>{fullTime(m.ts)}</dd>
    {#if m.mark && !m.mine}
      <dt>Arrived here</dt>
      <dd>{fullTime(m.mark.arrived)}</dd>
    {/if}
    {#if m.mark?.state}
      <dt>Now</dt>
      <dd>{m.delivery === 'sent' ? 'Sent' : m.delivery === 'sending' ? `Sending… ${m.waiting ?? ''}` : `Not sent. ${m.reason ?? ''}`}</dd>
    {/if}
  </dl>
  {#each more as line (line)}<p>{line}</p>{/each}
  <div class="row">
    <button type="button" class="btn primary" data-autofocus onclick={() => app.show(null)}>OK</button>
  </div>
</Modal>

<style>
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 6px 16px;
    margin: 0 0 16px;
  }

  dt {
    color: var(--text-muted);
  }

  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  p {
    margin: 0 0 12px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
  }
</style>
