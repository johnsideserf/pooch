// What a menu about a person offers (spike 10): only what the Rust side
// says you may do (`MemberInfo.can`). Each opens a dialog that asks first.

import type { MenuItem } from '../components/ActionMenu.svelte';
import { offers } from './moderation';
import type { AppState } from './state.svelte';
import type { MemberInfo } from './types';

/** Role, remove, ban or lift the ban, for `m`; empty if you may do nothing. */
export function moderationItems(app: AppState, cid: string, m: MemberInfo | null): MenuItem[] {
  if (!m || app.out(cid)) return [];
  const can = offers(m);
  const name = app.nameOf(cid, m.person);
  const id = m.person.id;
  const items: MenuItem[] = [];
  if (can.roles.length) items.push({ label: `Change role of ${name}`, short: 'Change role', run: () => app.show({ kind: 'role', member: id }) });
  if (can.remove) items.push({ label: `Remove ${name}`, short: 'Remove', danger: true, run: () => app.show({ kind: 'person', act: 'remove', member: id }) });
  if (can.ban) items.push({ label: `Ban ${name}`, short: 'Ban', danger: true, run: () => app.show({ kind: 'person', act: 'ban', member: id }) });
  if (can.unban) items.push({ label: `Lift the ban on ${name}`, short: 'Lift the ban', run: () => app.show({ kind: 'person', act: 'unban', member: id }) });
  return items;
}

/** Comparing numbers with `m` (spike 14); empty for you, agents and people
 * who aren't here. */
export function compareItems(app: AppState, cid: string, m: MemberInfo | null): MenuItem[] {
  if (!m || m.is_you || m.is_agent || m.role === 'removed' || app.out(cid)) return [];
  return [{ label: `Compare numbers with ${app.nameOf(cid, m.person)}`, run: () => app.show({ kind: 'compare', member: m.person.id }) }];
}

/** The menu on someone's name. */
export function personItems(app: AppState, cid: string, m: MemberInfo | null): MenuItem[] {
  if (!m || m.is_you || app.out(cid)) return [];
  const items: MenuItem[] = [];
  if (m.role !== 'removed' && !app.stopped(cid, m)) {
    items.push({ label: 'Send a message', run: () => void app.openDm(cid, [m.person.id]) });
  }
  items.push(...compareItems(app, cid, m));
  const more = moderationItems(app, cid, m);
  if (items.length && more.length) more[0].apart = true;
  return [...items, ...more];
}
