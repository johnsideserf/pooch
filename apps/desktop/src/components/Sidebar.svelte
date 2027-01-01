<script lang="ts">
  // The channel sidebar: the community's menu, its channels (a lock on
  // restricted ones), direct messages, and you at the bottom. Unread
  // channels are bold; mentions get a count.
  import { badge } from '../lib/format';
  import { canInvite, canManage } from '../lib/names';
  import { untilWords } from '../lib/notify';
  import { app } from '../lib/state.svelte';
  import { byActivity } from '../lib/threads';
  import type { ChannelInfo, Person, ThreadInfo } from '../lib/types';
  import Avatar from './Avatar.svelte';
  import CodeReminder from './CodeReminder.svelte';
  import Icon from './Icon.svelte';
  import PoochMark from './PoochMark.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  const lists = $derived(app.channelsOf(cid));
  const me = $derived(c?.me);
  /** Removed or banned here (spike 10): there's only reading. */
  const out = $derived(app.out(cid));
  const manage = $derived(!out && canManage(me));
  const hosting = $derived(c?.hosting?.running ?? false);

  let menu = $state(false);
  /** Do not disturb (spike 13): on this computer only, nobody sees it. */
  const dnd = $derived(app.notices.dnd);

  /** Who a DM is with. `spoken` has a lookalike's short ID too: on screen
   * their avatar tells them apart, but it isn't read out. */
  function dmWith(ch: ChannelInfo): { first: Person | null; label: string; spoken: string } {
    const other = ch.members.filter((p) => p.name !== 'you');
    if (!other.length) return { first: me?.person ?? null, label: 'Just you', spoken: 'Just you' };
    return {
      first: other[0],
      label: other.map((p) => app.who(cid, p).name).join(', '),
      spoken: other.map((p) => app.nameOf(cid, p)).join(', '),
    };
  }

  /** Threads shown under a channel; the rest are in its list. */
  const THREADS = 3;

  /** Those with something unread that aren't muted, and the one that's open. */
  function threadsUnder(ch: ChannelInfo) {
    const open = app.current === cid ? app.thread?.id : undefined;
    const loud = (t: ThreadInfo) => app.unreadThread(cid, t).count > 0 && !app.notices.quiet(cid, t.id);
    const all = byActivity(app.threadsIn(cid, ch.id).filter((t) => t.id === open || loud(t)));
    return [...all.active, ...all.older];
  }

  function act(f: () => void) {
    menu = false;
    f();
  }

  /** The community's own notifications: a second menu in place of this
   * one, which gives the focus back to the button of the first. */
  function noticeMenu() {
    menu = false;
    const b = document.getElementById('community-menu-button');
    if (!b) return;
    b.focus();
    const r = b.getBoundingClientRect();
    app.notices.menu = { cid, id: cid, at: { x: r.left + 8, y: r.bottom + 4 } };
  }

  function menuKeys(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      menu = false;
      document.getElementById('community-menu-button')?.focus();
      return;
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    e.preventDefault();
    const items = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLElement>('[role="menuitem"]')];
    const at = items.indexOf(document.activeElement as HTMLElement);
    const next = e.key === 'ArrowDown' ? (at + 1) % items.length : (at - 1 + items.length) % items.length;
    items[next]?.focus();
  }

  /** On the menu: focus its first item; a click elsewhere closes it. */
  function focusFirst(node: HTMLElement) {
    node.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const away = (e: MouseEvent) => {
      if (!node.contains(e.target as Node) && !(e.target as HTMLElement).closest('#community-menu-button')) menu = false;
    };
    document.addEventListener('mousedown', away);
    return () => document.removeEventListener('mousedown', away);
  }
</script>

