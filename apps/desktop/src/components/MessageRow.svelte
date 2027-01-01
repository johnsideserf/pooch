<script lang="ts">
  // One message: header (for the first of a group), text, "(edited)",
  // delivery state from the outbox, reactions, a reply preview, and the
  // hover/focus actions (react, reply, edit your own, more).
  import { tick, untrack } from 'svelte';
  import { composerKey, mentionToken } from '../lib/composer';
  import { filesWords, messageLine } from '../lib/files';
  import { fullTime, stamp, timeOfDay } from '../lib/format';
  import { plainText } from '../lib/markdown';
  import { trustWords } from '../lib/names';
  import { deliveryWords, refOf, type ViewMessage } from '../lib/outbox';
  import { compareItems, moderationItems, personItems } from '../lib/personMenu';
  import { app } from '../lib/state.svelte';
  import { replyWords, shortWhen, statusName } from '../lib/threads';
  import type { AgentTrust, MemberInfo } from '../lib/types';
  import ActionMenu, { menuAt, type MenuAt, type MenuItem } from './ActionMenu.svelte';
  import NameMarks from './NameMarks.svelte';
  import { spoken } from '../lib/checks';
  import Avatar from './Avatar.svelte';
  import EmojiPicker from './EmojiPicker.svelte';
  import Icon from './Icon.svelte';
  import type { MentionInfo } from './Inline.svelte';
  import Markdown from './Markdown.svelte';
  import MessageFiles from './MessageFiles.svelte';

  let {
    cid,
    chid,
    m,
    head,
    replied,
    focusable,
    found = false,
    still = false,
    onfocusrow,
  }: {
    cid: string;
    chid: string;
    m: ViewMessage;
    head: boolean;
    /** The message this one replies to, if loaded. */
    replied: ViewMessage | null | undefined;
    /** This row is the one Tab lands on in the list. */
    focusable: boolean;
    /** Someone just went to it from a search: point it out. */
    found?: boolean;
    /** On top of its thread (spike 12): to read, not to change. */
    still?: boolean;
    onfocusrow: () => void;
  } = $props();

  const c = $derived(app.communities[cid]);
  const author = $derived(c?.members.find((x) => x.person.id === m.author.id) ?? null);
  const who = $derived(app.who(cid, m.author));
  const whoReplied = $derived(replied ? app.who(cid, replied.author) : null);
  const ownerName = $derived(author?.agent_owner ? app.nameOf(cid, author.agent_owner) : null);
  const editKey = $derived(`${cid}/${chid}`);
  const editing = $derived(app.editing[editKey] === m.key);
  const words = $derived(deliveryWords(m));
  // Spike 7: how your agents would treat this message (from signatures,
  // never the text). Shown on others' messages only: your own are always
  // "owner (verified)" to your own agents.
  const trust = $derived(m.mine || who.agent ? [] : m.trust);
  // Labels for the agents of yours it mentions or replies to always show;
  // the rest show on hover and focus (they're always there for screen
  // readers). While the message it replies to isn't loaded, it could be
  // one of theirs, so all of them show.
  const unknownReply = $derived(!!m.replyTo && !replied && !still);
  const addressed = $derived(
    trust.filter(
      (t) => unknownReply || replied?.author.id === t.agent.id || m.mentions.some((p) => p.id === t.agent.id),
    ),
  );
  const others = $derived(trust.filter((t) => !addressed.includes(t)));

  let picking = $state(false);
  /** The open menu: about the message, or about its author. */
  let menu: { items: MenuItem[]; label: string; at: MenuAt } | null = $state(null);
  /** A private conversation: some things are different there. */
  const secret = $derived(app.place(cid, chid)?.private ?? null);
  /** Removed or banned here (spike 10), or nobody else is left in a private
   * conversation: there's only reading. */
  const out = $derived(app.out(cid) || !!secret?.cant_write);
  /** Yours, or you're a moderator in this channel. In a private
   * conversation anything, on this device. */
  const canDelete = $derived(!app.out(cid) && (m.mine || !!secret || !!app.place(cid, chid)?.can_moderate));
  /** There is something to answer or react to: in a private conversation
   * only what has gone out. */
  const canAnswer = $derived(!out && (!secret || !!m.id));
  const canEdit = $derived(m.mine && !out && !(m.mark?.note && !m.text));
  /** Threads started on it, and whether another can be: not in a thread. */
  const threads = $derived(still ? [] : app.threadsOn(cid, m));
  const canThread = $derived(!out && !secret && !still && !c?.threads[chid] && m.delivery !== 'not_sent');
  let showFlagged = $state(false);
  let draft = $state('');
  let editor: HTMLTextAreaElement | undefined = $state();
  let row: HTMLLIElement | undefined = $state();

  function resolve(token: string): MentionInfo | null {
    const mem = c?.members.find((x: MemberInfo) => mentionToken(x) === token);
    if (!mem) return null;
    return { label: app.who(cid, mem.person).name, you: mem.is_you };
  }

  function copy(text: string, what: string) {
    void navigator.clipboard
      ?.writeText(text)
      .then(() => app.toast(`${what} copied.`))
      .catch(() => app.toast(`Couldn't copy the ${what.toLowerCase()}.`, 'error'));
  }

  function onlink(href: string) {
    copy(href, 'Link');
  }

  function startEdit() {
    if (!canEdit || m.delivery === 'not_sent') return;
    app.editing[editKey] = m.key;
  }

  // However editing starts (the pencil, "e", or Up in the composer), the
  // box opens with the message's text and takes focus.
  let wasEditing = false;
  $effect(() => {
    const now = editing;
    if (now && !wasEditing) {
      draft = untrack(() => m.text);
      void tick().then(() => {
        editor?.focus();
        editor?.setSelectionRange(draft.length, draft.length);
      });
    }
    wasEditing = now;
  });

  function stopEdit() {
    delete app.editing[editKey];
    void tick().then(() => row?.focus());
  }

  async function saveEdit() {
    const ref = refOf(m);
    if (!ref) return;
    const text = draft.trim();
    if (!text && !m.files.length) {
      askDelete();
      return;
    }
    if (text !== m.text) await app.edit(cid, chid, ref, text);
    stopEdit();
  }

  function editKeys(e: KeyboardEvent) {
    const a = composerKey(e, { text: draft, suggesting: false, replying: false, editing: true });
    if (a === 'save') {
      e.preventDefault();
      void saveEdit();
    } else if (a === 'cancel-edit') {
      e.preventDefault();
      e.stopPropagation();
      stopEdit();
    }
  }

  function reply() {
    const ref = refOf(m);
    if (!ref || !canAnswer) return;
    app.setReply(cid, chid, { channel: chid, ref, author: m.author, text: messageLine(m) });
    document.getElementById(app.boxId(cid, chid))?.focus();
  }

  function startThread() {
    const root = refOf(m);
    if (!root || !canThread) return;
    // What a folded message says stays folded.
    app.modal = { kind: 'start-thread', channel: chid, root, text: m.flagged ? '' : m.text || filesWords(m.files) };
  }

  function askDelete() {
    const ref = refOf(m);
    if (!ref || !canDelete) return;
    if (secret) {
      app.modal = { kind: 'delete-private', channel: chid, m };
      return;
    }
    app.modal = {
      kind: 'confirm-delete',
      channel: chid,
      target: ref,
      text: m.text,
      files: m.files.length,
      author: m.mine ? undefined : m.author,
    };
  }

  /** What "More" and a right-click on the message offer: about it, then
   * about who wrote it. */
  function messageItems(): MenuItem[] {
    const id = m.id;
    const items: MenuItem[] = [];
    if (canThread) items.push({ label: 'Start a thread', run: startThread });
    if (m.text) items.push({ label: 'Copy text', run: () => copy(m.text, 'Text') });
    if (id) items.push({ label: 'Copy message ID', run: () => copy(id, 'Message ID') });
    if (m.mark) items.push({ label: 'Details', run: () => app.show({ kind: 'message-details', m }) });
    if (canDelete) items.push({ label: 'Delete message', danger: true, run: askDelete });
    const person = m.mine ? [] : [...compareItems(app, cid, author), ...moderationItems(app, cid, author)];
    if (person.length) person[0].apart = true;
    return [...items, ...person];
  }

  function toggleMenu(e: MouseEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    menu = menu ? null : { items: messageItems(), label: 'More actions', at: { x: r.right, y: r.bottom, button: r } };
  }

  function rightClick(e: MouseEvent) {
    if (still || editing || m.delivery === 'not_sent') return;
    const at = menuAt(e);
    if (!at) return;
    const onPerson = (e.target as HTMLElement).closest('.meta .name, .gutter .avatar');
    const about = onPerson ? personItems(app, cid, author) : [];
    const items = about.length ? about : messageItems();
    if (!items.length) return;
    e.preventDefault();
    menu = { items, label: about.length ? `About ${app.nameOf(cid, m.author)}` : 'More actions', at };
  }

  function react(emoji: string) {
    picking = false;
    const ref = refOf(m);
    if (!ref || !canAnswer) return;
    const r = m.reactions.find((x) => x.emoji === emoji);
    void app.react(cid, chid, ref, emoji, !(r?.mine ?? false));
    row?.focus();
  }

  function rowKeys(e: KeyboardEvent) {
    if (e.target !== row || editing || app.out(cid) || still) return;
    // Not Ctrl+R and the like.
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === 't' && canThread) {
      e.preventDefault();
      startThread();
    } else if (e.key === 'e' && canEdit) {
      e.preventDefault();
      void startEdit();
    } else if (e.key === 'r' && canAnswer) {
      e.preventDefault();
      reply();
    } else if ((e.key === '+' || e.key === '=') && canAnswer) {
      e.preventDefault();
      picking = true;
    } else if ((e.key === 'Delete' || e.key === 'Backspace') && canDelete) {
      e.preventDefault();
      askDelete();
    }
  }

  /** Again, or never mind: what waits in the outbox goes by its number, and
   * a private message that is on its way by itself. */
  function again(item: number | null) {
    if (item !== null) void app.retry(cid, item);
    else if (m.id) void app.privateDo(cid, { do: 'retry', channel: chid, message: m.id });
  }

  function never(item: number | null) {
    if (item !== null) void app.discard(cid, item);
    else if (m.id) void app.privateDo(cid, { do: 'drop_change', channel: chid, message: m.id });
  }

  /** The server has it for everybody. All there is to say when all is well. */
  const ticked = $derived(m.mine && m.mark?.state?.state === 'sent');

  const changeWords: Record<string, string> = {
    edit: 'Your edit',
    reaction: 'Your reaction',
    delete: 'Deleting this',
    task: 'Your task change',
    other: 'Your change',
    message: 'This',
  };

  const label = $derived(
    `${who.name}${who.tag ? `, ${who.tag}` : ''}${spoken(who)}${who.agent ? ', agent' : ''}, ${stamp(m.ts)}${m.edited ? ', edited' : ''}${m.unconfirmed ? ', pending' : ''}${m.files.length ? `, ${filesWords(m.files)}` : ''}${words ? `, ${words}` : ''}${ticked ? ', sent' : ''}`,
  );

  // Spike 8: why a message shows as pending, for its tooltip.
  const pendingWhy =
    "Its author was stopped or removed around when this came in. It stays if the community's server saw it before that, and disappears if not.";
