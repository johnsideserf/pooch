<script lang="ts">
  // Create a channel, or change one: its name, its topic, and who can
  // read it. Switching an existing channel between "everyone" and "only
  // some people" changes its encryption group (spike 7): people left out
  // stop getting new messages; what they already read stays with them.
  import { api, toUiError } from '../lib/api';
  import { app } from '../lib/state.svelte';
  import type { UiError } from '../lib/types';
  import Modal from './Modal.svelte';
  import NameMarks from './NameMarks.svelte';
  import PickedWarning from './PickedWarning.svelte';

  let { cid, channel = null }: { cid: string; channel?: string | null } = $props();

  const c = $derived(app.communities[cid]);
  const existing = $derived(channel ? (c?.channels.find((x) => x.id === channel) ?? null) : null);

  // svelte-ignore state_referenced_locally
  let name = $state(existing?.name ?? '');
  // svelte-ignore state_referenced_locally
  let topic = $state(existing?.topic ?? '');
  // svelte-ignore state_referenced_locally
  let restricted = $state(existing?.kind === 'restricted');
  // svelte-ignore state_referenced_locally
  let chosen: string[] = $state(existing?.members.map((p) => p.id) ?? []);
  let busy = $state(false);
  let error: UiError | null = $state(null);

  const candidates = $derived((c?.members ?? []).filter((m) => m.role !== 'removed' && !m.is_you));
  const wasRestricted = $derived(existing?.kind === 'restricted');
  const switching = $derived(!!existing && restricted !== wasRestricted);

  function toggle(id: string, on: boolean) {
    chosen = on ? [...chosen, id] : chosen.filter((x) => x !== id);
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    busy = true;
    error = null;
    try {
      if (!existing) {
        let ch = await api.createChannel(cid, name, restricted);
        app.addChannel(cid, ch);
        const add = restricted ? chosen.filter((id) => !ch.members.some((p) => p.id === id)) : [];
        if (add.length) app.addChannel(cid, (ch = await api.setChannelMembers(cid, ch.id, add, [])));
        if (topic.trim()) app.addChannel(cid, await api.setTopic(cid, ch.id, topic));
        app.selectChannel(cid, ch.id);
      } else {
        let ch = existing;
        if (name.trim() && name.trim().replace(/^#/, '') !== existing.name) {
          ch = await api.renameChannel(cid, existing.id, name);
        }
        if (topic.trim() !== existing.topic) {
          ch = await api.setTopic(cid, existing.id, topic);
        }
        if (switching) {
          const people = candidates.filter((m) => chosen.includes(m.person.id)).map((m) => m.person.id);
          ch = await api.setRestricted(cid, existing.id, restricted ? people : null);
        } else if (wasRestricted) {
          const before = existing.members.map((p) => p.id);
          const add = chosen.filter((id) => !before.includes(id));
          const remove = before.filter((id) => !chosen.includes(id) && id !== c?.me.person.id);
          if (add.length || remove.length) ch = await api.setChannelMembers(cid, existing.id, add, remove);
        }
        app.addChannel(cid, ch);
      }
      app.modal = null;
    } catch (err) {
      error = toUiError(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title={existing ? `Edit ${existing.label}` : 'Create a channel'} onclose={() => app.show(null)}>
  <form onsubmit={submit} novalidate>
    <label class="field">
      <span>Channel name</span>
      <div class="name">
        <span aria-hidden="true">#</span>
        <input class="input" bind:value={name} maxlength="40" placeholder="new-channel" data-autofocus required />
      </div>
    </label>

    <label class="field">
      <span>Topic <span class="hint">(optional, shown at the top)</span></span>
      <input class="input" bind:value={topic} maxlength="250" placeholder="What this channel is for" />
    </label>

    <fieldset class="field">
      <legend class="label">Who can read it</legend>
      <label class="radio">
        <input type="radio" name="kind" checked={!restricted} onchange={() => (restricted = false)} />
        <span><strong>Everyone</strong><br /><span class="hint">Everyone in {c?.info.name}, including people who join later.</span></span>
      </label>
      <label class="radio">
        <input type="radio" name="kind" checked={restricted} onchange={() => (restricted = true)} />
        <span><strong>Only some people</strong><br /><span class="hint">Only the people you choose and whoever runs the server can read it. You can add or remove people later.</span></span>
      </label>
    </fieldset>
    {#if switching && restricted}
      <p class="warn" role="note">
        Everyone you don't tick stops getting this channel: it's locked again without them, so they can't read anything
        new. What they've already read stays on their devices; Pooch can't take it back.
      </p>
    {:else if switching}
      <p class="warn" role="note">
        Everyone gets this channel again. Whether they can read what was said while it was limited follows the
        community's history setting.
      </p>
    {/if}

    {#if restricted}
      <fieldset class="field">
        <legend class="label">People in this channel</legend>
        <ul class="people">
          {#each candidates as m (m.person.id)}
            {const w = $derived(app.who(cid, m.person))}
            {const id = $derived(w.agent && w.id !== w.name ? w.id : w.tag)}
            <li>
              <label>
                <input
                  type="checkbox"
                  checked={chosen.includes(m.person.id)}
                  onchange={(e) => toggle(m.person.id, e.currentTarget.checked)}
                />
                {w.name}
                <NameMarks {w} />
                {#if id}<span class="tag">{id}</span>{/if}
                {#if m.is_agent}<span class="tag">agent</span>{/if}
              </label>
            </li>
          {:else}
            <li class="hint">Nobody else is in the community yet.</li>
          {/each}
        </ul>
        <PickedWarning {cid} picked={chosen} />
        {#if existing && !switching}
          <p class="hint">People you take out keep what they've already read, but can't read anything new.</p>
        {/if}
      </fieldset>
    {/if}

    {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}

    <div class="row">
      <button type="button" class="btn" onclick={() => app.show(null)}>Cancel</button>
      <button type="submit" class="btn primary" disabled={busy || !name.trim()}>
        {existing ? 'Save' : 'Create channel'}
      </button>
    </div>
  </form>
</Modal>

<style>
  .name {
    display: flex;
    align-items: center;
    gap: 6px;
    background: var(--bg-input);
    border-radius: 6px;
    padding-left: 12px;
    color: var(--text-muted);
  }

  .name .input {
    background: none;
    padding-left: 0;
  }

  fieldset {
    border: 0;
    padding: 0;
    margin: 0 0 16px;
  }

  legend {
    margin-bottom: 8px;
  }

  .radio {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 8px 10px;
    border-radius: 6px;
    background: var(--bg-elev);
    margin-bottom: 6px;
  }

  .radio input,
  .people input {
    width: 18px;
    height: 18px;
    accent-color: var(--accent);
  }

  .people {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 220px;
    overflow: auto;
  }

  .people label {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 4px;
  }

  .tag {
    font-size: 11px;
    color: var(--text-faint);
  }

  .warn {
    margin: -8px 0 16px;
    padding: 8px 10px;
    border-radius: 6px;
    border-left: 3px solid var(--warn);
    background: var(--bg-elev);
    font-size: 13px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
