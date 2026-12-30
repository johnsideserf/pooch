<script lang="ts">
  // Where you stand with your recovery code in a community (spike 17), and
  // the one thing to do about it. The code itself is never shown here.
  import { codeState } from '../lib/recovery';
  import { app } from '../lib/state.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  const name = $derived(c?.info.name ?? '');
  const now = $derived(c?.code ? codeState(c.code, name) : null);

  function act() {
    if (now?.act === 'save') app.show({ kind: 'save-code', community: cid, why: 'new', then: null });
    else app.show({ kind: 'replace-code', community: cid });
  }
</script>

{#if now && !app.out(cid)}
  <fieldset>
    <legend>Recovery code for {name}</legend>
    <div class="box">
      <div class="words">
        <strong class={now.tone}>{now.title}</strong>
        <span class="more">{now.text}</span>
      </div>
      {#if now.act}
        <button type="button" class={['btn', now.act === 'save' ? 'primary' : 'outline']} onclick={act}>
          {now.act === 'save' ? 'Save my code' : now.act === 'look' ? 'Show' : now.act === 'again' ? 'Try again' : 'Replace my code'}
        </button>
      {/if}
    </div>
  </fieldset>
{/if}

<style>
  fieldset {
    border: 0;
    padding: 0;
    margin: 0 0 20px;
    min-width: 0;
  }

  legend {
    font-weight: 700;
    color: var(--heading);
    margin-bottom: 10px;
  }

  .box {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 10px 12px;
    border-radius: 8px;
    background: var(--bg-elev);
  }

  .words {
    display: flex;
    flex-direction: column;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  strong {
    font-weight: 600;
    color: var(--heading);
  }

  strong.ok {
    color: var(--ok);
  }

  strong.warn {
    color: var(--warn);
  }

  .more {
    font-size: 13px;
    color: var(--text-muted);
  }

  .btn {
    flex: none;
  }
</style>
