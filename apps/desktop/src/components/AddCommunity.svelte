<script lang="ts">
  // The rail's "+": start another community or join one.
  import { recoverTitle } from '../lib/recovery';
  import { app } from '../lib/state.svelte';
  import JoinForm from './JoinForm.svelte';
  import Modal from './Modal.svelte';
  import RecoverForm from './RecoverForm.svelte';
  import StartForm from './StartForm.svelte';

  let step = $state<'choose' | 'start' | 'join' | 'recover'>('choose');
  let back = $state(recoverTitle('enter', ''));
  const title = $derived({ choose: 'Add a community', start: 'Start a community', join: 'Join a community', recover: back }[step]);

  function recover() {
    back = recoverTitle('enter', '');
    step = 'recover';
  }
</script>

<Modal {title} onclose={() => app.show(null)}>
  {#if step === 'choose'}
    <div class="choices">
      <button type="button" class="choice" data-autofocus onclick={() => (step = 'start')}>
        <strong>Start a community</strong>
        <span>For you and your friends. It runs on this computer.</span>
      </button>
      <button type="button" class="choice" onclick={() => (step = 'join')}>
        <strong>Join with a link</strong>
        <span>Someone sent you an invite link.</span>
      </button>
    </div>
    <p class="lost">
      Lost your devices? <button type="button" class="btn link" onclick={recover}>Get back in with your code</button>
    </p>
  {:else if step === 'start'}
    <StartForm oncancel={() => (step = 'choose')} />
  {:else if step === 'join'}
    <JoinForm oncancel={() => (step = 'choose')} onrecover={recover} />
  {:else}
    <RecoverForm onstep={(s, name) => (back = recoverTitle(s, name))} oncancel={() => (step = 'choose')} />
  {/if}
</Modal>

<style>
  .lost {
    margin: 16px 0 0;
    text-align: center;
    font-size: 14px;
    color: var(--text-muted);
  }

  .choices {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .choice {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: 16px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elev);
    text-align: left;
  }

  .choice:hover {
    border-color: var(--accent-text);
  }

  .choice strong {
    font-size: 16px;
    color: var(--heading);
  }

  .choice span {
    color: var(--text-muted);
    font-size: 14px;
  }
</style>
