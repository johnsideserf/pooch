<script lang="ts">
  // Comparing numbers with somebody, on their card (spike 14): the number,
  // your answer, and what you answered before. Only this computer knows it.
  // The number is about the person, not about each of their devices.
  import { tick } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { onDay } from '../lib/checks';
  import { app } from '../lib/state.svelte';
  import type { MemberInfo } from '../lib/types';

  let { cid, m, name }: { cid: string; m: MemberInfo; name: string } = $props();

  let number: string | null = $state(null);
  let busy = $state(false);
  let box: HTMLDivElement | undefined = $state();
  let button: HTMLButtonElement | undefined = $state();

  const check = $derived(m.check ?? null);

  async function show() {
    try {
      number = await api.safetyNumber(cid, m.person.id);
      // It takes the button's place, so it takes the focus too (which
      // also scrolls to it in a small window).
      await tick();
      box?.focus();
    } catch (e) {
      app.error(toUiError(e));
    }
  }

  async function answer(matched: boolean | null) {
    if (busy) return;
    busy = true;
    if (await app.setCheck(cid, m.person.id, matched)) {
      number = null;
      await tick();
      (matched === null ? button : box)?.focus();
    }
    busy = false;
  }
</script>

{#if number}
  <div class="compare" role="group" aria-label="Safety number" tabindex="-1" bind:this={box}>
    <p class="hint">
      Compare this with the number {name} sees for you, in person or on a call where you know their voice. Don't do it in a
      message here.
    </p>
    <p class="number">{number}</p>
    <button type="button" class="btn primary" disabled={busy} onclick={() => void answer(true)}>The numbers match</button>
    <button type="button" class="btn" disabled={busy} onclick={() => void answer(false)}>They don't match</button>
  </div>
{:else if check}
  <div class={['compare', 'said', { bad: !check.matched }]} role="group" aria-label="Your comparison" tabindex="-1" bind:this={box}>
    {#if check.matched}
      <p><strong>You compared numbers with {name} on {onDay(check.ts)}.</strong></p>
      <p class="hint">The mark beside their name stays if they change it. Only you see it, and it says nothing to anyone else.</p>
      <button type="button" class="btn" bind:this={button} onclick={() => void show()}>Show safety number</button>
    {:else}
      <p><strong>The numbers didn't match on {onDay(check.ts)}.</strong></p>
      <p class="hint">Make sure you both looked at the right person, then compare once more. If they still differ:</p>
      <ul>
        <li>Don't share anything private with them here.</li>
        <li>Tell whoever runs the community, but not through Pooch.</li>
      </ul>
      <button type="button" class="btn" bind:this={button} onclick={() => void show()}>Compare again</button>
    {/if}
    <button type="button" class="btn" disabled={busy} onclick={() => void answer(null)}>{check.matched ? 'Take the mark back' : 'Forget this'}</button>
  </div>
{:else}
  <button type="button" class="btn show" bind:this={button} onclick={() => void show()}>Show safety number</button>
{/if}

<style>
  .compare {
    margin-top: 14px;
    scroll-margin: 12px;
  }

  .said {
    padding-left: 10px;
    border-left: 3px solid var(--ok);
  }

  .said.bad {
    border-left-color: var(--warn);
  }

  p {
    margin: 0 0 4px;
  }

  strong {
    font-size: 14px;
    color: var(--heading);
  }

  ul {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
  }

  .number {
    /* Six groups a line, or three in the member list. */
    max-width: 340px;
    margin: 8px 0 0;
    font-family: var(--mono, monospace);
    font-size: 13px;
    letter-spacing: 0.04em;
    color: var(--heading);
    word-spacing: 0.3em;
  }

  .btn {
    width: 100%;
    margin-top: 8px;
  }
</style>
