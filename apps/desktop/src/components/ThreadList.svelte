<script lang="ts">
  // The threads of a channel or DM (spike 12): those where something
  // happened this week, then the older ones.
  import { onMount } from 'svelte';
  import { app } from '../lib/state.svelte';
  import { byActivity, replyWords, shortWhen, statusName } from '../lib/threads';
  import type { ThreadInfo } from '../lib/types';
  import Icon from './Icon.svelte';

  let { cid, chid }: { cid: string; chid: string } = $props();

  /** Older ones shown at a time. */
  const PAGE = 50;

  const home = $derived(app.home(cid, chid));
  const lists = $derived(byActivity(app.threadsIn(cid, chid)));
  let more = $state(PAGE);
  let close: HTMLButtonElement | undefined = $state();
  let box: HTMLElement | undefined = $state();

  onMount(() => (box?.querySelector<HTMLElement>('.thread') ?? close)?.focus());

  function keys(e: KeyboardEvent) {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
    const all = [...(box?.querySelectorAll<HTMLElement>('.thread') ?? [])];
    const at = all.indexOf(document.activeElement as HTMLElement);
    if (at < 0) return;
    e.preventDefault();
    const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key] ?? at;
    all[Math.max(0, Math.min(all.length - 1, next))]?.focus();
  }
</script>

{#snippet item(t: ThreadInfo)}
  {const unread = $derived(app.unreadThread(cid, t).count > 0)}
  <li>
    <button type="button" class={['thread', { unread }]} onclick={() => app.openThread(cid, t.id)} oncontextmenu={(e) => app.notices.open(e, cid, t.id)}>
      <span class="title">{t.title}{#if unread}<span class="dot" aria-hidden="true"></span><span class="sr-only">, unread</span>{/if}</span>
      <span class="about">
        {#if t.task}<span class="status">{statusName(t.task.status)}</span>{/if}
        {replyWords(t.replies)}{t.last_ts ? ` · ${t.last_by ? app.nameOf(cid, t.last_by) : ''} ${shortWhen(t.last_ts)}` : ''}
      </span>
    </button>
  </li>
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside class="thread-list" aria-label="Threads" bind:this={box} onkeydown={keys}>
  <header>
    <h2>Threads in {home?.label ?? ''}</h2>
    <button type="button" class="icon-btn" aria-label="Close threads" title="Close (Esc)" bind:this={close} onclick={() => app.closeList()}>
      <Icon name="x" size={18} />
    </button>
  </header>
  <div class="body">
    {#if lists.active.length}
      <h3 id="threads-active">Active</h3>
      <ul aria-labelledby="threads-active">
        {#each lists.active as t (t.id)}{@render item(t)}{/each}
      </ul>
    {/if}
    {#if lists.older.length}
      <h3 id="threads-older">Older</h3>
      <ul aria-labelledby="threads-older">
        {#each lists.older.slice(0, more) as t (t.id)}{@render item(t)}{/each}
      </ul>
      {#if lists.older.length > more}
        <button type="button" class="btn more" onclick={() => (more += PAGE)}>Show more</button>
      {/if}
    {/if}
    {#if !lists.active.length && !lists.older.length}
      <p class="hint">No threads here yet. To start one, point at a message and choose “Start a thread”.</p>
    {/if}
  </div>
</aside>

<style>
  .thread-list {
    flex: none;
    width: 320px;
    display: flex;
    flex-direction: column;
    min-height: 0;
    background: var(--bg-sidebar);
  }

  header {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 8px 8px 16px;
    border-bottom: 1px solid var(--border);
  }

  h2 {
    margin: 0;
    min-width: 0;
    font-size: 16px;
    color: var(--heading);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .body {
    flex: 1;
    overflow-y: auto;
    padding: 8px;
  }

  h3 {
    margin: 8px 8px 4px;
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.02em;
    color: var(--text-muted);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .thread {
    display: flex;
    flex-direction: column;
    gap: 2px;
    width: 100%;
    padding: 8px;
    border: 0;
    border-radius: 6px;
    background: none;
    text-align: left;
  }

  .thread:hover {
    background: var(--bg-hover);
  }

  .thread:focus-visible {
    outline-offset: -2px;
  }

  .title {
    overflow-wrap: anywhere;
  }

  .unread .title {
    font-weight: 700;
    color: var(--heading);
  }

  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    margin-left: 6px;
    border-radius: 50%;
    background: var(--accent-text);
  }

  .about {
    font-size: 12px;
    color: var(--text-muted);
  }

  .status {
    display: inline-block;
    margin-right: 4px;
    padding: 0 5px;
    border-radius: 4px;
    background: var(--bg-active);
    color: var(--text);
  }

  .more {
    width: 100%;
    margin-top: 8px;
  }

  .hint {
    padding: 8px;
  }

  @media (max-width: 999px) {
    .thread-list {
      position: absolute;
      inset: 0 0 0 auto;
      z-index: 15;
      max-width: 100%;
      box-shadow: var(--shadow);
    }
  }
</style>
