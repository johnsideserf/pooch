<script lang="ts">
  // The files waiting in the composer: what each one is, what it may give
  // away, and the choices for it. Nothing is sent until the message is.
  import { tick } from 'svelte';
  import { percent, sizeWords } from '../lib/files';
  import { app } from '../lib/state.svelte';
  import Icon from './Icon.svelte';
  import Preview from './Preview.svelte';

  let { cid, chid, busy }: { cid: string; chid: string; busy: boolean } = $props();

  const list = $derived(app.attached[`${cid}/${chid}`] ?? []);

  /** Trying again wouldn't change these. */
  const HOPELESS = ['file.empty', 'file.too_big'];

  let box: HTMLUListElement | undefined = $state();

  async function remove(key: number, at: number) {
    app.removeAttached(cid, chid, key);
    // Focus goes to the next file's button, or back to the message.
    await tick();
    const left = box?.querySelectorAll<HTMLElement>('.remove') ?? [];
    (left[Math.min(at, left.length - 1)] ?? document.getElementById(app.boxId(cid, chid)))?.focus();
  }
</script>

<ul class="tray" aria-label="Files to send" bind:this={box}>
  {#each list as a, i (a.key)}
    <li class={['item', a.state]}>
      <div class="show">
        {#if a.preview}
          <Preview bytes={a.preview} label={`Preview of ${a.name}`} />
        {:else}
          <Icon name={a.check?.picture ? 'picture' : 'file'} size={40} />
        {/if}
      </div>
      <button
        type="button"
        class="icon-btn remove"
        aria-label={a.state === 'reading' ? `Cancel ${a.name}` : `Remove ${a.name}`}
        title={a.state === 'reading' ? 'Cancel' : 'Remove'}
        disabled={busy}
        onclick={() => void remove(a.key, i)}
      >
        <Icon name="x" size={16} />
      </button>
      <p class="name" title={a.name}>{a.name}</p>
      <p class="meta">{a.check ? `${a.check.kind} · ${a.check.size_words}` : sizeWords(a.size)}</p>
      {#if a.state === 'reading'}
        <progress max="100" value={percent({ done: a.done, total: a.size, complete: false })} aria-label={`Adding ${a.name}`}
        ></progress>
      {:else if a.state === 'failed'}
        <p class="problem">{a.error?.message} {a.error?.action}</p>
        {#if !HOPELESS.includes(a.error?.code ?? '')}
          <button type="button" class="btn link" onclick={() => app.retryAttached(cid, chid, a.key)}>Try again</button>
        {/if}
      {:else}
        {#if a.check?.warning}<p class="warning"><Icon name="alert" size={14} /> <span>{a.check.warning}</span></p>{/if}
        {#if a.check?.picture}
          <label class="sr-only" for={`alt-${a.key}`}>Description of {a.name} (optional)</label>
          <input
            id={`alt-${a.key}`}
            class="input"
            maxlength="500"
            placeholder="Description (optional)"
            title="For people who can't see the picture"
            disabled={busy}
            bind:value={a.alt}
          />
        {/if}
        {#if a.check?.cleanable}
          <label class="keep">
            <input type="checkbox" disabled={busy} bind:checked={a.keepOriginal} aria-describedby={`keep-${a.key}`} />
            Keep original
          </label>
          <p class={['details', { warning: a.keepOriginal }]} id={`keep-${a.key}`}>
            {a.keepOriginal
              ? 'Sent exactly as it is. It may include details such as where it was taken.'
              : 'Hidden details, such as where it was taken, are removed.'}
          </p>
        {/if}
      {/if}
    </li>
  {/each}
</ul>

<style>
  .tray {
    display: flex;
    gap: 8px;
    margin: 0;
    padding: 10px;
    overflow-x: auto;
    list-style: none;
    background: var(--bg-input);
    border-radius: 8px 8px 0 0;
    border-bottom: 1px solid var(--border);
  }

  .item {
    position: relative;
    flex: none;
    width: 196px;
    padding: 8px;
    border-radius: 6px;
    background: var(--bg-main);
  }

  .show {
    display: flex;
    align-items: center;
    justify-content: center;
    height: 112px;
    margin-bottom: 6px;
    color: var(--text-muted);
  }

  .remove {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 28px;
    height: 28px;
    background: var(--bg-popover);
    border: 1px solid var(--border);
    color: var(--text);
  }

  .remove:hover {
    background: var(--danger-bg);
    color: #fff;
  }

  p {
    margin: 0;
    font-size: 12px;
  }

  .name {
    font-size: 13px;
    font-weight: 600;
    color: var(--heading);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .meta,
  .details {
    color: var(--text-muted);
  }

  .problem {
    color: var(--danger);
  }

  .warning {
    color: var(--warn);
  }

  p.warning:not(.details) {
    display: flex;
    gap: 6px;
    margin-top: 6px;
  }

  p.warning :global(svg) {
    flex: none;
    margin-top: 1px;
  }

  .input {
    margin-top: 6px;
    padding: 5px 8px;
    font-size: 13px;
  }

  .keep {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 6px 0 2px;
    font-size: 13px;
  }

  .keep input {
    accent-color: var(--accent);
  }

  .btn.link {
    font-size: 13px;
  }

  progress {
    margin-top: 6px;
  }
</style>
