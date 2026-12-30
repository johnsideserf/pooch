<script lang="ts">
  // Removing, banning, lifting a ban, or upholding one that waits for the
  // owner (spike 10): who it is about, what will happen in plain words,
  // and Cancel first.
  import { DELETE_CHOICES, deleteWords } from '../lib/moderation';
  import { app, type PersonAct } from '../lib/state.svelte';
  import type { DeleteWindow, UiError } from '../lib/types';
  import Modal from './Modal.svelte';
  import WhoIs from './WhoIs.svelte';

  let { cid, act, member }: { cid: string; act: PersonAct; member: string } = $props();

  const c = $derived(app.communities[cid]);
  const m = $derived(c?.members.find((x) => x.person.id === member));
  const name = $derived(m ? app.who(cid, m.person).name : '');
  const agent = $derived(!!m?.is_agent);
  const here = $derived(c?.info.name ?? '');
  /** What the owner is asked to uphold: a ban, or a removal. */
  const upholdsBan = $derived(!!c?.reviews.some((r) => r.people.some((p) => p.person.id === member && p.ban)));
  const bans = $derived(act === 'ban' || (act === 'uphold' && upholdsBan));
  const gone = $derived(m?.role === 'removed');
  /** Their agents, which stop with them. */
  const agents = $derived(
    (c?.members ?? [])
      .filter((x) => x.role !== 'removed' && x.agent_owner?.id === member)
      .map((x) => app.nameOf(cid, x.person)),
  );
  /** Links are for people; an agent comes in through whoever runs it. */
  const asksLinks = $derived((act === 'ban' || act === 'remove') && !agent);

  // svelte-ignore state_referenced_locally
  let linksOff = $state(act === 'ban');
  let del: DeleteWindow | null = $state(null);
  let busy = $state(false);
  let error: UiError | null = $state(null);

  const title = $derived(
    {
      remove: `Remove ${name} from ${here}?`,
      ban: `Ban ${name} from ${here}?`,
      unban: `Lift the ban on ${name}?`,
      uphold: upholdsBan ? `Ban ${name} from ${here}?` : `Remove ${name} from ${here}?`,
    }[act],
  );
  const yes = $derived(act === 'unban' ? 'Lift the ban' : bans ? 'Ban' : 'Remove');

  async function go() {
    busy = true;
    error = null;
    const links = asksLinks && linksOff;
    if (act === 'remove') error = await app.removeMember(cid, member, links);
    else if (act === 'ban') error = await app.banMember(cid, member, del, links);
    else if (act === 'unban') error = await app.unbanMember(cid, member);
    else error = await app.decideReview(cid, member, true);
    busy = false;
    if (!error) app.show(null);
  }
</script>

<Modal {title} onclose={() => app.show(null)} describedby="person-what">
  {#if m}
    <div id="person-what">
      <WhoIs {cid} {m} />
      {#if act === 'unban'}
        <p>
          They aren't back by that. They need a new invite link: links made before the ban don't work for them.
        </p>
      {:else if agent}
        <p>It stops at once: it can't read or post here any more. What it wrote stays, unless you delete it.</p>
      {:else if bans}
        <p>
          {gone ? "They're out already." : 'They stop getting new messages at once.'} No invite link lets them back in until someone
          lifts the ban.{gone ? '' : " What they've already read stays on their devices."}
        </p>
      {:else}
        <p>
          They stop getting new messages at once. What they've already read stays on their devices, and what they wrote
          stays here. They can come back with a new invite link.
        </p>
      {/if}
      {#if agents.length && act !== 'unban' && !gone}
        <p>{agents.length === 1 ? `Their agent ${agents[0]} stops too.` : `Their agents stop too: ${agents.join(', ')}.`}</p>
      {/if}
    </div>

    {#if act === 'ban'}
      <label class="field">
        <span>Delete their messages</span>
        <select class="input" bind:value={del} aria-describedby="delete-what">
          {#each DELETE_CHOICES as d (d.label)}<option value={d.value}>{d.label}</option>{/each}
        </select>
      </label>
      <p id="delete-what" class={['hint', 'under', { strong: del }]} role="status">{deleteWords(del)}</p>
    {/if}

    {#if asksLinks}
      <label class="check">
        <input type="checkbox" bind:checked={linksOff} aria-describedby="links-what" />
        <span>Also turn off open invite links</span>
      </label>
      <p id="links-what" class="hint indent">
        {#if act === 'ban'}
          Someone determined can still come back as somebody new if anyone gives them a link that works.
        {:else}
          Links made before now don't let them back in, but other people can still use them.
        {/if}
      </p>
    {/if}
  {:else}
    <p>They aren't in the list any more.</p>
  {/if}

  {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
  <div class="row">
    <button type="button" class="btn" data-autofocus onclick={() => app.show(null)}>Cancel</button>
    {#if m}
      <button type="button" class={['btn', act === 'unban' ? 'primary' : 'danger']} disabled={busy} onclick={() => void go()}>{yes}</button>
    {/if}
  </div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  .field {
    margin: 4px 0 6px;
  }

  .hint {
    margin: 0 0 16px;
  }

  .hint.strong {
    color: var(--text);
  }

  .check {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 0 0 4px;
  }

  .check input {
    flex: none;
    width: 18px;
    height: 18px;
    margin: 0;
    accent-color: var(--accent);
  }

  .indent {
    padding-left: 28px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
