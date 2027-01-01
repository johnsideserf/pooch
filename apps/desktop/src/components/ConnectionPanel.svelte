<script lang="ts">
  // "Connection": how this community is reached, in plain words, with one
  // thing to do for each problem the doctor finds.
  import { onMount } from 'svelte';
  import { api, toUiError } from '../lib/api';
  import { appAction, reachAction } from '../lib/doctor';
  import { connectionWords, lastConnected } from '../lib/connection';
  import { endedWords } from '../lib/moderation';
  import { app } from '../lib/state.svelte';
  import type { DoctorFinding, ReachCase, UiError } from '../lib/types';
  import FileLimitsForm from './FileLimitsForm.svelte';
  import Icon from './Icon.svelte';
  import Modal from './Modal.svelte';
  import PortsNote from './PortsNote.svelte';
  import PublicAddressForm from './PublicAddressForm.svelte';

  let { cid }: { cid: string } = $props();

  /** Where opening the ports by hand can help. (Not behind a second router
   * at the provider.) */
  const BY_HAND: ReachCase[] = ['same_network_only', 'router_partly'];

  const c = $derived(app.communities[cid]);
  /** Removed or banned (spike 10): not a fault, so nothing to check or fix. */
  const ended = $derived(c?.ended ? endedWords(c.ended.how, c.info.name) : null);
  const facts = $derived(app.connectionFacts(cid));
  const conn = $derived(facts && connectionWords(facts));
  const last = $derived(conn?.tone === 'bad' ? lastConnected(facts?.last) : null);
  let stopping = $state(false);

  async function stop() {
    stopping = true;
    await app.stopHosting(cid);
    stopping = false;
  }
  const offline = $derived(c?.connection.state === 'working_offline');

  let findings: DoctorFinding[] = $state([]);
  let checking = $state(false);
  let error: UiError | null = $state(null);

  /** How long a check-up may take (ms). */
  const CHECK_LIMIT = 15_000;
  /** The check-up whose answer counts; an older one's is ignored. */
  let latest = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function check(fix = false) {
    const mine = ++latest;
    checking = true;
    error = null;
    const done = (found: DoctorFinding[], problem: UiError | null) => {
      if (mine !== latest) return;
      latest += 1;
      clearTimeout(timer);
      findings = found;
      error = problem;
      checking = false;
      if (fix && !problem) app.toast('Fixed.');
    };
    clearTimeout(timer);
    timer = setTimeout(
      () =>
        done([], {
          code: 'doctor.timeout',
          message: "The check-up didn't finish.",
          action: 'Try again. If it keeps happening, close Pooch and open it again.',
        }),
      CHECK_LIMIT,
    );
    api.doctor(fix).then(
      (found) => done(found, null),
      (e) => done([], toUiError(e)),
    );
  }

  onMount(() => {
    if (!app.out(cid)) check();
    void app.refreshOnline(cid);
    return () => {
      latest += 1;
      clearTimeout(timer);
    };
  });

  /** Something is wrong, or there is something to do about it. A note
   * without either (such as what Windows doesn't let Pooch check) isn't a
   * problem. */
  const matters = (f: DoctorFinding) => f.level === 'problem' || (f.level === 'note' && !!f.action);
  const problems = $derived(findings.filter(matters));
  const fine = $derived(findings.filter((f) => !matters(f)));
</script>

