<script lang="ts">
  // What your devices changed in a community, newest first (spike 17): to
  // look through after getting back in, in case somebody else had one. An
  // undo is the ordinary action that does the opposite, with the role you
  // have now, so it shows up in the list as well and can be undone too.
  import { onMount, tick } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { deviceWords } from '../lib/devices';
  import { fullTime, stamp } from '../lib/format';
  import { troubleWords, whyNot } from '../lib/recovery';
  import { app } from '../lib/state.svelte';
  import type { DeviceInfo, MyChange } from '../lib/types';
  import Modal from './Modal.svelte';

  let { cid }: { cid: string } = $props();

  /** Lines shown at first, and added each time. */
  const STEP = 50;

  const name = $derived(app.communities[cid]?.info.name ?? '');
  let all = $state.raw<MyChange[] | null>(null);
  let devices = $state.raw<DeviceInfo[]>([]);
  let shown = $state(STEP);
  let error = $state('');
  let busy = $state<string | null>(null);
  let list = $state<HTMLDivElement>();

  async function load() {
    try {
      all = await api.myChanges(cid);
      error = '';
    } catch (e) {
      say(e);
    }
  }

  function say(e: unknown) {
    const t = troubleWords(toUiError(e));
    error = `${t.text} ${t.next}`.trim();
  }

  onMount(() => {
    void load();
    // Only for their names; without them the short IDs do.
    void api.myDevices(cid).then(
      (d) => (devices = d),
      () => undefined,
    );
  });

  function by(id: string): string {
    const d = devices.find((x) => x.id === id);
    return d?.this_one ? 'This device' : d ? deviceWords(d) : id;
  }

  async function undo(m: MyChange) {
    if (busy) return;
    busy = m.change.id;
    try {
      await api.undoChange(cid, m.change.id);
      await load();
      app.announce(`Undone: ${m.change.what}.`);
    } catch (e) {
      say(e);
    } finally {
      busy = null;
      // The button that had the focus may be gone.
      await tick();
      if (!list?.contains(document.activeElement)) list?.focus();
    }
  }
</script>

<Modal title="What your devices changed" onclose={() => app.show(null)} wide>
  <p>If somebody else had one of your devices, look for things in {name} that you didn't do.</p>
  {#if error}<p class="error-text" role="alert">{error}</p>{/if}
  {#if all?.length}
    <!-- A tab stop, so the arrow keys can scroll it. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="scroll" tabindex="0" role="region" aria-label="Changes, newest first" data-autofocus bind:this={list}>
      <ul>
        {#each all.slice(0, shown) as m (m.change.id)}
          {const why = $derived(whyNot(m.undo))}
          <li>
            <div class="words">
              <span class="what">{m.change.what[0].toUpperCase() + m.change.what.slice(1)}</span>
              <span class="from">{by(m.change.by)}, <time datetime={new Date(m.change.when).toISOString()} title={fullTime(m.change.when)}>{stamp(m.change.when)}</time></span>
              {#if why}<span class="from">{why}</span>{/if}
            </div>
            {#if !why}
              <button type="button" class="btn" disabled={busy !== null} aria-label={`Undo: ${m.change.what}`} onclick={() => void undo(m)}>
                {busy === m.change.id ? 'Undoing…' : 'Undo'}
              </button>
            {/if}
          </li>
        {/each}
      </ul>
      {#if all.length > shown}
        <button type="button" class="btn" onclick={() => (shown += STEP)}>Show earlier</button>
      {/if}
    </div>
    <p class="hint">Dates are what each device's clock said, so they can be wrong. Messages aren't in this list.</p>
  {:else if all}
    <p class="none">Your devices haven't changed anything here.</p>
  {:else if !error}
    <p class="hint" role="status">Looking…</p>
  {/if}
  <div class="end"><button type="button" class="btn primary" onclick={() => app.show(null)}>Done</button></div>
</Modal>

<style>
  p {
    margin: 0 0 10px;
  }

  .scroll {
    max-height: min(420px, calc(100vh - 262px));
    margin: 0 0 10px;
    padding: 2px 12px;
    overflow-y: auto;
    border-radius: 8px;
    background: var(--bg-elev);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 8px 0;
  }

  li + li {
    border-top: 1px solid var(--border);
  }

  .words {
    display: flex;
    flex-direction: column;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .what {
    font-weight: 600;
    color: var(--heading);
  }

  .from {
    font-size: 13px;
    color: var(--text-muted);
  }

  li .btn {
    flex: none;
    min-height: 32px;
    padding: 5px 12px;
    font-size: 14px;
  }

  .none {
    margin: 16px 0;
  }

  .end {
    display: flex;
    justify-content: flex-end;
  }
</style>
