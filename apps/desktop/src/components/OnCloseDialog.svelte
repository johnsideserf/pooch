<script lang="ts">
  // The first press of X: keep Pooch running in the background,
  // or close it? The answer is remembered; Settings changes it.
  // Without an icon in the tray there is no background to go to. Then only
  // a host is asked, and each time: closing takes the community offline.
  import { onMount } from 'svelte';
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  const hosted = $derived(app.hostedNow());

  /** How long the question waits without a tray (ms). Logging out closes
   * every window in the same way, and KDE holds the logout up when one is
   * still there after 10 s. */
  const WAIT = 8000;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const stay = () => clearTimeout(timer);

  onMount(() => {
    if (!app.tray) timer = setTimeout(() => void app.closeNow(true), WAIT);
    return stay;
  });
</script>

<!-- Somebody who uses the keyboard here is there, and may take their time. -->
<svelte:window onkeydown={stay} />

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
    <p class="hint">
      Without an answer, Pooch closes by itself after {WAIT / 1000} seconds, so that it doesn't hold up logging out.
      {#if app.unsent.length}Files you haven't sent are lost then.{/if}
    </p>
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
