<script lang="ts">
  // A thread's task (spike 12), in the thread's header: status, who does it
  // and when it's due, each a button that changes it. On a plain thread,
  // the button that makes it a task.
  import { tick } from 'svelte';
  import { dueWords, fullDay, overdue } from '../lib/due';
  import { app } from '../lib/state.svelte';
  import { STATUSES, statusName } from '../lib/threads';
  import type { ThreadInfo } from '../lib/types';
  import ActionMenu, { type MenuAt } from './ActionMenu.svelte';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';

  let { cid, t }: { cid: string; t: ThreadInfo } = $props();

  const c = $derived(app.communities[cid]);
  /** Removed or banned here (spike 10): there's only reading. */
  const out = $derived(app.out(cid));
  const task = $derived(t.task);
  const late = $derived(!!task && overdue(task));
  const doer = $derived(task?.assignee ? app.who(cid, task.assignee) : null);
  /** Somebody else's agent: whether it acts isn't yours to say. */
  const theirs = $derived.by(() => {
    const m = c?.members.find((x) => x.person.id === task?.assignee?.id);
    if (!m?.is_agent || m.agent_owner?.id === c?.me.person.id) return null;
    return { agent: app.nameOf(cid, m.person), owner: m.agent_owner ? app.nameOf(cid, m.agent_owner) : null };
  });

  let menu: MenuAt | null = $state(null);
  let editing = $state(false);
  let day = $state('');
  let input: HTMLInputElement | undefined = $state();
  let dueButton: HTMLButtonElement | undefined = $state();

  function statusMenu(e: MouseEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    // Under the button, from its left edge.
    menu = menu ? null : { x: r.left, y: r.bottom + 4 };
  }

  async function editDue() {
    day = task?.due ?? '';
    editing = true;
    await tick();
    input?.focus();
  }

  async function closeDue() {
    editing = false;
    await tick();
    dueButton?.focus();
  }

  async function saveDue(to: string) {
    await closeDue();
    if (to !== (task?.due ?? 'none')) await app.updateTask(cid, t.id, { due: to });
  }

  function dueKeys(e: KeyboardEvent) {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    void closeDue();
  }
</script>

{#if !task}
  {#if !out}
    <div class="bar">
      <button type="button" class="chip" onclick={() => void app.updateTask(cid, t.id, { status: 'open' })}>
        <Icon name="task" size={14} /> Make this a task
      </button>
    </div>
  {/if}
{:else}
  <div class="bar" role="group" aria-label="Task">
    <button
      type="button"
      class="chip"
      disabled={out}
      aria-haspopup="menu"
      aria-expanded={menu ? 'true' : 'false'}
      aria-label={`Status: ${statusName(task.status)}`}
      title="Change the status"
      onclick={statusMenu}
    >
      <Icon name="task" size={14} /> {statusName(task.status)}
    </button>
    <button
      type="button"
      class="chip"
      disabled={out}
      aria-label={doer ? `Assigned to ${task.assignee ? app.nameOf(cid, task.assignee) : ''}` : 'Assign to someone'}
      title="Change who does this"
      onclick={() => app.show({ kind: 'assign', thread: t.id })}
    >
      {#if task.assignee && doer}<Avatar {cid} person={task.assignee} size={16} /> <span class="cut">{doer.name}</span>{:else}<Icon name="invite" size={14} /> Assign{/if}
    </button>
    {#if editing}
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <form class="due" onsubmit={(e) => { e.preventDefault(); void saveDue(day || 'none'); }} onkeydown={dueKeys}>
        <label class="sr-only" for="due-input">Due date</label>
        <input id="due-input" class="input" type="date" min="1970-01-01" max="9999-12-31" bind:value={day} bind:this={input} />
        <button type="submit" class="btn primary">Save</button>
        {#if task.due}<button type="button" class="btn" onclick={() => void saveDue('none')}>Remove</button>{/if}
      </form>
    {:else}
      <button
        type="button"
        class={['chip', { late }]}
        disabled={out}
        bind:this={dueButton}
        title={task.due ? fullDay(task.due) : undefined}
        onclick={() => void editDue()}
      >
        <Icon name={late ? 'alert' : 'calendar'} size={14} />
        {task.due ? `${late ? 'Overdue: ' : 'Due '}${dueWords(task.due)}` : 'Add a due date'}
      </button>
    {/if}
  </div>
  {#if theirs}
    <p class="hint note">
      {theirs.owner
        ? `${theirs.agent} is ${theirs.owner}'s agent. ${theirs.owner} decides whether it acts on this.`
        : `${theirs.agent} is an agent. Its owner decides whether it acts on this.`}
    </p>
  {/if}
{/if}
{#if menu}
  <ActionMenu
    label="Status"
    at={menu}
    items={STATUSES.filter((s) => s.status !== task?.status).map((s) => ({
      label: s.name,
      run: () => void app.updateTask(cid, t.id, { status: s.status }),
    }))}
    onclose={() => (menu = null)}
  />
{/if}

<style>
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 28px;
    max-width: 100%;
    padding: 2px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg-elev);
    color: var(--text);
    font-size: 13px;
  }

  /* Not a tint: "Overdue" would be hard to read on it. */
  .chip:hover:not(:disabled) {
    border-color: var(--text-muted);
  }

  .chip:disabled {
    cursor: default;
  }

  .chip.late {
    color: var(--danger);
    font-weight: 600;
  }

  .cut {
    min-width: 0;
    max-width: 140px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .due {
    display: flex;
    gap: 6px;
  }

  .due .input {
    width: 150px;
    height: 28px;
    padding: 2px 8px;
    font-size: 13px;
  }

  .due .btn {
    min-height: 28px;
    padding: 2px 10px;
    font-size: 13px;
  }

  .note {
    margin-top: 8px;
  }
</style>
