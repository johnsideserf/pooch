<script lang="ts">
  // Ctrl+K: jump to any channel, DM or community by typing part of its
  // name. Up/Down move, Enter goes, Esc closes.
  import { badge } from '../lib/format';
  import { app } from '../lib/state.svelte';
  import { filterItems, type SwitchItem } from '../lib/switcher';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import Modal from './Modal.svelte';

  let query = $state('');
  let at = $state(0);

  const items = $derived.by(() => {
    const out: SwitchItem[] = [];
    for (const cid of app.order) {
      const c = app.communities[cid];
      if (!c) continue;
      const cu = app.communityUnread(cid);
      out.push({ kind: 'community', community: cid, label: c.info.name, detail: '', unread: cu.count > 0, mentions: cu.mentions });
      const { channels, dms } = app.channelsOf(cid);
      for (const ch of channels) {
        const u = app.unread(cid, ch.id);
        out.push({ kind: 'channel', community: cid, channel: ch.id, label: ch.name, detail: c.info.name, unread: u.count > 0, mentions: u.mentions });
      }
      for (const ch of dms) {
        const u = app.unread(cid, ch.id);
        const others = ch.members.filter((p) => p.name !== 'you').map((p) => app.who(cid, p));
        out.push({
          kind: 'dm',
          community: cid,
          channel: ch.id,
          label: others.map((w) => w.name).join(', ') || 'Just you',
          person: others[0]?.person ?? c.me.person,
          tag: others.flatMap((w) => w.tag ?? []).join(', '),
          detail: c.info.name,
          unread: u.count > 0,
          mentions: u.mentions,
        });
      }
    }
    // The channel you're in is the least useful place to jump to.
    return out.filter((i) => !(i.channel && i.channel === app.channelId && i.community === app.current));
  });

  const results = $derived(filterItems(items, query));

  function go(i: SwitchItem | undefined) {
    if (!i) return;
    app.modal = null;
    if (i.kind === 'community') app.selectCommunity(i.community);
    else if (i.channel) app.selectChannel(i.community, i.channel);
  }

  function keys(e: KeyboardEvent) {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      at = Math.min(results.length - 1, at + 1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      at = Math.max(0, at - 1);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      go(results[at]);
    }
  }
</script>

<Modal title="Jump to" onclose={() => app.show(null)} bare>
  <p class="intro" id="switcher-help">Find a channel, conversation or community</p>
  <input
    class="input big"
    type="text"
    role="combobox"
    aria-expanded="true"
    aria-controls="switcher-results"
    aria-activedescendant={results.length ? `switch-${at}` : undefined}
    aria-describedby="switcher-help"
    aria-label="Where would you like to go?"
    placeholder="Where would you like to go?"
    bind:value={query}
    oninput={() => (at = 0)}
    onkeydown={keys}
    data-autofocus
  />
  <ul id="switcher-results" role="listbox" aria-label="Results">
    {#each results as r, i (r.kind + r.community + (r.channel ?? ''))}
      <li
        id={`switch-${i}`}
        role="option"
        aria-selected={i === at ? 'true' : 'false'}
        class={{ on: i === at, unread: r.unread }}
        onmousemove={() => (at = i)}
        onmousedown={(e) => {
          e.preventDefault();
          go(r);
        }}
      >
        {#if r.person}
          <Avatar cid={r.community} person={r.person} size={20} />
        {:else}
          <span class="glyph" aria-hidden="true"><Icon name={r.kind === 'community' ? 'paw' : 'hash'} size={18} /></span>
        {/if}
        <span class="label">{r.label}</span>
        {#if r.tag}<span class="tag">{r.tag}</span>{/if}
        {#if r.detail}<span class="detail">{r.detail}</span>{/if}
        {#if r.mentions > 0}<span class="badge">{badge(r.mentions)}</span>{/if}
      </li>
    {:else}
      <li class="none" role="option" aria-selected="false" aria-disabled="true">Nothing matches "{query}".</li>
    {/each}
  </ul>
  <p class="tip">Start with <kbd>#</kbd> for channels, <kbd>@</kbd> for conversations, <kbd>*</kbd> for communities.</p>
</Modal>

<style>
  .intro {
    margin: 0 0 10px;
    font-weight: 700;
    color: var(--heading);
  }

  .big {
    font-size: 18px;
    padding: 12px 14px;
  }

  ul {
    list-style: none;
    margin: 10px 0 0;
    padding: 0;
    max-height: 360px;
    overflow: auto;
  }

  li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: 6px;
    color: var(--text-muted);
    cursor: pointer;
  }

  li.unread {
    color: var(--heading);
    font-weight: 600;
  }

  li.on {
    background: var(--bg-active);
    color: var(--heading);
  }

  li.none {
    cursor: default;
  }

  .glyph {
    display: inline-flex;
    color: var(--text-faint);
  }

  .label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .tag {
    font-size: 12px;
    color: var(--text-muted);
    font-weight: 400;
    white-space: nowrap;
  }

  .detail {
    margin-left: auto;
    font-size: 12px;
    color: var(--text-faint);
    font-weight: 400;
    white-space: nowrap;
  }

  .badge {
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

  /* The faint colour is too weak on the chosen row in the light theme. */
  li.on .glyph,
  li.on .detail {
    color: var(--text-muted);
  }

  .tip {
    margin: 12px 0 0;
    font-size: 12px;
    color: var(--text-faint);
  }

  kbd {
    background: var(--bg-elev);
    border-radius: 3px;
    padding: 0 4px;
    font-size: 11px;
  }
</style>
