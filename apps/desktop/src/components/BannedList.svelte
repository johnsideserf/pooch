<script lang="ts">
  // Under the members, for moderators and up: who is banned, by whom, and
  // a way to lift it (spike 10). Closed until you open it.
  import { sameDay } from '../lib/format';
  import { app } from '../lib/state.svelte';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid }: { cid: string } = $props();

  const list = $derived(app.communities[cid]?.banned ?? []);
  let open = $state(false);

  function day(ts: number): string {
    return sameDay(ts, Date.now()) ? 'today' : new Date(ts).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
  }
</script>

{#if list.length}
  <h3>
    <button type="button" aria-expanded={open ? 'true' : 'false'} onclick={() => (open = !open)}>
      Banned — {list.length}
      <span class={['chevron', { open }]}><Icon name="chevron" size={14} /></span>
    </button>
  </h3>
  {#if open}
    <ul aria-label="Banned people">
      {#each list as b (b.member.person.id)}
        {const w = $derived(app.who(cid, b.member.person))}
        <li>
          <Avatar {cid} person={b.member.person} size={24} />
          <div class="text">
            <p class="name"><span>{w.name}</span><NameMarks {w} /></p>
            {#if w.tag}<p class="sub whole">{w.tag}</p>{/if}
            {#if b.by}<p class="sub">by {app.nameOf(cid, b.by)}{b.ts ? `, ${day(b.ts)}` : ''}</p>{/if}
          </div>
          {#if b.member.can?.unban}
            <button
              type="button"
              class="btn"
              aria-label={`Unban ${app.nameOf(cid, b.member.person)}`}
              onclick={() => app.show({ kind: 'person', act: 'unban', member: b.member.person.id })}>Unban</button
            >
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
{/if}

<style>
  h3 {
    margin: 16px 0 4px;
    font-size: 12px;
  }

  h3 button {
    display: flex;
    align-items: center;
    gap: 4px;
    border: 0;
    background: none;
    padding: 2px 8px;
    font: inherit;
    text-transform: uppercase;
    letter-spacing: 0.02em;
    color: var(--text-muted);
  }

  h3 button:hover {
    color: var(--text);
  }

  .chevron {
    display: inline-flex;
    transform: rotate(-90deg);
  }

  .chevron.open {
    transform: none;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 5px 8px;
  }

  .text {
    flex: 1;
    min-width: 0;
    line-height: 1.25;
  }

  p {
    margin: 0;
  }

  .name {
    display: flex;
    align-items: center;
    gap: 5px;
    font-weight: 500;
    color: var(--heading);
  }

  .name span:first-child {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .sub {
    font-size: 12px;
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Never cut off: the end of an ID counts as much as the start. */
  .sub.whole {
    font-size: 11px;
    white-space: normal;
    overflow-wrap: anywhere;
  }

  .btn {
    flex: none;
    min-height: 28px;
    padding: 4px 8px;
    font-size: 13px;
  }
</style>
