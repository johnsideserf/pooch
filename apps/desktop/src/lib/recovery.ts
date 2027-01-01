// Recovery codes (spike 17), in words: reading what somebody typed, what
// went wrong, and what can't be undone.
//
// The real check of a code is Rust's (`check_code`): the sum that finds
// typing mistakes needs a hash that isn't here. What can be seen without it
// (too short, a letter no code has) is said while you're still typing.
//
// Nothing in here keeps a code, and no words in here ever have one in them.

import type { CodeInfo, CodeSheet, Outlook, UiError, Undo } from './types';

/** Letters and digits in a code, and its parts of four. */
export const CODE_CHARS = 32;
export const CODE_PARTS = 8;

/** Not in any code: I, L and O are read as 1 and 0, and U isn't used. */
const ALPHABET = /^[0-9A-HJKMNP-TV-Z]*$/;

/** How long to wait before asking a community again that didn't answer. */
export const ASK_AGAIN = 5000;

/** After "Later", the reminder stays away for this long. */
export const REMIND_AFTER = 3 * 86_400_000;

/** What was typed, as the Rust side reads it: capitals, spaces and dashes
 * don't matter, O is 0, and I and L are 1. */
export function cleanCode(typed: string): string {
  return typed.replace(/[\s-]/g, '').toUpperCase().replace(/O/g, '0').replace(/[IL]/g, '1');
}

/** What can be seen to be wrong with a code before Rust looks at it. */
export function codeProblem(typed: string): string | null {
  const c = cleanCode(typed);
  if (!c) return 'Type your recovery code.';
  if (!ALPHABET.test(c)) {
    const odd = [...c].find((x) => !ALPHABET.test(x));
    return `“${odd}” isn't in any recovery code. Look at that letter again.`;
  }
  const n = c.length;
  if (n === CODE_CHARS) return null;
  const off = Math.abs(CODE_CHARS - n);
  return `A recovery code has ${CODE_CHARS} letters and digits. This has ${n}, so ${off} ${off === 1 ? 'is' : 'are'} ${n < CODE_CHARS ? 'missing' : 'too many'}.`;
}

/** Whether `typed` is part `n` (from 0) of `code`. */
export function partIs(code: string, n: number, typed: string): boolean {
  const want = code.split('-')[n];
  return !!want && cleanCode(typed) === want;
}

