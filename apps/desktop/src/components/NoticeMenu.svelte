<script lang="ts">
  // The menu for what notifies you (spike 13): how much of a channel, DM,
  // thread or community, muting it for a while, or do not disturb for all
  // of Pooch. Opened by a bell, a right-click or the menu key.
  import { DURATIONS, LEVELS, untilWords } from '../lib/notify';
  import { app } from '../lib/state.svelte';
  import ActionMenu, { type MenuItem } from './ActionMenu.svelte';

  const m = $derived(app.notices.menu);

  function nameOf(cid: string, id: string): string {
    const c = app.communities[cid];
    return id === cid ? (c?.info.name ?? '') : (app.place(cid, id)?.label ?? '');
  }

  const LONG = { 1: 'for 1 hour', 8: 'for 8 hours', 0: 'until I turn it back on' };

  const items = $derived.by((): MenuItem[] => {
    const n = app.notices;
    if (!m) return [];
    const { cid, id } = m;
    if (id === null) {
      if (n.dnd !== null) return [{ label: 'Turn off do not disturb', run: () => n.setDnd(null) }];
      return DURATIONS.map((h) => ({ label: h ? `For ${h} ${h === 1 ? 'hour' : 'hours'}` : 'Until I turn it off', run: () => n.setDnd(h) }));
    }
    const level = n.level(cid, id);
    const muted = n.muted(cid, id);
    return [
      ...LEVELS.map((l) => ({ label: l.name, checked: l.level === level, run: () => n.setLevel(cid, id, l.level) })),
      ...(muted
        ? [{ label: muted.by === id ? 'Unmute' : `Unmute ${nameOf(cid, muted.by)}`, apart: true, run: () => n.unmute(cid, muted.by) }]
        : DURATIONS.map((h, i) => ({ label: `Mute ${LONG[h]}`, apart: i === 0, run: () => n.mute(cid, id, h) }))),
    ];
  });

  const note = $derived.by(() => {
    const n = app.notices;
    if (!m) return '';
    if (m.id === null) {
      return n.dnd === null
        ? 'No notifications from Pooch on this computer. Nobody else is told.'
        : `Do not disturb is on${n.dnd ? ` ${untilWords(n.dnd)}` : ''}.`;
    }
    const muted = n.muted(m.cid, m.id);
    if (muted) return `${nameOf(m.cid, muted.by)} is muted${muted.until ? ` ${untilWords(muted.until)}` : ''}.`;
    if (n.level(m.cid, m.id) !== 'mentions') return '';
    // In a DM or a thread of its own, replies are what it leaves out.
    const kind = app.place(m.cid, m.id)?.kind;
    return kind === 'thread' || kind === 'dm' ? 'Mentions only: also tasks for you.' : 'Mentions only: also tasks for you, and replies in your threads.';
  });

  const label = $derived(!m ? '' : m.id === null ? 'Do not disturb' : `Notifications for ${nameOf(m.cid, m.id)}`);
</script>

{#if m}
  {#key m}<ActionMenu {label} heading={label} {note} {items} at={m.at} onclose={() => app.notices.close()} />{/key}
{/if}
