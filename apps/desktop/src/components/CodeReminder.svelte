<script lang="ts">
  // One quiet line above your name while a recovery code still waits to be
  // saved (spike 17). No pop-up, badge or notification, and it stays away
  // for a few days when it is put off.
  import { app } from '../lib/state.svelte';
  import Icon from './Icon.svelte';

  let { cid }: { cid: string } = $props();
</script>

{#if app.codeReminder(cid)}
  <div class="reminder">
    <button type="button" class="btn link" onclick={() => app.show({ kind: 'save-code', community: cid, why: 'new', then: null })}>
      Save your recovery code
    </button>
    <button type="button" class="icon-btn" aria-label="Remind me later" title="Remind me later" onclick={() => app.codeLater(cid)}>
      <Icon name="x" size={14} />
    </button>
  </div>
{/if}

<style>
  .reminder {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 6px 4px 16px;
    border-top: 1px solid var(--border);
  }

  .btn {
    font-size: 13px;
    text-align: left;
  }

  .icon-btn {
    flex: none;
    width: 26px;
    height: 26px;
  }
</style>
