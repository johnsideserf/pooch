<script lang="ts">
  // Your recovery code, shown to be saved (spike 17): after starting or
  // joining a community, after getting back in, and after replacing it.
  // Then two parts of it are asked back. Whoever isn't the owner can put it
  // off or go without, which is asked twice because it is final.
  //
  // The code is in this component and nowhere else, and only while this is
  // open: never in the app's state, a note, an announcement or the settings.
  import { onDestroy, onMount, tick } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { CODE_PARTS, partIs, sheetText, troubleWords } from '../lib/recovery';
  import { app, type AfterCode } from '../lib/state.svelte';
  import type { CodeSheet, Saved } from '../lib/types';
  import Modal from './Modal.svelte';

  let { cid, why, then }: { cid: string; why: 'new' | 'recovered' | 'replaced'; then: AfterCode } = $props();

  type Step = 'show' | 'check' | 'decline' | 'sure';
  let step = $state<Step>('show');
  let sheet = $state.raw<CodeSheet | null>(null);
  let typed = $state(['', '']);
  let wrong = $state([false, false]);
  let error = $state('');
  let copied = $state(false);
  let saved = $state<Saved | null>(null);
  let withAddress = $state(false);
  let busy = $state(false);
  let root = $state<HTMLDivElement>();

  const c = $derived(app.communities[cid]);
  const name = $derived(c?.info.name ?? '');
  const must = $derived(!!c?.code?.must);
  const status = $derived(c?.code?.status);

  const title = $derived(
    {
      show: why === 'recovered' ? "You're back in. Save your new code" : why === 'replaced' ? 'Save your new recovery code' : 'Save your recovery code',
      check: 'Check what you saved',
      decline: 'Go without a recovery code?',
      sure: 'Are you sure?',
    }[step],
  );

  async function load() {
    try {
      const s = await api.codeSheet(cid);
      // Closed meanwhile: then the code has no business here.
      if (gone) return;
      sheet = s;
      error = '';
      await tick();
      root?.querySelector<HTMLElement>('[data-autofocus]')?.focus();
    } catch (e) {
      const t = troubleWords(toUiError(e));
      error = `${t.text} ${t.next}`.trim();
    }
  }

  // After getting back in, the new code can only be shown once this device
  // has caught up: it appears here by itself.
  $effect(() => {
    if (status === 'waiting' && !sheet) void load();
  });

  let gone = false;
  onMount(() => void app.refreshCode(cid));
  onDestroy(() => {
    gone = true;
    sheet = null;
    typed = ['', ''];
  });

  async function go(to: Step) {
    step = to;
    error = '';
    typed = ['', ''];
    wrong = [false, false];
    await tick();
    root?.querySelector<HTMLElement>('[data-autofocus]')?.focus();
  }

  async function copy() {
    if (!sheet) return;
    try {
      await navigator.clipboard.writeText(sheetText(sheet, name));
      copied = true;
      error = '';
    } catch {
      error = "Couldn't copy it. Save it as a file or write it down instead.";
    }
  }

  async function save() {
    try {
      saved = await api.saveCodeSheet(cid);
      error = '';
    } catch (e) {
      const t = troubleWords(toUiError(e));
      error = `${t.text} ${t.next}`.trim();
    }
  }

  function later() {
    app.codeLater(cid);
    // (Nobody can be invited yet, so there is nothing to go on to.)
    app.afterCode(cid, then === 'changes' ? then : null);
  }

  async function check(e: SubmitEvent) {
    e.preventDefault();
    if (busy || !sheet) return;
    const { code, ask } = sheet;
    wrong = ask.map((n, i) => !partIs(code, n, typed[i]));
    if (wrong.includes(true)) {
      error = `${wrong[0] && wrong[1] ? "These parts don't" : `Part ${ask[wrong[0] ? 0 : 1] + 1} doesn't`} match the code. Look at what you saved.`;
      await tick();
      root?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
      return;
    }
    busy = true;
    try {
      app.putCode(cid, await api.confirmCode(cid, [[ask[0], typed[0]], [ask[1], typed[1]]]));
      app.toast(
        saved
          ? `Saved, and deleted from Pooch. The file is still in your Downloads folder: move it off this computer.`
          : 'Saved. Your recovery code is deleted from this device now.',
      );
      app.afterCode(cid, then);
    } catch (x) {
      const t = troubleWords(toUiError(x));
      error = `${t.text} ${t.next}`.trim();
    } finally {
      busy = false;
    }
  }

  async function without() {
    if (busy) return;
    busy = true;
    try {
      app.putCode(cid, await api.skipCode(cid));
      app.toast(`Deleted. There is no recovery code for ${name}.`);
      app.afterCode(cid, then);
    } catch (x) {
      const t = troubleWords(toUiError(x));
      error = `${t.text} ${t.next}`.trim();
    } finally {
      busy = false;
    }
  }
</script>

