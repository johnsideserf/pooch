<script lang="ts">
  // Who's here, online (or idle) first, as the community's server reports
  // it to members (spike 7). Every name has that person's badge next to it,
  // which helps tell two people with the same name apart, and a mark if you
  // compared numbers with them (spike 14). Click (or right-click) someone
  // for their card: send a message, your private nickname for them, the
  // safety number to compare, for agents, pause (their owner) and mute
  // (admins), and what you may do about them: their role, removing and
  // banning (spike 10).
  import { cautionFlag, cautionWords, serious, spoken } from '../lib/checks';
  import { agentFilesWords } from '../lib/files';
  import { presenceWords, roleName } from '../lib/names';
  import { app } from '../lib/state.svelte';
  import { moderationItems } from '../lib/personMenu';
  import type { MemberInfo, Presence } from '../lib/types';
  import Avatar from './Avatar.svelte';
  import BannedList from './BannedList.svelte';
  import Compare from './Compare.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  const ch = $derived(app.channel);
  /** Removed or banned here: there's only reading, and nobody to see online. */
  const out = $derived(app.out(cid));

  // In a restricted channel or DM, only its people.
  const people = $derived(
    (c?.members ?? []).filter((m) => {
      if (m.role === 'removed') return false;
      if (!ch || ch.kind === 'open' || ch.kind === 'thread') return true;
      return ch.members.some((p) => p.id === m.person.id);
    }),
  );

  function seen(m: MemberInfo): Presence {
    return app.presenceOf(cid, m.person.id);
  }

  const RANK: Record<string, number> = { owner: 0, admin: 1, mod: 2, member: 3, removed: 4 };

  const groups = $derived.by(() => {
    const name = (m: MemberInfo) => app.who(cid, m.person).name.toLowerCase();
    const sorted = [...people].sort(
      (a, b) => Number(a.is_agent) - Number(b.is_agent) || RANK[a.role] - RANK[b.role] || name(a).localeCompare(name(b)),
    );
    if (out) return [{ title: 'Members', list: sorted }];
    return [
      { title: 'Online', list: sorted.filter((m) => seen(m) !== 'offline') },
      { title: 'Offline', list: sorted.filter((m) => seen(m) === 'offline') },
    ].filter((g) => g.list.length);
  });

  let open: string | null = $state(null);
  let nick = $state('');
  let busy = $state(false);

  function toggle(m: MemberInfo) {
    open = open === m.person.id ? null : m.person.id;
    nick = m.nickname ?? '';
  }

  function menu(e: MouseEvent, m: MemberInfo) {
    e.preventDefault();
    open = m.person.id;
    nick = m.nickname ?? '';
  }

  async function message(m: MemberInfo) {
    open = null;
    await app.openDm(cid, [m.person.id]);
  }

  /** Do you let it open files, for your part (its owner, an admin, or
   * both)? */
  function letsFiles(m: MemberInfo): boolean {
    return (!m.can_pause || !!m.files?.owner) && (!m.can_mute || !!m.files?.admins);
  }

  async function saveNick(m: MemberInfo, value: string | null) {
    busy = true;
    if (await app.setNickname(cid, m.person.id, value)) nick = value ?? '';
    busy = false;
  }

  function cardKeys(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      (e.currentTarget as HTMLElement).closest('li')?.querySelector<HTMLElement>('.member')?.focus();
      open = null;
    }
  }

  /** On the card: scrolls the list so all of it shows, when it opens,
   * grows, or the window changes size. (Its height is capped in CSS; past
   * that, the card itself scrolls.) */
  function keepInView(card: HTMLElement) {
    const show = () => card.scrollIntoView?.({ block: 'nearest' });
    // In a window that got smaller, also what you were at in the card.
    const resized = () => {
      show();
      const at = document.activeElement;
      if (at && at !== card && card.contains(at)) at.scrollIntoView?.({ block: 'nearest' });
    };
    show();
    const grows = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(show);
    grows?.observe(card);
    window.addEventListener('resize', resized);
    return () => {
      grows?.disconnect();
      window.removeEventListener('resize', resized);
    };
  }
