<script lang="ts">
  // Start a direct message with one or more people.
  import { agentsIn } from '../lib/agentsIn';
  import { app } from '../lib/state.svelte';
  import Avatar from './Avatar.svelte';
  import Modal from './Modal.svelte';
  import NameMarks from './NameMarks.svelte';
  import PickedWarning from './PickedWarning.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  let filter = $state('');
  let chosen: string[] = $state([]);
  let busy = $state(false);

  const people = $derived(
    (c?.members ?? [])
      .filter((m) => m.role !== 'removed' && !m.is_you)
      .filter((m) => {
        const q = filter.trim().toLowerCase();
        return !q || app.who(cid, m.person).name.toLowerCase().includes(q) || m.handle.includes(q);
      }),
  );

  /** You and nine more. (With an agent in it there is no such limit.) */
  const MOST = 9;
  const along = $derived(app.privately ? agentsIn(c?.members ?? [], chosen, (p) => app.nameOf(cid, p)) : null);
  const tooMany = $derived(app.privately && !along && chosen.length > MOST);

  async function start(e: SubmitEvent) {
    e.preventDefault();
    if (!chosen.length || busy || tooMany) return;
    busy = true;
    if (await app.openDm(cid, chosen)) app.modal = null;
    busy = false;
  }
</script>

<Modal title="Message someone" onclose={() => app.show(null)}>
  <form onsubmit={start}>
    <label class="field">
      <span>Find people</span>
      <input class="input" bind:value={filter} placeholder="Type a name" data-autofocus />
    </label>
    <ul class="people" aria-label="People">
      {#each people as m (m.person.id)}
        {const w = $derived(app.who(cid, m.person))}
        {const id = $derived(w.agent && w.id !== w.name ? w.id : w.tag)}
        <li>
          <label>
            <input
              type="checkbox"
              checked={chosen.includes(m.person.id)}
              onchange={(e) =>
                (chosen = e.currentTarget.checked ? [...chosen, m.person.id] : chosen.filter((x) => x !== m.person.id))}
            />
            <Avatar {cid} person={m.person} size={24} />
            <span>{w.name}</span>
            <NameMarks {w} />
            {#if id}<span class="tag">{id}</span>{/if}
          </label>
        </li>
      {:else}
        <li class="hint">Nobody to message yet. Invite some friends first.</li>
      {/each}
    </ul>
    <PickedWarning {cid} picked={chosen} />
    {#if app.privately}
      <div role="status">
        {#if tooMany}<p class="hint about">A group can have at most 10 people, you included.</p>
        {:else if along}<p class="hint about">{along}</p>{/if}
      </div>
    {/if}
    <div class="row">
      <button type="submit" class="btn primary" disabled={!chosen.length || busy || tooMany}>
        {chosen.length > 1 ? 'Start group message' : 'Start message'}
      </button>
    </div>
  </form>
</Modal>

<style>
  .people {
    list-style: none;
    margin: 0 0 16px;
    padding: 0;
    max-height: 280px;
    overflow: auto;
  }

  label {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 4px;
    border-radius: 6px;
  }

  label:hover {
    background: var(--bg-hover);
  }

  input[type='checkbox'] {
    width: 18px;
    height: 18px;
    accent-color: var(--accent);
  }

  .about {
    margin: 0 0 12px;
  }

  .tag {
    font-size: 12px;
    color: var(--text-faint);
  }

  .row {
    display: flex;
    justify-content: flex-end;
  }
</style>
