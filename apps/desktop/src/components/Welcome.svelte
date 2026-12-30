<script lang="ts">
  // The first screen: start a community or join one with a link.
  import { tick } from 'svelte';
  import { app } from '../lib/state.svelte';
  import poochMark from '../assets/pooch-mark.svg';
  import JoinForm from './JoinForm.svelte';
  import RecoverForm from './RecoverForm.svelte';
  import StartForm from './StartForm.svelte';
  import { recoverTitle } from '../lib/recovery';

  let step = $state<'choose' | 'start' | 'join' | 'recover'>('choose');
  let title = $state(recoverTitle('enter', ''));
  let card: HTMLDivElement | undefined = $state();

  // Each step starts with its first question (or first choice) focused.
  $effect(() => {
    void step;
    void tick().then(() =>
      (card?.querySelector<HTMLElement>('[data-autofocus]') ?? card?.querySelector<HTMLElement>('button'))?.focus(),
    );
  });

  function recover() {
    title = recoverTitle('enter', '');
    step = 'recover';
  }
</script>

<main class="welcome">
  <div class={['card', { plain: step === 'recover' }]} bind:this={card}>
    <img class="logo" src={poochMark} alt="" width="88" height="88" />
    {#if step === 'choose'}
      {#if app.fatal}
        <h1>Pooch couldn't open your communities</h1>
        <p class="error-text" role="alert">{app.fatal.message} {app.fatal.action}</p>
        <button type="button" class="btn primary again" onclick={() => void app.startAgain()}>Try again</button>
      {:else}
        <h1>Welcome to Pooch</h1>
        <p class="lead">Chat with your friends. Your messages stay between you, on your own computers.</p>
      {/if}
      <div class="choices">
        <button type="button" class="choice" onclick={() => (step = 'start')}>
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
      <h1>Start a community</h1>
      <StartForm oncancel={() => (step = 'choose')} />
    {:else if step === 'join'}
      <h1>Join a community</h1>
      <JoinForm oncancel={() => (step = 'choose')} onrecover={recover} />
    {:else}
      <h1>{title}</h1>
      <RecoverForm onstep={(s, name) => (title = recoverTitle(s, name))} oncancel={() => (step = 'choose')} />
    {/if}
  </div>
</main>

<style>
  .welcome {
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--bg-rail);
    padding: 24px;
    overflow: auto;
  }

  .card {
    width: min(480px, 100%);
    background: var(--bg-main);
    border-radius: 12px;
    padding: 32px;
    box-shadow: var(--shadow);
  }

  .logo {
    display: block;
    width: 88px;
    height: 88px;
    margin: 0 auto 12px;
  }

  h1 {
    text-align: center;
    margin: 0 0 8px;
    color: var(--heading);
    font-size: 24px;
  }

  .lead {
    text-align: center;
    color: var(--text-muted);
    margin: 0 0 24px;
  }

  .choices {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .again {
    display: block;
    margin: 16px auto 24px;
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

  .lost {
    margin: 16px 0 0;
    text-align: center;
    font-size: 14px;
    color: var(--text-muted);
  }

  /* More to read, so more room for it. */
  .card.plain {
    width: min(560px, 100%);
  }

  /* In the smallest window everything still fits. */
  @media (max-height: 640px) {
    .card {
      padding: 20px 28px;
    }

    .logo {
      width: 52px;
      height: 52px;
      margin-bottom: 8px;
    }

    .plain .logo {
      display: none;
    }

    .lead {
      margin-bottom: 14px;
    }

    .choice {
      padding: 12px 16px;
    }
  }
</style>
