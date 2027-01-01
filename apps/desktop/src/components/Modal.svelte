<script lang="ts">
  // A dialog: labelled, focus kept inside while open, Esc or a click
  // outside closes it, and focus goes back where it was.
  import type { Snippet } from 'svelte';
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';

  let {
    title,
    onclose,
    children,
    wide = false,
    bare = false,
    viewer = false,
    describedby,
  }: {
    title: string;
    onclose: () => void;
    children: Snippet;
    wide?: boolean;
    /** No title bar (the quick switcher). */
    bare?: boolean;
    /** As big as what's in it (the picture viewer). */
    viewer?: boolean;
    describedby?: string;
  } = $props();

  let box: HTMLDivElement | undefined = $state();
  const titleId = `dlg-${Math.random().toString(36).slice(2, 8)}`;

  const FOCUSABLE =
    'a[href], button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

  onMount(() => {
    const before = document.activeElement as HTMLElement | null;
    const first = box?.querySelector<HTMLElement>('[data-autofocus]') ?? box?.querySelector<HTMLElement>(FOCUSABLE);
    first?.focus();
    return () => before?.focus?.();
  });

  // On the window, so Esc and Tab work even if focus slipped out (say,
  // after the element that had it went away).
  function keydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      e.preventDefault();
      onclose();
      return;
    }
    if (e.key !== 'Tab' || !box) return;
    const items = [...box.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
      (el) => el.offsetParent !== null || el === document.activeElement,
    );
    if (!items.length) return;
    const first = items[0];
    const last = items[items.length - 1];
    const inside = box.contains(document.activeElement);
    if (!inside) {
      e.preventDefault();
      (e.shiftKey ? last : first).focus();
    } else if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  }
</script>

<svelte:window onkeydown={keydown} />

<div class="overlay" role="presentation" onmousedown={(e) => e.target === e.currentTarget && onclose()}>
  <div
    class={['dialog', { wide, bare, viewer }]}
    role="dialog"
    aria-modal="true"
    aria-labelledby={bare ? undefined : titleId}
    aria-label={bare ? title : undefined}
    aria-describedby={describedby}
    tabindex="-1"
    bind:this={box}
  >
    {#if !bare}
      <div class="head">
        <h2 id={titleId}>{title}</h2>
        <button class="icon-btn" type="button" aria-label="Close" onclick={onclose}><Icon name="x" /></button>
      </div>
    {/if}
    <div class="body">
      {@render children()}
    </div>
  </div>
</div>

<style>
  .overlay {
    position: fixed;
    inset: 0;
    z-index: 50;
    background: var(--bg-overlay);
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px;
  }

  .dialog {
    width: min(460px, 100%);
    max-height: calc(100vh - 48px);
    display: flex;
    flex-direction: column;
    background: var(--bg-main);
    border-radius: 10px;
    box-shadow: var(--shadow);
    animation: pop 0.14s ease-out;
  }

  .dialog.wide {
    width: min(640px, 100%);
  }

  .dialog.bare {
    width: min(560px, 100%);
    align-self: flex-start;
    margin-top: 12vh;
    background: var(--bg-sidebar);
  }

  .dialog.viewer {
    width: auto;
    min-width: min(360px, 100%);
    max-width: 100%;
  }

  .viewer h2 {
    min-width: 0;
    font-size: 16px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 16px 16px 4px 20px;
  }

  h2 {
    margin: 0;
    font-size: 20px;
    color: var(--heading);
  }

  .body {
    padding: 12px 20px 20px;
    overflow: auto;
  }

  .bare .body {
    padding: 16px;
  }

  @keyframes pop {
    from {
      transform: scale(0.97);
      opacity: 0;
    }
  }
</style>
