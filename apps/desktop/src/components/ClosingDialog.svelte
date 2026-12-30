<script lang="ts">
  // Closing the window while files wait in a message box (spike 11): they
  // aren't kept, so ask first. Staying is the default.
  import { api } from '../lib/api';
  import { app } from '../lib/state.svelte';
  import Modal from './Modal.svelte';

  const files = $derived(app.unsent.reduce((n, u) => n + u.files, 0));
  const places = $derived(app.unsent.map((u) => u.place));
  const where = $derived(
    places.length > 3 ? `${places.length} channels` : places.join(', ').replace(/, ([^,]*)$/, ' and $1'),
  );

  async function close() {
    try {
      await api.closeWindow();
    } catch (e) {
      app.error(e);
    }
  }
</script>

<Modal title="Close Pooch?" onclose={() => app.show(null)} describedby="closing-what">
  <p id="closing-what">
    You added {files === 1 ? 'a file' : `${files} files`}{where ? ` in ${where}` : ''} that {files === 1
      ? "hasn't"
      : "haven't"} been sent. If you close Pooch now, you'll have to add {files === 1 ? 'it' : 'them'} again.
  </p>
  <div class="row">
    <button type="button" class="btn" onclick={() => void close()}>Close anyway</button>
    <button type="button" class="btn primary" data-autofocus onclick={() => app.show(null)}>Stay</button>
  </div>
</Modal>

<style>
  p {
    margin: 0 0 16px;
  }

  .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
