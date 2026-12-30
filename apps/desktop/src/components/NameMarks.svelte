<script lang="ts">
  // What Pooch puts after a name: their badge, a mark if you compared
  // numbers with them, and a few words if you should be careful (spike 14).
  //
  // The mark is a drawing, not a character, and stands after the badge,
  // where no name reaches. A name with a tick in it gets "Misleading name".
  import { cautionFlag, serious } from '../lib/checks';
  import type { Shown } from '../lib/people';

  let {
    w,
    flag = true,
    big = false,
    apart = false,
  }: {
    w: Pick<Shown, 'badge' | 'check' | 'caution'>;
    /** Say why to be careful. */
    flag?: boolean;
    big?: boolean;
    /** Leave a space before it (where the parent doesn't). */
    apart?: boolean;
  } = $props();
</script>

{#if w.badge || w.check?.matched || (flag && w.caution)}
  <span class={['marks', { big, apart }]}>
    {#if w.badge}<span class="key-badge" title="Their badge: it helps tell people with similar names apart">{w.badge.emoji}</span>{/if}
    {#if w.check?.matched}
      <span class="checked" title="You compared numbers with them. Only you see this mark.">
        <svg viewBox="0 0 24 24" width={big ? 18 : 15} height={big ? 18 : 15} aria-hidden="true">
          <path class="shape" d="M12 1.5l9 3.4v6.2c0 5.6-3.8 9.6-9 11.4-5.2-1.8-9-5.8-9-11.4V4.9z" />
          <path class="tick" d="M7.5 12.2l3.2 3.2 6-6.6" />
        </svg><span class="sr-only">checked by you</span>
      </span>
    {/if}
    {#if flag && w.caution}<span class={['caution', { soft: !serious(w.caution) }]}>{cautionFlag(w.caution)}</span>{/if}
  </span>
{/if}

<style>
  .marks {
    display: inline-flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 5px;
    line-height: 1.2;
    vertical-align: middle;
    align-self: center;
  }

  .marks.apart {
    margin-left: 6px;
  }

  .key-badge {
    /* Emoji fonts first: some text fonts have a thin ⚡ or ⚓ of their own. */
    font-family: 'Apple Color Emoji', 'Segoe UI Emoji', 'Noto Color Emoji', sans-serif;
    font-size: 12px;
    font-weight: 400;
    line-height: 1;
    white-space: nowrap;
  }

  .big .key-badge {
    font-size: 16px;
  }

  .checked {
    display: inline-flex;
    flex: none;
  }

  .shape {
    fill: var(--ok);
  }

  .tick {
    fill: none;
    stroke: var(--bg-main);
    stroke-width: 3;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .caution {
    font-size: 11px;
    font-weight: 700;
    line-height: 1.3;
    color: var(--warn);
    white-space: nowrap;
  }

  .caution.soft {
    font-weight: 500;
    color: var(--text-muted);
  }
</style>
