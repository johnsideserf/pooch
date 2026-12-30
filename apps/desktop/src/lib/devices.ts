// Devices added to your account or removed from it (spike 16), in words:
// the notice in the window, the desktop notification, the advice when it
// wasn't you, and the list in the settings.
//
// None of this promises more than docs/poc/spike-15.md does: removing a
// device stops what is new, not what it already read, and whoever holds
// one of your devices can remove the others.

import { plural } from './format';
import type { DeviceInfo, DeviceNews, DeviceNewsItem, DeviceRef, ShowInNotices } from './types';

export const NO_NEWS: DeviceNews = { items: [], added: 0, removed: 0, added_and_removed: 0, until: 0 };

export function newsTotal(n: DeviceNews): number {
  return n.added + n.removed + n.added_and_removed;
}

/** "27 December" (or the locale's form), with the year if it's another. */
export function dayWords(ts: number, now: number = Date.now()): string {
  const d = new Date(ts);
  const year = d.getFullYear() === new Date(now).getFullYear() ? undefined : 'numeric';
  return d.toLocaleDateString(undefined, { day: 'numeric', month: 'long', year });
}

/** "device-3fa2c1", with its name if this device knows one. */
export function deviceWords(d: DeviceRef | DeviceInfo): string {
  return d.name ? `${d.id} (“${d.name}”)` : d.id;
}

function doer(d: DeviceRef): string {
  return d.this_one ? 'this device' : deviceWords(d);
}

/** The other device's clock, when it is too far off to go by. */
function clockWords(n: DeviceNewsItem, now: number): string {
  return n.claimed_ts === null ? '' : ` The clock of the device that did it said ${dayWords(n.claimed_ts, now)}.`;
}

function when(n: DeviceNewsItem, now: number): string {
  return n.claimed_ts === null ? `on ${dayWords(n.ts, now)}` : `noticed here on ${dayWords(n.ts, now)}`;
}

/** What happened to one device, in a sentence or two. */
export function newsWords(n: DeviceNewsItem, community: string, now: number = Date.now()): string {
  const device = deviceWords(n.device);
  const itself = n.removed_by?.id === n.device.id;
  const added = n.added_by ? `, by ${doer(n.added_by)}` : '';
  const clock = clockWords(n, now);
  if (n.by_code) {
    const start = n.what === 'added' ? 'Your recovery code was used to get back into' : 'Your recovery code was used, which signed out a device in';
    return `${start} ${community}: ${device}, ${when(n, now)}.${clock}`;
  }
  switch (n.what) {
    case 'added':
      return `A new device was added to your account in ${community}: ${device}${added}, ${when(n, now)}.${clock}`;
    case 'removed':
      if (!n.removed_by) {
        return `A device is no longer part of your account in ${community}: ${device}, ${when(n, now)}. The device that added it was removed.${clock}`;
      }
      return `A device was removed from your account in ${community}: ${device}, by ${itself ? 'itself' : doer(n.removed_by)}, ${when(n, now)}.${clock}`;
    case 'added_and_removed': {
      const start = `A device was added to your account in ${community} and is gone again: ${device}${added && `, added${added.slice(1)}`}`;
      if (!n.removed_by) return `${start}, ${when(n, now)}. The device that added it was removed.${clock}`;
      return `${start}, removed by ${itself ? 'itself' : doer(n.removed_by)}, ${when(n, now)}.${clock}`;
    }
  }
}

/** The same in a line of a list. */
export function newsLine(n: DeviceNewsItem, now: number = Date.now()): string {
  const by = (d: DeviceRef | null) => (d ? ` by ${d.id === n.device.id ? 'itself' : doer(d)}` : '');
  const device = deviceWords(n.device);
  if (n.by_code) return `${device}: ${n.what === 'added' ? 'added' : 'signed out'} with your recovery code, ${when(n, now)}`;
  switch (n.what) {
    case 'added':
      return `${device}: added${by(n.added_by)}, ${when(n, now)}`;
    case 'removed':
      return `${device}: removed${by(n.removed_by)}, ${when(n, now)}`;
    case 'added_and_removed':
      return `${device}: added${by(n.added_by)} and gone again, ${when(n, now)}`;
  }
}

/** "3 added, 1 removed". */
function counts(n: Pick<DeviceNews, 'added' | 'removed' | 'added_and_removed'>): string {
  return [
    n.added && `${n.added} added`,
    n.removed && `${n.removed} removed`,
    n.added_and_removed && `${n.added_and_removed} added and gone again`,
  ]
    .filter(Boolean)
    .join(', ');
}

/** One notice for however many there are. */
export function noticeWords(n: DeviceNews, community: string, now: number = Date.now()): string {
  if (newsTotal(n) === 1 && n.items[0]) return newsWords(n.items[0], community, now);
  return `Your devices in ${community} changed: ${counts(n)}.`;
}

/** Which devices to look at when it wasn't you: those that are new, and
 * those that did it. Never the one this is running on, and only those that
 * are still yours, since the others are out already. */
export function suspects(n: DeviceNews): { added: DeviceRef[]; did: DeviceRef[] } {
  const seen = new Set<string>();
  const take = (all: (DeviceRef | null)[]) =>
    all.filter((d): d is DeviceRef => {
      if (!d?.yours || d.this_one || seen.has(d.id)) return false;
      seen.add(d.id);
      return true;
    });
  const added = take(n.items.filter((x) => x.what === 'added').map((x) => x.device));
  return { added, did: take(n.items.map((x) => (x.what === 'removed' ? x.removed_by : x.added_by))) };
}

/** What to type. The community goes by the start of its ID: its name is
 * whatever its owner chose, and this is made to be pasted into a shell. */
export function command(what: 'list' | { remove: DeviceRef }, cid: string, several: boolean): string {
  const at = several ? ` --community ${cid.slice(0, 12)}` : '';
  return what === 'list' ? `pooch device list${at}` : `pooch device remove ${what.remove.id}${at}`;
}

/** Where a device in the list came from. */
export function originWords(d: DeviceInfo, now: number = Date.now()): string {
  if (d.recovered_ts) return `got back in with your recovery code on ${dayWords(d.recovered_ts, now)}`;
  if (d.added_ts === null) return 'your first device';
  const by = d.added_by ? `by ${d.added_by}` : 'by a device you no longer have';
  if (d.learned_ts === null) return `added on ${dayWords(d.added_ts, now)} ${by}`;
  return `added ${by}, noticed here on ${dayWords(d.learned_ts, now)}; that device's clock said ${dayWords(d.added_ts, now)}`;
}

/** The desktop notification. The system may keep it and show it to anyone
 * near the screen, so it never names a device. */
export function deviceNotice(list: { community: string; news: DeviceNews }[], show: ShowInNotices): { title: string; body: string } {
  if (show === 'little') return { title: 'New message in Pooch', body: '' };
  if (list.length !== 1) return { title: 'Your account', body: `Your devices changed in ${plural(list.length, 'community', 'communities')}` };
  const [{ community, news }] = list;
  const only = newsTotal(news);
  const some = (n: number, what: string) => `${n === 1 ? 'A device was' : `${n} devices were`} ${what} your account`;
  if (news.added === only) return { title: community, body: some(only, 'added to') };
  if (news.removed === only) return { title: community, body: some(only, 'removed from') };
  return { title: community, body: `Your devices changed: ${counts(news)}` };
}
