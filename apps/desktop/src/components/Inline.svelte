<script lang="ts" module>
  /** How a mention token is shown: the person's name, and whether it's you. */
  export type MentionInfo = { label: string; you: boolean };
</script>

<script lang="ts">
  // Renders inline markdown nodes with text nodes only (no HTML).
  import type { Inline } from '../lib/markdown';
  import Self from './Inline.svelte';

  let {
    nodes,
    resolve,
    onlink,
  }: {
    nodes: Inline[];
    resolve?: (token: string) => MentionInfo | null;
    onlink?: (href: string) => void;
  } = $props();

  let shown: Record<number, boolean> = $state({});
</script>

{#each nodes as n, i (i)}
  {#if n.t === 'text'}{n.v}{:else if n.t === 'br'}<br />{:else if n.t === 'code'}<code
      class="md-code">{n.v}</code
    >{:else if n.t === 'strong'}<strong><Self nodes={n.c} {resolve} {onlink} /></strong>{:else if n.t === 'em'}<em
      ><Self nodes={n.c} {resolve} {onlink} /></em
    >{:else if n.t === 'strike'}<s><Self nodes={n.c} {resolve} {onlink} /></s>{:else if n.t === 'spoiler'}<button
      type="button"
      class={['md-spoiler', { shown: shown[i] }]}
      aria-label={shown[i] ? undefined : 'Spoiler: press to show'}
      aria-pressed={shown[i] ? 'true' : 'false'}
      onclick={() => (shown[i] = !shown[i])}><span aria-hidden={shown[i] ? 'false' : 'true'}><Self nodes={n.c} {resolve} {onlink} /></span></button
    >{:else if n.t === 'link'}<button
      type="button"
      class="md-link"
      title={`${n.href} (click to copy)`}
      onclick={() => onlink?.(n.href)}>{n.v}</button
    >{:else if n.t === 'mention'}{#if resolve?.(n.v)}<span class="md-mention">@{resolve(n.v)?.label}</span
      >{:else}@{n.v}{/if}{/if}
{/each}

<style>
  .md-code {
    background: var(--code-bg);
    border-radius: 4px;
    padding: 0.1em 0.3em;
    font-size: 0.88em;
  }

  .md-link {
    display: inline;
    border: 0;
    padding: 0;
    background: none;
    color: var(--accent-text);
    text-align: left;
    word-break: break-all;
  }

  .md-link:hover {
    text-decoration: underline;
  }

  .md-mention {
    background: var(--pill-bg);
    color: var(--accent-text);
    border-radius: 4px;
    padding: 0 2px;
    font-weight: 600;
  }

  .md-spoiler {
    display: inline;
    border: 0;
    padding: 0 2px;
    border-radius: 4px;
    background: var(--spoiler);
    color: transparent;
    text-align: left;
  }

  .md-spoiler span {
    visibility: hidden;
  }

  .md-spoiler.shown {
    background: var(--bg-active);
    color: inherit;
  }

  .md-spoiler.shown span {
    visibility: visible;
  }
</style>
