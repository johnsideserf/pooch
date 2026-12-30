<script lang="ts">
  // Your devices in a community (spike 16), to look at: adding and removing
  // one is for the command line. Looking doesn't answer the notice.
  import { api, toUiError } from '../lib/api';
  import { originWords } from '../lib/devices';
  import { app } from '../lib/state.svelte';
  import type { DeviceInfo, UiError } from '../lib/types';

  let { cid }: { cid: string } = $props();

  const name = $derived(app.communities[cid]?.info.name ?? '');
  let all = $state<DeviceInfo[] | null>(null);
  let error = $state<UiError | null>(null);

  async function load() {
    try {
      all = await api.myDevices(cid);
      error = null;
    } catch (e) {
      error = toUiError(e);
    }
  }

  // Also when something changes while this is open.
  $effect(() => {
    void app.communities[cid]?.devices;
    void load();
  });
</script>

<fieldset>
  <legend>Your devices in {name}</legend>
  {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
  {#if all}
    <!-- Scrolls if there are many, so the keyboard has to reach it. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="box" role="region" aria-label={`Your devices in ${name}`} tabindex={all.length > 6 ? 0 : undefined}>
      <ul>
        {#each all as d (d.key)}
          <li>
            <span class="top">
              <strong>{d.id}</strong>
              {#if d.name}<span>“{d.name}”</span>{/if}
              {#if d.this_one}<span class="mark">this one</span>{/if}
              {#if d.new && !d.leaving}<span class="mark new">new</span>{/if}
            </span>
            {#if d.leaving}<span class="leaving">Being removed, waiting for the community</span>{/if}
            <span class="from">{originWords(d)}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
  <p class="hint">
    Names are only on this device. To add or remove one, use the command line: <code>pooch device add</code> or
    <code>pooch device remove</code>.
  </p>
  {#if !app.out(cid)}
    <p class="look">
      <button type="button" class="btn link" onclick={() => app.show({ kind: 'my-changes', community: cid })}>What your devices changed</button>
    </p>
  {/if}
</fieldset>

<style>
  fieldset {
    border: 0;
    padding: 0;
    margin: 0 0 20px;
    min-width: 0;
  }

  legend {
    font-weight: 700;
    color: var(--heading);
    margin-bottom: 10px;
  }

  .box {
    max-height: 280px;
    overflow-y: auto;
    margin-bottom: 8px;
    border-radius: 8px;
    background: var(--bg-elev);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 4px 12px;
  }

  li {
    display: flex;
    flex-direction: column;
    padding: 7px 0;
    overflow-wrap: anywhere;
  }

  li + li {
    border-top: 1px solid var(--border);
  }

  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  strong {
    font-weight: 600;
    color: var(--heading);
  }

  .from {
    font-size: 13px;
    color: var(--text-muted);
  }

  .leaving {
    font-size: 13px;
    color: var(--warn);
  }

  .look {
    margin: 8px 0 0;
    font-size: 14px;
  }

  .mark {
    padding: 1px 8px;
    border-radius: 10px;
    font-size: 12px;
    background: var(--bg-active);
    color: var(--text);
  }

  .mark.new {
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
</style>