<Modal {title} onclose={later} wide describedby="save-code-what">
  <div bind:this={root}>
    {#if step === 'show'}
      <p id="save-code-what">
        {#if why === 'recovered'}The code you used doesn't work any more. This is your new one.
        {:else if why === 'replaced'}Your old code doesn't work any more, so destroy it. This is your new one.{/if}
        If you lose all your devices, this code is the only way back into {name} as you. Whoever has it can take over your account, so
        keep it like a house key.
      </p>
      {#if sheet}
        <ol class="code" aria-label="Your recovery code, in {CODE_PARTS} parts">
          {#each sheet.code.split('-') as part, i (i)}<li><span class="n" aria-hidden="true">{i + 1}</span><code>{part}</code></li>{/each}
        </ol>
        <div class="ways">
          <button type="button" class="btn outline" data-autofocus onclick={() => void copy()}>{copied ? 'Copied' : 'Copy'}</button>
          <button type="button" class="btn outline" onclick={() => void save()}>Save as a file</button>
          <button type="button" class="btn link" aria-expanded={withAddress ? 'true' : 'false'} onclick={() => (withAddress = !withAddress)}>
            {withAddress ? 'Hide the address' : 'Writing it on paper?'}
          </button>
        </div>
        {#if withAddress}
          <p class="hint">
            Write down the community's address too. It isn't secret. Any invite link to {name} works instead, even an old one.
            <code class="address">{sheet.address}</code>
          </p>
        {:else if saved}
          <p class="hint" role="status">
            Saved as “{saved.name}” in {saved.folder}. Move it to a USB stick or another safe place: if you lose this computer, you lose
            the file too.
          </p>
        {:else if copied}
          <p class="hint" role="status">
            Paste it into your password manager now. Then copy something else, because Pooch can't clear your clipboard.
          </p>
        {:else}
          <p class="hint">
            Keep it in a password manager or on paper, and not only on this computer.
            {#if c?.info.hosted_here}
              The community itself runs on this computer. If you lose it, the community is gone, and the code can't bring that back.
            {/if}
          </p>
        {/if}
      {:else if status === 'on_its_way'}
        <p class="wait" role="status">Your new code is still on its way. It shows up here once this device has caught up with {name}.</p>
      {:else if !error}
        <p class="wait" role="status">Getting your code…</p>
      {/if}
      {#if error}<p class="error-text" role="alert">{error}</p>{/if}
      <div class="end">
        {#if sheet && !must && c?.code}
          <button type="button" class="btn link first" onclick={() => void go('decline')}>I don't want a code</button>
        {/if}
        <button type="button" class="btn" onclick={later}>Later</button>
        {#if sheet}<button type="button" class="btn primary" onclick={() => void go('check')}>I've saved it</button>{/if}
      </div>
      {#if must}<p class="hint must">You can't invite anybody to {name} until you've saved it.</p>{/if}
    {:else if step === 'check' && sheet}
      <p id="save-code-what">Type these two parts from what you saved. That way you know it's right before you need it.</p>
      <form onsubmit={check} novalidate>
        <div class="parts">
          {#each sheet.ask as n, i (n)}
            <label class="field">
              <span>Part {n + 1} of {CODE_PARTS}</span>
              <input
                class="input mono"
                bind:value={typed[i]}
                maxlength="12"
                autocomplete="off"
                autocapitalize="characters"
                spellcheck="false"
                aria-invalid={wrong[i] ? 'true' : undefined}
                aria-describedby={error ? 'save-code-error' : undefined}
                data-autofocus={i === 0 ? '' : undefined}
              />
            </label>
          {/each}
        </div>
        {#if error}<p class="error-text" id="save-code-error" role="alert">{error}</p>{/if}
        <div class="end">
          <button type="button" class="btn" onclick={() => void go('show')}>Show the code again</button>
          <button type="submit" class="btn primary" disabled={busy}>{busy ? 'Checking…' : 'Done'}</button>
        </div>
      </form>
    {:else if step === 'decline'}
      <p id="save-code-what">
        Without a code, nothing brings you back into {name} if you lose all your devices, or if somebody takes one and removes the others.
        You would have to join again as somebody new.
      </p>
      <p>You don't have to decide now.</p>
      <div class="end">
        <button type="button" class="btn link first" onclick={() => void go('sure')}>Go without a code</button>
        <button type="button" class="btn" onclick={later}>Later</button>
        <button type="button" class="btn primary" data-autofocus onclick={() => void go('show')}>Save it now</button>
      </div>
    {:else if step === 'sure'}
      <p id="save-code-what">
        This can't be undone. Pooch deletes the code, and you can never get another one for {name}.
      </p>
      {#if error}<p class="error-text" role="alert">{error}</p>{/if}
      <div class="end">
        <button type="button" class="btn" data-autofocus onclick={later}>Decide later</button>
        <button type="button" class="btn danger" disabled={busy} onclick={() => void without()}>Delete the code for good</button>
      </div>
    {/if}
  </div>
</Modal>

<style>
  p {
    margin: 0 0 12px;
  }

  .code {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 10px 8px;
    margin: 0 0 12px;
    padding: 12px 16px;
    list-style: none;
    border-radius: 8px;
    background: var(--code-bg);
  }

  .code li {
    display: flex;
    align-items: baseline;
    justify-content: center;
    gap: 8px;
  }

  .code code {
    font-size: 20px;
    font-weight: 600;
    letter-spacing: 0.06em;
    color: var(--heading);
  }

  /* Never part of what is selected and copied. */
  .n {
    min-width: 1ch;
    font-size: 12px;
    color: var(--text-muted);
    user-select: none;
  }

  .ways {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-bottom: 10px;
  }

  .ways .btn.link {
    margin-left: 8px;
    font-size: 14px;
  }

  .address {
    display: block;
    margin-top: 6px;
    font-size: 12px;
    color: var(--text);
    overflow-wrap: anywhere;
    user-select: all;
  }

  .wait {
    padding: 24px 0;
    text-align: center;
    color: var(--text-muted);
  }

  .parts {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }

  .mono {
    font-family: ui-monospace, 'Cascadia Code', 'DejaVu Sans Mono', Menlo, Consolas, monospace;
    font-size: 18px;
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }

  .mono[aria-invalid='true'] {
    border-color: var(--danger);
  }

  .end {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }

  .end .first {
    margin-right: auto;
    font-size: 14px;
  }

  .must {
    margin: 10px 0 0;
    text-align: right;
  }
</style>
