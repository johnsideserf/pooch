<script lang="ts">
  // The window: the welcome screen on first run, otherwise the rail, the
  // sidebar, the messages and the member list; plus the global keyboard
  // shortcuts, the theme, the window title and the live region.
  import { onMount } from 'svelte';
  import AddCommunity from './components/AddCommunity.svelte';
  import AssignDialog from './components/AssignDialog.svelte';
  import Board from './components/Board.svelte';
  import ChannelDialog from './components/ChannelDialog.svelte';
  import CleanUpBar from './components/CleanUpBar.svelte';
  import ClosingDialog from './components/ClosingDialog.svelte';
  import CodeUsedDialog from './components/CodeUsedDialog.svelte';
  import MyChangesDialog from './components/MyChangesDialog.svelte';
  import RecoverDialog from './components/RecoverDialog.svelte';
  import ReplaceCodeDialog from './components/ReplaceCodeDialog.svelte';
  import SaveCodeDialog from './components/SaveCodeDialog.svelte';
  import Composer from './components/Composer.svelte';
  import ConfirmDelete from './components/ConfirmDelete.svelte';
  import DeletePrivate from './components/DeletePrivate.svelte';
  import MessageDetails from './components/MessageDetails.svelte';
  import PrivateNotes from './components/PrivateNotes.svelte';
  import ConnectionPanel from './components/ConnectionPanel.svelte';
  import DeviceNotice from './components/DeviceNotice.svelte';
  import EndedNotice from './components/EndedNotice.svelte';
  import ForYouPanel from './components/ForYouPanel.svelte';
  import InviteDialog from './components/InviteDialog.svelte';
  import LicencesDialog from './components/LicencesDialog.svelte';
  import LinksOffDialog from './components/LinksOffDialog.svelte';
  import MemberList from './components/MemberList.svelte';
  import MessagePane from './components/MessagePane.svelte';
  import ModerationLog from './components/ModerationLog.svelte';
  import NewDmDialog from './components/NewDmDialog.svelte';
  import NoticeMenu from './components/NoticeMenu.svelte';
  import NotMeDialog from './components/NotMeDialog.svelte';
  import OnCloseDialog from './components/OnCloseDialog.svelte';
  import PersonDialog from './components/PersonDialog.svelte';
  import PictureViewer from './components/PictureViewer.svelte';
  import QuickSwitcher from './components/QuickSwitcher.svelte';
  import Rail from './components/Rail.svelte';
  import ReviewCard from './components/ReviewCard.svelte';
  import CompareDialog from './components/CompareDialog.svelte';
  import RoleDialog from './components/RoleDialog.svelte';
  import SearchPanel from './components/SearchPanel.svelte';
  import SettingsDialog from './components/SettingsDialog.svelte';
  import ShortcutsDialog from './components/ShortcutsDialog.svelte';
  import Sidebar from './components/Sidebar.svelte';
  import StartThreadDialog from './components/StartThreadDialog.svelte';
  import ThreadList from './components/ThreadList.svelte';
  import ThreadPanel from './components/ThreadPanel.svelte';
  import Toasts from './components/Toasts.svelte';
  import TopBar from './components/TopBar.svelte';
  import Welcome from './components/Welcome.svelte';
  import { api } from './lib/api';
  import { droppedFiles, hasFiles } from './lib/files';
  import { app } from './lib/state.svelte';
  import { windowTitle } from './lib/unread';

  onMount(() => {
    void app.init();
    return () => app.dispose();
  });

  // Presence (spike 7): idle after 10 minutes without keyboard or mouse,
  // back on the next one. The window only says "idle" or "back"; the
  // Rust side tells each community's server, which tells its members.
  onMount(() => {
    const IDLE_MS = 10 * 60 * 1000;
    let idle = false;
    let last = Date.now();
    const active = () => {
      last = Date.now();
      if (idle) {
        idle = false;
        void app.setIdle(false);
      }
    };
    const check = setInterval(() => {
      if (!idle && Date.now() - last >= IDLE_MS) {
        idle = true;
        void app.setIdle(true);
      }
    }, 30_000);
    const events = ['keydown', 'pointerdown', 'pointermove', 'wheel', 'focus'] as const;
    for (const e of events) window.addEventListener(e, active, { passive: true });
    return () => {
      clearInterval(check);
      for (const e of events) window.removeEventListener(e, active);
    };
  });

  // The theme: dark unless you chose otherwise.
  let systemDark = $state(true);
  onMount(() => {
    const q = window.matchMedia?.('(prefers-color-scheme: dark)');
    if (!q) return;
    systemDark = q.matches;
    const on = (e: MediaQueryListEvent) => (systemDark = e.matches);
    q.addEventListener('change', on);
    return () => q.removeEventListener('change', on);
  });
  $effect(() => {
    const t = app.prefs.theme ?? 'dark';
    document.documentElement.dataset.theme = t === 'system' ? (systemDark ? 'dark' : 'light') : t;
  });

  // Closing the window asks first while files wait to be sent (spike 11):
  // Rust is told when that starts and ends.
  let toldUnsent = false;
  $effect(() => {
    const unsent = app.unsent.length > 0;
    if (unsent === toldUnsent) return;
    toldUnsent = unsent;
    void api.setUnsent(unsent).catch(() => undefined);
  });

  // The window title shows unread messages: "(3) Pooch" for mentions.
  $effect(() => {
    const place = app.channel ? `${app.channel.kind === 'dm' ? '@' : ''}${app.channel.label}` : undefined;
    const title = windowTitle(app.allUnread(), place);
    if (document.title !== title) {
      document.title = title;
      void api.setTitle(title).catch(() => undefined);
    }
  });

  function onkeydown(e: KeyboardEvent) {
    if (app.screen !== 'main') return;
    const ctrl = e.ctrlKey || e.metaKey;
    if (ctrl && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      app.modal = app.modal?.kind === 'switcher' ? null : { kind: 'switcher' };
      return;
    }
    if (ctrl && e.key === '/') {
      e.preventDefault();
      app.modal = { kind: 'shortcuts' };
      return;
    }
    if (ctrl && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'f') {
      // Also with a dialog open: the webview has a search of its own.
      e.preventDefault();
      if (!app.modal) app.openSearch();
      return;
    }
    if (app.modal) return;
    if (e.key === 'Escape' && app.panel && !e.defaultPrevented) {
      e.preventDefault();
      if (app.thread) app.closeThread();
      else if (app.listing) app.closeList();
      else if (app.forYouOpen) app.closeForYou();
      else app.closeSearch();
      return;
    }
    if (e.altKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
      e.preventDefault();
      const d = e.key === 'ArrowUp' ? -1 : 1;
      if (ctrl) app.moveCommunity(d);
      else if (e.shiftKey) app.moveUnread(d);
      else app.moveChannel(d);
    }
  }

  const cid = $derived(app.current);
  const chid = $derived(app.channelId);
  /** Removed or banned here (spike 10): there's only reading. */
  const out = $derived(!!cid && app.out(cid));
  /** What waits for the owner: shown to them, to whoever it's about, and to
   * moderators. */
  const reviews = $derived.by(() => {
    const c = cid ? app.communities[cid] : null;
    if (!c || c.ended) return [];
    return c.reviews.filter(
      (r) => r.you_decide || app.moderates(c.info.id) || r.people.some((p) => p.person.id === c.me.person.id),
    );
  });

  // Dropping files anywhere in the window adds them to the message being
  // written. (Unhandled, a drop would try to open the file instead.)
  // Dragging over a child fires "leave" on its parent, so count.
  let dragDepth = $state(0);
  /** Over the open thread: they go into the reply being written there. */
  let overThread = $state(false);
  const thread = $derived(app.thread);
  /** A thread sent meanwhile has another ID, and is still the same one. */
  const threadKey = $derived(thread ? (app.renamed.get(thread.id) ?? thread.id) : '');
  const canDrop = $derived(
    app.screen === 'main' && !!cid && !!chid && !out && !app.modal && (overThread ? !!thread : !app.board),
  );

  function ondragenter(e: DragEvent) {
    if (!hasFiles(e.dataTransfer)) return;
    e.preventDefault();
    dragDepth += 1;
  }

  function ondragover(e: DragEvent) {
    if (!hasFiles(e.dataTransfer)) return;
    e.preventDefault();
    overThread = !!(e.target as Element | null)?.closest?.('.thread-panel');
    if (e.dataTransfer) e.dataTransfer.dropEffect = canDrop ? 'copy' : 'none';
  }

  function ondragleave(e: DragEvent) {
    if (hasFiles(e.dataTransfer)) dragDepth = Math.max(0, dragDepth - 1);
  }

  function ondrop(e: DragEvent) {
    dragDepth = 0;
    if (!hasFiles(e.dataTransfer)) return;
    e.preventDefault();
    overThread = !!(e.target as Element | null)?.closest?.('.thread-panel');
    if (!canDrop || !cid || !chid) return;
    const to = (overThread && thread?.id) || chid;
    const { files, folders } = droppedFiles(e.dataTransfer);
    if (folders) app.toast("Folders can't be sent. Drop the files in it instead.", 'error');
    if (files.length) app.attach(cid, to, files);
    document.getElementById(app.boxId(cid, to))?.focus();
  }