</script>

{#snippet labels(list: AgentTrust[])}
  {#each list as t (t.agent.id)}
    <span class={['trust-chip', t.tag]} title={`How ${app.nameOf(cid, t.agent)} treats this: ${t.words}`}
      >{app.nameOf(cid, t.agent)}: {trustWords(t.tag)}</span
    >
  {/each}
{/snippet}

<!-- The list is a roving tab stop: one message takes Tab, arrow keys move
     between them (MessagePane), and a focused message has key shortcuts. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<li
  class={[
    'msg',
    {
      head,
      found,
      mention: m.mentionsYou,
      sending: m.delivery === 'sending',
      failed: m.delivery === 'not_sent',
      unconfirmed: m.unconfirmed,
      active: picking || !!menu || editing,
    },
  ]}
  tabindex={focusable ? 0 : -1}
  data-key={m.key}
  aria-label={label}
  bind:this={row}
  onfocus={onfocusrow}
  onkeydown={rowKeys}
  oncontextmenu={rightClick}
>
  {#if m.replyTo && !still}
    <div class="reply-preview">
      <span class="spine" aria-hidden="true"></span>
      {#if replied && whoReplied}
        <Avatar {cid} person={replied.author} size={16} />
        <span class="r-name">{whoReplied.name}</span>
        {#if whoReplied.tag}<span class="tag">{whoReplied.tag}</span>{/if}
        <span class="r-text">{replied.removedBy ? 'A moderator removed this message' : plainText(messageLine(replied)) || 'Original message was deleted'}</span>
      {:else}
        <span class="r-text muted">Replying to an earlier message</span>
      {/if}
    </div>
  {/if}

  <div class="line">
    {#if head}
      <div class="gutter">
        <Avatar {cid} person={m.author} />
      </div>
    {:else}
      <div class="gutter side-time" aria-hidden="true">
        <time datetime={new Date(m.ts).toISOString()} title={fullTime(m.ts)}>{timeOfDay(m.ts)}</time>
      </div>
    {/if}

    <div class="content">
      {#if head}
        <div class="meta">
          <span class="name" title={m.author.name === 'you' ? `Others see you as ${c?.me.handle}` : m.author.name}
            >{who.name}</span
          >
          <NameMarks w={who} />
          {#if who.tag}<span class="tag">{who.tag}</span>{/if}
          {#if who.agent}
            <span class="badge">Agent</span>
            {#if ownerName}<span class="owner">run by {ownerName}</span>{/if}
          {/if}
          <time datetime={new Date(m.ts).toISOString()} title={fullTime(m.ts)}>{stamp(m.ts)}</time>
        </div>
      {/if}
      {#if trust.length}
        <div role="group" aria-label="How your agents treat this">
          {#if addressed.length}<div class="trust">{@render labels(addressed)}</div>{/if}
          {#if others.length}<div class="trust quiet">{@render labels(others)}</div>{/if}
        </div>
      {/if}

      {#if m.flagged && !showFlagged}
        <p class="flagged">
          Written while its author was being removed from the community.
          <button type="button" class="btn link" onclick={() => (showFlagged = true)}>Show it</button>
        </p>
      {:else if editing}
        <div class="editor">
          <label class="sr-only" for={`edit-${m.key}`}>Edit message</label>
          <textarea
            id={`edit-${m.key}`}
            class="input"
            rows="2"
            bind:value={draft}
            bind:this={editor}
            onkeydown={editKeys}
          ></textarea>
          <p class="hint">
            Esc to <button type="button" class="btn link" onclick={stopEdit}>cancel</button> · Enter to
            <button type="button" class="btn link" onclick={() => void saveEdit()}>save</button>
          </p>
        </div>
      {:else if m.text || m.edited}
        <div class="text">
          {#snippet after()}{#if m.edited}<span class="edited" title="Edited"> (edited)</span>{/if}{#if ticked}<span class="tick" title="Sent"><Icon name="check" size={13} /></span>{/if}{/snippet}
          <Markdown text={m.text} {resolve} {onlink} after={m.edited || ticked ? after : undefined} />
        </div>
      {/if}
      {#if m.mark?.note}<p class="state note">{m.mark.note}</p>{/if}
      {#if m.mark?.warning}<p class="state warning"><Icon name="alert" size={14} /> {m.mark.warning}</p>{/if}
      {#if m.files.length && !(m.flagged && !showFlagged)}
        <MessageFiles {cid} {m} />
      {/if}
      {#if m.filesNote}<p class="state">{m.filesNote}</p>{/if}

      {#if m.unconfirmed}
        <p class="state unconfirmed-note" title={pendingWhy}>Pending</p>
      {/if}
      {#if m.delivery === 'sending'}
        <p class="state" role="status"><Icon name="retry" size={13} /> {words}</p>
      {:else if m.delivery === 'not_sent'}
        <div class="state failed-box" role="alert">
          <Icon name="alert" size={14} />
          <span>{words}</span>
          <button type="button" class="btn link" onclick={() => again(m.item)}>Retry</button>
          {#if m.item !== null}
            <button type="button" class="btn link" onclick={() => never(m.item)}>Discard</button>
          {:else}
            <button type="button" class="btn link" onclick={askDelete}>Delete</button>
          {/if}
        </div>
      {/if}
      {#each m.changes as ch (ch.item ?? 'own')}
        {#if ch.state === 'not_sent'}
          <div class="state failed-box" role="alert">
            <Icon name="alert" size={14} />
            <span>{changeWords[ch.kind] ?? 'Your change'} wasn't sent. {ch.reason ?? ''}</span>
            <button type="button" class="btn link" onclick={() => again(ch.item)}>Retry</button>
            {#if ch.item !== null || ch.kind !== 'delete'}
              <button type="button" class="btn link" onclick={() => never(ch.item)}>Discard</button>
            {/if}
          </div>
        {:else if ch.kind === 'edit'}
          <p class="state"><Icon name="retry" size={13} /> Saving your edit…</p>
        {/if}
      {/each}

      {#each threads as t (t.id)}
        {const unread = $derived(app.unreadThread(cid, t).count > 0)}
        <button type="button" class={['thread-chip', { unread }]} onclick={() => app.openThread(cid, t.id)}>
          <Icon name="thread" size={14} />
          <span class="t-title">{t.title}</span>
          {#if t.task}<span class="t-status">{statusName(t.task.status)}</span>{/if}
          <span class="t-about">{replyWords(t.replies)}{t.last_ts ? ` · ${shortWhen(t.last_ts)}` : ''}</span>
          {#if unread}<span class="sr-only">, unread</span>{/if}
        </button>
      {/each}

      {#if m.reactions.length}
        <div class="reactions" role="group" aria-label="Reactions">
          {#each m.reactions as r (r.emoji)}
            <button
              type="button"
              class={['reaction', { mine: r.mine, pending: r.pending }]}
              disabled={out || still}
              aria-pressed={r.mine ? 'true' : 'false'}
              aria-label={`${r.emoji} ${r.count}, ${r.mine ? 'press to take yours away' : 'press to add yours'}`}
              title={r.by.map((p) => app.nameOf(cid, p)).join(', ')}
              onclick={() => react(r.emoji)}
            >
              <span aria-hidden="true">{r.emoji}</span> <span class="count" aria-hidden="true">{r.count}</span>
            </button>
          {/each}
          {#if canAnswer && !still}
            <button type="button" class="reaction add" aria-label="Add a reaction" onclick={() => (picking = true)}>
              <Icon name="smile" size={16} />
            </button>
          {/if}
        </div>
      {/if}
    </div>
  </div>

  {#if !editing && !still && m.delivery !== 'not_sent'}
    <div class="actions" role="toolbar" aria-label="Message actions">
      {#if canAnswer}
        <button type="button" class="icon-btn" aria-label="Add a reaction" title="Add a reaction" onclick={() => (picking = !picking)}>
          <Icon name="smile" size={18} />
        </button>
        <button type="button" class="icon-btn" aria-label="Reply" title="Reply" onclick={reply}>
          <Icon name="reply" size={18} />
        </button>
      {/if}
      {#if canThread}
        <button type="button" class="icon-btn" aria-label="Start a thread" title="Start a thread (T)" onclick={startThread}>
          <Icon name="thread" size={18} />
        </button>
      {/if}
      {#if canEdit}
        <button type="button" class="icon-btn" aria-label="Edit" title="Edit" onclick={() => void startEdit()}>
          <Icon name="pencil" size={18} />
        </button>
      {/if}
      <button
        type="button"
        class="icon-btn"
        aria-label="More"
        title="More"
        aria-haspopup="menu"
        aria-expanded={menu ? 'true' : 'false'}
        onclick={toggleMenu}
      >
        <Icon name="more" size={18} />
      </button>
    </div>
  {/if}
  {#if menu}<ActionMenu {...menu} onclose={() => (menu = null)} />{/if}
  {#if picking}
    <EmojiPicker onpick={react} onclose={() => (picking = false)} />
  {/if}
</li>

<style>
  .msg {
    position: relative;
    list-style: none;
    padding: 2px var(--edge, 48px) 2px 0;
    margin: 0;
  }

  .msg.head {
    margin-top: 14px;
  }

  .msg:hover,
  .msg:focus-within,
  .msg.active {
    background: var(--bg-hover);
  }

  .msg:focus-visible {
    outline-offset: -2px;
  }

  .msg.mention {
    background: var(--mention-bg);
    box-shadow: inset 3px 0 0 var(--mention-bar);
  }

  .msg.found {
    background: var(--mention-bg);
    box-shadow: inset 3px 0 0 var(--mention-bar);
  }

  .msg.sending .text {
    opacity: 0.7;
  }

  .msg.failed .text {
    color: var(--danger);
  }

  .msg.unconfirmed .text {
    opacity: 0.7;
  }

  .unconfirmed-note {
    font-size: 11px;
    color: var(--text-faint);
  }

  .line {
    display: flex;
    align-items: flex-start;
  }

  .gutter {
    flex: none;
    width: var(--gutter, 72px);
    display: flex;
    justify-content: center;
    padding-top: 2px;
  }

  .side-time time {
    visibility: hidden;
    font-size: 11px;
    color: var(--text-faint);
    line-height: 22px;
  }

  .msg:hover .side-time time,
  .msg:focus-within .side-time time {
    visibility: visible;
  }

  .content {
    flex: 1;
    min-width: 0;
  }

  .meta {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 6px;
  }

  .name {
    font-weight: 600;
    color: var(--heading);
  }

  .tag,
  .owner {
    font-size: 12px;
    color: var(--text-muted);
    white-space: nowrap;
  }

  @media (max-width: 699px) {
    .tag,
    .owner {
      white-space: normal;
      overflow-wrap: anywhere;
    }
  }

  .trust {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin: 1px 0 2px;
  }

  /* Floats beside the action buttons, so showing it moves nothing. Hidden
     with opacity: screen readers still find it. */
  .trust.quiet {
    position: absolute;
    right: 156px;
    bottom: calc(100% - 6px);
    z-index: 4;
    max-width: calc(100% - 232px);
    justify-content: flex-end;
    margin: 0;
    padding: 2px;
    background: var(--bg-elev);
    border: 1px solid var(--border);
    border-radius: 6px;
    box-shadow: var(--shadow);
    opacity: 0;
    pointer-events: none;
    transition: opacity 0.12s;
  }

  .msg:hover .trust.quiet,
  .msg:focus-within .trust.quiet,
  .msg.active .trust.quiet {
    opacity: 1;
    pointer-events: auto;
  }

  .trust-chip {
    font-size: 11px;
    border-radius: 4px;
    padding: 0 5px;
    background: var(--bg-hover);
    color: var(--text-muted);
  }

  .trust-chip.owner_verified,
  .trust-chip.delegated_command {
    color: var(--ok);
  }

  .trust-chip.delegated_ask {
    color: var(--accent-text);
  }

  .badge {
    font-size: 10px;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    background: var(--accent);
    color: var(--on-accent);
    border-radius: 4px;
    padding: 1px 5px;
    align-self: center;
  }

  .meta time {
    font-size: 12px;
    color: var(--text-faint);
  }

  .text {
    color: var(--text);
  }

  .tick {
    margin-left: 5px;
    vertical-align: -1px;
    line-height: 0;
    color: var(--text-faint);
  }

  .state.note {
    font-style: italic;
  }

  .state.warning {
    color: var(--danger);
  }

  .edited {
    font-size: 11px;
    color: var(--text-faint);
    margin-left: 4px;
  }

  /* Already dimmed with its text: faint as well would be too weak. */
  .msg.sending .edited,
  .msg.unconfirmed .edited {
    color: inherit;
  }

  .flagged {
    color: var(--text-muted);
    font-style: italic;
    margin: 0;
  }

  .state {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 2px 0 0;
    font-size: 12px;
    color: var(--text-muted);
  }

  .failed-box {
    color: var(--danger);
    flex-wrap: wrap;
  }

  .failed-box .btn.link {
    font-size: 12px;
  }

  .editor {
    margin: 4px 0;
  }

  .editor textarea {
    resize: vertical;
    min-height: 44px;
  }

  .editor .hint {
    font-size: 12px;
    margin-top: 4px;
  }

  .reply-preview {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-left: var(--gutter, 72px);
    font-size: 13px;
    color: var(--text-muted);
    position: relative;
    min-width: 0;
  }

  .spine {
    position: absolute;
    left: -38px;
    top: 9px;
    width: 32px;
    height: 10px;
    border-left: 2px solid var(--quote-bar);
    border-top: 2px solid var(--quote-bar);
    border-top-left-radius: 6px;
  }

  .r-name {
    font-weight: 600;
    color: var(--text);
  }

  .r-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .muted {
    font-style: italic;
  }

  .thread-chip {
    display: flex;
    align-items: center;
    gap: 6px;
    width: fit-content;
    max-width: 100%;
    margin-top: 4px;
    border: 1px solid var(--border);
    background: var(--bg-elev);
    color: var(--text);
    border-radius: 6px;
    padding: 4px 10px;
    font-size: 13px;
  }

  .thread-chip:hover {
    border-color: var(--text-faint);
  }

  .thread-chip :global(svg) {
    flex: none;
  }

  .thread-chip.unread .t-title {
    font-weight: 700;
    color: var(--heading);
  }

  .t-title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .t-status {
    flex: none;
    padding: 0 5px;
    border-radius: 4px;
    background: var(--bg-active);
    font-size: 12px;
  }

  .t-about {
    flex: none;
    font-size: 12px;
    color: var(--text-muted);
  }

  .reactions {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 4px;
  }

  .reaction {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 1px solid transparent;
    background: var(--bg-elev);
    border-radius: 8px;
    padding: 2px 8px;
    min-height: 26px;
    font-size: 14px;
  }

  .reaction.mine {
    border-color: var(--accent-text);
    background: var(--mention-bg);
  }

  .reaction.pending {
    opacity: 0.6;
  }

  .reaction .count {
    font-size: 13px;
    font-weight: 600;
    color: var(--text-muted);
  }

  .reaction.add {
    color: var(--text-muted);
    visibility: hidden;
  }

  .msg:hover .reaction.add,
  .msg:focus-within .reaction.add {
    visibility: visible;
  }

  .actions {
    position: absolute;
    right: 16px;
    top: -14px;
    display: none;
    background: var(--bg-elev);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: var(--shadow);
    padding: 2px;
    z-index: 5;
  }

  .msg:hover .actions,
  .msg:focus-within .actions,
  .msg.active .actions {
    display: flex;
  }
</style>