/** What can be seen to be wrong with an address. */
export function addressProblem(typed: string): string | null {
  const t = typed.trim();
  if (!t) return "Paste the community's address, or any invite link to it.";
  if (/^pooch-at:\s*[0-9a-f]{64}(\s*,|$)/i.test(t)) return null;
  if (/^(https?:\/\/)?pooch\.chat\/\S+#\S+$/.test(t)) return null;
  return "That isn't a whole community address or invite link. Copy all of it and paste it again.";
}

/** What Copy puts on the clipboard. The file has the same (Rust writes it). */
export function sheetText(s: CodeSheet, community: string): string {
  return [
    `Pooch recovery code for ${community}`,
    s.code,
    '',
    'Community address (not secret)',
    s.address,
    '',
    'Whoever has the code can take over your account. Keep it like a house key.',
    '',
  ].join('\n');
}

/** Finds the code and the address in a sheet that was pasted whole. */
export function readSheet(text: string): { code: string; address: string } | null {
  const code = /(?:^|\s)([0-9A-Z]{4}(?:-[0-9A-Z]{4}){7})(?=\s|$)/i.exec(text)?.[1];
  const address = /pooch-at:\S+/i.exec(text)?.[0];
  return code && address ? { code, address } : null;
}

/** What went wrong while getting back in, and where to fix it. */
export interface Trouble {
  text: string;
  next: string;
  /** The field to look at. */
  at: 'code' | 'address' | null;
}

/** The community didn't answer: Pooch asks again by itself. */
export function unreachable(e: UiError): boolean {
  return e.code === 'net.unreachable' || e.code === 'net.timeout' || e.code === 'net.setup';
}

/** Advice for the command line is no help in the app. */
function noCommands(text: string): string {
  const t = text.replace(/\s*\([^()]*`[^()]*\)/g, '');
  return /`|--data-dir/.test(t) ? '' : t.trim();
}

const TOO_OLD: Trouble = {
  text: 'This Pooch is too old for that community.',
  next: 'Update Pooch, then try again. Your code still works.',
  at: null,
};

export function troubleWords(e: UiError): Trouble {
  switch (e.code) {
    case 'recovery.typo':
      return {
        text: "There's a typing mistake somewhere in the code.",
        next: 'Compare it with what you saved, part by part. Nothing was sent.',
        at: 'code',
      };
    case 'recovery.not_current':
      return {
        text: "That isn't your current code for this community.",
        next: 'Every community has its own code. Use the newest one you saved for this one.',
        at: 'code',
      };
    case 'recovery.offline':
      return { text: "You aren't connected to this community right now.", next: 'Try again when you are. Your code stays as it is.', at: null };
    case 'recovery.wrong_parts':
      return { text: "That isn't what the code says.", next: 'Look at what you saved and type the two parts again.', at: 'code' };
    case 'recovery.waiting':
      return { text: 'You asked for a new code already.', next: 'Keep the old one until the community has taken the new one.', at: null };
    case 'recovery.done_here':
      return { text: 'This code was used on this computer already.', next: 'Close this and look at the community in the list.', at: null };
    case 'recovery.unsettled':
      return {
        text: 'Another code was used on this computer before, and Pooch never heard whether it worked.',
        next: 'Use that one again first. Nothing was changed.',
        at: 'code',
      };
    case 'recovery.unknown':
      return {
        text: "This code isn't for this community.",
        next: 'Every community has its own code. Check that the code and the address belong together.',
        at: 'code',
      };
    case 'recovery.used':
      return {
        text: 'This code was already used or replaced.',
        next: "Each code works once, so use the newest one you saved. If you never used it, somebody else may have: ask the community's owner or an admin.",
        at: 'code',
      };
    case 'recovery.bad_address':
    case 'invite.not_an_invite':
    case 'invite.damaged':
    case 'invite.no_transport':
      return { text: addressProblem('x') ?? '', next: '', at: 'address' };
    case 'recovery.someone_else':
      return {
        text: "You're already in this community on this computer, as somebody new.",
        next: 'Use your code on another computer.',
        at: null,
      };
    case 'recovery.not_accepted':
    case 'recovery.garbled':
      return { text: "That didn't work, and nothing was changed.", next: 'Try again with the same code.', at: null };
    case 'member.banned':
      return {
        text: "You're banned from this community, and the code can't change that.",
        next: 'Somebody there has to lift the ban first. Then ask for a new invite link and use it here with your code, which still works.',
        at: null,
      };
    case 'member.removed':
      return {
        text: 'You were removed from this community, so you need a new invite as well.',
        next: 'Ask somebody there for a new invite link. Put it in the first field and use the same code.',
        at: 'address',
      };
    case 'app.too_old':
    case 'recovery.bad_signature':
    case 'invite.newer_version':
      return TOO_OLD;
    case 'host.wrong_community':
      return {
        text: 'That address leads to a different community.',
        next: 'Check that the code and the address belong together. Nothing was changed.',
        at: 'address',
      };
    case 'host.too_old':
      return {
        text: 'The computer this community runs on has an older Pooch.',
        next: 'Ask whoever runs it to update Pooch there. Nothing was changed, and your code still works.',
        at: null,
      };
  }
  // The other refusals of a link only matter to somebody who was removed.
  if (e.code.startsWith('invite.')) {
    return {
      text: "You were removed from this community, and this invite link doesn't let you back in.",
      next: 'Ask somebody there for a new one. Your code still works.',
      at: 'address',
    };
  }
  return { text: noCommands(e.message) || "That didn't work.", next: noCommands(e.action), at: null };
}

/** "You're the owner, and you stay the owner." */
export function roleWords(o: Pick<Outlook, 'role' | 'community'>): string {
  const role = { owner: 'the owner', admin: 'an admin', mod: 'a moderator', member: 'a member', removed: null }[o.role ?? 'removed'];
  if (role) return `You're ${role} of ${o.community}, and that stays as it is.`;
  return `You were removed from ${o.community}. With this invite link you come back as an ordinary member.`;
}

/** The title over each step of getting back in. */
export function recoverTitle(step: 'enter' | 'asking' | 'look' | 'going', community: string): string {
  if (step === 'enter') return 'Get back in with your code';
  return step === 'asking' ? 'Looking for your account' : `Get back into ${community}`;
}

/** Where you stand with a code, for the settings: a word or two, a
 * sentence, and what can be done about it. */
export function codeState(
  code: CodeInfo,
  community: string,
): { title: string; text: string; tone: 'ok' | 'warn' | 'plain'; act: 'save' | 'replace' | 'look' | 'again' | null } | null {
  if (code.replacing?.state === 'waiting') {
    return { title: 'Being replaced', text: `Keep your old code: it works until ${community} has taken the new one.`, tone: 'plain', act: 'look' };
  }
  if (code.replacing) {
    return {
      title: 'Not replaced',
      text: `${community} didn't take the new code. The old one may have been used or replaced on another of your devices.`,
      tone: 'warn',
      act: 'again',
    };
  }
  switch (code.status) {
    case 'none':
      return null;
    case 'waiting':
      return {
        title: 'Not saved yet',
        text: `It is only on this device, and whoever takes the device has it too.${code.must ? " You can't invite anybody until you've saved it." : ''}`,
        tone: 'warn',
        act: 'save',
      };
    case 'on_its_way':
      return { title: 'New code on its way', text: `You can save it once this device has caught up with ${community}.`, tone: 'plain', act: null };
    case 'saved':
      return { title: 'Saved', text: "It isn't on this device any more. Replace it if somebody may have seen it.", tone: 'ok', act: 'replace' };
    case 'skipped':
      return {
        title: 'You chose to go without one',
        text: `There can't be another for ${community}. Keep more than one device there, so that losing one doesn't lock you out.`,
        tone: 'plain',
        act: null,
      };
    case 'elsewhere':
      return {
        title: 'Made on another device',
        text: 'Open Settings there to see whether you saved it.',
        tone: 'plain',
        act: 'replace',
      };
  }
}

/** Why something can't be undone. The Rust side's own words (NO_… in
 * pooch-core's recovery.rs) name commands, so the app has its own. */
export const NEVER: [start: string, words: string][] = [
  ["A channel can't be deleted.", "A channel can't be deleted. You can rename it or choose who is in it."],
  ['They come back with a new invite link', 'They need a new invite link to come back.'],
  ['Remove the agent from the community', 'Remove the agent instead.'],
  ['Which devices are yours', 'Your devices are listed in Settings.'],
  ['Set what the agent may do anew', 'Set what the agent may do again.'],
  ['Ban them again, or give them another role', "You can ban them again or change their role. That doesn't undo what they did before."],
];

/** Why there is no Undo beside a change; null if there is. */
export function whyNot(u: Undo): string | null {
  switch (u.state) {
    case 'can':
      return null;
    case 'changed':
      return "It isn't like that any more.";
    case 'not_you':
      return noCommands(u.why) || "Your role doesn't let you undo this.";
    case 'never':
      return NEVER.find(([start]) => u.instead.startsWith(start))?.[1] ?? (noCommands(u.instead) || "This can't be undone.");
  }
}
