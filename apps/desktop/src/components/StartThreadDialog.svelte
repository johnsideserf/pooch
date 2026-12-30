<script lang="ts">
  // Starting a thread on a message (spike 12): a title, suggested from the
  // message.
  import { onMount, untrack } from 'svelte';
  import { app } from '../lib/state.svelte';
  import { MAX_TITLE, suggestTitle } from '../lib/threads';
  import type { MessageRef, UiError } from '../lib/types';
  import Modal from './Modal.svelte';

  let { cid, channel, root, text }: { cid: string; channel: string; root: MessageRef; text: string } = $props();

  let title = $state(untrack(() => suggestTitle(text)));
  let busy = $state(false);
  let error: UiError | null = $state(null);
  let input: HTMLInputElement | undefined = $state();

  // After the dialog has given it the focus: typing replaces the title.
  onMount(() => queueMicrotask(() => input?.select()));

  async function start(e: SubmitEvent) {
    e.preventDefault();
    if (busy || !title.trim()) return;
    busy = true;
    error = await app.startThread(cid, channel, root, title);
    busy = false;
  }
</script>

<Modal title="Start a thread" onclose={() => app.show(null)}>
  <form onsubmit={start}>
    <label class="field">
      <span>Title</span>
      <input
        class="input"
        bind:value={title}
        bind:this={input}
        maxlength={MAX_TITLE}
        placeholder="What it's about"
        data-autofocus
        aria-describedby="thread-hint"
      />
    </label>
    <p class="hint" id="thread-hint">A side conversation about this message. Whoever can read the message can join in.</p>
    {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
    <div class="row">
      <button type="button" class="btn" onclick={() => app.show(null)}>Cancel</button>
      <button type="submit" class="btn primary" disabled={busy || !title.trim()}>Start thread</button>
    </div>
  </form>
</Modal>

<style>
  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }

  .error-text {
    margin-top: 12px;
  }
</style>
