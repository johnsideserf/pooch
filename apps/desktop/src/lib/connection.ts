// What the connection is called: the same words in the bar above the
// messages (short), under the box you type in, and in the Connection panel.
//
// Only what this computer can know by itself goes in here. It knows whether
// it has a network at all, and whether the community answers. When there is
// a network and no answer, it can't know whose fault that is: a router
// whose internet is down looks the same as a host that is switched off. So
// the likelier one comes first, and checking your own internet second.

import { dayLabel, sameDay, timeOfDay } from './format';
import type { ConnectionStatus, Hosting } from './types';

export type Tone = 'ok' | 'wait' | 'bad' | 'ended';

export interface Facts {
  status: ConnectionStatus;
  /** The community's name. */
  name: string;
  /** Hosted on this computer: then its server's state is what counts. */
  hostedHere?: boolean;
  /** Null until it is known. */
  hosting?: Hosting | null;
  /** Another community, hosted on another computer, that is connected right
   * now. (One on this computer would prove nothing.) */
  other?: string | null;
  /** When it was last connected, if that is known. */
  last?: number | null;
}

export interface Words {
  tone: Tone;
  /** For the bar above the messages. */
  short: string;
  /** For that bar in a small window (screen readers get `short`). */
  tiny: string;
  /** The sentence. */
  text: string;
  /** What to do, or what else it may be. */
  more: string;
}

const words = (tone: Tone, short: string, text: string, more = '', tiny = short): Words => ({ tone, short, tiny, text, more });

/** The host is there, and still doesn't answer. */
const HOST_MOVED =
  'If it is on, a firewall there may keep you out, or it has a new address: ask the host for a new invite link, and paste it under + and "Join with a link". You stay who you are.';

/** Your own community: this computer's server, not "the host". */
function own(hosting: Hosting | null | undefined, waiting: boolean): Words {
  if (hosting?.starting) {
    return words('wait', 'Starting…', 'Your community is starting on this computer.', 'This can take a few seconds.');
  }
  if (hosting?.problem) return words('bad', 'Not hosting', "Hosting couldn't start on this computer.", hosting.problem.action);
  if (hosting && !hosting.running) {
    return words('bad', 'Not hosting', 'Hosting is off on this computer.', 'Nobody can connect until you start it again.');
  }
  if (waiting || !hosting) return words('wait', 'Connecting…', 'Connecting to your community on this computer…');
  return words(
    'bad',
    'Not connected',
    "Hosting is on, but this window can't connect to it yet.",
    'Pooch keeps trying. If it stays like this, stop hosting and start it again.',
  );
}

export function connectionWords(f: Facts): Words {
  const s = f.status;
  switch (s.state) {
    case 'online':
      return words('ok', 'Connected', 'Connected');
    case 'working_offline':
      return words('wait', 'Working offline', "You're working offline.", 'Pooch connects again when you turn this off.');
    case 'refused':
      return words('bad', 'Not connected', `The community turned this device away: ${s.message}`);
    case 'ended':
      return words('ended', '', s.message);
    case 'connecting':
      return f.hostedHere ? own(f.hosting, true) : words('wait', 'Connecting…', `Connecting to ${f.name}…`);
    case 'offline':
      if (f.hostedHere) return own(f.hosting, false);
      if (s.no_network) {
        return words('bad', 'This computer is offline', 'This computer is offline.', 'Check your Wi-Fi or network cable.', 'Offline');
      }
      return words(
        'bad',
        `Can't reach ${f.name}`,
        `Can't reach ${f.name}. The host's computer may be off.`,
        `${HOST_MOVED} ${
          f.other
            ? `Pooch is connected to ${f.other}, so your own connection seems to work.`
            : 'If nobody else has trouble, check your own internet connection.'
        }`,
        'No answer',
      );
  }
}

/** Under the box you type in, while messages have to wait; null when they
 * don't, or only for a moment. */
export function waitingWords(f: Facts): string | null {
  const w = connectionWords(f);
  const passing = f.status.state === 'connecting' && w.tone === 'wait';
  if (w.tone === 'ok' || w.tone === 'ended' || passing) return null;
  return `${w.text} Messages are saved here and sent later.`;
}

/** "Last connected at 14:32", with the day unless that was today. */
export function lastConnected(last: number | null | undefined, now: number = Date.now()): string | null {
  if (!last) return null;
  return sameDay(last, now)
    ? `Last connected at ${timeOfDay(last)}`
    : `Last connected: ${dayLabel(last, now)} at ${timeOfDay(last)}`;
}
