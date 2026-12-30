<script lang="ts">
  // What is left of messages a moderator removed (spike 10): one quiet line
  // in their place. (A message its author deletes just goes.) Who removed
  // it is for the moderation log, not for here.
  import { fullTime, stamp } from '../lib/format';
  import type { ViewMessage } from '../lib/outbox';
  import { app } from '../lib/state.svelte';
  import Icon from './Icon.svelte';

  let {
    cid,
    m,
    count,
    focusable,
    onfocusrow,
  }: { cid: string; m: ViewMessage; count: number; focusable: boolean; onfocusrow: () => void } = $props();

  const name = $derived(app.nameOf(cid, m.author));
  const words = $derived(
    m.mine
      ? count === 1
        ? 'A moderator removed your message'
        : `A moderator removed ${count} of your messages`
      : count === 1
        ? `A moderator removed a message by ${name}`
        : `A moderator removed ${count} messages by ${name}`,
  );
</script>

<!-- One of the list's roving tab stops, like the messages around it. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<li class="msg removed" tabindex={focusable ? 0 : -1} data-key={m.key} aria-label={`${words}, ${stamp(m.ts)}`} onfocus={onfocusrow}>
  <span class="icon"><Icon name="trash" size={14} /></span>
  <span class="words">{words}</span>
  <time datetime={new Date(m.ts).toISOString()} title={fullTime(m.ts)}>{stamp(m.ts)}</time>
</li>

<style>
  .removed {
    list-style: none;
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 10px 0 0;
    padding: 3px 48px 3px 0;
    font-size: 13px;
    color: var(--text-muted);
  }

  .removed:focus-visible {
    outline-offset: -2px;
  }

  .icon {
    flex: none;
    width: 64px;
    display: flex;
    justify-content: center;
  }

  .words {
    font-style: italic;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  time {
    flex: none;
    font-size: 12px;
  }
</style>
