// Keeping a community in order (spike 10), in words: what each role may
// do, what a removal or ban means, and how the invite links and a clean-up
// stand. Who may do what is decided by the Rust side (`MemberInfo.can`,
// `ChannelInfo.can_moderate`); nothing here works that out.

import { plural } from './format';
import type { CleanUp, DeleteWindow, EndedHow, GivenRole, LinksOff, MemberInfo, ModOffers, Role } from './types';

const NOTHING: ModOffers = { remove: false, ban: false, unban: false, roles: [] };

/** What you may do about someone. */
export function offers(m: Pick<MemberInfo, 'can'> | null | undefined): ModOffers {
  return m?.can ?? NOTHING;
}

/** Can this member see the banned list and the moderation log? */
export function canModerate(m: Pick<MemberInfo, 'role'> | null | undefined): boolean {
  return !!m && (m.role === 'owner' || m.role === 'admin' || m.role === 'mod');
}

/** "Ana is now …" */
export function aRole(role: Role): string {
  switch (role) {
    case 'owner':
      return 'the owner';
    case 'admin':
      return 'an admin';
    case 'mod':
      return 'a moderator';
    case 'member':
      return 'an ordinary member';
    case 'removed':
      return 'not a member';
  }
}

export const ROLES: { role: GivenRole; name: string; may: string }[] = [
  { role: 'member', name: 'Member', may: 'Can chat, send files and message people.' },
  {
    role: 'mod',
    name: 'Moderator',
    may: "Can also delete anyone's messages in channels, make invite links, and remove or ban members and other moderators.",
  },
  { role: 'admin', name: 'Admin', may: 'Can also manage channels and roles, and remove or ban anyone but the owner.' },
];

/** The ban dialog's choices, the first one chosen. */
export const DELETE_CHOICES: { value: DeleteWindow | null; label: string }[] = [
  { value: null, label: "Don't delete any" },
  { value: 'hour', label: 'From the last hour' },
  { value: 'day', label: 'From the last 24 hours' },
  { value: 'week', label: 'From the last 7 days' },
  { value: 'all', label: 'Everything they wrote' },
];

/** What a choice does, once it is chosen. */
export function deleteWords(w: DeleteWindow | null): string {
  if (!w) return 'What they wrote stays here.';
  const which = {
    hour: 'Their messages from the last hour',
    day: 'Their messages from the last 24 hours',
    week: 'Their messages from the last 7 days',
    all: 'All their messages',
  }[w];
  return `${which} in channels are deleted for everyone, files too. This can't be undone. Direct messages stay.`;
}

/** The server's answer about the open invite links. */
export function linksWords(l: LinksOff): string | null {
  switch (l.state) {
    case 'none':
      return null;
    case 'waiting':
      return "The open invite links are still on. Pooch turns them off when you're connected.";
    case 'done':
      return l.count === 0 ? 'There were no open invite links.' : `Turned off ${plural(l.count, 'open invite link', 'open invite links')}.`;
    case 'refused':
      return `The open invite links are still on: ${l.reason}`;
  }
}

/** How a clean-up ended, or null while it goes on. */
export function cleanUpWords(c: Pick<CleanUp, 'done' | 'state'>, name: string): string | null {
  const n = plural(c.done, 'message', 'messages');
  switch (c.state) {
    case 'working':
      return null;
    case 'finished':
      return c.done === 0 ? `There were no messages by ${name} to delete.` : `Deleted ${n} by ${name}.`;
    case 'stopped':
      return `Stopped after deleting ${n} by ${name}.`;
  }
}

/** What someone who is out reads: what happened, and what now. */
export function endedWords(how: EndedHow, community: string): { title: string; now: string } {
  switch (how) {
    case 'removed':
      return {
        title: `You've been removed from ${community}`,
        now: "You can still read what's on this device, but nothing new arrives and you can't post. You can come back if someone there sends you a new invite link.",
      };
    case 'banned':
      return {
        title: `You've been banned from ${community}`,
        now: "You can still read what's on this device, but nothing new arrives and you can't post. An invite link won't let you back in unless someone there lifts the ban first.",
      };
    case 'agent_stopped':
      return {
        title: `This agent has stopped in ${community}`,
        now: "The person who runs it isn't in the community any more. What's on this device can still be read.",
      };
    case 'device_removed':
      return {
        title: `This device was removed from your account in ${community}`,
        now: "You can still read what's on it, but nothing new arrives and you can't post from here. If it wasn't you, run `pooch device list` on another of your devices.",
      };
    case 'recovered':
      return {
        title: `This device was signed out of ${community}`,
        now: "Your recovery code was used on another device, and that one has your account now. You can still read what's here, but nothing new arrives and you can't post from here.",
      };
  }
}
