<script lang="ts">
  // The first press of X: keep Pooch running in the background,
  // or close it? The answer is remembered; Settings changes it.
  // Without an icon in the tray there is no background to go to. Then only
  // a host is asked, and each time: closing takes the community offline.
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  const hosted = $derived(app.hostedNow());
</script>

{#snippet warning()}
  <strong>You host {hosted.join(' and ')} on this computer.</strong> If you close Pooch, nobody can connect until you open it
  again.
{/snippet}

{#if app.tray}
  <Modal title="Keep Pooch running in the background?" onclose={() => app.show(null)} describedby="on-close-what">
    <p id="on-close-what">
      If it keeps running, you still get notifications, and you can open or quit it from its icon next to the clock.
    </p>
    {#if hosted.length}
      <p class="warn">{@render warning()}</p>
    {/if}
    <p class="hint">Pooch remembers your answer. You can change it in Settings.</p>
    <div class="row">
      <button type="button" class="btn" onclick={() => void app.chooseOnClose('close')}>Close Pooch</button>
      <button type="button" class="btn primary" data-autofocus onclick={() => void app.chooseOnClose('keep')}>Keep running</button>
    </div>
  </Modal>
{:else}
  <Modal title="Close Pooch?" onclose={() => app.show(null)} describedby="on-close-host">
    <p id="on-close-host" class="warn">{@render warning()}</p>
    <div class="row">
      <button type="button" class="btn" onclick={() => void app.closeNow()}>Close Pooch</button>
      <button type="button" class="btn primary" data-autofocus onclick={() => app.show(null)}>Keep it open</button>
    </div>
  </Modal>
{/if}

<style>
  p {
    margin: 0 0 14px;
  }

  .warn {
    padding: 10px 12px;
    border-left: 4px solid var(--warn);
    background: var(--bg-elev);
    border-radius: 4px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
