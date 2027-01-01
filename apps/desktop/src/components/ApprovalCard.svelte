<script lang="ts">
  // An agent asking before it acts (spike 7): who asks, what for in its
  // words, who may answer, and until when. Approve and Deny show only for
  // the people allowed to answer (the agent's owner, and admins when the
  // agent asked them too); everyone else sees where it stands. The answer
  // is a signed entry: the agent's server checks it covers exactly the
  // action it asked about, once. What it asks for is always in full view;
  // only the code of the exact action is behind "Details".
  import { fullTime, shortTime, stamp } from '../lib/format';
  import { app } from '../lib/state.svelte';
  import type { ApprovalInfo } from '../lib/types';
  import Avatar from './Avatar.svelte';

  let { cid, chid, a }: { cid: string; chid: string; a: ApprovalInfo } = $props();

  const agent = $derived(app.who(cid, a.agent));
  const who = $derived(
    [...a.approvers.map((p) => app.nameOf(cid, p)), ...(a.admins_too ? ['any admin'] : [])].join(' or '),
  );
  let now = $state(Date.now());
  $effect(() => {
    const t = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(t);
  });
  const late = $derived(a.status.state === 'pending' && now > a.expires_at);
  const phase = $derived(late ? 'expired' : a.status.state);
  let busy = $state(false);

  async function answer(approve: boolean) {
    busy = true;
    await app.answerApproval(cid, chid, a.id, approve);
    busy = false;
  }

  const words = $derived.by(() => {
    switch (a.status.state) {
      case 'approved':
        return `Approved by ${app.nameOf(cid, a.status.by)}`;
      case 'denied':
        return `Denied by ${app.nameOf(cid, a.status.by)}`;
      case 'expired':
        return 'Nobody answered in time';
      case 'pending':
        return late ? 'Nobody answered in time' : `Waiting for ${who}`;
    }
  });
</script>

<li class={['approval', phase]} aria-label={`${agent.name} asks for approval: ${a.summary}. ${words}`}>
  <div class="head">
    <Avatar {cid} person={a.agent} size={24} />
    <span class="who"><strong>{agent.name}</strong>{#if agent.id && agent.id !== agent.name}<span class="tag">{agent.id}</span>{/if} asks for approval</span>
    <time datetime={new Date(a.ts).toISOString()} title={fullTime(a.ts)}>{stamp(a.ts)}</time>
  </div>
  <p class="summary">{a.summary}</p>
  <p class="meta">
    <span class="state-word">{words}</span>
    {#if phase === 'pending'}
      · until <time datetime={new Date(a.expires_at).toISOString()} title={fullTime(a.expires_at)}>{shortTime(a.expires_at, now)}</time>
    {/if}
  </p>
  {#if phase === 'pending' && a.you_can_answer && !app.out(cid)}
    <div class="buttons">
      <button type="button" class="btn primary" disabled={busy} onclick={() => void answer(true)}>Approve</button>
      <button type="button" class="btn outline" disabled={busy} onclick={() => void answer(false)}>Deny</button>
      <span class="hint">{agent.name} is asked to run only this action. Pooch can't stop an agent that doesn't keep to it.</span>
    </div>
  {/if}
  <details>
    <summary>Details</summary>
    <p>Action code <span class="hash">{a.action_hash.slice(0, 12)}</span></p>
  </details>
</li>

<style>
  .approval {
    list-style: none;
    margin: 8px 16px 8px 72px;
    padding: 10px 12px;
    border-radius: 8px;
    border: 1px solid var(--border);
    border-left: 4px solid var(--accent);
    background: var(--bg-elev);
  }

  .approval.approved {
    border-left-color: var(--ok);
  }

  .approval.denied,
  .approval.expired {
    border-left-color: var(--text-faint);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 14px;
  }

  .who {
    color: var(--text);
  }

  .who strong {
    color: var(--heading);
  }

  .tag {
    margin-left: 4px;
    font-size: 11px;
    color: var(--text-muted);
  }

  .head time {
    margin-left: auto;
    font-size: 12px;
    color: var(--text-muted);
  }

  /* Never cut off: this is what's being approved. */
  .summary {
    margin: 6px 0 4px;
    font-size: 15px;
    color: var(--heading);
    overflow-wrap: anywhere;
  }

  .meta {
    margin: 0;
    font-size: 12px;
    color: var(--text-muted);
  }

  .state-word {
    font-weight: 600;
  }

  .approval.approved .state-word {
    color: var(--ok);
  }

  .approval.denied .state-word {
    color: var(--danger);
  }

  details {
    margin-top: 8px;
    font-size: 12px;
    color: var(--text-muted);
  }

  summary {
    width: fit-content;
    cursor: pointer;
  }

  summary:hover {
    color: var(--text);
  }

  details p {
    margin: 4px 0 0;
  }

  .hash {
    font-family: var(--mono, monospace);
    color: var(--text);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
  }

  .buttons .hint {
    font-size: 12px;
  }
</style>