<Modal title="Connection" onclose={() => app.show(null)} wide>
  <section aria-labelledby="conn-now">
    <h3 id="conn-now">{c?.info.name}</h3>
    {#if ended}
      <p class="ended">{ended.title}. {ended.now}</p>
    {:else if conn}
      <div role="status">
        <p class="status {conn.tone}"><Icon name="signal" size={16} /> {conn.text}</p>
        {#if conn.more}<p class="todo">{conn.more}</p>{/if}
        {#if last}<p class="hint">{last}</p>{/if}
      </div>
    {/if}
    {#if !ended}
      <label class="check">
        <input
          type="checkbox"
          checked={offline}
          onchange={(e) => void app.setOffline(cid, e.currentTarget.checked)}
        />
        <span>Work offline (posts wait here until you turn this off)</span>
      </label>
    {/if}
  </section>

  {#if c?.info.hosted_here}
    <section aria-labelledby="conn-host">
      <h3 id="conn-host">Hosting on this computer</h3>
      {#if c.hosting?.running}
        {#if c.hosting.reach}
          <!-- (No colour for an address entered by hand: nobody has checked it.) -->
          <p class={['status', c.hosting.reach.case !== 'address_entered' && (c.hosting.reach.outside_can_join ? 'ok' : 'wait')]}>
            {c.hosting.reach.summary}
          </p>
          <p class="todo">{reachAction(c.hosting.reach)}</p>
          {#if c.hosting.reach.ports}<PortsNote ports={c.hosting.reach.ports} />{/if}
        {/if}
        <p class="hint">
          {c.online.length === 1 ? '1 device is' : `${c.online.length} devices are`} connected right now.
        </p>
        <button type="button" class="btn" disabled={stopping} onclick={() => void stop()}>
          {stopping ? 'Stopping…' : 'Stop hosting'}
        </button>
        {#if c.hosting.reach && (c.hosting.reach.public_address || BY_HAND.includes(c.hosting.reach.case))}
          <PublicAddressForm {cid} reach={c.hosting.reach} />
        {/if}
        {#if c.storage}<FileLimitsForm {cid} limits={c.storage.limits} used={c.storage.used} />{/if}
      {:else}
        {#if c.hosting?.starting}
          <p class="hint" role="status">Asking your router to let friends in and opening the community. This can take 10 seconds.</p>
        {:else if c.hosting?.problem}
          <p class="status bad">{c.hosting.problem.message}</p>
          <p class="todo">{c.hosting.problem.action}</p>
        {:else}
          <p class="hint">Not hosting. While it's off, nobody can join or sync through this computer.</p>
        {/if}
        <button type="button" class="btn primary" disabled={!!c.hosting?.starting} onclick={() => void app.startHosting(cid)}>
          {c.hosting?.starting ? 'Starting…' : 'Start hosting'}
        </button>
      {/if}
    </section>
  {/if}

  {#if !ended}
    <section aria-labelledby="conn-check" aria-busy={checking ? 'true' : 'false'}>
      <div class="head">
        <h3 id="conn-check">Check-up</h3>
        <button type="button" class="btn" disabled={checking} onclick={() => void check()}>
          {checking ? 'Checking…' : 'Check again'}
        </button>
      </div>
      {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
      {#if !checking && findings.length && !problems.length}
        <p class="status ok"><Icon name="check" size={16} /> {conn?.tone === 'bad' ? 'Nothing else is wrong on this computer.' : 'Everything looks fine.'}</p>
      {/if}
      <ul class="findings">
        <!-- By place: two findings can say the same, and a repeated key
             stops the whole panel. -->
        {#each problems as f, i (i)}
          {const a = $derived(appAction(f))}
          <li class={f.level}>
            <Icon name="alert" size={16} />
            <div>
              <p class="msg">{f.message}</p>
              {#if a.text}<p class="todo">{a.text}</p>{/if}
              {#if a.fix}
                <button type="button" class="btn primary" disabled={checking} onclick={() => void check(true)}>Fix it</button>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
      {#if fine.length}
        <details>
          <summary>What was checked ({fine.length})</summary>
          <ul class="findings">
            {#each fine as f, i (i)}
              <li class={f.level}>
                {#if f.level === 'ok'}<Icon name="check" size={16} />{:else}<span class="dash" aria-hidden="true">–</span>{/if}
                <p class="msg">{f.message}</p>
              </li>
            {/each}
          </ul>
        </details>
      {/if}
    </section>
  {/if}
</Modal>

<style>
  section {
    padding: 4px 0 16px;
    border-bottom: 1px solid var(--border);
    margin-bottom: 12px;
  }

  section:last-child {
    border-bottom: 0;
  }

  h3 {
    margin: 0 0 8px;
    font-size: 15px;
    color: var(--heading);
  }

  .head {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }

  .status {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 0 6px;
    font-weight: 600;
  }

  .status.ok {
    color: var(--ok);
  }

  .status.wait {
    color: var(--warn);
  }

  .status.bad {
    color: var(--danger);
  }

  section .hint {
    margin: 0 0 10px;
  }

  .ended {
    margin: 0;
  }

  .todo {
    margin: 0 0 8px;
    color: var(--text);
  }

  .check {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: 14px;
  }

  .check input {
    width: 18px;
    height: 18px;
    accent-color: var(--accent);
  }

  .findings {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
  }

  .findings li {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 8px 0;
  }

  .findings li.problem {
    color: var(--danger);
  }

  .findings li.note {
    color: var(--warn);
  }

  .findings li.ok {
    color: var(--ok);
  }

  .findings li p {
    margin: 0 0 4px;
  }

  .dash {
    width: 16px;
    flex: none;
    text-align: center;
    color: var(--text-muted);
  }

  .findings .msg {
    color: var(--text);
  }

  summary {
    cursor: pointer;
    color: var(--text-muted);
    font-size: 14px;
    margin-top: 8px;
  }
</style>
