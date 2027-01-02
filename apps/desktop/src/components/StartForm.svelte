<script lang="ts">
  // "Start a community": at most four questions (its name, an icon,
  // whether newcomers see earlier messages, and what to call you). It's
  // hosted on this computer straight away; how far it reaches is shown
  // in plain words afterwards.
  import { onDestroy } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { COMMUNITY_COLORS, COMMUNITY_EMOJI } from '../lib/colors';
  import { reachAction } from '../lib/doctor';
  import { app } from '../lib/state.svelte';
  import type { Created, UiError } from '../lib/types';

  let { oncancel }: { oncancel?: () => void } = $props();

  let name = $state('');
  let color = $state(COMMUNITY_COLORS[0]);
  let emoji: string | null = $state(null);
  let history = $state(true);
  let myName = $state('');
  let busy = $state(false);
  let error: UiError | null = $state(null);
  let done: Created | null = $state(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    if (!name.trim()) {
      error = { code: 'app.bad_name', message: 'Give your community a name.', action: '' };
      return;
    }
    busy = true;
    error = null;
    try {
      done = await api.createCommunity(name.trim(), history, myName.trim() || null);
      // The dialog was closed meanwhile.
      if (gone) add();
    } catch (err) {
      error = toUiError(err);
      if (gone) app.error(err);
    } finally {
      busy = false;
    }
  }

  let gone = false;
  let added = false;
  // It is there and running from the moment it is made, so closing the
  // dialog without the button below must not hide it.
  onDestroy(() => {
    gone = true;
    add();
  });

  function add() {
    if (!done || added) return;
    added = true;
    app.adopt(done.community, { color, emoji: emoji ?? undefined });
    const c = app.communities[done.community.info.id];
    if (c) c.hosting = done.hosting;
  }

  function enter() {
    if (!done) return;
    add();
    app.modal = null;
    // Your recovery code first: nobody can be invited before it is saved.
    void app.offerCode(done.community.info.id, 'new', done.hosting.running ? 'invite' : null);
  }
</script>

{#if done}
  <div class="done" role="status">
    <h2>{done.community.info.name} is ready</h2>
    {#if done.hosting.running && done.hosting.reach?.case === 'same_network_only'}
      <!-- (Nothing is wrong yet, so no warning on the first page.) -->
      <p class="reach">People on your own network can join.</p>
      <p class="hint">For friends elsewhere, your router has to let them in. Connection, in the community's menu, says how.</p>
    {:else if done.hosting.running && done.hosting.reach}
      <p class={['reach', { ok: done.hosting.reach.outside_can_join }]}>{done.hosting.reach.summary}</p>
      <p class="hint">{reachAction(done.hosting.reach)}</p>
    {:else if done.hosting.problem}
      <p class="error-text">Couldn't start hosting: {done.hosting.problem.message}</p>
      <p class="hint">{done.hosting.problem.action}</p>
    {/if}
    <p class="hint">
      It runs on this computer: while Pooch is open here, your friends can chat. Next, save your recovery code. Then you can invite them.
    </p>
    <button type="button" class="btn primary" data-autofocus onclick={enter}>Go to {done.community.info.name}</button>
  </div>
{:else}
  <form onsubmit={submit} novalidate>
    <label class="field">
      <span>Community name</span>
      <input class="input" bind:value={name} maxlength="48" placeholder="Friday games" data-autofocus required />
    </label>

    <fieldset class="field">
      <legend class="label">Icon (optional)</legend>
      <div class="swatches" role="radiogroup" aria-label="Colour">
        {#each COMMUNITY_COLORS as c, i (c)}
          <button
            type="button"
            role="radio"
            class="swatch {c}"
            aria-checked={color === c ? 'true' : 'false'}
            aria-label={`Colour ${i + 1}`}
            onclick={() => (color = c)}
          ></button>
        {/each}
      </div>
      <div class="emoji" role="radiogroup" aria-label="Picture">
        <button type="button" role="radio" aria-checked={emoji === null ? 'true' : 'false'} onclick={() => (emoji = null)}
          >Aa</button
        >
        {#each COMMUNITY_EMOJI as em (em)}
          <button
            type="button"
            role="radio"
            aria-checked={emoji === em ? 'true' : 'false'}
            aria-label={`Picture ${em}`}
            onclick={() => (emoji = em)}>{em}</button
          >
        {/each}
      </div>
      <p class="hint">Only you see this icon for now.</p>
    </fieldset>

    <label class="check">
      <input type="checkbox" bind:checked={history} />
      <span>People who join later can read earlier messages</span>
    </label>

    <div class="field">
      <label class="label" for="start-my-name">Your name (optional)</label>
      <input
        id="start-my-name"
        class="input"
        bind:value={myName}
        maxlength="32"
        placeholder="What should we call you?"
        aria-describedby="start-my-name-hint"
      />
      <span id="start-my-name-hint" class="hint plain">
        Everyone in the community sees it, next to a badge that helps tell people apart. You can change it later.
      </span>
    </div>

    {#if error}
      <p class="error-text" role="alert">{error.message} {error.action}</p>
    {/if}

    <div class="row">
      {#if oncancel}<button type="button" class="btn" onclick={oncancel}>Back</button>{/if}
      <button type="submit" class="btn primary" disabled={busy}>{busy ? 'Starting…' : 'Start community'}</button>
    </div>
  </form>
{/if}

<style>
  fieldset {
    border: 0;
    padding: 0;
    margin: 0 0 16px;
  }

  legend {
    margin-bottom: 6px;
    padding: 0;
  }

  .swatches,
  .emoji {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-bottom: 6px;
  }

  .swatch {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    border: 2px solid transparent;
  }

  .swatch[aria-checked='true'] {
    border-color: var(--heading);
    box-shadow: 0 0 0 2px var(--bg-main) inset;
  }

  .emoji button {
    width: 34px;
    height: 34px;
    border-radius: 8px;
    border: 2px solid transparent;
    background: var(--bg-input);
    font-size: 18px;
  }

  .emoji button[aria-checked='true'] {
    border-color: var(--accent-text);
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 16px;
  }

  .check input {
    width: 18px;
    height: 18px;
    accent-color: var(--accent);
  }

  .plain {
    text-transform: none;
    font-weight: 400;
    letter-spacing: 0;
    font-size: 13px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }

  .done h2 {
    margin: 0 0 8px;
    color: var(--heading);
  }

  .reach {
    font-weight: 600;
    color: var(--warn);
    margin: 0 0 4px;
  }

  .reach.ok {
    color: var(--ok);
  }

  .done .hint {
    margin-bottom: 12px;
  }
</style>
