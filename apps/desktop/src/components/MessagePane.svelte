<script lang="ts">
  // The message list: history loads as you scroll up, new messages stick
  // to the bottom while you're there, and a "jump to present" bar shows
  // when you aren't. Going to a message found by a search (spike 11) shows
  // the messages around it, and scrolling down joins the newest again.
  // Rows are a list for screen readers; Up/Down move
  // between messages, and new messages are announced (App's live region).
  import { tick, untrack } from 'svelte';
  import { agentsIn } from '../lib/agentsIn';
  import { placeApprovals } from '../lib/approvals';
  import { fullTime, stamp } from '../lib/format';
  import { buildRows } from '../lib/grouping';
  import { applyOutbox, type ViewMessage } from '../lib/outbox';
  import { placeLines, type Lines } from '../lib/peopleLines';
  import { app } from '../lib/state.svelte';
  import { changeWords } from '../lib/threads';
  import type { ApprovalInfo, TaskChangeInfo } from '../lib/types';
  import ApprovalCard from './ApprovalCard.svelte';
  import MessageRow from './MessageRow.svelte';
  import PeopleLines from './PeopleLines.svelte';
  import PoochMark from './PoochMark.svelte';
  import RemovedRow from './RemovedRow.svelte';

  let { cid, chid }: { cid: string; chid: string } = $props();

  const c = $derived(app.communities[cid]);
  const channel = $derived(app.place(cid, chid));
  /** For a thread (spike 12): itself, and the message it was started on
   * (in its channel, or still waiting there). */
  const thread = $derived(c?.threads[chid] ?? null);
  const root = $derived.by(() => {
    if (!c || !thread) return null;
    const at = thread.root;
    const here = c.messages[chid]?.root;
    const around = applyOutbox(here ? [here] : [], app.pendingFor(cid, thread.channel), c.me.person);
    return around.find((v) => ('id' in at ? v.id === at.id : v.item === at.pending)) ?? null;
  });
  const rootGone = $derived(!!root?.removedBy || !!c?.messages[chid]?.root?.deleted);
  const out = $derived(app.out(cid));
  const cm = $derived(app.shown(cid, chid));
  /** Old messages, with newer ones between them and now. */
  const inPast = $derived(!!app.past[`${cid}/${chid}`]);
  // What you're sending belongs after the newest message.
  const waiting = $derived(app.pendingFor(cid, chid).filter((e) => !inPast || e.kind !== 'message'));
  const views = $derived(c ? applyOutbox(cm?.items ?? [], waiting, c.me.person) : []);
  const lastTs = $derived(cm?.moreAfter && cm.items.length ? cm.items[cm.items.length - 1].ts : Infinity);
  const approvals = $derived((cm?.approvals ?? []).filter((a) => a.ts <= lastTs));
  // What was changed about a task, a quiet line each. All of it comes with
  // the first page: only what belongs among the messages shown.
  const firstTs = $derived(cm?.moreBefore && cm.items.length ? cm.items[0].ts : -Infinity);
  const changes = $derived((cm?.changes ?? []).filter((x) => x.ts >= firstTs && x.ts <= lastTs));

  // Where "New" goes: the read marker as it was when you opened the channel.
  let markerAtOpen: number | null = $state(null);
  $effect(() => {
    void chid;
    untrack(() => {
      markerAtOpen = app.prefs.read?.[cid]?.[chid] ?? null;
    });
  });

  const rows = $derived(buildRows(views, { readUpTo: markerAtOpen }));
  const byId = $derived(new Map(views.filter((v) => v.id).map((v) => [v.id as string, v])));
  const byItem = $derived(new Map(views.filter((v) => v.item !== null).map((v) => [v.item as number, v])));

  function repliedTo(m: ViewMessage): ViewMessage | null | undefined {
    if (!m.replyTo) return undefined;
    return 'id' in m.replyTo ? (byId.get(m.replyTo.id) ?? null) : (byItem.get(m.replyTo.pending) ?? null);
  }

  let scroller: HTMLDivElement | undefined = $state();
  let list: HTMLOListElement | undefined = $state();
  let atBottom = $state(true);
  let focusKey: string | null = $state(null);

  // Stay at the bottom when switching channels and when new messages come
  // while you're at the bottom.
  $effect(() => {
    void chid;
    void app.toNewest;
    untrack(() => {
      if (app.target?.k === `${cid}/${chid}` && app.target.n !== shownTarget) return;
      atBottom = true;
      focusKey = null;
      void tick().then(toBottom);
    });
  });

  // A message to go to: in the middle, focused, and marked for a moment.
  let shownTarget = 0;
  let foundId: string | null = $state(null);
  $effect(() => {
    const t = app.target;
    if (!t || t.k !== `${cid}/${chid}` || t.n === shownTarget) return;
    // Its message may be on screen only once the list has changed.
    if (!cm?.items.some((m) => m.id === t.id)) return;
    shownTarget = t.n;
    untrack(() => {
      atBottom = false;
      foundId = t.id;
      focusKey = t.id;
    });
    void tick().then(() => {
      const row = scroller?.querySelector<HTMLElement>(`li.msg[data-key="${CSS.escape(t.id)}"]`);
      if (!row) return;
      row.scrollIntoView?.({ block: 'center' });
      row.focus({ preventScroll: true });
      if (scroller) lastTop = scroller.scrollTop;
      app.target = null;
    });
  });
  $effect(() => {
    if (!foundId) return;
    const t = setTimeout(() => (foundId = null), 2500);
    return () => clearTimeout(t);
  });

  $effect(() => {
    void views.length;
    void approvals.length;
    void changes.length;
    void people;
    if (untrack(() => atBottom)) void tick().then(toBottom);
  });

  // And when what's there changes size: a picture arrives, a card grows a
  // progress bar, or the composer takes more room.
  $effect(() => {
    if (!scroller || !list || typeof ResizeObserver === 'undefined') return;
    const sizes = new ResizeObserver(() => {
      if (atBottom) follow();
    });
    sizes.observe(scroller);
    sizes.observe(list);
    return () => sizes.disconnect();
  });

  /** Where the list was when last looked at, to tell which way it moved. */
  let lastTop = 0;

  function follow() {
    if (!scroller) return;
    scroller.scrollTop = scroller.scrollHeight;
    lastTop = scroller.scrollTop;
  }

  function toBottom() {
    follow();
    markRead();
  }

  function markRead() {
    if (atBottom && document.hasFocus()) app.markRead(cid, chid);
  }

  $effect(() => {
    const onFocus = () => markRead();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  });

  async function onScroll() {
    if (!scroller) return;
    const gap = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
    // Only moving up leaves the bottom. A gap without that means something
    // just changed size: a scroll event comes before the resize does.
    if (atBottom && gap >= 24 && scroller.scrollTop >= lastTop) follow();
    else atBottom = gap < 24 && !inPast;
    lastTop = scroller.scrollTop;
    if (atBottom) markRead();
    if (gap < 300 && cm?.moreAfter) void app.loadNewer(cid, chid);
    if (scroller.scrollTop < 300 && cm?.moreBefore && !cm.loading) {
      const before = scroller.scrollHeight - scroller.scrollTop;
      const got = await app.loadOlder(cid, chid);
      if (got) {
        await tick();
        if (scroller) scroller.scrollTop = scroller.scrollHeight - before;
      }
    }
  }

  // A page can take no room at all (messages their author deleted, or a
  // long run a moderator removed), and then there's nothing to scroll: get
  // the one before it too.
  $effect(() => {
    if (!cm?.loaded || cm.loading || !cm.moreBefore) return;
    void cm.items.length;
    void tick().then(() => {
      if (scroller && scroller.clientHeight > 0 && scroller.scrollHeight <= scroller.clientHeight) void app.loadOlder(cid, chid);
    });
  });

  function jump() {
    if (inPast) {
      app.leavePast(cid, chid);
      return;
    }
    atBottom = true;
    void tick().then(toBottom);
  }

  const msgRows = $derived(rows.filter((r) => r.kind === 'msg' || r.kind === 'removed'));
  const keysOf = $derived(msgRows.map((r) => ({ key: r.key, ts: r.m.ts })));
  const placed = $derived(placeApprovals(keysOf, approvals));
  const lines = $derived(placeApprovals(keysOf, changes));
  // (Approval cards stand in between too: a line goes after the ones that
  // are older.)
  const anchors = $derived([
    ...placed.before.map((a) => ({ key: a.id, ts: a.ts })),
    ...keysOf.flatMap((k) => [k, ...(placed.after.get(k.key) ?? []).map((a) => ({ key: a.id, ts: a.ts }))]),
  ]);
  const people = $derived(placeLines(anchors, c?.people[chid] ?? [], firstTs, lastTs));
  const tabKey = $derived(focusKey ?? (msgRows.length ? msgRows[msgRows.length - 1].key : null));

  function listKeys(e: KeyboardEvent) {
    if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown' && e.key !== 'Home' && e.key !== 'End') return;
    const el = e.target as HTMLElement;
    if (!el.matches('li.msg')) return;
    const keys = msgRows.map((r) => r.key);
    const at = keys.indexOf(el.dataset.key ?? '');
    let next = at;
    if (e.key === 'ArrowUp') next = Math.max(0, at - 1);
    else if (e.key === 'ArrowDown') next = Math.min(keys.length - 1, at + 1);
    else if (e.key === 'Home') next = 0;
    else next = keys.length - 1;
    e.preventDefault();
    focusKey = keys[next];
    void tick().then(() => {
      scroller?.querySelector<HTMLElement>(`li.msg[data-key="${CSS.escape(keys[next])}"]`)?.focus();
    });
    if (e.key === 'ArrowUp' && next === 0) void onScroll();
  }

  /** Nothing here yet (and nothing that's only waiting to be shown). */
  const empty = $derived(!views.length && !approvals.length && !cm?.hidden && !out && !!channel?.keys_ready);

  const title = $derived(channel?.label);
  /** Who a direct message is with, by name alone: their marks are above. */
  const withWhom = $derived(app.privately && channel?.kind === 'dm' ? app.withWhom(cid, channel) : title);
  const secret = $derived(channel?.private ?? null);
  /** Who can read along, where private conversations are the rule. */
  const along = $derived(
    app.privately && channel?.kind === 'dm' && !secret
      ? agentsIn(c?.members ?? [], channel.members.map((p) => p.id), (p) => app.nameOf(cid, p))
      : null,
  );
