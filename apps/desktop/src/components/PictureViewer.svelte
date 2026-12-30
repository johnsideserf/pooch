<script lang="ts">
  // A picture, enlarged. The preview stands in while the full one arrives.
  // Escape or a click outside closes it (Modal), and focus goes back to
  // the picture in the message.
  import { api } from '../lib/api';
  import { altOf, fit, percent } from '../lib/files';
  import { app } from '../lib/state.svelte';
  import type { FileInfo, MessageRef } from '../lib/types';
  import Icon from './Icon.svelte';
  import Modal from './Modal.svelte';

  let { cid, message, file }: { cid: string; message: MessageRef; file: FileInfo } = $props();

  let phase = $state<'loading' | 'shown' | 'failed'>('loading');
  let width = $state(window.innerWidth);
  let height = $state(window.innerHeight);

  // Room for the window's edges, the title and the buttons.
  const size = $derived(fit(file.dims ?? file.preview, Math.max(200, width - 88), Math.max(120, height - 200)));
  const progress = $derived(app.communities[cid]?.downloads[file.id]);
  const saved = $derived(app.savedTo[file.id]);
</script>

<svelte:window bind:innerWidth={width} bind:innerHeight={height} />

<Modal title={file.name} onclose={() => app.show(null)} viewer>
  <div class="frame">
    {#if phase === 'failed'}
      <div class="failed" role="alert">
        <Icon name="picture" size={40} />
        <p>Pooch can't show this picture. You can try again, or save it.</p>
        <button type="button" class="btn" onclick={() => (phase = 'loading')}>Try again</button>
      </div>
    {:else}
      {#if phase === 'loading' && file.preview}
        <img src={api.pictureUrl(cid, message, file.index, 'preview')} alt="" width={size[0]} height={size[1]} draggable="false" />
      {/if}
      <img
        class={{ waiting: phase === 'loading' }}
        src={api.pictureUrl(cid, message, file.index, 'full')}
        alt={altOf(file)}
        width={size[0]}
        height={size[1]}
        draggable="false"
        onload={() => (phase = 'shown')}
        onerror={() => (phase = 'failed')}
      />
    {/if}
  </div>
  {#if file.alt?.trim()}<p class="alt">{file.alt}</p>{/if}
  <div class="row">
    <p class="hint" role="status">
      {#if app.saving[file.id]}Saving…{progress ? ` ${percent(progress)}%` : ''}
      {:else if saved}Saved as {saved.name} in {saved.folder}
      {:else if phase === 'loading'}Getting the full picture…{progress ? ` ${percent(progress)}%` : ''}
      {:else}{file.size_words}{/if}
    </p>
    <button
      type="button"
      class="btn"
      disabled={app.saving[file.id] || !('id' in message)}
      onclick={() => void app.saveFile(cid, message, file)}
    >
      <Icon name="download" size={16} /> Save
    </button>
  </div>
</Modal>

<style>
  .frame {
    display: flex;
    justify-content: center;
    min-height: 120px;
  }

  img {
    display: block;
    border-radius: 6px;
    object-fit: contain;
  }

  .waiting {
    display: none;
  }

  .failed {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    min-width: 260px;
    color: var(--text-muted);
  }

  .failed p {
    margin: 0;
  }

  .alt {
    margin: 10px 0 0;
    overflow-wrap: anywhere;
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    margin-top: 12px;
  }

  .hint {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .row .btn {
    flex: none;
  }
</style>