{#snippet item(ch: ChannelInfo, dm: boolean)}
  {const u = $derived(app.unread(cid, ch.id))}
  {const w = $derived(dmWith(ch))}
  {const active = $derived(app.channelId === ch.id)}
  {const quiet = $derived(app.notices.quiet(cid, ch.id))}
  <li class={['chan', { active, quiet, unread: u.count > 0 && !quiet }]}>
    <button
      type="button"
      class="chan-btn"
      aria-current={active ? 'page' : undefined}
      aria-label={`${dm ? `Direct message with ${w.spoken}` : `${ch.label}${ch.kind === 'restricted' ? ', only some people' : ''}`}${quiet ? ', muted' : ''}${u.mentions ? `, ${u.mentions} ${dm ? 'unread' : 'mentions'}` : u.count ? ', unread' : ''}`}
      onclick={() => app.selectChannel(cid, ch.id)}
      oncontextmenu={(e) => app.notices.open(e, cid, ch.id)}
    >
      {#if dm}
        {#if w.first}<Avatar {cid} person={w.first} size={24} />{/if}
      {:else}
        <span class="glyph" aria-hidden="true">
          <Icon name="hash" size={18} />
          {#if ch.kind === 'restricted'}<span class="lock"><Icon name="lock" size={10} /></span>{/if}
        </span>
      {/if}
      <span class="chan-name">{dm ? w.label : ch.name}</span>
      {#if quiet}<span class="off" aria-hidden="true"><Icon name="bellOff" size={14} /></span>{/if}
      {#if u.mentions > 0}<span class="badge" aria-hidden="true">{badge(u.mentions)}</span>{/if}
    </button>
    {#if manage && !dm}
      <button
        type="button"
        class="icon-btn gear"
        aria-label={`Edit ${ch.label}`}
        title="Edit channel"
        onclick={() => app.show({ kind: 'channel-settings', channel: ch.id })}
      >
        <Icon name="gear" size={15} />
      </button>
    {/if}
  </li>
  {const under = $derived(threadsUnder(ch))}
  {#if under.length}
    <li class="under">
      <ul aria-label={`Threads in ${dm ? w.spoken : ch.label}`}>
        {#each under.slice(0, THREADS) as t (t.id)}
          {const n = $derived(app.unreadThread(cid, t))}
          {const open = $derived(app.current === cid && app.thread?.id === t.id)}
          <li class={{ unread: n.count > 0, active: open }}>
            <button
              type="button"
              class="thread-btn"
              aria-current={open ? 'true' : undefined}
              aria-label={`Thread: ${t.title}${n.mentions ? (dm ? ', unread' : ', mentions you') : n.count ? ', unread' : ''}`}
              onclick={() => app.openThread(cid, t.id)}
              oncontextmenu={(e) => app.notices.open(e, cid, t.id)}
            >
              <Icon name="thread" size={14} />
              <span class="chan-name">{t.title}</span>
              {#if n.mentions && !dm}<span class="badge" aria-hidden="true">@</span>{/if}
            </button>
          </li>
        {/each}
        {#if under.length > THREADS}
          <li>
            <button
              type="button"
              class="thread-btn"
              onclick={() => {
                if (app.channelId !== ch.id) app.selectChannel(cid, ch.id);
                app.openList();
              }}>{under.length - THREADS} more</button
            >
          </li>
        {/if}
      </ul>
    </li>
  {/if}
{/snippet}

<aside class="sidebar" aria-label={`${c?.info.name ?? ''} channels`}>
  <div class="header">
    <button
      id="community-menu-button"
      type="button"
      class="title"
      aria-haspopup="menu"
      aria-expanded={menu ? 'true' : 'false'}
      onclick={() => (menu = !menu)}
    >
      <span class="name">{c?.info.name}</span>
      {#if app.notices.quiet(cid, cid)}<span class="off" title="Muted"><Icon name="bellOff" size={14} /><span class="sr-only">, muted</span></span>{/if}
      <Icon name={menu ? 'x' : 'chevron'} size={18} />
    </button>
    {#if menu}
      <div class="menu" role="menu" aria-label={`${c?.info.name} menu`} tabindex="-1" {@attach focusFirst} onkeydown={menuKeys}>
        {#if !out && canInvite(me)}
          <button type="button" role="menuitem" class="accent" onclick={() => act(() => app.show({ kind: 'invite' }))}>
            Invite people <Icon name="invite" size={16} />
          </button>
        {/if}
        {#if manage}
          <button type="button" role="menuitem" onclick={() => act(() => app.show({ kind: 'create-channel' }))}>
            Create channel <Icon name="plus" size={16} />
          </button>
        {/if}
        {#if !out}
          <button type="button" role="menuitem" onclick={() => act(() => app.show({ kind: 'new-dm' }))}>
            Message someone <Icon name="dm" size={16} />
          </button>
        {/if}
        {#if app.moderates(cid)}
          <button type="button" role="menuitem" onclick={() => act(() => app.show({ kind: 'moderation-log' }))}>
            Moderation log <Icon name="shield" size={16} />
          </button>
        {/if}
        {#if !out}
          <button type="button" role="menuitem" onclick={noticeMenu}>Notifications <Icon name="bell" size={16} /></button>
        {/if}
        <button type="button" role="menuitem" onclick={() => act(() => app.show({ kind: 'connection' }))}>
          Connection <Icon name="signal" size={16} />
        </button>
        <button type="button" role="menuitem" onclick={() => act(() => app.show({ kind: 'community-settings' }))}>
          {out ? 'Community icon' : 'Your profile here'} <Icon name="gear" size={16} />
        </button>
      </div>
    {/if}
  </div>

  {#if c?.info.hosted_here}
    <div class={['hosting', { on: hosting }]}>
      <Icon name="host" size={16} />
      <span class="h-text">
        {#if hosting}
          Hosting on this computer
        {:else if c.hosting?.starting}
          Starting…
        {:else if c.hosting?.problem}
          Not hosting: {c.hosting.problem.message}
        {:else}
          Not hosting right now
        {/if}
      </span>
      <button
        type="button"
        role="switch"
        class="switch"
        aria-checked={hosting ? 'true' : 'false'}
        disabled={!!c.hosting?.starting}
        aria-label="Host this community on this computer"
        onclick={() => void (hosting ? app.stopHosting(cid) : app.startHosting(cid))}
      ><span></span></button>
    </div>
  {/if}

  <nav class="lists" aria-label="Channels and direct messages">
    <div class="section">
      <h3 id="channels-heading">Channels</h3>
      {#if manage}
        <button
          type="button"
          class="icon-btn add"
          aria-label="Create channel"
          title="Create channel"
          onclick={() => app.show({ kind: 'create-channel' })}><Icon name="plus" size={16} /></button
        >
      {/if}
    </div>
    <ul aria-labelledby="channels-heading">
      {#each lists.channels as ch (ch.id)}
        {@render item(ch, false)}
      {/each}
    </ul>

    <div class="section">
      <h3 id="dms-heading">Direct messages</h3>
      {#if !out}
        <button
          type="button"
          class="icon-btn add"
          aria-label="Message someone"
          title="Message someone"
          onclick={() => app.show({ kind: 'new-dm' })}><Icon name="plus" size={16} /></button
        >
      {/if}
    </div>
    {#if app.privately && (c?.private?.trouble || c?.private?.lines.length)}
      <button type="button" class="private-news" onclick={() => app.show({ kind: 'private-notes' })}>
        <Icon name="alert" size={16} />
        {c.private.trouble ? "Private messages can't be opened" : 'Private messages: something was lost'}
      </button>
    {/if}
    <ul aria-labelledby="dms-heading">
      {#each lists.dms as ch (ch.id)}
        {@render item(ch, true)}
      {:else}
        {#if !(app.privately && c?.private?.trouble)}
          <li class="empty"><PoochMark size={28} /> No direct messages yet.</li>
        {/if}
      {/each}
    </ul>
  </nav>

  <CodeReminder {cid} />
  {#if me}
    <div class="me">
      <Avatar
        {cid}
        person={me.person}
        size={32}
        status={out ? null : c?.appearOffline ? 'offline' : c?.connection.state === 'online' ? app.presenceOf(cid, me.person.id) === 'idle' ? 'idle' : 'online' : 'offline'}
      />
      <div class="me-text">
        <span class="me-name"
          ><span>{app.who(cid, me.person).name}</span>
          {#if me.person.badge}<span class="me-badge" title="Your badge: it helps tell people with similar names apart">{me.person.badge.emoji}</span>{/if}</span
        >
        <span class="me-handle" title={dnd === null ? 'Your short ID' : `Do not disturb ${untilWords(dnd)}`}>{out ? (c?.ended?.how === 'banned' ? 'Banned' : c?.ended?.how === 'removed' ? 'Removed' : c?.ended?.how === 'device_removed' ? 'Device removed' : c?.ended?.how === 'recovered' ? 'Signed out' : 'Stopped') : dnd !== null ? 'Do not disturb' : c?.appearOffline ? 'Appearing offline' : (me.person.key_name ?? me.handle)}</span>
      </div>
      <button
        type="button"
        class={['icon-btn', { on: dnd !== null }]}
        aria-label={dnd === null ? 'Do not disturb' : `Do not disturb is on ${untilWords(dnd)}`}
        title={dnd === null ? 'Do not disturb' : `Do not disturb ${untilWords(dnd)}`}
        aria-haspopup="menu"
        aria-expanded={app.notices.isOpen(cid, null) ? 'true' : 'false'}
        onclick={(e) => app.notices.open(e, cid, null, true)}
      >
        <Icon name="moon" size={18} />
      </button>
      <button type="button" class="icon-btn" aria-label="Settings" title="Settings" onclick={() => app.show({ kind: 'settings' })}>
        <Icon name="gear" size={18} />
      </button>
    </div>
  {/if}
</aside>

<style>
  .private-news {
    display: flex;
    align-items: center;
    gap: 8px;
    width: calc(100% - 16px);
    margin: 2px 8px 4px;
    padding: 6px 8px;
    border: 0;
    border-radius: 6px;
    font-size: 13px;
    text-align: left;
    color: var(--text);
    background: var(--bg-elev);
  }

  .private-news:hover {
    background: var(--bg-hover);
  }

  .sidebar {
    flex: none;
    width: 240px;
    display: flex;
    flex-direction: column;
    background: var(--bg-sidebar);
    min-height: 0;
  }

  .header {
    position: relative;
    flex: none;
  }

  .title {
    display: flex;
    align-items: center;
    justify-content: space-between;
    width: 100%;
    height: 48px;
    padding: 0 12px 0 16px;
    border: 0;
    border-bottom: 1px solid var(--border);
    background: none;
    color: var(--heading);
    font-weight: 700;
    text-align: left;
  }

  .title:hover {
    background: var(--bg-hover);
  }

  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .menu {
    position: absolute;
    left: 8px;
    right: 8px;
    top: 52px;
    z-index: 20;
    display: flex;
    flex-direction: column;
    padding: 6px;
    background: var(--bg-popover);
    border-radius: 8px;
    box-shadow: var(--shadow);
    border: 1px solid var(--border);
  }

  .menu button {
    display: flex;
    justify-content: space-between;
    align-items: center;
    border: 0;
    background: none;
    border-radius: 4px;
    padding: 8px 8px;
    text-align: left;
    color: var(--text-muted);
  }

  .menu button.accent {
    color: var(--accent-text);
  }

  .menu button:hover,
  .menu button:focus-visible {
    background: var(--accent);
    color: var(--on-accent);
  }

  .hosting {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 8px 8px 0;
    padding: 6px 8px;
    border-radius: 6px;
    background: var(--bg-hover);
    font-size: 12px;
    color: var(--text-muted);
  }

  .hosting.on {
    color: var(--ok);
  }

  .h-text {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .switch {
    flex: none;
    position: relative;
    width: 36px;
    height: 20px;
    border: 0;
    border-radius: 10px;
    background: var(--text-faint);
    padding: 0;
  }

  .switch span {
    position: absolute;
    top: 3px;
    left: 3px;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: var(--bg-main);
    transition: left 0.15s;
  }

  .switch[aria-checked='true'] {
    background: var(--ok);
  }

  .switch[aria-checked='true'] span {
    left: 19px;
  }

  .lists {
    flex: 1;
    overflow-y: auto;
    padding: 8px 8px 12px;
  }

  .section {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 12px 0 4px 8px;
  }

  h3 {
    margin: 0;
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.02em;
    color: var(--text-muted);
  }

  .icon-btn.add {
    width: 22px;
    height: 22px;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .chan {
    position: relative;
    display: flex;
    align-items: center;
    border-radius: 6px;
    margin: 1px 0;
  }

  .chan:hover {
    background: var(--bg-hover);
  }

  .chan.active {
    background: var(--bg-active);
  }

  .chan-btn {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    border: 0;
    background: none;
    padding: 6px 8px;
    color: var(--text-faint);
    text-align: left;
    border-radius: 6px;
  }

  .chan.unread .chan-btn,
  .chan.active .chan-btn,
  .chan:hover .chan-btn {
    color: var(--heading);
  }

  .chan.unread .chan-name {
    font-weight: 700;
  }

  .chan.unread::before {
    content: '';
    position: absolute;
    left: -8px;
    width: 4px;
    height: 8px;
    border-radius: 0 4px 4px 0;
    background: var(--heading);
  }

  .glyph {
    position: relative;
    display: inline-flex;
  }

  .lock {
    position: absolute;
    right: -4px;
    top: -4px;
    background: var(--bg-sidebar);
    border-radius: 50%;
    display: inline-flex;
    padding: 1px;
  }

  .chan-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .badge {
    flex: none;
    min-width: 16px;
    height: 16px;
    padding: 0 5px;
    border-radius: 8px;
    background: var(--danger-bg);
    color: #fff;
    font-size: 11px;
    font-weight: 700;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .off {
    flex: none;
    display: inline-flex;
    color: var(--text-muted);
  }

  .title .off {
    margin: 0 auto 0 6px;
  }

  /* Muted: what's new is there to see, without asking for anything. */
  .quiet .badge {
    background: var(--bg-active);
    color: var(--text);
  }

  .me .on {
    color: var(--accent-text);
  }

  .thread-btn {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 4px 8px 4px 28px;
    border: 0;
    border-radius: 6px;
    background: none;
    color: var(--text-muted);
    font-size: 13px;
    text-align: left;
  }

  .thread-btn:hover,
  .active .thread-btn {
    background: var(--bg-hover);
  }

  .unread .thread-btn {
    color: var(--heading);
    font-weight: 600;
  }

  .gear {
    display: none;
    width: 26px;
    height: 26px;
    margin-right: 4px;
  }

  .chan:hover .gear,
  .chan:focus-within .gear,
  .chan.active .gear {
    display: inline-flex;
  }

  .empty {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    font-size: 13px;
    color: var(--text-muted);
  }

  .me {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px;
    background: var(--bg-rail);
  }

  .me-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    line-height: 1.2;
  }

  .me-name {
    font-weight: 600;
    font-size: 14px;
    color: var(--heading);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .me-handle {
    font-size: 12px;
    color: var(--text-muted);
  }

  .me-badge {
    font-size: 12px;
  }

  /* A tile of a tiling window manager. */
  @media (max-width: 699px) {
    .sidebar {
      width: 180px;
    }
  }
</style>
