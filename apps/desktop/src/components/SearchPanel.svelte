<script lang="ts">
  // The search panel, beside the messages (spike 11). It looks through the
  // messages on this computer: nothing about a search is sent or saved, and
  // what was typed here is gone when the panel closes.
  //
  // Three filters, as controls here or typed: from:ana, in:general,
  // has:file. A name that could be more than one person is asked about,
  // with everyone's badge, never guessed.
  import { onMount, tick, untrack } from 'svelte';
  import { toUiError } from '../lib/api';
  import { cautionFlag, spoken } from '../lib/checks';
  import { fullTime, stamp } from '../lib/format';
  import { app } from '../lib/state.svelte';
  import type { MemberInfo, Person, Piece, SearchHit, SearchPage, SearchPlace, UiError } from '../lib/types';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid }: { cid: string } = $props();

  /** Results asked for at a time. */
  const PAGE = 25;
  /** Wait this long after a key before searching (ms). */
  const TYPING = 200;
  /** ... and after messages changed. */
  const CHANGED = 400;
  /** "Searching…" only shows if it takes longer than this. */
  const SLOW = 250;

  const c = $derived(app.communities[cid]);

  let text = $state('');
  let from = $state('');
  let channel = $state('');
  let files = $state(false);

  let page = $state<SearchPage | null>(null);
  let hits: SearchHit[] = $state([]);
  let next: SearchPlace | null = $state(null);
  let error: UiError | null = $state(null);
  let slow = $state(false);
  let input: HTMLInputElement | undefined = $state();
  let list: HTMLOListElement | undefined = $state();

  const asked = $derived(!!(text.trim() || from || channel || files));
  /** The first filter that isn't clear. */
  const unclear = $derived(page?.filters.find((f) => !f.clear) ?? null);
  /** Typed filters that are: say who or what they were taken for. */
  const understood = $derived((page?.filters ?? []).filter((f) => f.clear && f.kind !== 'has_file'));

  $effect(() => {
    void app.searchFocus;
    void tick().then(() => {
      input?.focus();
      input?.select();
    });
  });

  let run = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  onMount(() => () => {
    run = -1;
    clearTimeout(timer);
  });

  /** Searches again and shows at least `want` results, if there are. */
  async function search(want: number) {
    clearTimeout(timer);
    const mine = ++run;
    const current = () => run === mine;
    if (!asked) {
      page = null;
      hits = [];
      next = null;
      error = null;
      return;
    }
    const wait = setTimeout(() => current() && (slow = true), SLOW);
    try {
      let got: SearchHit[] = [];
      let last: SearchPage | null = null;
      let before: SearchPlace | null = null;
      do {
        last = await ask(before);
        if (!current()) return;
        got = [...got, ...last.hits];
        before = last.next;
      } while (before && got.length < want);
      const news = page?.found !== last.found || !page.searched;
      page = last;
      hits = got;
      next = before;
      error = null;
      if (last.searched && news) app.announce(last.found ? `${foundWords(last.found)}.` : 'Nothing found.');
    } catch (e) {
      if (current()) error = toUiError(e);
    } finally {
      clearTimeout(wait);
      if (current()) slow = false;
    }
  }

  const ask = (before: SearchPlace | null) =>
    app.search(cid, { text, from: from ? [from] : [], channels: channel ? [channel] : [], files, before, limit: PAGE });

  // What is asked for changed: a moment after the last key.
  $effect(() => {
    void [text, from, channel, files];
    untrack(() => {
      clearTimeout(timer);
      timer = setTimeout(() => void search(PAGE), asked ? TYPING : 0);
    });
  });

  // Messages came, were edited or deleted: the results follow.
  let seen = untrack(() => app.changed[cid]);
  $effect(() => {
    const now = app.changed[cid];
    if (now === seen) return;
    seen = now;
    untrack(() => {
      if (!asked) return;
      clearTimeout(timer);
      timer = setTimeout(() => void search(hits.length), CHANGED);
    });
  });

  let loadingMore = false;
  async function more() {
    if (!next || loadingMore) return;
    loadingMore = true;
    const mine = run;
    try {
      const p = await ask(next);
      if (run !== mine) return;
      const have = new Set(hits.map((h) => h.id));
      hits = [...hits, ...p.hits.filter((h) => !have.has(h.id))];
      next = p.next;
    } catch (e) {
      if (run === mine) error = toUiError(e);
    } finally {
      loadingMore = false;
    }
  }

  function onscroll(e: Event) {
    const el = e.currentTarget as HTMLElement;
    if (el.scrollHeight - el.scrollTop - el.clientHeight < 400) void more();
  }

  function rows(): HTMLElement[] {
    return [...(list?.querySelectorAll<HTMLElement>('.hit') ?? [])];
  }

  async function inputKeys(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      // Not waiting for the pause after typing.
      await search(PAGE);
      await tick();
      rows()[0]?.focus();
    } else if (e.key === 'ArrowDown' && hits.length) {
      e.preventDefault();
      rows()[0]?.focus();
    }
  }

  function listKeys(e: KeyboardEvent) {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
    const all = rows();
    const at = all.indexOf(document.activeElement as HTMLElement);
    if (at < 0) return;
    e.preventDefault();
    if (e.key === 'ArrowUp' && at === 0) {
      input?.focus();
      return;
    }
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key] ?? at;
    all[Math.min(to, all.length - 1)].focus();
    if (to >= all.length - 3) void more();
  }

  async function go(h: SearchHit) {
    const there = await app.goTo(cid, h.channel, h.id);
    // Where the panel lies over the messages it would hide this one.
    if (there && window.innerWidth < 1000) app.closeSearch(false);
  }

  /** Takes someone or somewhere for a typed name. */
  function choose(id: string) {
    if (!unclear) return;
    const { kind, rest } = unclear;
    if (kind === 'from') from = id;
    else channel = id;
    text = rest;
    input?.focus();
  }

  /** The names to choose from: with everything that tells two alike apart. */
  function personOption(m: MemberInfo): string {
    const w = app.who(cid, m.person);
    const name = m.is_you ? `${w.name} (you)` : w.name;
    return [name, w.badge?.emoji, w.tag, w.check?.matched && '(checked by you)', w.caution && `(${cautionFlag(w.caution)})`].filter(Boolean).join(' ');
  }
  const people = $derived(
    [...(c?.members ?? [])].sort((a, b) => app.who(cid, a.person).name.localeCompare(app.who(cid, b.person).name)),
  );
  const places = $derived(app.navOrder(cid));
  function placeName(id: string, label: string): string {
    const ch = c?.channels.find((x) => x.id === id);
    if (ch?.kind !== 'dm') return label;
    const others = ch.members.filter((p) => p.name !== 'you').map((p) => app.nameOf(cid, p));
    return `@${others.join(', @') || 'you'}`;
  }

  const foundWords = (n: number) => (n === 1 ? '1 message' : `${n.toLocaleString()} messages`);
  const plain = (p: Piece[]) => p.map((x) => x.text).join('');
  function hitLabel(h: SearchHit, who: ReturnType<typeof app.who>): string {
    const by = `${who.name}${who.tag ? `, ${who.tag}` : ''}${spoken(who)}, ${placeName(h.channel.id, h.channel.label)}, ${stamp(h.ts)}`;
    if (h.flagged) return `${by}: written while being removed`;
    const what = [plain(h.text), ...h.files.map(plain)].filter(Boolean).join(', ');
    return `${by}: ${what}`;
  }
