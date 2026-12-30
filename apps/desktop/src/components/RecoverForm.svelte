<script lang="ts">
  // Getting back into a community with a recovery code (spike 17): where it
  // is and the code, then what will happen, then it happens.
  //
  // Nothing changes before "Get back in". While the community doesn't
  // answer, it is asked again and again until it does or somebody presses
  // Stop. The code is only in here, and gone when this closes.
  import { onDestroy, onMount, tick } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { dayWords } from '../lib/devices';
  import { plural } from '../lib/format';
  import { addressProblem, ASK_AGAIN, CODE_CHARS, cleanCode, codeProblem, readSheet, roleWords, troubleWords, unreachable, type Trouble } from '../lib/recovery';
  import { app } from '../lib/state.svelte';
  import type { Outlook, UiError } from '../lib/types';

  let {
    cid,
    onstep,
    oncancel,
  }: {
    /** A community this computer knows: its address is filled in. */
    cid?: string;
    /** Which step it is at, for the title around this. */
    onstep?: (step: Step, name: string) => void;
    oncancel: () => void;
  } = $props();

  type Step = 'enter' | 'asking' | 'look' | 'going';
  let step = $state<Step>('enter');
  let address = $state('');
  let code = $state('');
  let outlook = $state.raw<Outlook | null>(null);
  let trouble = $state<Trouble | null>(null);
  /** It didn't answer (at least once), and is being asked again. */
  let away = $state(false);
  /** It was being done when the line dropped, so it may have worked. */
  let dropped = $state(false);
  let root = $state<HTMLDivElement>();

  /** Goes up when an answer to an older question no longer matters. */
  let turn = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let gone = false;

  const typed = $derived(cleanCode(code).length);

  function to(next: Step) {
    step = next;
    onstep?.(next, outlook?.community ?? '');
    // The field that is wrong comes before the usual one.
    void tick().then(() => (root?.querySelector<HTMLElement>('[aria-invalid="true"]') ?? root?.querySelector<HTMLElement>('[data-autofocus]'))?.focus());
  }

  onMount(async () => {
    if (!cid) return;
    try {
      address = await api.communityAddress(cid);
    } catch {
      // It can be typed.
    }
  });

  onDestroy(() => {
    gone = true;
    clearTimeout(timer);
    code = '';
    // What is under way comes to its end by itself, and is shown then.
    if (step === 'asking' || step === 'look') void api.recoverCancel().catch(() => undefined);
    if (step !== 'going') turn += 1;
  });

  /** The whole sheet pasted into either field fills both. */
  function pasted(e: ClipboardEvent) {
    const both = readSheet(e.clipboardData?.getData('text/plain') ?? '');
    if (!both) return;
    e.preventDefault();
    ({ code, address } = both);
  }

  function refuse(t: Trouble) {
    trouble = t;
    away = false;
    dropped = false;
    to('enter');
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    const where = addressProblem(address);
    if (where) return refuse({ text: where, next: '', at: 'address' });
    const what = codeProblem(code);
    if (what) return refuse({ text: what, next: '', at: 'code' });
    trouble = null;
    try {
      await api.checkCode(code);
    } catch (x) {
      if (!gone) refuse(troubleWords(toUiError(x)));
      return;
    }
    if (gone) return;
    away = false;
    dropped = false;
    to('asking');
    void ask();
  }

  async function ask() {
    const mine = ++turn;
    try {
      const r = await api.recoverBegin(address.trim(), code);
      // It is done, whether or not anybody still looks at this.
      if (r.state === 'done') return app.recovered(r.community);
      if (mine !== turn) return;
      outlook = r.outlook;
      away = false;
      to('look');
    } catch (x) {
      if (mine !== turn) return;
      const e = toUiError(x);
      if (unreachable(e)) again();
      else refuse(troubleWords(e));
    }
  }

  function again() {
    away = true;
    timer = setTimeout(() => void ask(), ASK_AGAIN);
  }

  function stop() {
    turn += 1;
    clearTimeout(timer);
    void api.recoverCancel().catch(() => undefined);
    away = false;
    to('enter');
  }

  async function go() {
    if (step === 'going') return;
    to('going');
    try {
      app.recovered(await api.recoverFinish());
    } catch (x) {
      const e: UiError = toUiError(x);
      if (gone) {
        // Nobody asks again, so what was closed for it opens again.
        void api.recoverCancel().catch(() => undefined);
        return app.error(x);
      }
      if (!unreachable(e)) return refuse(troubleWords(e));
      // It may have worked all the same: asking again with the same code
      // finds out.
      dropped = true;
      to('asking');
      again();
    }
  }
</script>

