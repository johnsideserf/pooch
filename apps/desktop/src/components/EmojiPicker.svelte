<script lang="ts">
  // A small reaction picker: common emoji from the system font (nothing
  // downloaded). Arrow keys move, Enter picks, Esc closes.
  import { onMount } from 'svelte';

  let { onpick, onclose }: { onpick: (emoji: string) => void; onclose: () => void } = $props();

  const EMOJI = [
    '👍', '❤️', '😂', '🎉', '😮', '😢', '🙏', '👀',
    '✅', '🔥', '💯', '🐾', '👋', '🤔', '😅', '🙌',
    '👎', '😍', '🚀', '⭐', '☕', '🍕', '🐶', '🤖',
  ];
  const COLS = 8;

  let at = $state(0);
  let grid: HTMLDivElement | undefined = $state();

  onMount(() => {
    grid?.querySelector<HTMLButtonElement>('button')?.focus();
    const away = (e: MouseEvent) => {
      if (grid && !grid.contains(e.target as Node)) onclose();
    };
    setTimeout(() => document.addEventListener('mousedown', away), 0);
    return () => document.removeEventListener('mousedown', away);
  });

  function key(e: KeyboardEvent) {
    const moves: Record<string, number> = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: COLS, ArrowUp: -COLS };
    if (e.key in moves) {
      e.preventDefault();
      at = Math.min(EMOJI.length - 1, Math.max(0, at + moves[e.key]));
      grid?.querySelectorAll<HTMLButtonElement>('button')[at]?.focus();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onclose();
    }
  }
</script>

<!-- Arrow keys move between the emoji buttons inside (a roving tab stop). -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="picker" role="group" aria-label="Pick a reaction" bind:this={grid} onkeydown={key}>
  {#each EMOJI as emoji, i (emoji)}
    <button
      type="button"
      tabindex={i === at ? 0 : -1}
      aria-label={`React with ${emoji}`}
      onclick={() => onpick(emoji)}
      onfocus={() => (at = i)}>{emoji}</button
    >
  {/each}
</div>

<style>
  .picker {
    position: absolute;
    right: 8px;
    top: -8px;
    transform: translateY(-100%);
    z-index: 20;
    display: grid;
    grid-template-columns: repeat(8, 36px);
    gap: 2px;
    padding: 8px;
    background: var(--bg-popover);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: var(--shadow);
  }

  button {
    width: 36px;
    height: 36px;
    border: 0;
    border-radius: 6px;
    background: none;
    font-size: 20px;
  }

  button:hover,
  button:focus-visible {
    background: var(--bg-hover);
  }
</style>