</script>

<aside class="members" aria-label="Members">
  {#each groups as g (g.title)}
    <h3>{g.title} — {g.list.length}</h3>
    <ul>
      {#each g.list as m (m.person.id)}
        {const w = $derived(app.who(cid, m.person))}
        {const owner = $derived(m.agent_owner ? app.who(cid, m.agent_owner).name : null)}
        {const p = $derived(seen(m))}
        {const stopped = $derived(app.stopped(cid, m))}
        <li class={{ offline: p === 'offline' && !out }}>
          <button
            type="button"
            class="member"
            aria-expanded={open === m.person.id ? 'true' : 'false'}
            aria-label={`${w.name}${w.badge ? `, badge ${w.badge.emoji}` : ''}${w.tag ? `, ${w.tag}` : ''}${w.lookalike ? ', same name as someone else' : ''}${spoken(w)}${m.is_agent ? `, agent${owner ? ` run by ${owner}` : ''}` : ''}${stopped ? ', stopped' : ''}${m.paused ? ', paused' : ''}${m.muted ? ', muted' : ''}, ${roleName(m)}${out ? '' : `, ${presenceWords(p)}`}`}
            onclick={() => toggle(m)}
            oncontextmenu={(e) => menu(e, m)}
          >
            <Avatar {cid} person={m.person} size={32} status={out ? null : p} />
            <span class="text">
              <span class="name">
                <span class="primary">{w.name}</span>
                <NameMarks {w} flag={false} />
                {#if m.is_agent}<span class="badge">Agent</span>{/if}
                {#if m.paused && !stopped}<span class="flag">Paused</span>{/if}
                {#if m.muted && !stopped}<span class="flag bad">Muted</span>{/if}
              </span>
              {#if w.tag}<span class="sub whole">{w.tag}</span>{/if}
              {#if w.caution}<span class={['sub whole', { careful: serious(w.caution) }]}>{cautionFlag(w.caution)}</span>{/if}
              {#if stopped}<span class="sub"><span class="flag bad">Stopped</span> · run by {owner}</span>
              {:else if owner}<span class="sub">run by {owner}</span>
              {:else if w.tag}<!-- Their ID says enough. -->
              {:else if m.nickname}<span class="sub">{m.profile_name ?? m.person.key_name}</span>
              {:else if p === 'idle'}<span class="sub">Idle</span>{/if}
            </span>
          </button>
          {#if open === m.person.id}
            <!-- A tab stop, so the arrow keys can scroll it in a small window. -->
            <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
            <div class="card" role="group" aria-label={`${w.name}'s card`} tabindex="0" onkeydown={cardKeys} {@attach keepInView}>
              <div class="c-top">
                <Avatar {cid} person={m.person} size={40} />
                <div class="c-who">
                  <p class="c-name">
                    {w.name}
                    <NameMarks {w} flag={false} big />
                  </p>
                  <p class="c-handle">{w.id ?? m.handle}</p>
                </div>
              </div>
              {#if m.profile_name && m.nickname}<p class="c-role">calls themself {m.profile_name}</p>{/if}
              <p class="c-role">{roleName(m)}{owner ? ` · run by ${owner}` : ''}{stopped ? ' · stopped' : out ? '' : ` · ${presenceWords(p)}`}</p>
              {#if stopped}
                <p class="hint">
                  It stopped because {m.agent_owner?.id === c?.me.person.id ? "you aren't" : `${owner ?? 'the person who runs it'} isn't`} in {c?.info.name} any more.
                  It can't read or post here.
                </p>
              {/if}
              {#if w.caution}
                <p class={['warn', { soft: !serious(w.caution) }]}>
                  {cautionWords(w.caution)}
                  {#if w.caution.kind.startsWith('like_') && !out && !m.is_agent}
                    If you know who this is, compare numbers or give them a nickname, and Pooch stops saying it.{/if}
                </p>
              {:else if w.lookalike && !m.is_you}
                <p class="hint">Someone else in {c?.info.name} has a name that looks like this. The badge and the ID help tell them apart.{w.check?.matched || m.is_agent ? '' : ' To be sure who this is, compare numbers.'}</p>
              {/if}
              {#if m.mixed}<p class="hint">Their name mixes letters from different alphabets.</p>{/if}

              {#if out}
                <!-- Nothing to do here but read. -->
              {:else if m.is_you}
                <p class="hint">Everyone here sees you as <strong>{m.handle}</strong>.</p>
                <button type="button" class="btn" onclick={() => { open = null; app.show({ kind: 'settings' }); }}>Edit your profile</button>
                <label class="check">
                  <input
                    type="checkbox"
                    checked={c?.appearOffline ?? false}
                    onchange={(e) => void app.setAppearOffline(cid, e.currentTarget.checked)}
                  />
                  Appear offline
                </label>
              {:else}
                {#if !stopped}
                  <button type="button" class="btn primary" onclick={() => void message(m)}>Send a message</button>
                {/if}
                <form
                  class="nick"
                  onsubmit={(e) => {
                    e.preventDefault();
                    void saveNick(m, nick.trim() || null);
                  }}
                >
                  <label class="label" for={`nick-${m.person.id}`}>Your nickname for them (only you see it)</label>
                  <div class="row">
                    <input id={`nick-${m.person.id}`} class="input" bind:value={nick} maxlength="32" placeholder="Nickname" />
                    <button type="submit" class="btn" disabled={busy}>Save</button>
                  </div>
                </form>
                {#if !m.is_agent}
                  <Compare {cid} {m} name={w.name} />
                {:else if m.agent_owner && m.agent_owner.id !== c?.me.person.id}
                  {const by = $derived(app.who(cid, m.agent_owner))}
                  <p class="hint after">
                    {by.check?.matched
                      ? `You compared numbers with ${by.name}, who runs it, and Pooch makes sure that it's theirs.`
                      : `To be sure whose agent this is, compare numbers with ${by.name}, who runs it.`}
                  </p>
                {/if}
                {#if m.is_agent && !stopped && (m.can_pause || m.can_mute)}
                  <div class="agent-controls" role="group" aria-label="Agent controls">
                    {#if m.can_pause}
                      <button type="button" class="btn" onclick={() => void app.pauseAgent(cid, m.person.id, !m.paused)}>
                        {m.paused ? 'Resume' : 'Pause'}
                      </button>
                    {/if}
                    {#if m.can_mute}
                      <button type="button" class="btn danger" onclick={() => void app.muteAgent(cid, m.person.id, !m.muted)}>
                        {m.muted ? 'Unmute' : 'Mute'}
                      </button>
                    {/if}
                  </div>
                  <p class="hint after">
                    Paused: its owner stopped it for now. Muted: an admin stopped it everywhere here. Either way it can still
                    read, but nothing it posts is accepted.
                  </p>
                {/if}
                {#if m.is_agent && !stopped && m.files}
                  <div class="agent-files" role="group" aria-label="Files">
                    <p class="hint">{agentFilesWords(m.files)}</p>
                    {#if m.can_set_files}
                      {const on = $derived(letsFiles(m))}
                      <button type="button" class="btn" onclick={() => void app.setAgentFiles(cid, m.person.id, !on)}>
                        {on ? "Don't let it open files" : 'Let it open files'}
                      </button>
                    {/if}
                  </div>
                {/if}
                {const items = $derived(moderationItems(app, cid, m))}
                {#if items.length}
                  <div class="moderate" role="group" aria-label={`Moderation: ${w.name}`}>
                    {#each items as i (i.label)}
                      <button type="button" class={['btn', 'outline', { bad: i.danger }]} aria-haspopup="dialog" onclick={i.run}>{i.short}</button>
                    {/each}
                  </div>
                {/if}
              {/if}
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/each}
  {#if app.moderates(cid)}{#key cid}<BannedList {cid} />{/key}{/if}
</aside>

<style>
  .members {
    flex: none;
    width: 240px;
    background: var(--bg-sidebar);
    overflow-y: auto;
    padding: 8px 8px 16px;
  }

  h3 {
    margin: 16px 8px 4px;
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

  /* Offline: a faded picture and a quieter name, still easy to read. */
  li.offline .member :global(.avatar) {
    opacity: 0.55;
  }

  li.offline .name .primary {
    color: var(--text-muted);
  }

  .member {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    border: 0;
    background: none;
    border-radius: 6px;
    padding: 5px 8px;
    text-align: left;
  }

  .member:hover,
  .member[aria-expanded='true'] {
    background: var(--bg-hover);
  }

  .text {
    min-width: 0;
    display: flex;
    flex-direction: column;
    line-height: 1.25;
  }

  .name {
    display: flex;
    align-items: center;
    gap: 5px;
    font-weight: 500;
    color: var(--heading);
    overflow: hidden;
    white-space: nowrap;
  }

  .primary {
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .sub {
    font-size: 12px;
    color: var(--text-muted);
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  /* Never cut off: the end of an ID counts as much as the start. */
  .sub.whole {
    font-size: 11px;
    white-space: normal;
    overflow-wrap: anywhere;
  }

  .sub.careful {
    font-weight: 700;
    color: var(--warn);
  }

  .card .warn {
    margin: 8px 0;
    font-size: 14px;
    color: var(--warn);
  }

  .card .warn.soft {
    color: var(--text-muted);
  }

  .badge {
    font-size: 10px;
    font-weight: 700;
    text-transform: uppercase;
    background: var(--accent);
    color: var(--on-accent);
    border-radius: 4px;
    padding: 1px 4px;
  }

  .flag {
    font-size: 10px;
    font-weight: 700;
    text-transform: uppercase;
    color: var(--warn);
  }

  .flag.bad {
    color: var(--danger);
  }

  .card {
    margin: 4px 0 8px;
    padding: 12px;
    /* The window less the top bar, their row above, and some air. */
    max-height: calc(100vh - 124px);
    overflow-y: auto;
    scroll-margin: 8px;
    border-radius: 8px;
    background: var(--bg-popover);
    border: 1px solid var(--border);
    box-shadow: var(--shadow);
  }

  .card p {
    margin: 0 0 4px;
  }

  .card .hint.after {
    margin: 10px 0 0;
  }

  .c-top {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 6px;
  }

  .c-who {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .c-who p {
    margin: 0;
  }

  .c-name {
    display: flex;
    align-items: center;
    gap: 6px;
    font-weight: 700;
    font-size: 16px;
    color: var(--heading);
  }

  .c-handle,
  .c-role {
    font-size: 13px;
    color: var(--text-muted);
  }

  .card .btn {
    width: 100%;
    margin-top: 8px;
  }

  .nick {
    margin-top: 14px;
  }

  .nick .label {
    display: block;
    margin-bottom: 6px;
    line-height: 1.3;
  }

  .nick .row {
    display: flex;
    gap: 6px;
  }

  .nick .row .btn {
    width: auto;
    margin-top: 0;
  }

  .agent-files {
    margin-top: 12px;
    padding-top: 10px;
    border-top: 1px solid var(--border);
  }

  .moderate {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 12px;
    padding-top: 12px;
    border-top: 1px solid var(--border);
  }

  .card .moderate .btn {
    flex: 1 1 auto;
    width: auto;
    margin-top: 0;
    padding: 5px 10px;
  }

  .moderate .bad {
    color: var(--danger);
    border-color: var(--danger);
  }

  .agent-controls {
    display: flex;
    gap: 6px;
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 10px;
    font-size: 14px;
  }

  .check input {
    accent-color: var(--accent);
  }
</style>
