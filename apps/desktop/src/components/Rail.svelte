<script lang="ts">
  // The community rail: one round icon per community, a pill for unread
  // messages, a badge for mentions, and "+" to start or join another.
  import { badge } from '../lib/format';
  import { hashId, COMMUNITY_COLORS } from '../lib/colors';
  import { app } from '../lib/state.svelte';
  import Icon from './Icon.svelte';

  function look(cid: string) {
    const l = app.prefs.looks?.[cid];
    return {
      color: l?.color ?? COMMUNITY_COLORS[hashId(cid) % COMMUNITY_COLORS.length],
      emoji: l?.emoji ?? null,
    };
  }

  function initialsOf(name: string): string {
    const words = name.trim().split(/\s+/).filter(Boolean);
    return words
      .slice(0, 3)
      .map((w) => [...w][0] ?? '')
      .join('')
      .toUpperCase();
  }
</script>

<nav class="rail" aria-label="Communities">
  <ul>
    {#each app.order as cid (cid)}
      {const c = $derived(app.communities[cid])}
      {const u = $derived(app.communityUnread(cid))}
      {const l = $derived(look(cid))}
      {const active = $derived(app.current === cid)}
      <li class={{ active, unread: u.count > 0 }}>
        <span class="pill" aria-hidden="true"></span>
        <button
          type="button"
          class="icon {l.color}"
          aria-current={active ? 'page' : undefined}
          aria-label={`${c.info.name}${c.ended ? (c.ended.how === 'banned' ? ', you were banned' : c.ended.how === 'device_removed' ? ', this device was removed' : c.ended.how === 'recovered' ? ', this device was signed out' : ', you were removed') : ''}${app.notices.quiet(cid, cid) ? ', muted' : ''}${u.mentions ? `, ${u.mentions} mentions` : u.count ? ', unread messages' : ''}`}
          title={c.info.name}
          onclick={() => app.selectCommunity(cid)}
          oncontextmenu={(e) => app.notices.open(e, cid, cid)}
        >
          {#if l.emoji}<span class="emoji" aria-hidden="true">{l.emoji}</span>{:else}<span class="initials" aria-hidden="true"
              >{initialsOf(c.info.name)}</span
            >{/if}
        </button>
        {#if u.mentions > 0}
          <span class="badge" aria-hidden="true">{badge(u.mentions)}</span>
        {/if}
      </li>
    {/each}
    <li class="sep" aria-hidden="true"></li>
    <li>
      <button
        type="button"
        class="icon add"
        aria-label="Start or join a community"
        title="Start or join a community"
        onclick={() => app.show({ kind: 'add-community' })}
      >
        <Icon name="plus" size={24} />
      </button>
    </li>
  </ul>
</nav>

<style>
  .rail {
    flex: none;
    width: 72px;
    background: var(--bg-rail);
    overflow-y: auto;
    padding: 12px 0;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
  }

  li {
    position: relative;
    width: 72px;
    display: flex;
    justify-content: center;
  }

  .pill {
    position: absolute;
    left: 0;
    top: 50%;
    width: 4px;
    height: 0;
    border-radius: 0 4px 4px 0;
    background: var(--heading);
    transform: translateY(-50%);
    transition: height 0.15s;
  }

  li.unread .pill {
    height: 8px;
  }

  li:hover .pill {
    height: 20px;
  }

  li.active .pill {
    height: 40px;
  }

  .icon {
    width: 48px;
    height: 48px;
    border: 0;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    color: #fff;
    font-weight: 700;
    font-size: 15px;
    transition: border-radius 0.15s;
  }

  .icon:hover,
  li.active .icon {
    border-radius: 16px;
  }

  .emoji {
    font-size: 24px;
  }

  .icon.add {
    background: var(--bg-elev);
    color: var(--ok);
  }

  .icon.add:hover {
    background: var(--ok);
    color: #fff;
  }

  .initials {
    line-height: 1;
  }

  /* Hangs off the bottom edge, below the initials however wide it gets,
     and ends before the next icon starts. */
  .badge {
    position: absolute;
    right: 8px;
    bottom: -7px;
    min-width: 16px;
    height: 16px;
    padding: 0 4px;
    border-radius: 10px;
    border: 2px solid var(--bg-rail);
    box-sizing: content-box;
    background: var(--danger-bg);
    color: #fff;
    font-size: 11px;
    font-weight: 700;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .sep {
    width: 32px;
    height: 2px;
    border-radius: 1px;
    background: var(--border);
  }

  @media (max-width: 559px) {
    .rail,
    li {
      width: 60px;
    }
  }
</style>
