<script lang="ts">
  // A message's files: pictures as a preview that opens the full one,
  // everything else as a card with a Save button. Nothing is ever opened
  // or run, and only what the Rust side checked is shown as a picture.
  import { altOf, fit, percent } from '../lib/files';
  import { refOf, type ViewMessage } from '../lib/outbox';
  import { app } from '../lib/state.svelte';
  import { api } from '../lib/api';
  import type { FileInfo } from '../lib/types';
  import Icon from './Icon.svelte';

  let { cid, m }: { cid: string; m: ViewMessage } = $props();

  const c = $derived(app.communities[cid]);
  const ref = $derived(refOf(m));

  /** Previews that didn't load, by file ID; the number of tries. */
  let broken = $state<Record<string, boolean>>({});

  function view(f: FileInfo) {
    if (ref) app.show({ kind: 'picture', message: ref, file: f });
  }
</script>

<ul class="files" aria-label="Files">
  <!-- (By place too: a message can name the same file twice.) -->
  {#each m.files as f, i (`${i}/${f.id}`)}
    {const progress = $derived(c?.downloads[f.id])}
    {const saved = $derived(app.savedTo[f.id])}
    <li>
      {#if f.picture && f.preview && ref && !broken[f.id]}
        {const size = $derived(fit(f.dims ?? f.preview, 400, 300))}
        <button type="button" class="picture" aria-label={`${altOf(f)}. Press to enlarge`} title={altOf(f)} onclick={() => view(f)}>
          <img
            src={api.pictureUrl(cid, ref, f.index, 'preview')}
            alt={altOf(f)}
            width={size[0]}
            height={size[1]}
            loading="lazy"
            draggable="false"
            onerror={() => (broken[f.id] = true)}
          />
        </button>
      {:else}
        <div class="card" role="group" aria-label={f.name}>
          <span class="icon"><Icon name={f.picture ? 'picture' : 'file'} size={28} /></span>
          <div class="what">
            <p class="name" title={f.name}>{f.name}</p>
            <!-- The extension again, on its own: "photo.jpg.exe" is an exe. -->
            <p class="meta">{f.kind} · {f.size_words}{f.extension ? ` · .${f.extension}` : ''}</p>
            {#if broken[f.id]}
              <p class="meta">
                The preview couldn't be shown.
                <button type="button" class="btn link" onclick={() => (broken[f.id] = false)}>Try again</button>
              </p>
            {/if}
            {#if app.saving[f.id]}
              <progress max="100" value={progress ? percent(progress) : 0} aria-label={`Getting ${f.name}`}></progress>
            {:else if saved}
              <p class="meta ok">Saved as {saved.name} in {saved.folder}</p>
            {/if}
          </div>
          {#if m.id && ref}
            {#if app.saving[f.id]}
              <button type="button" class="btn" aria-label={`Cancel saving ${f.name}`} onclick={() => void app.stopFile(cid, ref, f)}
                >Cancel</button
              >
            {:else}
              {#if f.picture}
                <button type="button" class="btn" aria-label={`Show ${f.name}`} onclick={() => view(f)}>Show</button>
              {/if}
              <button type="button" class="btn" aria-label={`Save ${f.name}`} onclick={() => void app.saveFile(cid, ref, f)}>
                <Icon name="download" size={16} /> Save
              </button>
            {/if}
          {/if}
        </div>
      {/if}
    </li>
  {/each}
</ul>
{#if m.upload}
  <div class="upload">
    <progress max="100" value={percent(m.upload)} aria-label="Uploading"></progress>
    <button type="button" class="btn link" onclick={() => m.item !== null && void app.discard(cid, m.item)}>Cancel</button>
  </div>
{/if}

<style>
  .files {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 6px;
    margin: 4px 0 2px;
    padding: 0;
    list-style: none;
  }

  li {
    min-width: 0;
    max-width: 100%;
  }

  .picture {
    display: block;
    max-width: 100%;
    border: 0;
    padding: 0;
    border-radius: 8px;
    background: var(--bg-elev);
    cursor: zoom-in;
    overflow: hidden;
  }

  .picture img {
    display: block;
    max-width: 100%;
    height: auto;
    border-radius: 8px;
  }

  .card {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 420px;
    max-width: 100%;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-elev);
  }

  .icon {
    flex: none;
    color: var(--text-muted);
    line-height: 0;
  }

  .what {
    flex: 1;
    min-width: 0;
  }

  p {
    margin: 0;
  }

  .name {
    font-weight: 600;
    color: var(--heading);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .meta {
    font-size: 12px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }

  .meta .btn.link {
    font-size: 12px;
  }

  .ok {
    color: var(--ok);
  }

  .card .btn:not(.link) {
    flex: none;
    padding: 6px 12px;
    min-height: 32px;
    font-size: 13px;
  }

  .what progress {
    margin-top: 6px;
  }

  .upload {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 420px;
    max-width: 100%;
    margin-top: 4px;
  }

  .upload .btn {
    font-size: 12px;
  }
</style>
