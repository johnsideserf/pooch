<script lang="ts">
  // Making someone a member, a moderator or an admin (spike 10). Only the
  // roles you may give them can be chosen.
  import { offers, ROLES } from '../lib/moderation';
  import { app } from '../lib/state.svelte';
  import type { GivenRole, UiError } from '../lib/types';
  import Modal from './Modal.svelte';
  import WhoIs from './WhoIs.svelte';

  let { cid, member }: { cid: string; member: string } = $props();

  const c = $derived(app.communities[cid]);
  const m = $derived(c?.members.find((x) => x.person.id === member));
  const list = $derived(ROLES.filter((r) => r.role === m?.role || offers(m).roles.includes(r.role)));

  let chosen: GivenRole | null = $state(null);
  let busy = $state(false);
  let error: UiError | null = $state(null);
  const now = $derived(chosen ?? m?.role);

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!chosen || chosen === m?.role || busy) return;
    busy = true;
    error = await app.setRole(cid, member, chosen);
    busy = false;
    if (!error) app.show(null);
  }
</script>

<Modal title={`Change ${m ? app.who(cid, m.person).name : ''}'s role`} onclose={() => app.show(null)} describedby="role-who">
  <form onsubmit={save}>
    {#if m}
      <div id="role-who"><WhoIs {cid} {m} /></div>
      <div class="roles" role="radiogroup" aria-label="Role">
        {#each list as r (r.role)}
          <label class={{ on: now === r.role }}>
            <input
              type="radio"
              name="role"
              checked={now === r.role}
              aria-describedby={`role-${r.role}`}
              onchange={() => (chosen = r.role)}
            />
            <span>
              <strong>{r.name}</strong>{#if r.role === m.role}<span class="now">now</span>{/if}
              <span class="may" id={`role-${r.role}`}>{r.may}</span>
            </span>
          </label>
        {/each}
      </div>
    {/if}
    {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
    <div class="row">
      <button type="button" class="btn" data-autofocus onclick={() => app.show(null)}>Cancel</button>
      <button type="submit" class="btn primary" disabled={busy || !chosen || chosen === m?.role}>Change role</button>
    </div>
  </form>
</Modal>

<style>
  .roles {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 0 0 16px;
  }

  label {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }

  label.on {
    border-color: var(--accent-text);
  }

  input {
    flex: none;
    width: 18px;
    height: 18px;
    margin: 1px 0 0;
    accent-color: var(--accent);
  }

  strong {
    color: var(--heading);
  }

  .now {
    margin-left: 8px;
    font-size: 12px;
    color: var(--text-muted);
  }

  .may {
    display: block;
    font-size: 13px;
    color: var(--text-muted);
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
