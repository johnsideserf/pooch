<script lang="ts">
  // One part of Pooch by somebody else, on the "Licences" page. What is in
  // it is only drawn while it is open: there are hundreds of them.
  import type { Notices, Part } from '../lib/licences';

  let { part, texts, oncopy }: { part: Part; texts: Notices['texts']; oncopy: (text: string) => Promise<void> } = $props();

  let open = $state(false);
</script>

<details bind:open>
  <summary>{part.name} {part.version} <span class="licence">{part.licence}</span></summary>
  {#if open}
    <div class="inside">
      {#each part.copyright as line (line)}<p>{line}</p>{/each}
      {#if part.authors.length}<p>Made by {part.authors.join(', ')}</p>{/if}
      {#if part.note}<p>{part.note}</p>{/if}
      <p class="small">Used by the {part.used.replace('; command', '; the command')}</p>
      <p class="small">
        Source code: <span class="address">{part.source}</span>
        <button type="button" class="btn link" onclick={() => void oncopy(part.source)}>Copy address</button>
      </p>
      {#each part.texts as n (n)}
        <details>
          <summary>{texts[n - 1].title.split(' from ')[0]}</summary>
          <pre class="licence-text">{texts[n - 1].text}</pre>
        </details>
      {/each}
    </div>
  {/if}
</details>

<style>
  summary {
    padding: 4px 0;
    cursor: pointer;
    overflow-wrap: anywhere;
  }

  .licence {
    margin-left: 6px;
    font-size: 13px;
    font-weight: 400;
    color: var(--text-muted);
  }

  .inside {
    padding: 2px 0 8px 18px;
  }

  p {
    margin: 0 0 4px;
    overflow-wrap: anywhere;
  }

  .small {
    font-size: 13px;
    color: var(--text-muted);
  }

  .address {
    color: var(--text);
  }
</style>
