<script lang="ts">
  // Deleting a message: say plainly what it does and doesn't do. When it's
  // someone else's (spike 10), whose, and what people will see.
  import { app } from '../lib/state.svelte';
  import type { MessageRef, Person } from '../lib/types';
  import Modal from './Modal.svelte';
  import WhoIs from './WhoIs.svelte';

  let {
    cid,
    channel,
    target,
    text,
    files = 0,
    author,
  }: { cid: string; channel: string; target: MessageRef; text: string; files?: number; author?: Person } = $props();

  const m = $derived(author ? (app.communities[cid]?.members.find((x) => x.person.id === author.id) ?? { person: author, agent_owner: null }) : null);

  async function yes() {
    // Closing the dialog takes these with it, so read them first.
    const what = [cid, channel, target] as const;
    app.modal = null;
    await app.remove(...what);
  }
</script>

<Modal
  title={m ? `Delete this message by ${app.who(cid, m.person).name}?` : 'Delete message'}
  onclose={() => app.show(null)}
  describedby="delete-what"
>
  {#if m}<WhoIs {cid} {m} />{/if}
  <p id="delete-what">
    It disappears for everyone in the channel. {#if m}People see that a moderator removed it, and the moderation log says it
      was you.{/if} People who already read it may still have a copy, and Pooch can't take
    that back.
    {#if files > 0}
      {files === 1 ? 'Its file is' : `Its ${files} files are`} deleted from the community's server and from everyone's
      Pooch, but not from where someone already saved {files === 1 ? 'it' : 'them'}.
    {/if}
    {#if app.threadsOn(cid, { id: 'id' in target ? target.id : null, item: 'pending' in target ? target.pending : null }).length}
      The thread on it stays.
    {/if}
  </p>
  {#if text.trim()}<blockquote>{text}</blockquote>{/if}
  <div class="row">
    <button type="button" class="btn" data-autofocus onclick={() => app.show(null)}>Cancel</button>
    <button type="button" class="btn danger" onclick={() => void yes()}>Delete</button>
  </div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  blockquote {
    margin: 0 0 16px;
    padding: 8px 12px;
    background: var(--bg-elev);
    border-radius: 6px;
    max-height: 160px;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
