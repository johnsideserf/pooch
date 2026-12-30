<script lang="ts">
  // Getting back in from a device that another one removed (spike 17): this
  // computer knows where the community is, so only the code is missing.
  import { recoverTitle } from '../lib/recovery';
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';
  import RecoverForm from './RecoverForm.svelte';

  let { cid }: { cid: string } = $props();
  let title = $state(recoverTitle('enter', ''));
</script>

<Modal {title} onclose={() => app.show(null)}>
  <RecoverForm {cid} onstep={(s, name) => (title = recoverTitle(s, name))} oncancel={() => app.show(null)} />
</Modal>
