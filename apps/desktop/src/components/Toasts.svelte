<script lang="ts">
  // Short notes at the bottom of the window ("Link copied."), read out
  // by screen readers; errors stay longer.
  import { app } from '../lib/state.svelte';
</script>

<div class="toasts" role="status" aria-live="polite">
  {#each app.toasts as t (t.id)}
    <div class="toast {t.tone}">
      <span>{t.text}</span>
      <button
        type="button"
        class="close"
        aria-label="Dismiss"
        onclick={() => (app.toasts = app.toasts.filter((x) => x.id !== t.id))}>×</button
      >
    </div>
  {/each}
</div>

<style>
  .toasts {
    position: fixed;
    left: 50%;
    bottom: 24px;
    transform: translateX(-50%);
    z-index: 60;
    display: flex;
    flex-direction: column;
    gap: 8px;
    align-items: center;
    pointer-events: none;
  }

  .toast {
    pointer-events: auto;
    display: flex;
    align-items: center;
    gap: 12px;
    max-width: 560px;
    padding: 10px 12px 10px 16px;
    border-radius: 8px;
    background: var(--bg-popover);
    border: 1px solid var(--border);
    box-shadow: var(--shadow);
    font-size: 14px;
  }

  .toast.error {
    border-color: var(--danger);
  }

  .close {
    border: 0;
    background: none;
    color: var(--text-muted);
    font-size: 18px;
    line-height: 1;
  }
</style>
