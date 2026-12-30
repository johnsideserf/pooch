<script lang="ts">
  // A channel's tasks (spike 12) in four columns, one under the other when
  // there isn't room. A card moves by dragging it, or with its "Move" menu
  // (also a right-click); arrow keys go from card to card.
  import { tick } from 'svelte';
  import { dueWords, fullDay, overdue } from '../lib/due';
  import { app } from '../lib/state.svelte';
  import { boardOrder, isOldDone, replyWords, STATUSES, statusName } from '../lib/threads';
  import type { ThreadInfo } from '../lib/types';
  import ActionMenu, { menuAt, type MenuAt } from './ActionMenu.svelte';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid, chid }: { cid: string; chid: string } = $props();

  const KIND = 'application/x-pooch-task';

  const me = $derived(app.communities[cid]?.me.person.id);
  /** Removed or banned here (spike 10): there's only reading. */
  const out = $derived(app.out(cid));
  const home = $derived(app.home(cid, chid));
  let mine = $state(false);
  let folded = $state(true);
  let width = $state(1000);
  let menu: { t: ThreadInfo; at: MenuAt } | null = $state(null);
  let dragging: string | null = $state(null);
  let over: string | null = $state(null);
  let board: HTMLElement | undefined = $state();

  const tasks = $derived(app.threadsIn(cid, chid).filter((t) => t.task));
  const shown = $derived(mine ? tasks.filter((t) => t.task?.assignee?.id === me) : tasks);
  const columns = $derived(
    STATUSES.map((s) => {
      const all = boardOrder(s.status, shown);
      return { ...s, count: all.length, cards: all.filter((t) => !isOldDone(t)), old: all.filter((t) => isOldDone(t)) };
    }),
  );

  $effect(() => {
    if (!board || typeof ResizeObserver === 'undefined') return;
    const sizes = new ResizeObserver(() => (width = board?.clientWidth ?? width));
    sizes.observe(board);
    return () => sizes.disconnect();
  });

  /** A card that was just moved keeps the focus where it lands. */
  let moved: { id: string; to: string } | null = $state(null);
  $effect(() => {
    const m = moved;
    if (!m || app.communities[cid]?.threads[m.id]?.task?.status !== m.to) return;
    moved = null;
    void tick().then(() => board?.querySelector<HTMLElement>(`[data-card="${CSS.escape(m.id)}"] .open`)?.focus());
  });

  async function move(id: string, to: string) {
    const t = app.communities[cid]?.threads[id];
    if (!t || out || t.task?.status === to) return;
    moved = { id, to };
    if (await app.updateTask(cid, id, { status: to })) app.announce(`“${t.title}” moved to ${statusName(to)}`);
    else moved = null;
  }

  /** What the menu offers. Choosing closes it first, so nothing here may
   * read `menu`. */
  function moves(t: ThreadInfo) {
    return STATUSES.filter((s) => s.status !== t.task?.status).map((s) => ({ label: `Move to ${s.name}`, run: () => void move(t.id, s.status) }));
  }

  function openMenu(e: MouseEvent, t: ThreadInfo) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    menu = menu ? null : { t, at: { x: r.right, y: r.bottom, button: r } };
  }

  function rightClick(e: MouseEvent, t: ThreadInfo) {
    const at = out ? null : menuAt(e);
    if (!at) return;
    e.preventDefault();
    menu = { t, at };
  }

  function ondragover(e: DragEvent, status: string) {
    if (!e.dataTransfer?.types.includes(KIND)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'move';
    over = status;
  }

  function ondrop(e: DragEvent, status: string) {
    const id = e.dataTransfer?.getData(KIND);
    over = null;
    dragging = null;
    if (!id) return;
    e.preventDefault();
    void move(id, status);
  }

  /** Up and down in a column, left and right to the next one with cards. */
  function keys(e: KeyboardEvent) {
    const on = e.target as HTMLElement;
    if (!on.matches('.open') || !e.key.startsWith('Arrow')) return;
    const cols = [...(board?.querySelectorAll<HTMLElement>('.column') ?? [])]
      .map((c) => [...c.querySelectorAll<HTMLElement>('.open')])
      .filter((c) => c.length);
    const x = cols.findIndex((c) => c.includes(on));
    const y = cols[x]?.indexOf(on) ?? -1;
    const next =
      e.key === 'ArrowDown' ? cols[x]?.[y + 1]
      : e.key === 'ArrowUp' ? cols[x]?.[y - 1]
      : (() => {
          const c = cols[x + (e.key === 'ArrowRight' ? 1 : -1)];
          return c?.[Math.min(y, c.length - 1)];
        })();
    e.preventDefault();
    next?.focus();
  }
</script>

{#snippet card(t: ThreadInfo)}
  {const late = $derived(!!t.task && overdue(t.task))}
  {const who = $derived(t.task?.assignee ? app.who(cid, t.task.assignee) : null)}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <li
    class={['card', { dragged: dragging === t.id }]}
    data-card={t.id}
    draggable={out ? 'false' : 'true'}
    ondragstart={(e) => {
      e.dataTransfer?.setData(KIND, t.id);
      if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
      dragging = t.id;
    }}
    ondragend={() => {
      dragging = null;
      over = null;
    }}
    oncontextmenu={(e) => rightClick(e, t)}
  >
    <button type="button" class="open" onclick={() => app.openThread(cid, t.id)}>
      <span class="title">{t.title}</span>
      <span class="facts">
        {#if t.task?.assignee && who}
          <span class="who"
            ><Avatar {cid} person={t.task.assignee} size={16} /> <span class="cut">{who.name}</span><NameMarks w={who} />{#if who.tag}<span class="whole">{who.tag}</span>{/if}{#if who.agent}<span class="agent">Agent</span>{/if}</span
          >
        {/if}
        {#if t.task?.due}
          <span class={['due', { late }]} title={fullDay(t.task.due)}>
            <Icon name={late ? 'alert' : 'calendar'} size={13} /> {late ? 'Overdue: ' : 'Due '}{dueWords(t.task.due)}
          </span>
        {/if}
        <span>{replyWords(t.replies)}</span>
      </span>
    </button>
    {#if !out}
      <button
        type="button"
        class="icon-btn move"
        aria-label={`Move ${t.title}`}
        title="Move"
        aria-haspopup="menu"
        aria-expanded={menu?.t.id === t.id ? 'true' : 'false'}
        onclick={(e) => openMenu(e, t)}
      >
        <Icon name="more" size={16} />
      </button>
    {/if}
  </li>
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section class="board" aria-label={`Tasks in ${home?.label ?? ''}`} bind:this={board} onkeydown={keys}>
  <div class="head">
    <h2>Tasks</h2>
    <div class="filter" role="group" aria-label="Whose tasks">
      <button type="button" aria-pressed={mine ? 'false' : 'true'} onclick={() => (mine = false)}>Everyone</button>
      <button type="button" aria-pressed={mine ? 'true' : 'false'} onclick={() => (mine = true)}>Mine</button>
    </div>
  </div>
  {#if !tasks.length}
    <p class="hint none">No tasks here yet. Start a thread on a message, then choose “Make this a task”.</p>
  {:else}
    <div class={['columns', { stacked: width < 720 }]}>
      {#each columns as col (col.status)}
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <section
          class={['column', { over: over === col.status }]}
          aria-label={`${col.name}, ${col.count}`}
          data-status={col.status}
          ondragover={(e) => ondragover(e, col.status)}
          ondragleave={(e) => {
            if (!(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node | null) && over === col.status) over = null;
          }}
          ondrop={(e) => ondrop(e, col.status)}
        >
          <h3>{col.name} <span class="count">{col.count}</span></h3>
          <ul>
            {#each col.cards as t (t.id)}{@render card(t)}{/each}
            {#if col.old.length && !folded}{#each col.old as t (t.id)}{@render card(t)}{/each}{/if}
          </ul>
          {#if col.old.length}
            <button type="button" class="btn link fold" aria-expanded={folded ? 'false' : 'true'} onclick={() => (folded = !folded)}>
              {folded ? `Show ${col.old.length} older` : 'Hide older'}
            </button>
          {/if}
        </section>
      {/each}
    </div>
  {/if}
</section>
{#if menu}
  <ActionMenu label={`Move ${menu.t.title}`} at={menu.at} items={moves(menu.t)} onclose={() => (menu = null)} />
{/if}

<style>
  .board {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: 12px 16px 0;
  }

  .head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 16px;
    margin-bottom: 12px;
  }

  h2 {
    margin: 0;
    font-size: 18px;
    color: var(--heading);
  }

  .filter {
    display: inline-flex;
    padding: 2px;
    border-radius: 8px;
    background: var(--bg-input);
  }

  .filter button {
    border: 0;
    border-radius: 6px;
    padding: 4px 12px;
    background: none;
    color: var(--text-muted);
    font-size: 13px;
  }

  .filter button[aria-pressed='true'] {
    background: var(--bg-main);
    color: var(--heading);
    font-weight: 600;
  }

  .columns {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 10px;
    padding-bottom: 12px;
  }

  .columns.stacked {
    display: block;
    overflow-y: auto;
  }

  .stacked .column {
    margin-bottom: 10px;
    overflow: visible;
  }

  .column {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    padding: 8px;
    border: 2px solid transparent;
    border-radius: 8px;
    background: var(--bg-sidebar);
  }

  .column.over {
    border-color: var(--accent-text);
  }

  h3 {
    margin: 0 4px 8px;
    font-size: 13px;
    color: var(--text);
  }

  .count {
    margin-left: 4px;
    font-weight: 500;
    color: var(--text-muted);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .card {
    position: relative;
    margin-bottom: 8px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-elev);
  }

  .card.dragged {
    opacity: 0.5;
  }

  .open {
    display: block;
    width: 100%;
    padding: 8px 34px 8px 10px;
    border: 0;
    border-radius: 8px;
    background: none;
    text-align: left;
  }

  /* Not a tint: "Overdue" would be hard to read on it. */
  .card:hover {
    border-color: var(--text-faint);
  }

  .title {
    display: block;
    color: var(--heading);
    font-weight: 600;
    font-size: 14px;
    overflow-wrap: anywhere;
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 3px 10px;
    margin-top: 5px;
    font-size: 12px;
    color: var(--text-muted);
  }

  .who,
  .due {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    max-width: 100%;
  }

  .who {
    flex-wrap: wrap;
  }

  .whole {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .cut {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .agent {
    padding: 0 4px;
    border-radius: 4px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 10px;
    font-weight: 700;
    text-transform: uppercase;
  }

  .due.late {
    color: var(--danger);
    font-weight: 600;
  }

  .move {
    position: absolute;
    top: 4px;
    right: 4px;
    width: 26px;
    height: 26px;
  }

  .fold {
    align-self: flex-start;
    margin: 0 4px 4px;
    font-size: 13px;
  }

  .none {
    padding: 24px 0;
  }
</style>
