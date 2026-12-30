<script lang="ts" module>
  export interface MenuItem {
    label: string;
    /** The same in a word or two, where it's clear who it's about. */
    short?: string;
    run: () => void;
    danger?: boolean;
    /** A line above it: what follows is about something else. */
    apart?: boolean;
    /** One of a few choices, and whether it's the one chosen. */
    checked?: boolean;
  }

  /** Where a menu opens: at the pointer, or by a button (right edges in
   * line), under it if there's room and else above. */
  export interface MenuAt {
    x: number;
    y: number;
    button?: DOMRect;
  }

  /** For a right-click (or the menu key). Null where the system's own menu
   * is of more use: on selected text, in a field, on a picture. */
  export function menuAt(e: MouseEvent): MenuAt | null {
    const on = e.target as HTMLElement;
    if (window.getSelection()?.toString() || on.closest('input, textarea, img')) return null;
    if (e.clientX || e.clientY) return { x: e.clientX, y: e.clientY };
    const r = on.getBoundingClientRect();
    return { x: r.left + 24, y: r.top + 24 };
  }
</script>

<script lang="ts">
  import Icon from './Icon.svelte';

  // The small menu behind "More" and a right-click. The first item takes
  // the focus; arrows move, Esc or a click elsewhere closes, and the focus
  // goes back where it was.
  let {
    label,
    items,
    at,
    onclose,
    heading,
    note,
  }: { label: string; items: MenuItem[]; at: MenuAt; onclose: () => void; heading?: string; note?: string } = $props();
  const id = $props.id();

  let before: HTMLElement | null = null;

  function close() {
    before?.focus?.();
    onclose();
  }

  function pick(i: MenuItem) {
    close();
    i.run();
  }

  function keys(e: KeyboardEvent) {
    // The list behind it has keys of its own.
    e.stopPropagation();
    if (e.key === 'Escape' || e.key === 'Tab') {
      e.preventDefault();
      close();
      return;
    }
    const all = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLElement>('[role^="menuitem"]')];
    const now = all.indexOf(document.activeElement as HTMLElement);
    const next = { ArrowDown: (now + 1) % all.length, ArrowUp: (now - 1 + all.length) % all.length, Home: 0, End: all.length - 1 }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    all[next]?.focus();
  }

  function opened(node: HTMLElement) {
    before = document.activeElement as HTMLElement | null;
    // Inside the window, whatever the corner.
    const r = node.getBoundingClientRect();
    const b = at.button;
    const left = b ? b.right - r.width : at.x;
    const fits = !b || b.bottom + 4 + r.height + 8 <= window.innerHeight;
    const top = !b ? at.y : fits ? b.bottom + 4 : b.top - 4 - r.height;
    const inside = (v: number, size: number, max: number) => Math.max(8, Math.min(v, max - size - 8));
    node.style.left = `${inside(left, r.width, window.innerWidth)}px`;
    node.style.top = `${inside(top, r.height, window.innerHeight)}px`;
    node.querySelector<HTMLElement>('[role^="menuitem"]')?.focus({ preventScroll: true });
    const away = (e: Event) => {
      const on = e.target as HTMLElement;
      // (The button that opened it closes it by itself.)
      if (!node.contains(on) && !on.closest?.('[aria-haspopup="menu"][aria-expanded="true"]')) onclose();
    };
    document.addEventListener('mousedown', away, true);
    document.addEventListener('wheel', away, { capture: true, passive: true });
    window.addEventListener('resize', onclose);
    return () => {
      document.removeEventListener('mousedown', away, true);
      document.removeEventListener('wheel', away, true);
      window.removeEventListener('resize', onclose);
    };
  }
</script>

<div class="menu" role="menu" aria-label={label} aria-describedby={note ? id : undefined} tabindex="-1" onkeydown={keys} {@attach opened}>
  {#if heading}<p class="heading" aria-hidden="true">{heading}</p>{/if}
  {#if note}<p class="note" {id}>{note}</p>{/if}
  {#each items as i (i.label)}
    {#if i.checked === undefined}
      <button type="button" role="menuitem" class={{ danger: i.danger, apart: i.apart }} onclick={() => pick(i)}>{i.label}</button>
    {:else}
      <button type="button" role="menuitemradio" aria-checked={i.checked ? 'true' : 'false'} class={['choice', { apart: i.apart }]} onclick={() => pick(i)}>
        {i.label}{#if i.checked}<Icon name="check" size={16} />{/if}
      </button>
    {/if}
  {/each}
</div>

<style>
  .menu {
    position: fixed;
    left: 0;
    top: 0;
    z-index: 30;
    min-width: 180px;
    max-width: 320px;
    display: flex;
    flex-direction: column;
    background: var(--bg-popover);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 6px;
    box-shadow: var(--shadow);
  }

  button {
    text-align: left;
    border: 0;
    background: none;
    border-radius: 4px;
    padding: 7px 10px;
    overflow-wrap: anywhere;
  }

  .choice {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  .heading,
  .note {
    margin: 0;
    padding: 4px 10px 0;
    max-width: 260px;
    font-size: 12px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }

  .heading {
    font-weight: 700;
    color: var(--heading);
  }

  .heading + button,
  .note + button {
    margin-top: 6px;
  }

  .apart {
    position: relative;
    margin-top: 11px;
  }

  .apart::before {
    content: '';
    position: absolute;
    left: 4px;
    right: 4px;
    top: -6px;
    height: 1px;
    background: var(--border);
  }

  button:hover,
  button:focus-visible {
    background: var(--accent);
    color: var(--on-accent);
  }

  .danger {
    color: var(--danger);
  }

  .danger:hover,
  .danger:focus-visible {
    background: var(--danger-bg);
    color: #fff;
  }
</style>
