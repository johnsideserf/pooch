<script lang="ts">
  // A new recovery code in place of one that somebody may have seen (spike
  // 17). The old one works until the community has taken the new one, so
  // waiting, done and refused are three different things to be told.
  import { onDestroy, tick } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { codeProblem, troubleWords, type Trouble } from '../lib/recovery';
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  const name = $derived(c?.info.name ?? '');
  const online = $derived(c?.connection.state === 'online');

  // svelte-ignore state_referenced_locally
  let asked = $state(app.communities[cid]?.code?.replacing?.state === 'waiting');
  let old = $state('');
  let trouble = $state<Trouble | null>(null);
  let busy = $state(false);
  let root = $state<HTMLDivElement>();

  const step = $derived(!asked ? 'enter' : c?.code?.replacing?.state === 'waiting' ? 'waiting' : c?.code?.replacing ? 'refused' : 'done');
  const title = $derived(
    {
      enter: 'Replace your recovery code',
      waiting: `Waiting for ${name}`,
      done: 'Your old code is replaced',
      refused: 'Your code was not replaced',
    }[step],
  );

  onDestroy(() => (old = ''));

  // Each step starts with its main button.
  $effect(() => {
    if (step === 'enter') return;
    void tick().then(() => root?.querySelector<HTMLElement>('[data-autofocus]')?.focus());
  });

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    const what = codeProblem(old);
    trouble = what ? { text: what, next: '', at: 'code' } : null;
    if (!what) {
      busy = true;
      try {
        await api.checkCode(old);
        app.putCode(cid, await api.replaceCode(cid, old));
        old = '';
        asked = true;
      } catch (x) {
        trouble = troubleWords(toUiError(x));
      } finally {
        busy = false;
      }
    }
    if (!trouble) return;
    await tick();
    root?.querySelector<HTMLElement>('input')?.focus();
  }

  const close = () => app.show(null);

  function later() {
    app.codeLater(cid);
    close();
  }

  function save() {
    app.show({ kind: 'save-code', community: cid, why: 'replaced', then: null });
  }

  function again() {
    asked = false;
    void tick().then(() => root?.querySelector<HTMLElement>('input')?.focus());
  }
</script>

<Modal {title} onclose={step === 'done' ? later : close} describedby="replace-code-what">
  <div bind:this={root}>
    {#if step === 'enter'}
      <p id="replace-code-what">Do this if somebody may have seen your code for {name}. You need the old code once more.</p>
      <form onsubmit={submit} novalidate>
        <label class="field">
          <span>Your code now</span>
          <input
            class="input mono"
            bind:value={old}
            autocomplete="off"
            autocapitalize="characters"
            spellcheck="false"
            aria-invalid={trouble?.at === 'code' ? 'true' : undefined}
            aria-describedby={trouble ? 'replace-code-trouble' : undefined}
            data-autofocus
          />
        </label>
        {#if trouble}<p class="error-text" id="replace-code-trouble" role="alert"><strong>{trouble.text}</strong> {trouble.next}</p>{/if}
        <div class="end">
          <button type="button" class="btn" onclick={close}>Cancel</button>
          <button type="submit" class="btn primary" disabled={busy}>{busy ? 'Replacing…' : 'Replace it'}</button>
        </div>
      </form>
    {:else if step === 'waiting'}
      <p id="replace-code-what" role="status">
        <strong>Keep your old code for now.</strong> It works until {name} has taken the new one{online ? '. That usually takes a moment.' : ', and you aren\'t connected right now.'}
      </p>
      <p class="hint">You can close this. Settings shows how far it is.</p>
      <div class="end"><button type="button" class="btn" data-autofocus onclick={close}>Close</button></div>
    {:else if step === 'done'}
      <p id="replace-code-what" role="status">
        {name} has your new code. The old one doesn't work any more. Save the new one now: until you do, it is only on this device.
      </p>
      <div class="end">
        <button type="button" class="btn" onclick={later}>Later</button>
        <button type="button" class="btn primary" data-autofocus onclick={save}>Save my new code</button>
      </div>
    {:else}
      <p id="replace-code-what" role="alert">
        {name} didn't take the new code. The old one may have been used or replaced on another of your devices.
      </p>
      <p class="hint">
        If you did that, use the newest code. If you didn't, somebody else may have your code: tell the owner or an admin of {name}.
      </p>
      <div class="end">
        <button type="button" class="btn" onclick={close}>Close</button>
        <button type="button" class="btn primary" data-autofocus onclick={again}>Try again</button>
      </div>
    {/if}
  </div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  .mono {
    font-family: ui-monospace, 'Cascadia Code', 'DejaVu Sans Mono', Menlo, Consolas, monospace;
    text-transform: uppercase;
  }

  .input[aria-invalid='true'] {
    border-color: var(--danger);
  }

  .end {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }
</style>