</script>

{#snippet marked(pieces: Piece[])}
  {#each pieces as p, i (i)}{#if p.hit}<mark>{p.text}</mark>{:else}{p.text}{/if}{/each}
{/snippet}

{#snippet whois(p: Person)}
  {const w = $derived(app.who(cid, p))}
  <span class="name">{w.name}</span>
  <NameMarks {w} />
  {#if w.agent}<span class="badge">Agent</span>{/if}
  {#if w.tag}<span class="tag">{w.tag}</span>{/if}
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside class="search-panel" aria-label="Search">
  <div class="top" role="search">
    <div class="box">
      <Icon name="search" size={16} />
      <input
        type="text"
        aria-label="Search messages"
        placeholder={`Search ${c?.info.name ?? ''}`}
        autocomplete="off"
        spellcheck="false"
        maxlength="200"
        bind:value={text}
        bind:this={input}
        onkeydown={(e) => void inputKeys(e)}
      />
      <button type="button" class="icon-btn" aria-label="Close search" title="Close (Esc)" onclick={() => app.closeSearch()}>
        <Icon name="x" size={18} />
      </button>
    </div>
    <div class="filters">
      <label>
        <span>From</span>
        <select class="input" bind:value={from}>
          <option value="">Anyone</option>
          {#each people as m (m.person.id)}<option value={m.person.id}>{personOption(m)}</option>{/each}
        </select>
      </label>
      <label>
        <span>In</span>
        <select class="input" bind:value={channel}>
          <option value="">Everywhere</option>
          {#each places as ch (ch.id)}<option value={ch.id}>{placeName(ch.id, ch.label)}</option>{/each}
        </select>
      </label>
      <label class="check"><input type="checkbox" bind:checked={files} /> Has a file</label>
    </div>
  </div>

  <div class="results" {onscroll}>
    {#if error}
      <p class="note error" role="alert">{error.message} {error.action}</p>
    {:else if !asked}
      <div class="empty">
        <p class="lead">Find messages, and files by their name.</p>
        <p>Searching happens on this computer. Nobody can see what you look for.</p>
        <p class="tips">
          You can also type <kbd>from:ana</kbd>, <kbd>in:general</kbd> or <kbd>has:file</kbd>, and put
          <kbd>"exact words"</kbd> in quotes.
        </p>
      </div>
    {:else if unclear}
      <div class="empty">
        {#if unclear.people.length}
          <p class="lead">Which “{unclear.value}” do you mean?</p>
          <ul class="choices">
            {#each unclear.people as p (p.id)}
              <li>
                <button type="button" onclick={() => choose(p.id)}><Avatar {cid} person={p} size={32} />{@render whois(p)}</button>
              </li>
            {/each}
          </ul>
        {:else if unclear.channels.length}
          <p class="lead">Which “{unclear.value}” do you mean?</p>
          <ul class="choices">
            {#each unclear.channels as ch (ch.id)}
              <li><button type="button" onclick={() => choose(ch.id)}>{placeName(ch.id, ch.label)}</button></li>
            {/each}
          </ul>
        {:else if unclear.kind === 'from'}
          <p class="lead">Nobody here is called “{unclear.value}”.</p>
        {:else}
          <p class="lead">There's no channel called “{unclear.value}” that you can read.</p>
        {/if}
      </div>
    {:else if page?.searched}
      {#if understood.length}
        <p class="note">
          {#each understood as f, i (i)}
            <span class="as">
              {#if f.kind === 'from'}From {@render whois(f.people[0])}{:else}In <span class="name"
                  >{placeName(f.channels[0].id, f.channels[0].label)}</span
                >{/if}
            </span>
          {/each}
        </p>
      {/if}
      {#if page.found}
        <h2>{foundWords(page.found)}</h2>
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <ol bind:this={list} aria-label="Results" onkeydown={listKeys}>
          {#each hits as h (h.id)}
            {const who = $derived(app.who(cid, h.author))}
            <li>
              <button type="button" class="hit" aria-label={hitLabel(h, who)} onclick={() => void go(h)}>
                <span class="place">{placeName(h.channel.id, h.channel.label)}</span>
                <span class="line">
                  <Avatar {cid} person={h.author} size={32} />
                  <span class="what">
                    <span class="meta">
                      {@render whois(h.author)}
                      <time datetime={new Date(h.ts).toISOString()} title={fullTime(h.ts)}>{stamp(h.ts)}</time>
                    </span>
                    {#if h.flagged}
                      <span class="text quiet">Written while its author was being removed from the community.</span>
                    {:else if h.text.length}
                      <span class="text">{@render marked(h.text)}</span>
                    {/if}
                    {#each h.files as f, i (i)}
                      <span class="file"><Icon name="file" size={14} /> <span>{@render marked(f)}</span></span>
                    {/each}
                    {#if h.pending}<span class="quiet small">Pending</span>{/if}
                  </span>
                </span>
              </button>
            </li>
          {/each}
        </ol>
        {#if next}<button type="button" class="btn more" onclick={() => void more()}>Show more</button>{/if}
      {:else}
        <div class="empty">
          <p class="lead">Nothing found.</p>
          <p>Try fewer words, or the start of a word.</p>
        </div>
      {/if}
      {#if page.missing}
        <p class="note">Some messages haven't reached this computer yet, so they weren't searched.</p>
      {/if}
      {#if page.unreadable}
        <p class="note">
          {page.unreadable === 1
            ? "1 message can't be read on this computer, so it wasn't searched."
            : `${page.unreadable} messages can't be read on this computer, so they weren't searched.`}
        </p>
      {/if}
    {:else if slow}
      <p class="note" role="status">Searching…</p>
    {/if}
  </div>
</aside>

<style>
  .search-panel {
    flex: none;
    width: 400px;
    display: flex;
    flex-direction: column;
    min-height: 0;
    background: var(--bg-sidebar);
  }

  .top {
    padding: 12px 12px 10px;
    border-bottom: 1px solid var(--border);
  }

  .box {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 2px 4px 2px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg-main);
    color: var(--text-muted);
  }

  .box:focus-within {
    border-color: var(--focus);
  }

  .box input {
    flex: 1;
    min-width: 0;
    height: 32px;
    border: 0;
    outline: none;
    background: none;
    color: var(--text);
  }

  .box input::placeholder {
    color: var(--text-muted);
    opacity: 1;
  }

  .filters {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    margin-top: 10px;
  }

  .filters label {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 12px;
    color: var(--text-muted);
  }

  .filters select {
    height: 32px;
    padding: 0 6px;
    border: 1px solid var(--border);
    background: var(--bg-main);
    font-size: 13px;
    color: var(--text);
    text-overflow: ellipsis;
  }

  .filters .check {
    flex: none;
    flex-direction: row;
    align-items: center;
    gap: 6px;
    height: 32px;
    font-size: 13px;
    color: var(--text);
  }

  .check input {
    width: 16px;
    height: 16px;
    margin: 0;
    accent-color: var(--accent);
  }

  .results {
    flex: 1;
    overflow-y: auto;
    padding: 4px 12px 16px;
  }

  .empty {
    padding: 20px 8px;
    color: var(--text-muted);
  }

  .empty p {
    margin: 0 0 10px;
  }

  .empty .lead {
    color: var(--heading);
    font-weight: 600;
    overflow-wrap: anywhere;
  }

  .tips {
    line-height: 1.9;
  }

  kbd {
    padding: 2px 5px;
    border-radius: 4px;
    background: var(--bg-main);
    color: var(--text);
    font-size: 12px;
    white-space: nowrap;
  }

  h2 {
    margin: 12px 4px 6px;
    font-size: 13px;
    font-weight: 600;
    color: var(--text-muted);
  }

  .note {
    margin: 12px 4px 0;
    font-size: 13px;
    color: var(--text-muted);
  }

  .note.error {
    color: var(--danger);
  }

  .as {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    margin-right: 12px;
  }

  ol,
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .hit,
  .choices button {
    width: 100%;
    border: 0;
    border-radius: 8px;
    background: var(--bg-main);
    text-align: left;
  }

  .hit {
    display: block;
    margin-bottom: 8px;
    padding: 8px 10px;
  }

  .hit:hover,
  .hit:focus-visible,
  .choices button:hover {
    background: var(--bg-elev);
  }

  .choices button {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
    padding: 8px 10px;
  }

  .place {
    display: block;
    margin-bottom: 4px;
    font-size: 12px;
    font-weight: 600;
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .line {
    display: flex;
    align-items: flex-start;
    gap: 10px;
  }

  .what {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .meta {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 5px;
  }

  .name {
    font-weight: 600;
    color: var(--heading);
    overflow-wrap: anywhere;
  }

  .badge {
    align-self: center;
    border-radius: 4px;
    padding: 1px 4px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 10px;
    font-weight: 700;
    text-transform: uppercase;
  }

  .tag,
  time {
    font-size: 12px;
    font-weight: 400;
    color: var(--text-muted);
    white-space: nowrap;
  }

  .text {
    font-size: 14px;
    overflow-wrap: anywhere;
    white-space: pre-line;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 6;
    line-clamp: 6;
    overflow: hidden;
  }

  .quiet {
    color: var(--text-muted);
    font-style: italic;
  }

  .small {
    font-size: 12px;
  }

  .file {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: 13px;
    color: var(--text);
    overflow-wrap: anywhere;
  }

  mark {
    border-radius: 3px;
    background: var(--found-bg);
    color: var(--heading);
  }

  .more {
    width: 100%;
  }

  /* No room beside the messages: over them. */
  @media (max-width: 999px) {
    .search-panel {
      position: absolute;
      inset: 0 0 0 auto;
      z-index: 15;
      max-width: 100%;
      box-shadow: var(--shadow);
    }
  }
</style>
