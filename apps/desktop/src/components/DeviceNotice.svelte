<script lang="ts">
  // A device was added to your account or removed from it (spike 16). It
  // stays until you answer, whichever community you're looking at. What
  // the answer is stays on this device.
  import { newsLine, newsTotal, noticeWords } from '../lib/devices';
  import { app } from '../lib/state.svelte';

  let { cid }: { cid: string } = $props();

  /** This many are named here; the rest are counted. */
  const NAMED = 3;

  const news = $derived(app.deviceNews(cid));
  const name = $derived(app.communities[cid]?.info.name ?? '');
  const total = $derived(news ? newsTotal(news) : 0);
  const named = $derived(news && total > 1 ? news.items.slice(0, NAMED) : []);
  const again = $derived(!!news?.items.some((n) => n.again));
  let busy = $state(false);

  async function mine() {
    if (busy) return;
    busy = true;
    await app.answerDevices(cid);
    busy = false;
  }
</script>

{#if news}
  <section class="device-notice" aria-label="Your devices changed">
    <div class="words">
      <p class="text">{noticeWords(news, name)}</p>
      {#if named.length}
        <ul>
          {#each named as n (n.device.id)}<li>{newsLine(n)}</li>{/each}
          {#if total > named.length}<li>and {total - named.length} more</li>{/if}
        </ul>
      {/if}
      {#if again}
        <p class="sub">You may have answered this before: Pooch lost its note of what it told you, so it tells you again.</p>
      {/if}
    </div>
    <div class="buttons">
      <button type="button" class="btn outline" disabled={busy} onclick={() => void mine()}>That was me</button>
      <button
        type="button"
        class="btn primary"
        onclick={() => app.show({ kind: news.items.some((n) => n.by_code) ? 'code-used' : 'not-me', community: cid })}>That wasn't me</button
      >
    </div>
  </section>
{/if}

<style>
  .device-notice {
    flex: none;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px 16px;
    margin: 12px 16px;
    padding: 12px 14px;
    border: 1px solid var(--border);
    border-left: 4px solid var(--accent);
    border-radius: 8px;
    background: var(--bg-elev);
    max-height: 40vh;
    overflow-y: auto;
  }

  .words {
    flex: 1 1 320px;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  p {
    margin: 0;
  }

  .text {
    color: var(--heading);
  }

  ul {
    margin: 6px 0 0;
    padding-left: 18px;
    font-size: 14px;
    color: var(--text);
  }

  .sub {
    margin-top: 6px;
    font-size: 13px;
    color: var(--text-muted);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .btn {
    min-height: 32px;
    padding: 5px 12px;
    font-size: 14px;
  }
</style>
