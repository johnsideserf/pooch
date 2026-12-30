<script lang="ts">
  // Quiet lines about people between the messages. A few in a
  // row are one line that opens, by keyboard too.
  import { fullTime, stamp } from '../lib/format';
  import { lineParts, type Lines } from '../lib/peopleLines';
  import { app } from '../lib/state.svelte';
  import type { PeopleLine, Person } from '../lib/types';
  import NameMarks from './NameMarks.svelte';

  let { cid, group }: { cid: string; group: Lines } = $props();

  // By ID: anybody can choose the name "you".
  const me = $derived(app.communities[cid]?.me.person.id ?? null);
  const last = $derived(group.lines[group.lines.length - 1]);
</script>

{#snippet time(ts: number)}
  <time datetime={new Date(ts).toISOString()} title={fullTime(ts)}>{stamp(ts)}</time>
{/snippet}

{#snippet name(p: Person)}
  {#each [app.who(cid, p)] as w (p.id)}<span class="who">{w.name}{#if w.tag}<span class="tag">{` (${w.tag})`}</span>{/if}</span><NameMarks
      {w}
      apart
    />{/each}
{/snippet}

{#snippet sentence(l: PeopleLine)}
  <span class="words"
    >{#each lineParts(l, me) as p, i (i)}{#if typeof p === 'string'}{p}{:else}{@render name(p.person)}{/if}{/each}</span
  >
  {@render time(l.ts)}
{/snippet}

<li class="people-line">
  {#if group.folded}
    <details>
      <summary>{group.folded} {@render time(last.ts)}</summary>
      <ul>
        {#each group.lines as l (l.id)}<li>{@render sentence(l)}</li>{/each}
      </ul>
    </details>
  {:else}
    {@render sentence(last)}
  {/if}
</li>

<style>
  .people-line {
    list-style: none;
    margin: 6px 16px;
    padding-left: calc(var(--gutter, 72px) - 16px);
    font-size: 13px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }

  .words {
    white-space: pre-wrap;
  }

  .who {
    font-weight: 600;
  }

  .tag {
    font-weight: 400;
  }

  time {
    margin-left: 4px;
    font-size: 12px;
    white-space: nowrap;
    color: var(--text-faint);
  }

  summary {
    width: fit-content;
    cursor: pointer;
    border-radius: 4px;
  }

  summary:hover {
    color: var(--text);
  }

  ul {
    margin: 4px 0 0;
    padding: 0 0 0 14px;
  }

  ul li {
    list-style: none;
    margin: 3px 0;
  }
</style>
