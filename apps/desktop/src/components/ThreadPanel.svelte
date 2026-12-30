<script lang="ts">
  // A thread beside its channel (spike 12), or over it in a narrow window:
  // its title and task, the message it was started on, what was said, and
  // a message box of its own.
  import { onMount } from 'svelte';
  import { app } from '../lib/state.svelte';
  import type { ThreadInfo } from '../lib/types';
  import Composer from './Composer.svelte';
  import Icon from './Icon.svelte';
  import MessagePane from './MessagePane.svelte';
  import TaskBar from './TaskBar.svelte';

  let { cid, t, dropping = false }: { cid: string; t: ThreadInfo; dropping?: boolean } = $props();

  const out = $derived(app.out(cid));
  /** A string of its own: `t` is a new object with every change to the
   * thread, and the message box must not start over for that. In the moment
   * before the panel closes, `t` can be gone already while the message list
   * still asks: then it is what it was. */
  let lastId = '';
  const chid = $derived.by(() => (lastId = (t as ThreadInfo | null)?.id ?? lastId));
  const quiet = $derived(app.notices.quiet(cid, t.id));
  const home = $derived(app.home(cid, t.id));
  /** The thread itself, or a change to its task, that couldn't be sent. */
  const failed = $derived(
    (app.communities[cid]?.outbox ?? []).filter(
      (e) => e.status.state === 'not_sent' && ((e.kind === 'thread' && e.thread === t.id) || (e.kind === 'task' && e.channel === t.id)),
    ),
  );

  let close: HTMLButtonElement | undefined = $state();
  // With a message box, that takes the focus.
  onMount(() => {
    if (out) close?.focus();
  });
</script>

<aside class="thread-panel" aria-label={`Thread: ${t.title}`}>
  <header>
    <div class="top">
      <span class="glyph" aria-hidden="true"><Icon name="thread" size={18} /></span>
      <div class="names">
        <h2 title={t.title}>{t.title}</h2>
        <p>in {home?.kind === 'dm' ? 'your conversation with ' : ''}{home?.label ?? ''}</p>
      </div>
      {#if !out}
        <button
          type="button"
          class="icon-btn"
          aria-label={`Notifications for this thread${quiet ? ', muted' : ''}`}
          title={quiet ? 'Notifications (muted)' : 'Notifications'}
          aria-haspopup="menu"
          aria-expanded={app.notices.isOpen(cid, chid) ? 'true' : 'false'}
          onclick={(e) => app.notices.open(e, cid, chid, true)}
        >
          <Icon name={quiet ? 'bellOff' : 'bell'} size={18} />
        </button>
      {/if}
      <button type="button" class="icon-btn" aria-label="Close thread" title="Close (Esc)" bind:this={close} onclick={() => app.closeThread()}>
        <Icon name="x" size={18} />
      </button>
    </div>
    <TaskBar {cid} {t} />
    {#each failed as e (e.item)}
      <div class="failed" role="alert">
        <Icon name="alert" size={14} />
        <span>{e.kind === 'thread' ? "This thread wasn't started." : "Your change to the task wasn't sent."} {e.status.state === 'not_sent' ? e.status.reason : ''}</span>
        <button type="button" class="btn link" onclick={() => void app.retry(cid, e.item)}>Retry</button>
        <button type="button" class="btn link" onclick={() => void app.discard(cid, e.item)}>Discard</button>
      </div>
    {/each}
  </header>
  <MessagePane {cid} {chid} />
  {#if !out}<Composer {cid} {chid} />{/if}
  {#if dropping}<div class="drop"><p>Drop files to add them to your reply</p></div>{/if}
</aside>

<style>
  .thread-panel {
    --gutter: 56px;
    --edge: 12px;
    position: relative;
    flex: none;
    width: 400px;
    min-width: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg-main);
    border-left: 1px solid var(--border);
  }

  header {
    flex: none;
    padding: 10px 8px 10px 14px;
    border-bottom: 1px solid var(--border);
  }

  .top {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin-bottom: 8px;
  }

  .glyph {
    color: var(--text-faint);
    padding-top: 2px;
  }

  .names {
    flex: 1;
    min-width: 0;
  }

  h2 {
    margin: 0;
    font-size: 16px;
    color: var(--heading);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .names p {
    margin: 0;
    font-size: 12px;
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .failed {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-top: 8px;
    font-size: 12px;
    color: var(--danger);
  }

  .failed .btn.link {
    font-size: 12px;
  }

  .drop {
    position: absolute;
    inset: 8px;
    z-index: 20;
    display: flex;
    align-items: center;
    justify-content: center;
    pointer-events: none;
    border: 2px dashed var(--accent-text);
    border-radius: 10px;
    background: var(--bg-overlay);
  }

  .drop p {
    margin: 0;
    padding: 12px 20px;
    border-radius: 8px;
    background: var(--bg-popover);
    color: var(--heading);
    font-weight: 600;
  }

  /* Over the messages, which stay as they are behind it (App.svelte). */
  @media (max-width: 1099px) {
    .thread-panel {
      flex: 0 0 100%;
      border-left: 0;
      z-index: 6;
    }
  }
</style>
