<script lang="ts">
  // Who removed, banned, unbanned, re-ranked or deleted messages of whom,
  // newest first (spike 10). It is made from what every member's device
  // holds, so it says that it isn't a secret.
  import { onMount } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { fullTime, stamp } from '../lib/format';
  import { app } from '../lib/state.svelte';
  import type { ModLogEntry, Person, UiError } from '../lib/types';
  import Modal from './Modal.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid }: { cid: string } = $props();

  /** Lines shown at first, and added each time. */
  const STEP = 100;

  let lines: ModLogEntry[] | null = $state(null);
  let error: UiError | null = $state(null);
  let shown = $state(STEP);

  onMount(async () => {
    try {
      lines = await api.moderationLog(cid);
    } catch (e) {
      error = toUiError(e);
    }
  });
</script>

{#snippet who(p: Person)}
  {const w = $derived(app.who(cid, p))}
  <strong>{w.name}</strong><NameMarks {w} apart />{#if w.tag}<span class="tag">{w.tag}</span>{/if}
{/snippet}

<Modal title="Moderation log" onclose={() => app.show(null)} wide>
  {#if error}
    <p class="error-text" role="alert">{error.message} {error.action}</p>
  {:else if !lines}
    <p class="hint" role="status">Looking…</p>
  {:else if !lines.length}
    <p class="none">Nothing yet. Removals, bans, role changes and messages deleted by a moderator show up here.</p>
  {:else}
    <!-- A tab stop, so the arrow keys can scroll it. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="scroll" tabindex="0" role="region" aria-label="What happened, newest first" data-autofocus>
      <ul>
        {#each lines.slice(0, shown) as l (l.id)}
          <li>
            <span class="what">{@render who(l.by)} {l.action} {@render who(l.target)}{l.detail ? ` ${l.detail}` : ''}</span>
            <time datetime={new Date(l.ts).toISOString()} title={fullTime(l.ts)}>{stamp(l.ts)}</time>
          </li>
        {/each}
      </ul>
      {#if lines.length > shown}
        <button type="button" class="btn" onclick={() => (shown += STEP)}>Show earlier</button>
      {/if}
    </div>
  {/if}
  <p class="hint">
    This view is for moderators, but it isn't a secret: what it's made from is on every member's device. Times are as each
    person's own clock had them.
  </p>
</Modal>

<style>
  .scroll {
    max-height: min(420px, calc(100vh - 260px));
    overflow-y: auto;
    margin: 0 0 12px;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 16px;
    padding: 8px 4px;
    border-bottom: 1px solid var(--border);
  }

  li:last-child {
    border-bottom: 0;
  }

  .what {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  strong {
    color: var(--heading);
  }

  .tag {
    margin-left: 4px;
    font-size: 12px;
    color: var(--text-muted);
  }

  time {
    flex: none;
    font-size: 12px;
    color: var(--text-muted);
  }

  .none {
    margin: 0 0 16px;
  }
</style>
