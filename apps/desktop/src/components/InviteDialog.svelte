<script lang="ts">
  // Make an invite link: how long it works and for how many people, in
  // plain words, and a button to copy it.
  import { onMount } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { inviteLimits } from '../lib/format';
  import { app } from '../lib/state.svelte';
  import type { Invite, UiError } from '../lib/types';
  import Modal from './Modal.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  let days = $state(7);
  let uses: number | null = $state(5);
  let busy = $state(false);
  let invite: Invite | null = $state(null);
  let error: UiError | null = $state(null);
  let copied = $state(false);
  /** Nobody can be invited before the owner has saved their recovery code
   * (spike 17): a rule of the community's server, said here instead of a
   * link. Known from the start if possible, so that the dialog opens with
   * its button focused. */
  // svelte-ignore state_referenced_locally
  let first = $state(!!c?.code?.must && (c.code.status === 'waiting' || c.code.status === 'on_its_way' || !c.code.heard));
  const mine = $derived(c?.me.role === 'owner');
  const unsaved = $derived(c?.code?.status !== 'saved');

  // Saved, and the community has only now heard it: the link comes by
  // itself. (Once for each piece of news.)
  let tried = 0;
  $effect(() => {
    const code = c?.code;
    if (!first || busy || !code || code.status !== 'saved' || !code.heard || code.turn === tried) return;
    tried = code.turn;
    void make();
  });

  async function make() {
    busy = true;
    error = null;
    copied = false;
    try {
      invite = await api.createInvite(cid, days, uses);
      first = false;
    } catch (e) {
      const x = toUiError(e);
      if (x.code === 'invite.save_code_first') {
        await app.refreshCode(cid);
        first = true;
      } else error = x;
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    if (!first) void make();
  });

  async function copy() {
    if (!invite) return;
    try {
      await navigator.clipboard.writeText(invite.link);
      copied = true;
    } catch {
      app.toast("Couldn't copy the link. Select it and copy it yourself.", 'error');
    }
  }

  const close = () => app.show(null);
  const reachNote = $derived(
    c?.hosting?.running && c.hosting.reach && !c.hosting.reach.outside_can_join
      ? 'Heads up: right now only people on your network can use it. See Connection for what to do.'
      : null,
  );
</script>

<Modal title={`Invite friends to ${c?.info.name ?? ''}`} onclose={close}>
  {#if first}
    <div class="first" role="status">
      {#if mine && unsaved}
        <p><strong>Save your recovery code first.</strong></p>
        <p>
          You own {c?.info.name}. If you lost your devices without the code, nobody could run it any more. That's why you save it before
          anybody else comes in. It takes a minute.
        </p>
      {:else if mine}
        <p><strong>Almost there.</strong></p>
        <p>
          Your recovery code is saved, but the community doesn't know that yet. The link shows up here as soon as it does.
          {#if c?.connection.state !== 'online'}You aren't connected to it right now.{/if}
        </p>
      {:else}
        <p><strong>Nobody can be invited yet.</strong></p>
        <p>The owner of {c?.info.name} has to save their recovery code first. Ask them to do that in Pooch, then try again.</p>
      {/if}
    </div>
    <div class="end">
      <button type="button" class="btn" onclick={close}>Not now</button>
      {#if mine && unsaved}
        <button
          type="button"
          class="btn primary"
          data-autofocus
          onclick={() => app.show({ kind: 'save-code', community: cid, why: 'new', then: 'invite' })}>Save my code</button
        >
      {:else}
        <button type="button" class="btn primary" disabled={busy} onclick={() => void make()}>Try again</button>
      {/if}
    </div>
  {:else}
  <p class="hint">Send this link to the people you want to invite. Anyone with the link can join, so send it privately.</p>

  <div class="link-row">
    <label class="sr-only" for="invite-link">Invite link</label>
    <input id="invite-link" class="input" readonly value={invite?.link ?? (busy ? 'Making a link…' : '')} onfocus={(e) => e.currentTarget.select()} data-autofocus />
    <button type="button" class="btn primary" disabled={!invite || busy} onclick={() => void copy()}>
      {copied ? 'Copied' : 'Copy'}
    </button>
  </div>
  {#if invite}
    <p class="limits" role="status">{inviteLimits(invite.days, invite.uses)}</p>
  {/if}
  {#if reachNote}<p class="warn">{reachNote}</p>{/if}
  {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}

  <div class="opts">
    <label class="field">
      <span>Works for</span>
      <select class="input" bind:value={days} onchange={() => void make()}>
        <option value={1}>1 day</option>
        <option value={7}>7 days</option>
        <option value={30}>30 days</option>
      </select>
    </label>
    <label class="field">
      <span>How many people</span>
      <select class="input" bind:value={uses} onchange={() => void make()}>
        <option value={1}>1 person</option>
        <option value={5}>5 people</option>
        <option value={25}>25 people</option>
        <option value={null}>No limit</option>
      </select>
    </label>
  </div>
  <p class="hint">Changing these makes a new link; links you already sent keep working until they run out.</p>
  {#if app.moderates(cid)}
    <p class="hint off">
      <button type="button" class="btn link" onclick={() => app.show({ kind: 'links-off' })}>Turn off all open invite links</button>
    </p>
  {/if}
  {/if}
</Modal>

<style>
  .first p {
    margin: 0 0 10px;
  }

  .end {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }

  .link-row {
    display: flex;
    gap: 8px;
    margin: 12px 0 6px;
  }

  .link-row .input {
    font-family: ui-monospace, monospace;
    font-size: 13px;
  }

  .limits {
    margin: 0 0 12px;
    font-size: 14px;
    color: var(--text);
  }

  .warn {
    color: var(--warn);
    font-size: 14px;
  }

  .off {
    margin-top: 12px;
  }

  .opts {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
    margin-top: 12px;
  }
</style>
