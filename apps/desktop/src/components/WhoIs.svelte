<script lang="ts">
  // Who a dialog is about: picture, name, badge and mark, so that someone
  // with the same name isn't taken for them. Someone whose name looks like
  // another one has their ID here too, and what to be careful about is said
  // in full (spike 14).
  import { cautionWords, serious } from '../lib/checks';
  import { app } from '../lib/state.svelte';
  import type { MemberInfo } from '../lib/types';
  import Avatar from './Avatar.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid, m }: { cid: string; m: Pick<MemberInfo, 'person' | 'agent_owner'> } = $props();

  const w = $derived(app.who(cid, m.person));
  const owner = $derived(m.agent_owner ? app.nameOf(cid, m.agent_owner) : null);
</script>

<div class="who">
  <Avatar {cid} person={m.person} size={40} />
  <div class="text">
    <p class="name">{w.name}<NameMarks {w} flag={false} apart /></p>
    {#if w.tag}<p class="sub">{w.tag}</p>{/if}
    {#if w.agent}<p class="sub">Agent{owner ? ` run by ${owner}` : ''}</p>{/if}
  </div>
</div>
{#if w.caution}
  <p class={['warn', { soft: !serious(w.caution) }]}>{cautionWords(w.caution)}</p>
{:else if w.lookalike}
  <p class="warn soft">Someone else here has a name that looks the same. This one's badge is {w.badge?.emoji ?? 'above'}{w.id ? ` and the ID is ${w.id}` : ''}.</p>
{/if}

<style>
  .who {
    display: flex;
    align-items: center;
    gap: 12px;
    margin: 0 0 12px;
    padding: 10px 12px;
    background: var(--bg-elev);
    border-radius: 8px;
  }

  .text {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  p {
    margin: 0;
  }

  .name {
    font-weight: 700;
    color: var(--heading);
  }

  .sub {
    font-size: 13px;
    color: var(--text-muted);
  }

  .warn {
    margin: 0 0 12px;
    font-size: 14px;
    color: var(--warn);
  }

  .warn.soft {
    color: var(--text-muted);
  }
</style>
