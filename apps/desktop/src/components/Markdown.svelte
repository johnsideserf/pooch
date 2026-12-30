<script lang="ts">
  // A message's text, formatted by our own sanitising renderer
  // (lib/markdown.ts): no HTML is ever produced.
  import type { Snippet } from 'svelte';
  import { emojiOnly, parse } from '../lib/markdown';
  import Inline, { type MentionInfo } from './Inline.svelte';

  let {
    text,
    resolve,
    onlink,
    after,
  }: {
    text: string;
    resolve?: (token: string) => MentionInfo | null;
    onlink?: (href: string) => void;
    /** Shown at the end of the last line ("(edited)"). */
    after?: Snippet;
  } = $props();

  const blocks = $derived(parse(text));
  const big = $derived(emojiOnly(text));
</script>

<div class={['md', { big }]}>
  {#each blocks as b, i (i)}
    {#if b.t === 'p'}
      <p><Inline nodes={b.c} {resolve} {onlink} />{#if after && i === blocks.length - 1}{@render after()}{/if}</p>
    {:else if b.t === 'quote'}
      <blockquote><Inline nodes={b.c} {resolve} {onlink} /></blockquote>
    {:else}
      <pre><code>{b.v}</code></pre>
    {/if}
  {/each}
  {#if after && (blocks.length === 0 || blocks[blocks.length - 1].t !== 'p')}{@render after()}{/if}
</div>

<style>
  .md {
    overflow-wrap: anywhere;
    white-space: normal;
  }

  .md.big {
    font-size: 2.4em;
    line-height: 1.2;
  }

  p {
    margin: 0;
    white-space: pre-wrap;
  }

  blockquote {
    margin: 2px 0;
    padding: 0 0 0 10px;
    border-left: 4px solid var(--quote-bar);
    white-space: pre-wrap;
  }

  pre {
    margin: 4px 0;
    padding: 8px 10px;
    background: var(--code-bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow-x: auto;
    font-size: 0.88em;
    white-space: pre;
  }
</style>
