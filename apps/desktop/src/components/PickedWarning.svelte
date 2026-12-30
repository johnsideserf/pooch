<script lang="ts">
  // Under a list where you pick people: what to be careful about with those
  // you picked (spike 14). Nothing at all, mostly.
  import { cautionWords, serious } from '../lib/checks';
  import { app } from '../lib/state.svelte';

  let { cid, picked }: { cid: string; picked: string[] } = $props();

  const careful = $derived(
    (app.communities[cid]?.members ?? [])
      .filter((m) => picked.includes(m.person.id))
      .map((m) => app.who(cid, m.person))
      .filter((w) => serious(w.caution)),
  );
</script>

<div role="status">
  {#each careful as w (w.person.id)}
    <p>
      <strong>{w.name}{w.tag ? ` (${w.tag})` : ''}:</strong>
      {w.caution ? cautionWords(w.caution) : ''}
    </p>
  {/each}
</div>

<style>
  p {
    margin: 0 0 12px;
    padding: 8px 10px;
    border-radius: 6px;
    border-left: 3px solid var(--warn);
    background: var(--bg-elev);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
</style>