</script>

<svelte:window onfocus={() => app.notices.looking()} {onkeydown} {ondragenter} {ondragover} {ondragleave} {ondrop} />

{#if !out && (!app.board || thread)}<a class="skip-link" href={thread ? '#thread-input' : '#composer-input'}>Skip to the message box</a>{/if}

{#if app.screen === 'loading'}
  <div class="loading" role="status" aria-live="polite">Opening Pooch…</div>
{:else if app.screen === 'welcome'}
  <Welcome />
{:else if cid}
  <div class="layout">
    <Rail />
    <Sidebar {cid} />
    <main class="main" aria-label="Messages">
      <TopBar {cid} />
      {#if app.deviceNotice}{#key app.deviceNotice}<DeviceNotice cid={app.deviceNotice} />{/key}{/if}
      <div class={['body', { 'has-thread': !!thread }]}>
        <div class="chat">
          {#if cid && !out}
            {#each reviews as r (r.people.map((p) => p.person.id).join())}<ReviewCard {cid} {r} />{/each}
            {#each app.communities[cid]?.cleanUps ?? [] as u (u.who.id)}<CleanUpBar {cid} {u} />{/each}
          {/if}
          {#if chid && app.board}
            {#key `${cid}/${chid}`}<Board {cid} {chid} />{/key}
          {:else if chid}
            {#key `${cid}/${chid}`}
              <MessagePane {cid} {chid} />
              {#if !out}<Composer {cid} {chid} />{/if}
            {/key}
            {#if dragDepth > 0 && canDrop && !overThread}
              <div class="drop"><p>Drop files to add them to your message in {app.channel?.label}</p></div>
            {/if}
          {:else}
            <p class="empty">No channels you can read yet.</p>
          {/if}
          {#if out}{#key cid}<EndedNotice {cid} />{/key}{/if}
        </div>
        {#if thread}
          {#key `${cid}/${threadKey}`}<ThreadPanel {cid} t={thread} dropping={dragDepth > 0 && canDrop && overThread} />{/key}
        {:else if app.listing && chid}
          {#key `${cid}/${chid}`}<ThreadList {cid} {chid} />{/key}
        {:else if app.forYouOpen}
          {#key cid}<ForYouPanel {cid} />{/key}
        {:else if app.searching}
          {#key cid}<SearchPanel {cid} />{/key}
        {:else if !app.prefs.hideMembers && !app.board}
          <MemberList {cid} />
        {/if}
      </div>
    </main>
  </div>
{/if}

{#if app.modal && cid}
  {#if app.modal.kind === 'switcher'}
    <QuickSwitcher />
  {:else if app.modal.kind === 'invite'}
    <InviteDialog {cid} />
  {:else if app.modal.kind === 'connection'}
    <ConnectionPanel {cid} />
  {:else if app.modal.kind === 'create-channel'}
    <ChannelDialog {cid} />
  {:else if app.modal.kind === 'channel-settings'}
    <ChannelDialog {cid} channel={app.modal.channel} />
  {:else if app.modal.kind === 'new-dm'}
    <NewDmDialog {cid} />
  {:else if app.modal.kind === 'settings'}
    <SettingsDialog {cid} at={app.modal.at} />
  {:else if app.modal.kind === 'community-settings'}
    <SettingsDialog {cid} title="Your profile here" />
  {:else if app.modal.kind === 'licences'}
    <LicencesDialog />
  {:else if app.modal.kind === 'shortcuts'}
    <ShortcutsDialog />
  {:else if app.modal.kind === 'add-community'}
    <AddCommunity />
  {:else if app.modal.kind === 'confirm-delete'}
    <ConfirmDelete
      {cid}
      channel={app.modal.channel}
      target={app.modal.target}
      text={app.modal.text}
      files={app.modal.files}
      author={app.modal.author}
    />
  {:else if app.modal.kind === 'delete-private'}
    <DeletePrivate {cid} channel={app.modal.channel} m={app.modal.m} />
  {:else if app.modal.kind === 'message-details'}
    <MessageDetails {cid} m={app.modal.m} />
  {:else if app.modal.kind === 'private-notes'}
    <PrivateNotes {cid} />
  {:else if app.modal.kind === 'person'}
    <PersonDialog {cid} act={app.modal.act} member={app.modal.member} />
  {:else if app.modal.kind === 'role'}
    <RoleDialog {cid} member={app.modal.member} />
  {:else if app.modal.kind === 'compare'}
    <CompareDialog {cid} member={app.modal.member} />
  {:else if app.modal.kind === 'links-off'}
    <LinksOffDialog {cid} />
  {:else if app.modal.kind === 'moderation-log'}
    <ModerationLog {cid} />
  {:else if app.modal.kind === 'picture'}
    <PictureViewer {cid} message={app.modal.message} file={app.modal.file} />
  {:else if app.modal.kind === 'closing'}
    <ClosingDialog />
  {:else if app.modal.kind === 'on-close'}
    <OnCloseDialog />
  {:else if app.modal.kind === 'start-thread'}
    <StartThreadDialog {cid} channel={app.modal.channel} root={app.modal.root} text={app.modal.text} />
  {:else if app.modal.kind === 'assign'}
    <AssignDialog {cid} thread={app.modal.thread} />
  {:else if app.modal.kind === 'not-me'}
    <NotMeDialog cid={app.modal.community} />
  {:else if app.modal.kind === 'save-code'}
    <SaveCodeDialog cid={app.modal.community} why={app.modal.why} then={app.modal.then} />
  {:else if app.modal.kind === 'replace-code'}
    <ReplaceCodeDialog cid={app.modal.community} />
  {:else if app.modal.kind === 'recover'}
    <RecoverDialog cid={app.modal.community} />
  {:else if app.modal.kind === 'my-changes'}
    <MyChangesDialog cid={app.modal.community} />
  {:else if app.modal.kind === 'code-used'}
    <CodeUsedDialog cid={app.modal.community} />
  {/if}
{/if}

<Toasts />
<NoticeMenu />
<div class="sr-only" role="status" aria-live="polite" aria-atomic="true">{app.announcement}</div>

<style>
  .layout {
    display: flex;
    height: 100%;
  }

  .main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg-main);
  }

  .body {
    flex: 1;
    min-height: 0;
    display: flex;
  }

  /* Never in the way of the drop itself. */
  .drop {
    position: absolute;
    inset: 8px;
    z-index: 20;
    display: flex;
    align-items: center;
    justify-content: center;
    pointer-events: none;
    border: 2px dashed var(--accent-text);
    border-radius: 10px;
    background: var(--bg-overlay);
  }

  .drop p {
    margin: 0;
    padding: 12px 20px;
    border-radius: 8px;
    background: var(--bg-popover);
    color: var(--heading);
    font-weight: 600;
  }

  .chat {
    position: relative;
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .empty,
  .loading {
    margin: auto;
    color: var(--text-muted);
  }

  .loading {
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  @media (max-width: 999px) {
    .body :global(.members) {
      display: none;
    }
  }

  /* No room for both: the thread lies over the messages, which keep their
     size and place behind it, out of sight and out of reach. */
  @media (max-width: 1099px) {
    .has-thread {
      overflow: hidden;
    }

    .has-thread .chat {
      flex: 0 0 100%;
      margin-right: -100%;
      visibility: hidden;
    }
  }
</style>
