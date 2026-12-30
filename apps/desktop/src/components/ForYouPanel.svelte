<script lang="ts">
  // "For you" (spike 13): mentions, replies in threads you're in, tasks you
  // were given and requests that wait for your answer, newest first. From
  // what is on this computer; also from places you muted, because it only
  // shows when you ask for it.
  import { onMount, tick, untrack } from 'svelte';
  import { toUiError } from '../lib/api';
  import { fullTime, stamp } from '../lib/format';
  import { noticeText } from '../lib/notify';
  import { app } from '../lib/state.svelte';
  import type { ForYou, UiError } from '../lib/types';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid }: { cid: string } = $props();

  /** As many as are listed. */
  const MOST = 100;
  /** After messages changed, wait this long before asking again (ms). */
  const CHANGED = 400;

  let list: ForYou[] | null = $state(null);
  let error: UiError | null = $state(null);
  let box: HTMLElement | undefined = $state();
  let close: HTMLButtonElement | undefined = $state();
  // What was new when it opened stays marked until it closes.
  // svelte-ignore state_referenced_locally
  const seen = app.forYouSeen(cid);

  const DID: Record<ForYou['kind'], string> = {
    mention: 'mentioned you',
    reply: 'replied',
    task: 'gave you a task',
    approval: 'needs your answer',
  };

  let run = 0;
  async function load() {
    const mine = ++run;
    try {
      const got = await app.forYou(cid, MOST);
      if (run !== mine) return;
      list = got;
      error = null;
      app.sawForYou(cid);
    } catch (e) {
      if (run === mine) error = toUiError(e);
    }
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  onMount(() => {
    void load()
      .then(tick)
      .then(() => (rows()[0] ?? close)?.focus());
    return () => {
      run = -1;
      clearTimeout(timer);
    };
  });

  let last = untrack(() => app.changed[cid]);
  $effect(() => {
    const now = app.changed[cid];
    if (now === last) return;
    last = now;
    clearTimeout(timer);
    timer = setTimeout(() => void load(), CHANGED);
  });

  const rows = () => [...(box?.querySelectorAll<HTMLElement>('.item') ?? [])];
  const isNew = (f: ForYou) => f.ts > seen && f.ts > (app.prefs.read?.[cid]?.[f.channel.id] ?? 0);

  function where(f: ForYou): string {
    const home = app.home(cid, f.channel.id);
    const label = home?.kind === 'dm' ? 'your direct messages' : (home?.label ?? f.channel.label);
    return f.channel.parent ? `a thread in ${label}` : label;
  }

  function keys(e: KeyboardEvent) {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
    const all = rows();
    const at = all.indexOf(document.activeElement as HTMLElement);
    if (at < 0) return;
    e.preventDefault();
    const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key] ?? at;
    all[Math.max(0, Math.min(all.length - 1, next))]?.focus();
  }

  async function go(f: ForYou) {
    await app.openPlace({ community: cid, channel: f.channel.id, message: f.message });
    // In a narrow window it lies over the messages.
    if (window.innerWidth < 1000) app.closeForYou(false);
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside class="for-you" aria-label="For you" bind:this={box} onkeydown={keys}>
  <header>
    <h2>For you</h2>
    <button type="button" class="icon-btn" aria-label="Close For you" title="Close (Esc)" bind:this={close} onclick={() => app.closeForYou()}>
      <Icon name="x" size={18} />
    </button>
  </header>
  <div class="body">
    {#if error}
      <p class="hint" role="alert">{error.message} <button type="button" class="btn link" onclick={() => void load()}>Try again</button></p>
    {/if}
    {#if list?.length}
      <ul>
        {#each list as f, i (`${f.kind}/${f.message ?? `${f.channel.id}/${i}`}/${f.ts}`)}
          {const fresh = $derived(isNew(f))}
          <li>
            <button type="button" class={['item', { fresh }]} onclick={() => void go(f)}>
              <Avatar {cid} person={f.by} size={32} />
              <span class="words">
                <span class="what"
                  ><strong>{app.who(cid, f.by).name}</strong><NameMarks w={app.who(cid, f.by)} apart />{#if app.who(cid, f.by).tag}<span class="tag">{app.who(cid, f.by).tag}</span>{/if} {DID[f.kind]}{#if fresh}<span class="dot" aria-hidden="true"></span><span class="sr-only">, new</span>{/if}</span
                >
                <span class="text">{noticeText(f.text, (token) => app.mentioned(cid, token))}</span>
                <span class="about">{where(f)} · <time datetime={new Date(f.ts).toISOString()} title={fullTime(f.ts)}>{stamp(f.ts)}</time></span>
              </span>
            </button>
          </li>
        {/each}
      </ul>
    {:else if list}
      <p class="hint">Nothing for you yet. Mentions, replies in your threads and tasks you are given will be listed here.</p>
    {/if}
  </div>
</aside>

<style>
  .for-you {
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
    font-size: 16px;
    color: var(--heading);
  }

  .body {
    flex: 1;
    overflow-y: auto;
    padding: 8px;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .item {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    width: 100%;
    padding: 8px;
    border: 0;
    border-radius: 6px;
    background: none;
    text-align: left;
  }

  .item:hover {
    background: var(--bg-hover);
  }

  .item:focus-visible {
    outline-offset: -2px;
  }

  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 14px;
  }

  .what {
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }

  .what strong {
    color: var(--heading);
  }

  .tag {
    margin-left: 6px;
    font-size: 12px;
  }

  .text {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    overflow-wrap: anywhere;
  }

  .fresh .text {
    font-weight: 600;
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

  .hint {
    padding: 8px;
  }

  @media (max-width: 999px) {
    .for-you {
      position: absolute;
      inset: 0 0 0 auto;
      z-index: 15;
      max-width: 100%;
      box-shadow: var(--shadow);
    }
  }
</style>
