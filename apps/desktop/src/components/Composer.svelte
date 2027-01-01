<script lang="ts">
  // Where you write. Enter sends, Shift+Enter is a new line, Up in an
  // empty box edits your last message, Esc cancels a reply. Typing "@"
  // suggests people to mention. Each channel keeps its own draft.
  import { tick, untrack } from 'svelte';
  import { composerKey, insertMention, mentionQuery, mentionToken, suggest } from '../lib/composer';
  import { waitingWords } from '../lib/connection';
  import { pastedFiles } from '../lib/files';
  import { applyOutbox } from '../lib/outbox';
  import { app } from '../lib/state.svelte';
  import type { MemberInfo } from '../lib/types';
  import Attachments from './Attachments.svelte';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import NameMarks from './NameMarks.svelte';

  /** The longest message the app sends (backend.rs MAX_MESSAGE_CHARS). */
  const MAX = 4000;

  let { cid, chid }: { cid: string; chid: string } = $props();

  const c = $derived(app.communities[cid]);
  /** What becomes of a message that can't go out now. */
  const facts = $derived(app.connectionFacts(cid));
  const waiting = $derived(facts && waitingWords(facts));
  const channel = $derived(app.place(cid, chid));
  /** Who can read it: for a thread, that's its channel's. */
  const home = $derived(app.home(cid, chid));
  /** One box per place on screen: the channel's and an open thread's. */
  const box_id = $derived(app.boxId(cid, chid));
  const reply = $derived(app.replies[`${cid}/${chid}`]);

  let text = $state('');
  let box: HTMLTextAreaElement | undefined = $state();
  let query = $state<{ start: number; query: string } | null>(null);
  let pick = $state(0);
  let sending = $state(false);

  // Each channel's own draft.
  let last = '';
  $effect(() => {
    const k = `${cid}/${chid}`;
    // A thread that was just sent has another ID (spike 12), and what's
    // being written in it stays as it is.
    const same = app.renamed.get(chid) === last;
    last = chid;
    if (same) return;
    // Going to a message (spike 11) puts the focus there, not here.
    const going = untrack(() => app.target?.k === k);
    untrack(() => {
      text = app.draft(cid, chid);
      query = null;
    });
    void tick().then(() => {
      size();
      if (!going && k === `${cid}/${chid}`) box?.focus();
    });
  });

  const others = $derived(
    (c?.members ?? []).filter((m) => {
      if (home?.kind === 'open') return true;
      return home?.members.some((p) => p.id === m.person.id) ?? true;
    }),
  );
  const shown = (m: MemberInfo) => app.who(cid, m.person).name;
  const options = $derived(query ? suggest(others, query.query, shown) : []);
  const suggesting = $derived(options.length > 0);

  const placeholder = $derived(
    app.privately && channel?.kind === 'dm'
      ? `Message ${app.withWhom(cid, channel)}`
      : channel?.kind === 'thread'
      ? `Reply in “${channel.label}”`
      : channel?.kind === 'dm'
        ? `Message @${channel.label}`
        : `Message ${channel?.label ?? ''}`,
  );
  const over = $derived(text.length > MAX);
  /** A private conversation, and why nothing can be written in it now. What
   * was being written stays, to be copied or sent later. */
  const secret = $derived(home?.private ?? null);
  const shut = $derived(secret?.cant_write ?? null);

  function size() {
    if (!box) return;
    // CSSOM (allowed by the CSP), not a style attribute.
    box.style.height = 'auto';
    box.style.height = `${Math.min(box.scrollHeight, 320)}px`;
  }

  function oninput() {
    size();
    app.setDraft(cid, chid, text);
    updateQuery();
  }

  function updateQuery() {
    if (!box) return;
    query = mentionQuery(text, box.selectionStart ?? text.length);
    pick = 0;
  }

  async function choose(m: MemberInfo) {
    if (!query || !box) return;
    const out = insertMention(text, query.start, box.selectionStart ?? text.length, m);
    text = out.text;
    query = null;
    app.setDraft(cid, chid, text);
    await tick();
    box.setSelectionRange(out.caret, out.caret);
    box.focus();
  }

  // Files (spike 9): picked with the button, pasted, or dropped (App).
  const files = $derived(app.attached[`${cid}/${chid}`] ?? []);
  let picker: HTMLInputElement | undefined = $state();

  function onpick() {
    if (picker?.files?.length) app.attach(cid, chid, [...picker.files]);
    // So the same file can be picked again.
    if (picker) picker.value = '';
    box?.focus();
  }

  function onpaste(e: ClipboardEvent) {
    const pasted = pastedFiles(e.clipboardData);
    if (!pasted.length) return;
    e.preventDefault();
    app.attach(cid, chid, pasted);
  }

  async function send() {
    if (sending || shut || (!text.trim() && !files.length) || over) return;
    if (files.some((f) => f.state === 'reading')) {
      app.toast('Wait until your files are ready, then send.');
      return;
    }
    if (files.some((f) => f.state === 'failed')) {
      app.toast("One of your files couldn't be added. Try it again or remove it, then send.", 'error');
      return;
    }
    sending = true;
    const sent = text;
    text = '';
    app.setDraft(cid, chid, '');
    await tick();
    size();
    const ok = await app.send(cid, chid, sent);
    if (!ok) {
      text = sent;
      app.setDraft(cid, chid, sent);
      await tick();
      size();
    }
    sending = false;
  }

  function editLast() {
    if (!c) return false;
    const views = applyOutbox(c.messages[chid]?.items ?? [], app.pendingFor(cid, chid), c.me.person);
    for (let i = views.length - 1; i >= 0; i--) {
      const v = views[i];
      if (v.mine && !v.removedBy && v.delivery !== 'not_sent') {
        app.editing[`${cid}/${chid}`] = v.key;
        return true;
      }
    }
    return false;
  }

  function onkeydown(e: KeyboardEvent) {
    const a = composerKey(e, { text, suggesting, replying: !!reply, editing: false });
    switch (a) {
      case 'send':
        e.preventDefault();
        void send();
        return;
      case 'next':
        e.preventDefault();
        pick = (pick + 1) % options.length;
        return;
      case 'prev':
        e.preventDefault();
        pick = (pick - 1 + options.length) % options.length;
        return;
      case 'pick':
        e.preventDefault();
        void choose(options[pick]);
        return;
      case 'close-suggestions':
        e.preventDefault();
        e.stopPropagation();
        query = null;
        return;
      case 'edit-last':
        if (editLast()) e.preventDefault();
        return;
      case 'cancel-reply':
        e.preventDefault();
        e.stopPropagation();
        app.setReply(cid, chid, null);
        return;
    }
  }
