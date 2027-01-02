<script lang="ts">
  // "Join with a link": paste the link a friend sent, optionally say what
  // to call you (your signed profile name there), and you're in.
  import { api, toUiError } from '../lib/api';
  import { app } from '../lib/state.svelte';
  import type { UiError } from '../lib/types';

  let { oncancel, onrecover }: { oncancel?: () => void; onrecover?: () => void } = $props();

  let link = $state('');
  let myName = $state('');
  let busy = $state(false);
  let error: UiError | null = $state(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    if (!link.trim()) {
      error = { code: 'app.no_link', message: 'Paste the invite link you were sent.', action: '' };
      return;
    }
    busy = true;
    error = null;
    try {
      const before = app.communities;
      const was = Object.fromEntries(Object.values(before).map((c) => [c.info.id, c.ended ? 'ended' : c.connection.state]));
      const s = await api.joinCommunity(link.trim(), myName.trim() || null);
      const then = was[s.info.id];
      if (then === 'ended') app.communities[s.info.id].ended = null;
      app.adopt(s);
      app.modal = null;
      if (then === 'ended') {
        app.toast(`You're back in ${s.info.name}.`);
        return;
      }
      if (then === 'online') {
        // (If the host has just gone, this computer may not know it yet.)
        app.toast(`You're connected to ${s.info.name} already, so the link wasn't used. If you lose the connection, paste it again.`);
        return;
      }
      if (then) {
        app.toast(`You're connected to ${s.info.name}. You were in already, so only the host's address was taken from the link.`);
        return;
      }
      app.toast(`You joined ${s.info.name}.`);
      void app.offerCode(s.info.id, 'new', null);
    } catch (err) {
      error = toUiError(err);
    } finally {
      busy = false;
    }
  }
</script>

<form onsubmit={submit} novalidate>
  <label class="field">
    <span>Invite link</span>
    <input
      class="input"
      bind:value={link}
      placeholder="https://pooch.chat/i#…"
      autocomplete="off"
      spellcheck="false"
      data-autofocus
      required
    />
  </label>
  <div class="field">
    <label class="label" for="join-my-name">Your name (optional)</label>
    <input
      id="join-my-name"
      class="input"
      bind:value={myName}
      maxlength="32"
      placeholder="What should we call you?"
      aria-describedby="join-my-name-hint"
    />
    <span id="join-my-name-hint" class="hint plain">
      Everyone in the community sees it, next to a badge that helps tell people apart. You can change it later.
    </span>
  </div>

  {#if busy}
    <p class="hint" role="status">Joining… this can take a few seconds.</p>
  {/if}
  {#if error}
    <p class="error-text" role="alert">{error.message} {error.action}</p>
  {/if}
  {#if onrecover && !busy}
    <p class="hint">
      {#if app.order.length}
        If you're already in the community here, you stay who you are: only the host's new address is taken from the link.
      {/if}
      Were you in it on another computer? Joining makes you somebody new.
      <button type="button" class="btn link" onclick={onrecover}>Get back in with your code</button>
    </p>
  {/if}

  <div class="row">
    {#if oncancel}<button type="button" class="btn" onclick={oncancel}>Back</button>{/if}
    <button type="submit" class="btn primary" disabled={busy}>{busy ? 'Joining…' : 'Join'}</button>
  </div>
</form>

<style>
  .plain {
    text-transform: none;
    font-weight: 400;
    letter-spacing: 0;
    font-size: 13px;
  }

  .hint .btn.link {
    font-size: 13px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 12px;
  }
</style>
