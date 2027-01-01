<script lang="ts">
  // The bar above the messages: the channel's name and topic (admins
  // change it right here), the connection in a word, and buttons for the
  // member list, the quick switcher, the keyboard shortcuts and search.
  import { tick } from 'svelte';
  import { connectionWords } from '../lib/connection';
  import { app } from '../lib/state.svelte';
  import Icon from './Icon.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid }: { cid: string } = $props();

  const ch = $derived(app.channel);
  /** Removed or banned (spike 10): the notice below says so; there's no
   * connection to speak of, and nothing wrong with it. */
  const out = $derived(app.out(cid));
  const facts = $derived(out ? null : app.connectionFacts(cid));
  const conn = $derived(facts && connectionWords(facts));
  const dmPeople = $derived(ch?.kind === 'dm' ? ch.members.filter((p) => p.name !== 'you').map((p) => app.who(cid, p)) : []);

  /** Something in one of its threads that you haven't read. */
  const unreadThreads = $derived(
    ch ? app.threadsIn(cid, ch.id).filter((t) => !app.notices.quiet(cid, t.id) && app.unreadThread(cid, t).count > 0).length : 0,
  );

  // The topic: admins click it to change it (Enter saves, Esc cancels).
  let editing = $state(false);
  let draft = $state('');
  let input: HTMLInputElement | undefined = $state();

  async function startTopic() {
    if (!ch?.can_manage || out) return;
    draft = ch.topic;
    editing = true;
    await tick();
    input?.focus();
    input?.select();
  }

  async function saveTopic() {
    if (!ch) return;
    const t = draft.trim();
    if (t === ch.topic) {
      editing = false;
      return;
    }
    if (await app.setTopic(cid, ch.id, t)) editing = false;
  }

  function topicKeys(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      void saveTopic();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      editing = false;
    }
  }

  $effect(() => {
    void ch?.id;
    editing = false;
  });
</script>

