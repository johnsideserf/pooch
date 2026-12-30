<script lang="ts">
  // Who does a task (spike 12): anyone who can read the thread, agents
  // too. Giving somebody else's agent a task doesn't make it act, and that
  // is said before you choose.
  import { onMount } from 'svelte';
  import { toUiError } from '../lib/api';
  import { cautionWords, serious } from '../lib/checks';
  import { app } from '../lib/state.svelte';
  import type { MemberInfo, UiError } from '../lib/types';
  import Avatar from './Avatar.svelte';
  import Modal from './Modal.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid, thread }: { cid: string; thread: string } = $props();

  const t = $derived(app.communities[cid]?.threads[thread]);
  const now = $derived(t?.task?.assignee?.id ?? null);
  let all: MemberInfo[] | null = $state(null);
  let error: UiError | null = $state(null);
  let filter = $state('');

  onMount(() => {
    void app
      .readers(cid, thread)
      .then((r) => (all = r))
      .catch((e) => (error = toUiError(e)));
  });

  const people = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const name = (m: MemberInfo) => (m.is_you ? 'you' : app.who(cid, m.person).name.toLowerCase());
    return (all ?? [])
      .filter((m) => !q || name(m).includes(q) || m.handle.toLowerCase().includes(q))
      .sort((a, b) => Number(b.is_you) - Number(a.is_you) || Number(a.is_agent) - Number(b.is_agent) || name(a).localeCompare(name(b)));
  });

  /** What to know about an agent before giving it something to do. */
  function about(m: MemberInfo): string {
    if (!m.is_agent) return '';
    const owner = m.agent_owner;
    if (!owner) return 'Agent. Its owner decides whether it acts.';
    if (owner.id === app.communities[cid]?.me.person.id) return 'Your agent';
    const who = app.nameOf(cid, owner);
    return `Agent run by ${who}. ${who} decides whether it acts.`;
  }

  async function give(to: string) {
    // Closing the dialog takes these with it, so read them first.
    const what = [cid, thread] as const;
    app.modal = null;
    await app.updateTask(...what, { assignee: to });
  }

  function keys(e: KeyboardEvent) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const items = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLElement>('input, .people button')];
    const at = items.indexOf(document.activeElement as HTMLElement);
    e.preventDefault();
    items[Math.max(0, Math.min(items.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1)))]?.focus();
  }
</script>

<Modal title="Who does this?" onclose={() => app.show(null)}>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div onkeydown={keys}>
    <label class="field">
      <span>Find people</span>
      <input class="input" bind:value={filter} placeholder="Type a name" data-autofocus />
    </label>
    {#if error}<p class="error-text" role="alert">{error.message}</p>{/if}
    <ul class="people" aria-label="People and agents">
      {#if !filter.trim()}
        <li><button type="button" aria-pressed={now === null ? 'true' : 'false'} onclick={() => void give('nobody')}><span class="none" aria-hidden="true"></span> Nobody</button></li>
      {/if}
      {#each people as m (m.person.id)}
        {const w = $derived(app.who(cid, m.person))}
        {const note = $derived(about(m))}
        <li>
          <button type="button" aria-pressed={now === m.person.id ? 'true' : 'false'} onclick={() => void give(m.person.id)}>
            <Avatar {cid} person={m.person} size={24} />
            <span class="who">
              <span class="name">{m.is_you ? `${w.name} (you)` : w.name}<NameMarks {w} flag={!serious(w.caution)} apart />{#if w.tag}<span class="tag"> {w.tag}</span>{/if}</span>
              {#if serious(w.caution) && w.caution}<span class="note careful">{cautionWords(w.caution)}</span>{/if}
              {#if note}<span class="note">{note}</span>{/if}
            </span>
          </button>
        </li>
      {:else}
        {#if all && filter.trim()}<li class="hint">Nobody by that name can read this thread.</li>{/if}
      {/each}
    </ul>
  </div>
</Modal>

<style>
  .people {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 320px;
    overflow: auto;
  }

  button {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 7px 8px;
    border: 0;
    border-radius: 6px;
    background: none;
    text-align: left;
  }

  button:hover,
  button[aria-pressed='true'] {
    background: var(--bg-active);
  }

  button:focus-visible {
    outline-offset: -2px;
  }

  .none {
    width: 20px;
    height: 20px;
    border: 2px dashed var(--text-faint);
    border-radius: 50%;
  }

  .who {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .name {
    overflow-wrap: anywhere;
  }

  .name .tag {
    margin-left: 5px;
  }

  .tag,
  .note {
    font-size: 12px;
    color: var(--text-muted);
  }

  .note.careful {
    color: var(--warn);
  }
</style>