</script>

{#snippet peopleLines(list: Lines[])}
  {#each list as group (group.id)}<PeopleLines {cid} {group} />{/each}
{/snippet}

{#snippet cards(list: ApprovalInfo[])}
  {#each list as a (a.id)}
    <ApprovalCard {cid} {chid} {a} />
    {@render peopleLines(people.after.get(a.id) ?? [])}
  {/each}
{/snippet}

{#snippet taskLines(list: TaskChangeInfo[])}
  {#each list as x (x.id)}
    {#each changeWords(x, (p) => app.nameOf(cid, p)) as line (line)}
      <li class="task-line">{line} <time datetime={new Date(x.ts).toISOString()} title={fullTime(x.ts)}>{stamp(x.ts)}</time></li>
    {/each}
  {/each}
{/snippet}

<div class="pane">
  <div class="scroller" bind:this={scroller} onscroll={() => void onScroll()}>
    {#if thread}
      {#if cm?.loaded && !cm.moreBefore}
        {#if root && !rootGone}
          <ol class="list root" aria-label="The message this thread is about">
            <MessageRow {cid} chid={thread.channel} m={root} head replied={undefined} focusable={false} still onfocusrow={() => undefined} />
          </ol>
        {:else}
          <p class="banner">
            {#if rootGone}The message this thread was started on was deleted. The thread is still here.
            {:else}The message this thread was started on can't be shown here.{/if}
          </p>
        {/if}
        {#if !views.length}<p class="nothing in-thread">No replies yet.</p>{/if}
      {:else if cm?.loading}
        <p class="loading" role="status">Loading earlier messages…</p>
      {/if}
    {:else if cm?.loaded && !cm.moreBefore}
      <div class="start">
        <PoochMark size={64} />
        <h2>
          {#if channel?.kind === 'dm'}This is the start of your conversation with {withWhom}.{:else}Welcome to {title}!{/if}
        </h2>
        <p class="hint">
          {#if channel?.kind === 'restricted'}Only the people in this channel and whoever runs the server can read it.
          {:else if along}{along}
          {:else if secret}Only the people in this conversation can read it, and other members can't see that it exists.
          {:else if channel?.kind === 'dm'}Only the people in this conversation can read it.
          {:else}Everyone in {c?.info.name} can read this channel.{/if}
          Messages are end-to-end encrypted.
        </p>
        {#if empty}<p class="nothing">No messages yet. Say hello!</p>{/if}
      </div>
    {:else if cm?.loading}
      <p class="loading" role="status">Loading earlier messages…</p>
    {/if}

    {#if cm && cm.hidden > 0}
      <p class="banner">
        {cm.hidden === 1 ? "1 earlier message can't" : `${cm.hidden} earlier messages can't`} be shown: this device has
        no key for {cm.hidden === 1 ? 'it' : 'them'}. That's so for what was written before you could read this channel or
        while you were out, and sometimes for what was written around then.
      </p>
    {/if}
    {#if secret?.missing}
      <p class="banner">
        {secret.missing}
        <button type="button" class="btn link" onclick={() => void app.privateDo(cid, { do: 'read', channel: chid })}>OK</button>
      </p>
    {/if}
    {#if channel && !channel.keys_ready && !out}
      <p class="banner" role="status">
        Waiting for the keys to this channel. Someone who's already in it needs to be online.
      </p>
    {/if}
    {#if cm?.error}
      <p class="banner error" role="alert">
        {cm.error.message}
        <button type="button" class="btn link" onclick={() => void app.loadNewest(cid, chid)}>Try again</button>
      </p>
    {/if}

    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <ol class="list" bind:this={list} aria-label={`Messages in ${title ?? 'this channel'}`} onkeydown={listKeys}>
      {@render taskLines(lines.before)}
      {@render peopleLines(people.before)}
      {@render cards(placed.before)}
      {#each rows as r (r.key)}
        {#if r.kind === 'day'}
          <li class="divider" role="separator" aria-label={r.label}><span aria-hidden="true">{r.label}</span></li>
        {:else if r.kind === 'new'}
          <li class="divider new" role="separator" aria-label="New messages"><span aria-hidden="true">New</span></li>
        {:else if r.kind === 'removed'}
          <RemovedRow {cid} m={r.m} count={r.count} focusable={r.key === tabKey} onfocusrow={() => (focusKey = r.key)} />
          {@render taskLines(lines.after.get(r.key) ?? [])}
          {@render peopleLines(people.after.get(r.key) ?? [])}
          {@render cards(placed.after.get(r.key) ?? [])}
        {:else}
          <MessageRow
            {cid}
            {chid}
            m={r.m}
            head={r.head}
            replied={repliedTo(r.m)}
            focusable={r.key === tabKey}
            found={r.m.id === foundId && foundId !== null}
            onfocusrow={() => (focusKey = r.key)}
          />
          {@render taskLines(lines.after.get(r.key) ?? [])}
          {@render peopleLines(people.after.get(r.key) ?? [])}
          {@render cards(placed.after.get(r.key) ?? [])}
        {/if}
      {/each}
    </ol>
    <div class="end" aria-hidden="true"></div>
  </div>

  {#if !atBottom}
    <button type="button" class="jump" onclick={jump}>You're viewing older messages · Jump to present</button>
  {/if}
</div>

<style>
  .pane {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }

  .scroller {
    flex: 1;
    overflow-y: auto;
    overflow-x: hidden;
    overflow-anchor: none;
    padding-bottom: 8px;
  }

  .list {
    margin: 0;
    padding: 0;
  }

  .root {
    padding-bottom: 12px;
    border-bottom: 1px solid var(--border);
  }

  .nothing.in-thread {
    margin: 16px;
    color: var(--text-muted);
    font-size: 14px;
  }

  .task-line {
    list-style: none;
    margin: 6px 16px;
    padding-left: calc(var(--gutter, 72px) - 16px);
    font-size: 13px;
    color: var(--text-muted);
  }

  .task-line time {
    font-size: 12px;
    white-space: nowrap;
    color: var(--text-faint);
  }

  .start {
    padding: 48px 16px 8px 16px;
  }

  .nothing {
    margin: 16px 0 0;
    color: var(--text);
  }

  .start h2 {
    margin: 8px 0 4px;
    color: var(--heading);
    font-size: 28px;
  }

  .loading {
    text-align: center;
    color: var(--text-muted);
    font-size: 13px;
  }

  .banner {
    margin: 8px 16px;
    padding: 8px 12px;
    border-radius: 6px;
    background: var(--bg-elev);
    color: var(--text-muted);
    font-size: 14px;
  }

  .banner.error {
    color: var(--danger);
  }

  .divider {
    list-style: none;
    display: flex;
    align-items: center;
    margin: 20px 16px 4px;
    font-size: 12px;
    font-weight: 600;
    color: var(--text-faint);
  }

  .divider::before,
  .divider::after {
    content: '';
    flex: 1;
    height: 1px;
    background: var(--border);
  }

  .divider span {
    padding: 0 8px;
  }

  .divider.new {
    color: var(--danger);
    margin-top: 8px;
  }

  .divider.new::before,
  .divider.new::after {
    background: var(--danger);
  }

  .end {
    height: 8px;
  }

  .jump {
    position: absolute;
    left: 16px;
    right: 16px;
    bottom: 4px;
    border: 0;
    border-radius: 8px 8px 0 0;
    padding: 6px 12px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 13px;
    font-weight: 600;
    text-align: left;
  }
</style>
