<script lang="ts">
  // "That wasn't me" (spike 16): what to do, calmly, and what it can't do.
  // The app itself doesn't remove devices yet, so this gives the commands.
  // Closing it leaves the notice where it is; only the button at the end
  // answers it.
  import { command, deviceWords, NO_NEWS, suspects } from '../lib/devices';
  import { app } from '../lib/state.svelte';
  import type { DeviceRef } from '../lib/types';
  import Modal from './Modal.svelte';

  let { cid }: { cid: string } = $props();

  const c = $derived(app.communities[cid]);
  const name = $derived(c?.info.name ?? '');
  const several = $derived(app.order.length > 1);
  const news = $derived(app.deviceNews(cid) ?? NO_NEWS);
  const who = $derived(suspects(news));
  /** This device was removed itself: it can't remove any. */
  const here = $derived(c?.ended?.how !== 'device_removed');
  /** Some changes are only counted, so their devices aren't listed. */
  const more = $derived(news.added + news.removed + news.added_and_removed > news.items.length);
  let copied = $state('');

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      copied = text;
    } catch {
      app.toast("Couldn't copy that. Select it and copy it yourself.", 'error');
    }
  }

  const close = () => app.show(null);

  async function done() {
    // Read first: closing takes the dialog's community away.
    const at = cid;
    close();
    await app.answerDevices(at);
  }
</script>

{#snippet line(text: string, label: string)}
  <div class="line">
    <code>{text}</code>
    <button type="button" class="btn" aria-label={`Copy the command: ${label}`} onclick={() => void copy(text)}
      >{copied === text ? 'Copied' : 'Copy'}</button
    >
  </div>
{/snippet}

{#snippet removing(all: DeviceRef[])}
  {#each all as d (d.id)}
    {@render line(command({ remove: d }, cid, several), `remove ${deviceWords(d)}`)}
  {/each}
{/snippet}

<Modal title="If that wasn't you" onclose={close} wide>
  <p>
    Somebody may be using your account in {name}. Act soon: whoever holds one of your devices can remove your others too.
  </p>

  <h3>What to do</h3>
  <p class="how">
    {#if here}
      Close Pooch, then type this into a terminal on this computer. It needs the <code>pooch</code> command. Open Pooch again when you're
      done.
    {:else}
      This device was removed, so it can't remove others. Type this on a computer that is still one of your devices, with Pooch closed
      there. It needs the <code>pooch</code> command.
    {/if}
  </p>
  <ol>
    {#if who.added.length}
      <li>
        {who.added.length === 1 ? 'Remove the new device.' : 'Remove the new devices.'}
        {@render removing(who.added)}
      </li>
    {/if}
    {#if who.did.length}
      <li>
        Check {who.did.length === 1 ? `the device that did this: ${deviceWords(who.did[0])}` : 'the devices that did this'}. If you've lost
        {who.did.length === 1 ? 'it' : 'one'}, or somebody else can use it, remove it too.
        {@render removing(who.did)}
      </li>
    {/if}
    <li>
      {more ? 'There are more. ' : ''}Look at the whole list, and remove what you don't know.
      {@render line(command('list', cid, several), 'list your devices')}
    </li>
  </ol>

  <h3>Good to know</h3>
  <ul>
    <li>A device you remove gets nothing new after that, and it can't be undone.</li>
    <li>It may already have read things, and it keeps what it has.</li>
    <li>Somebody who holds it can still try to remove your other devices. Pooch can't stop that yet.</li>
    {#if several}<li>Each community has its own list of your devices. Look at the others too.</li>{/if}
  </ul>

  <div class="end">
    <button type="button" class="btn outline" onclick={() => void done()}>I've dealt with it</button>
    <button type="button" class="btn primary" onclick={close}>Keep the notice</button>
  </div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  h3 {
    margin: 16px 0 6px;
    font-size: 15px;
    color: var(--heading);
  }

  ol,
  ul {
    margin: 0;
    padding-left: 22px;
  }

  li {
    margin-bottom: 8px;
  }

  .how {
    margin-bottom: 8px;
  }

  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 6px;
  }

  .line code {
    flex: 1;
    min-width: 0;
    padding: 7px 10px;
    border-radius: 6px;
    background: var(--code-bg);
    color: var(--text);
    font-size: 13px;
    overflow-wrap: anywhere;
    user-select: all;
  }

  .line .btn {
    flex: none;
    min-width: 76px;
    min-height: 32px;
    padding: 5px 12px;
    font-size: 14px;
  }

  .end {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 18px;
  }
</style>
