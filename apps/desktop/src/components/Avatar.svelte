<script lang="ts">
  // A round avatar: the person's chosen picture (an emoji, or a colour
  // with their initials), else initials on their badge's colour; for a
  // lookalike, their badge. It takes the person and looks the rest up
  // itself (people.ts), so everyone looks the same everywhere.
  import { avatarLook } from '../lib/people';
  import { app } from '../lib/state.svelte';
  import type { Person, Presence } from '../lib/types';
  import Icon from './Icon.svelte';

  let {
    cid,
    person,
    size = 40,
    status = null,
    preview,
  }: {
    cid: string;
    person: Person;
    size?: number;
    status?: Presence | null;
    /** A name and picture not saved yet (your profile settings). */
    preview?: { name: string; avatar: string | null };
  } = $props();

  const look = $derived(avatarLook({ ...app.who(cid, person), ...preview }));
</script>

<span
  class={['avatar', look.hue, { small: size <= 24, mid: size > 24 && size < 40, pic: look.kind === 'emoji', two: look.badge }]}
  aria-hidden="true"
>
  {#if look.kind === 'agent'}
    <Icon name="agent" size={size * 0.55} />
  {:else}
    {look.text}
  {/if}
  {#if status}
    <span class="dot {status}"></span>
  {/if}
</span>

<style>
  .avatar {
    position: relative;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 40px;
    height: 40px;
    border-radius: 50%;
    color: #fff;
    font-weight: 700;
    font-size: 15px;
    user-select: none;
  }

  .avatar.mid {
    width: 32px;
    height: 32px;
    font-size: 13px;
  }

  .avatar.small {
    width: 20px;
    height: 20px;
    font-size: 9px;
  }

  .dot {
    position: absolute;
    right: -2px;
    bottom: -2px;
    width: 12px;
    height: 12px;
    border-radius: 50%;
    border: 3px solid var(--bg-sidebar);
  }

  .dot.online {
    background: var(--ok);
  }

  .dot.offline {
    background: var(--text-faint);
  }

  .dot.idle {
    background: var(--warn);
  }

  .avatar.pic {
    font-size: 22px;
  }

  .avatar.mid.pic {
    font-size: 18px;
  }

  .avatar.small.pic {
    font-size: 12px;
  }

  /* A badge: two emoji side by side. */
  .avatar.pic.two {
    font-family: 'Apple Color Emoji', 'Segoe UI Emoji', 'Noto Color Emoji', sans-serif;
    font-size: 14px;
    letter-spacing: -1px;
    white-space: nowrap;
  }

  .avatar.mid.pic.two {
    font-size: 11px;
  }

  .avatar.small.pic.two {
    font-size: 8px;
  }
</style>