<header class="topbar">
  <div class="where">
    <span class="glyph" aria-hidden="true"><Icon name={ch?.kind === 'dm' ? 'at' : 'hash'} size={22} /></span>
    <h1>{ch?.kind === 'dm' ? dmPeople.map((w) => w.name).join(', ') : (ch?.name ?? '')}</h1>
    {#if dmPeople.length === 1}<NameMarks w={dmPeople[0]} />{/if}
    {#if ch?.kind === 'restricted'}
      <span class="chip" title="Only the people in this channel and whoever runs the server can read it"><Icon name="lock" size={12} /> Only some people</span>
    {/if}
    {#if editing}
      <span class="divider" aria-hidden="true"></span>
      <label class="sr-only" for="topic-input">Channel topic</label>
      <input
        id="topic-input"
        class="input topic-input"
        bind:value={draft}
        bind:this={input}
        maxlength="250"
        placeholder="What this channel is for"
        onkeydown={topicKeys}
        onblur={() => (editing = false)}
      />
    {:else if ch?.can_manage && !out && (ch.kind === 'open' || ch.kind === 'restricted')}
      <span class="divider" aria-hidden="true"></span>
      <button
        type="button"
        class={['topic', 'topic-btn', { empty: !ch.topic }]}
        title={ch.topic ? `${ch.topic} (click to change)` : 'Add a topic'}
        aria-label={ch.topic ? `Topic: ${ch.topic}. Change the topic` : 'Add a topic'}
        onclick={() => void startTopic()}>{ch.topic || 'Add a topic'}</button
      >
    {:else if ch?.topic}
      <span class="divider" aria-hidden="true"></span>
      <p class="topic" title={ch.topic}>{ch.topic}</p>
    {/if}
  </div>

  <div class="tools">
    {#if conn && conn.tone !== 'ok'}
      <button
        type="button"
        class="conn {conn.tone}"
        aria-label={conn.short}
        title={[conn.text, conn.more].join(' ').trim()}
        onclick={() => app.show({ kind: 'connection' })}
      >
        <Icon name="signal" size={16} />
        <span class="full">{conn.short}</span>
        <span class="tiny">{conn.tiny}</span>
      </button>
    {/if}
    {#if ch}
      {#if !out}
      <button
        type="button"
        class="icon-btn"
        aria-label={`Notifications${app.notices.quiet(cid, ch.id) ? ', muted' : ''}`}
        title={app.notices.quiet(cid, ch.id) ? 'Notifications (muted)' : 'Notifications'}
        aria-haspopup="menu"
        aria-expanded={app.notices.isOpen(cid, ch.id) ? 'true' : 'false'}
        onclick={(e) => app.notices.open(e, cid, ch.id, true)}
      >
        <Icon name={app.notices.quiet(cid, ch.id) ? 'bellOff' : 'bell'} />
      </button>
      {/if}
      {#if !ch.private}
      <button
        type="button"
        class="icon-btn threads"
        aria-label={unreadThreads ? `Threads, ${unreadThreads} unread` : 'Threads'}
        title="Threads"
        aria-expanded={app.listing ? 'true' : 'false'}
        onclick={() => (app.listing ? app.closeList() : app.openList())}
      >
        <Icon name="thread" />
        {#if unreadThreads}<span class="dot" aria-hidden="true"></span>{/if}
      </button>
      {/if}
      <button
        type="button"
        class="icon-btn"
        aria-label="Task board"
        title={app.board ? 'Back to the messages' : 'Task board'}
        aria-pressed={app.board ? 'true' : 'false'}
        onclick={() => (app.board = !app.board)}
      >
        <Icon name="board" />
      </button>
    {/if}
    <button
      type="button"
      class="icon-btn"
      aria-label="For you"
      title="For you: mentions, replies and tasks"
      aria-expanded={app.forYouOpen && !app.thread && !app.listing ? 'true' : 'false'}
      onclick={() => (app.forYouOpen && !app.thread && !app.listing ? app.closeForYou() : app.openForYou())}
    >
      <Icon name="inbox" />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label="Jump to a channel (Ctrl+K)"
      title="Jump to (Ctrl+K)"
      onclick={() => app.show({ kind: 'switcher' })}
    >
      <Icon name="jump" />
    </button>
    {#if !app.board}
      <button
        type="button"
        class="icon-btn people"
        aria-label="Show members"
        title={app.prefs.hideMembers || app.panel ? 'Show members' : 'Hide members'}
        aria-pressed={app.prefs.hideMembers || app.panel ? 'false' : 'true'}
        onclick={() => app.toggleMembers()}
      >
        <Icon name="users" />
      </button>
    {/if}
    <button
      type="button"
      class="icon-btn keys"
      aria-label="Keyboard shortcuts"
      title="Keyboard shortcuts (Ctrl+/)"
      onclick={() => app.show({ kind: 'shortcuts' })}
    >
      <Icon name="keyboard" />
    </button>
    <button
      type="button"
      class="search"
      aria-label="Search messages (Ctrl+F)"
      title="Search messages (Ctrl+F)"
      aria-expanded={app.searching && !app.thread && !app.listing ? 'true' : 'false'}
      onclick={() => (app.searching && !app.thread && !app.listing ? app.closeSearch() : app.openSearch())}
    >
      Search <Icon name="search" size={16} />
    </button>
  </div>
</header>

<style>
  .topbar {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    height: 48px;
    padding: 0 8px 0 16px;
    border-bottom: 1px solid var(--border);
    gap: 12px;
  }

  .where {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    flex: 1;
  }

  .glyph {
    color: var(--text-faint);
    display: inline-flex;
  }

  h1 {
    margin: 0;
    font-size: 16px;
    color: var(--heading);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 12px;
    color: var(--text-muted);
    background: var(--bg-hover);
    border-radius: 4px;
    padding: 2px 6px;
    white-space: nowrap;
  }

  .divider {
    width: 1px;
    height: 24px;
    background: var(--border);
    margin: 0 4px;
  }

  .topic {
    margin: 0;
    font-size: 14px;
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
    /* It gets what the name leaves over, so the name is cut last. */
    flex: 1 1 0;
    max-width: max-content;
  }

  .topic-btn {
    border: 0;
    background: none;
    padding: 2px 4px;
    border-radius: 4px;
    text-align: left;
  }

  .topic-btn:hover {
    background: var(--bg-hover);
    color: var(--text);
  }

  .topic-btn.empty {
    font-style: italic;
    color: var(--text-faint);
  }

  .topic-input {
    flex: 1;
    min-width: 120px;
    height: 30px;
    padding: 4px 8px;
    font-size: 14px;
  }

  .tools {
    display: flex;
    align-items: center;
    gap: 4px;
  }

  .search {
    display: inline-flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    width: 124px;
    height: 28px;
    margin-left: 4px;
    padding: 0 8px;
    border: 0;
    border-radius: 6px;
    background: var(--bg-input);
    color: var(--text-muted);
    font-size: 14px;
  }

  .search:hover,
  .search[aria-expanded='true'] {
    color: var(--text);
  }

  .conn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    border: 0;
    border-radius: 6px;
    padding: 4px 10px;
    font-size: 13px;
    font-weight: 600;
    background: var(--bg-hover);
  }

  /* A community's name can be long. */
  .conn span {
    max-width: 200px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .conn .tiny {
    display: none;
  }

  .conn.wait {
    color: var(--warn);
  }

  .conn.bad {
    color: var(--danger);
  }

  .threads {
    position: relative;
  }

  .dot {
    position: absolute;
    top: 5px;
    right: 4px;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent-text);
    box-shadow: 0 0 0 2px var(--bg-main);
  }

  /* The members have no room there anyway, and the shortcuts have one of
     their own (Ctrl+/). */
  @media (max-width: 999px) {
    .people,
    .keys,
    .conn .full {
      display: none;
    }

    .conn .tiny {
      display: inline;
    }

    .search {
      width: 88px;
    }

    /* The channel's name matters more than the word "Search". */
    .conn {
      padding: 4px 8px;
    }

    .tools:has(.conn) .search {
      width: 32px;
      font-size: 0;
      gap: 0;
    }
  }

  /* No room for the name and the buttons side by side. */
  @media (max-width: 699px) {
    .topbar {
      flex-wrap: wrap;
      height: auto;
      padding: 8px 8px 4px 16px;
      gap: 0;
    }

    .where {
      flex-basis: 100%;
    }

    .tools {
      margin-left: -8px;
    }

    .search {
      width: 32px;
      font-size: 0;
      gap: 0;
    }
  }
</style>
