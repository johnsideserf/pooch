<script lang="ts">
  // Comparing numbers with somebody in a dialog (spike 14): from a message's
  // menu, because a small window has no member list.
  import { app } from '../lib/state.svelte';
  import Compare from './Compare.svelte';
  import Modal from './Modal.svelte';
  import WhoIs from './WhoIs.svelte';

  let { cid, member }: { cid: string; member: string } = $props();

  const m = $derived(app.communities[cid]?.members.find((x) => x.person.id === member));
  const name = $derived(m ? app.who(cid, m.person).name : '');
</script>

<Modal title={`Is this really ${name}?`} onclose={() => app.show(null)}>
  {#if m}
    <WhoIs {cid} {m} />
    <Compare {cid} {m} {name} />
  {/if}
</Modal>
