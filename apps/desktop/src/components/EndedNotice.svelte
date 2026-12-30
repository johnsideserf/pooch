<script lang="ts">
  // In place of the message box when you were removed or banned (spike 10):
  // what happened, what still works, and after a removal, a way to use a new
  // invite link. Nothing here is a fault, so nothing looks like one.
  import { tick } from 'svelte';
  import { endedWords } from '../lib/moderation';
  import { app } from '../lib/state.svelte';
  import type { UiError } from '../lib/types';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  const how = $derived(c?.ended?.how ?? 'removed');
  const words = $derived(endedWords(how, c?.info.name ?? ''));
  const agents = $derived((c?.members ?? []).filter((m) => m.role !== 'removed' && app.stopped(cid, m) && m.agent_owner?.id === c?.me.person.id));

  let open = $state(false);
  let link = $state('');
  let busy = $state(false);
  let error: UiError | null = $state(null);
  let input: HTMLInputElement | undefined = $state();

  async function show() {
    open = true;
    await tick();
    input?.focus();
  }

  async function join(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    if (!link.trim()) {
      error = { code: 'app.no_link', message: 'Paste the invite link you were sent.', action: '' };
      return;
    }
    busy = true;
    error = null;
    error = await app.rejoin(cid, link.trim());
    busy = false;
  }
</script>

<section class="ended" aria-labelledby="ended-title">
  <h2 id="ended-title">{words.title}</h2>
  <p>
    {words.now}
    {#if agents.length === 1}Your agent {app.nameOf(cid, agents[0].person)} has stopped here too.
    {:else if agents.length}Your agents have stopped here too.{/if}
  </p>
  {#if how === 'removed' && open}
    <form onsubmit={join} novalidate>
      <label class="sr-only" for="ended-link">New invite link</label>
      <input
        id="ended-link"
        class="input"
        bind:value={link}
        bind:this={input}
        placeholder="Paste the new invite link"
        autocomplete="off"
        spellcheck="false"
      />
      <button type="submit" class="btn primary" disabled={busy}>{busy ? 'Joining…' : 'Join again'}</button>
    </form>
    {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
  {/if}
  <div class="row">
    {#if how === 'device_removed' && c?.code?.status !== 'skipped'}
      <button type="button" class="btn" onclick={() => app.show({ kind: 'recover', community: cid })}>Get back in with your code</button>
    {/if}
    {#if how === 'recovered'}
      <span class="was-you">If that was you, go on there.</span>
      <button type="button" class="btn primary" onclick={() => app.show({ kind: 'code-used', community: cid })}>That wasn't me</button>
    {/if}
    {#if how === 'removed' && !open}
      <button type="button" class="btn" onclick={() => void show()}>Use a new invite link</button>
    {/if}
    {#if !busy && how !== 'device_removed' && how !== 'recovered'}
      <button type="button" class="btn link" disabled={c?.checking} onclick={() => void app.checkAgain(cid)}>
        {c?.checking ? 'Checking…' : 'Check if this has changed'}
      </button>
    {/if}
  </div>
</section>

<style>
  .ended {
    flex: none;
    margin: 0 16px 20px;
    padding: 14px 16px;
    border-radius: 8px;
    background: var(--bg-elev);
    border: 1px solid var(--border);
  }

  h2 {
    margin: 0 0 4px;
    font-size: 16px;
    color: var(--heading);
  }

  p {
    margin: 0 0 12px;
    font-size: 14px;
  }

  p:not(.error-text) {
    color: var(--text);
  }

  form {
    display: flex;
    gap: 8px;
    margin: 0 0 10px;
  }

  form .btn {
    flex: none;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 16px;
  }

  .was-you,
  .btn.link {
    font-size: 14px;
  }
</style>
