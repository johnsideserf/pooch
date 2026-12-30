<script lang="ts">
  // What each key does, grouped by where it works. The description comes
  // first and may wrap; the keys are short and never do. Where a key works
  // belongs in the group's title, not among the keys: a long line there
  // once pushed every description out of the window.
  import { isMac, SHORTCUTS } from '../lib/shortcuts';
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  const groups = SHORTCUTS(isMac());
</script>

<Modal title="Keyboard shortcuts" wide onclose={() => app.show(null)}>
  <div class="groups">
    {#each groups as g (g.title)}
      <section aria-label={g.title}>
        <h3>{g.title}</h3>
        <dl>
          {#each g.rows as row (row.what)}
            <div class="row">
              <dt>{row.what}</dt>
              <dd>
                {#each row.keys as combo, i (i)}
                  {#if i}<span class="or">or</span>{/if}
                  <span class="combo">
                    {#each combo as key, n (n)}{#if n}<span class="plus">+</span>{/if}<kbd>{key}</kbd>{/each}
                  </span>
                {/each}
              </dd>
            </div>
          {/each}
        </dl>
      </section>
    {/each}
  </div>
</Modal>

<style>
  section {
    break-inside: avoid;
  }

  section + section {
    margin-top: 14px;
  }

  h3 {
    margin: 0 0 4px;
    font-size: 13px;
    font-weight: 600;
    color: var(--heading);
  }

  dl {
    margin: 0;
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 3px 0;
  }

  dt {
    min-width: 0;
  }

  dd {
    margin: 0;
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .combo {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    white-space: nowrap;
  }

  .plus,
  .or {
    font-size: 12px;
    color: var(--text-muted);
  }

  kbd {
    min-width: 22px;
    padding: 1px 6px;
    text-align: center;
    font: inherit;
    font-size: 12px;
    background: var(--bg-elev);
    border: 1px solid var(--border);
    border-radius: 4px;
  }

  /* In a low window: side by side, so there is still nothing to scroll. */
  @media (max-height: 700px) and (min-width: 700px) {
    .groups {
      columns: 2;
      column-gap: 28px;
    }

    section + section {
      margin-top: 0;
    }

    section {
      padding-bottom: 8px;
    }

    .row {
      gap: 10px;
      padding: 2px 0;
      font-size: 13px;
      line-height: 1.3;
    }
  }
</style>