<div class="recover" bind:this={root}>
  {#if step === 'enter'}
    <form onsubmit={submit} novalidate>
      <div class="field">
        <label class="label" for="recover-address">Community address or invite link</label>
        <input
          id="recover-address"
          class="input"
          bind:value={address}
          onpaste={pasted}
          placeholder="pooch-at:…"
          autocomplete="off"
          spellcheck="false"
          aria-invalid={trouble?.at === 'address' ? 'true' : undefined}
          aria-describedby="recover-address-hint{trouble ? ' recover-trouble' : ''}"
          data-autofocus={cid ? undefined : ''}
        />
        <span id="recover-address-hint" class="hint plain">It's saved with your code. Any invite link to the community works too, even an old one.</span>
      </div>
      <div class="field">
        <label class="label" for="recover-code">Your recovery code</label>
        <input
          id="recover-code"
          class="input mono"
          bind:value={code}
          onpaste={pasted}
          autocomplete="off"
          autocapitalize="characters"
          spellcheck="false"
          aria-invalid={trouble?.at === 'code' ? 'true' : undefined}
          aria-describedby="recover-code-hint{trouble ? ' recover-trouble' : ''}"
          data-autofocus={cid ? '' : undefined}
        />
        <span id="recover-code-hint" class="hint plain">
          {typed} of {CODE_CHARS} letters and digits. Capitals, spaces and dashes don't matter.
        </span>
      </div>
      {#if trouble}
        <p class="error-text" id="recover-trouble" role="alert"><strong>{trouble.text}</strong> {trouble.next}</p>
      {/if}
      <div class="end">
        <button type="button" class="btn" onclick={oncancel}>Back</button>
        <button type="submit" class="btn primary">Continue</button>
      </div>
    </form>
  {:else if step === 'asking'}
    <div class="wait" role="status">
      {#if away}
        <p>
          <strong>{dropped ? 'The connection dropped before it was done.' : "The community can't be reached right now."}</strong>
          Pooch keeps trying.
        </p>
        <p class="hint">
          {#if dropped}
            If it already worked, you're in as soon as the community answers. You can also stop and use the same code again later.
          {:else}
            The computer it runs on may be off. If it takes long, ask somebody there for a new invite link, press Stop and use that
            instead of the address. Your code still works.
          {/if}
        </p>
      {:else}
        <p>Asking the community…</p>
        <p class="hint">This can take a minute. Nothing has changed yet.</p>
      {/if}
    </div>
    <div class="end"><button type="button" class="btn" data-autofocus onclick={stop}>Stop</button></div>
  {:else if outlook}
    <!-- A tab stop, so the arrow keys can scroll it. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="scroll" tabindex="0" role="region" aria-label="What will happen">
      <p>{#if outlook.name}You are <strong>{outlook.name}</strong>.{' '}{/if}{roleWords(outlook)}</p>
      {#if outlook.devices.length}
        <h3>These devices are signed out</h3>
        <ul class="devices">
          {#each outlook.devices as d (d.id)}
            <li><strong>{d.id}</strong> <span>{d.added === null ? 'your first device' : `added on ${dayWords(d.added)}`}</span></li>
          {/each}
          {#if outlook.more_devices}<li>and {outlook.more_devices} more</li>{/if}
        </ul>
        <p>This computer becomes your only device there. You can add the others again later.</p>
      {:else}
        <p>No other device is on your account. This computer becomes your only one there.</p>
      {/if}
      <h3>What you won't get back</h3>
      <ul>
        <li>Old direct messages. They stay on your old devices.</li>
        <li>Maybe some older channel messages. You see what a new member would see.</li>
        <li>Nicknames you gave people, and the check marks from comparing numbers. Others are asked to compare with you again.</li>
      </ul>
      {#if outlook.changes.length}
        <p>
          Your devices changed {plural(outlook.changes.length + outlook.more_changes, 'thing', 'things')} in {outlook.community}. All of it
          stays, and you can look through it afterwards.
        </p>
      {/if}
    </div>
    <p class="hint">
      This can't be undone.{#if dropped}
        The last try didn't get through, so nothing has changed yet.{/if} Your code is used up by it, and you get a new one.
    </p>
    <div class="end">
      <button type="button" class="btn" disabled={step === 'going'} onclick={stop}>Cancel</button>
      <button type="button" class="btn primary" data-autofocus disabled={step === 'going'} onclick={() => void go()}>
        {step === 'going' ? 'Getting you back in…' : 'Get back in'}
      </button>
    </div>
  {/if}
</div>

<style>
  .recover {
    text-align: left;
  }

  .plain {
    text-transform: none;
    font-weight: 400;
    letter-spacing: 0;
    font-size: 13px;
  }

  .mono {
    font-family: ui-monospace, 'Cascadia Code', 'DejaVu Sans Mono', Menlo, Consolas, monospace;
    text-transform: uppercase;
  }

  .input[aria-invalid='true'] {
    border-color: var(--danger);
  }

  .wait {
    padding: 8px 0;
  }

  .scroll {
    max-height: min(420px, calc(100vh - 250px));
    margin-bottom: 10px;
    padding: 12px 14px;
    overflow-y: auto;
    border-radius: 8px;
    background: var(--bg-elev);
  }

  .scroll > :last-child {
    margin-bottom: 0;
  }

  p {
    margin: 0 0 10px;
  }

  h3 {
    margin: 0 0 4px;
    font-size: 15px;
    color: var(--heading);
  }

  ul {
    margin: 0 0 10px;
    padding-left: 20px;
  }

  .devices {
    list-style: none;
    padding: 0;
  }

  .devices span {
    color: var(--text-muted);
    font-size: 14px;
  }

  .end {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 12px;
  }
</style>