</script>

<form class="composer" onsubmit={(e) => { e.preventDefault(); void send(); }}>
  {#if suggesting}
    <div class="suggest" id={`${box_id}-people`} role="listbox" aria-label="People to mention">
      <p class="label">Members</p>
      {#each options as m, i (m.person.id)}
        <div
          id={`${box_id}-person-${i}`}
          class={['option', { on: i === pick }]}
          role="option"
          tabindex="-1"
          aria-selected={i === pick ? 'true' : 'false'}
          onmousedown={(e) => { e.preventDefault(); void choose(m); }}
        >
          <Avatar {cid} person={m.person} size={24} />
          <span class="o-name">{shown(m)}</span>
          <NameMarks w={app.who(cid, m.person)} />
          <span class="o-handle">{mentionToken(m)}</span>
        </div>
      {/each}
    </div>
  {/if}

  {#if reply}
    <div class="reply-bar">
      <span>Replying to <strong>{app.nameOf(cid, reply.author)}</strong></span>
      <button type="button" class="icon-btn" aria-label="Cancel reply" onclick={() => app.setReply(cid, chid, null)}>
        <Icon name="x" size={16} />
      </button>
    </div>
  {/if}

  {#if files.length}<Attachments {cid} {chid} busy={sending} />{/if}

  {#if !shut || text}
  <div class={['box', { 'with-reply': !!reply || files.length > 0, plain: !!secret, shut: !!shut }]}>
    <input class="sr-only" type="file" multiple tabindex="-1" aria-hidden="true" bind:this={picker} onchange={onpick} />
    {#if !secret}
      <button type="button" class="icon-btn attach" aria-label="Attach files" title="Attach files" onclick={() => picker?.click()}>
        <Icon name="clip" />
      </button>
    {/if}
    <label class="sr-only" for={box_id}>{placeholder}</label>
    <textarea
      id={box_id}
      rows="1"
      placeholder={shut ? '' : placeholder}
      readonly={!!shut}
      bind:value={text}
      bind:this={box}
      {oninput}
      {onkeydown}
      {onpaste}
      onclick={updateQuery}
      onblur={() => (query = null)}
      aria-describedby={`${box_id}-help`}
      aria-autocomplete="list"
      aria-controls={suggesting ? `${box_id}-people` : undefined}
      aria-activedescendant={suggesting ? `${box_id}-person-${pick}` : undefined}
      aria-invalid={over ? 'true' : undefined}
    ></textarea>
    {#if text.length > MAX - 200}
      <span class={['count', { over }]} aria-live="polite">{MAX - text.length}</span>
    {/if}
  </div>
  {/if}
  {#if sending && files.length}<p class="preparing" role="status">Getting your files ready…</p>{/if}
  <p id={`${box_id}-help`} class="sr-only">
    Enter to send, Shift+Enter for a new line, Up arrow to edit your last message. Type @ to mention someone.
  </p>
  {#if shut}<p class="offline-note" role="status">{shut}</p>
  {:else}
    {#each secret?.notes ?? [] as note (note)}<p class="offline-note" role="status">{note}</p>{/each}
    {#if waiting}<p class="offline-note" role="status">{waiting}</p>{/if}
  {/if}
</form>

<style>
  .composer {
    position: relative;
    padding: 0 16px 20px;
    flex: none;
  }

  .box {
    display: flex;
    align-items: flex-end;
    background: var(--bg-input);
    border-radius: 8px;
    padding: 0 12px 0 6px;
  }

  .box.plain {
    padding-left: 14px;
  }

  .box.shut {
    opacity: 0.7;
  }

  .attach {
    flex: none;
    margin: 5px 6px 5px 0;
  }

  .preparing {
    margin: 6px 2px 0;
    font-size: 12px;
    color: var(--text-muted);
  }

  .box.with-reply {
    border-top-left-radius: 0;
    border-top-right-radius: 0;
  }

  textarea {
    flex: 1;
    resize: none;
    border: 0;
    background: none;
    padding: 11px 0;
    max-height: 320px;
    line-height: 1.375;
    overflow-y: auto;
  }

  textarea:focus-visible {
    outline: none;
  }

  .box:focus-within {
    box-shadow: 0 0 0 2px var(--focus);
  }

  textarea::placeholder {
    color: var(--text-faint);
  }

  .count {
    font-size: 12px;
    color: var(--text-muted);
    padding: 12px 0 12px 8px;
  }

  .count.over {
    color: var(--danger);
    font-weight: 700;
  }

  .reply-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    background: var(--bg-elev);
    border-radius: 8px 8px 0 0;
    padding: 4px 4px 4px 12px;
    font-size: 13px;
    color: var(--text-muted);
  }

  .offline-note {
    margin: 6px 2px 0;
    font-size: 12px;
    color: var(--warn);
  }

  .suggest {
    position: absolute;
    left: 16px;
    right: 16px;
    bottom: calc(100% - 4px);
    background: var(--bg-popover);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: var(--shadow);
    padding: 8px;
    z-index: 10;
  }

  .suggest .label {
    margin: 0 0 4px 6px;
  }

  .option {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px;
    border-radius: 4px;
    cursor: pointer;
  }

  .option.on {
    background: var(--bg-active);
  }

  .o-name {
    font-weight: 600;
  }

  .o-handle {
    color: var(--text-faint);
    font-size: 13px;
  }
</style>
