// The Connection panel's words: each finding from the doctor (or the
// host's reach) with the one thing to do, in app terms. The core writes
// its actions for the command line ("run `pooch doctor --fix`"); spike 7
// adds a structured `action_kind`, which the app phrases here as a button
// or a plain sentence. Codes from before it (or unknown kinds) fall back
// to the code table, then to the core's words without command syntax.

import type { ActionKind, DoctorFinding, HostReach } from './types';

export interface AppAction {
  /** What to do, in words (may be empty). */
  text: string;
  /** Show a "Fix it" button that runs the doctor's safe repair. */
  fix: boolean;
}

const BY_KIND: Partial<Record<ActionKind, AppAction>> = {
  run_fix: { text: 'Pooch can fix this for you.', fix: true },
  start_or_join: { text: 'Start a community or join one with the + on the left.', fix: false },
  check_data_folder: {
    text: "Make sure your user owns Pooch's folder and the disk isn't full.",
    fix: false,
  },
  restore_or_rejoin: {
    text: 'Restore your Pooch folder from a backup, or join the community again with a new invite link.',
    fix: false,
  },
  relink_device: {
    text: 'Link this computer again from another device of yours, or restore a backup of your Pooch folder.',
    fix: false,
  },
  set_clock: { text: "Turn on automatic date and time in your computer's settings.", fix: false },
  check_host_online: {
    text: 'Ask the host whether their computer is on and running Pooch, and whether a firewall on it lets Pooch through. If all is well there, check your own internet connection.',
    fix: false,
  },
  leave_test_mode: {
    text: 'This community was started in test mode. To invite people, start a new community without test mode.',
    fix: false,
  },
  ask_joiner_to_check: { text: "If someone can't join, ask them to open Pooch's Connection panel.", fix: false },
  use_backup_server: { text: 'A member with a server can only stand in for a new community, started with the command line.', fix: false },
  open_ports: { text: "Open Pooch's two ports by hand, in your router or in this computer's firewall.", fix: false },
  ask_provider: { text: 'Ask your internet provider for a public IPv4 address of your own.', fix: false },
  enable_router_mapping: {
    text: "Turn on UPnP in your router's settings, then switch hosting off and on again.",
    fix: false,
  },
  self_repairs: { text: 'Nothing to do: Pooch repairs this by itself.', fix: false },
  ask_owner: { text: "Ask the community's owner to let this device back in.", fix: false },
  make_room_for_files: {
    text: 'Delete messages with large files, or allow more storage under "Files" above.',
    fix: false,
  },
  close_other_app: { text: 'Close the other Pooch window or program using this community, then try again.', fix: false },
};

const BY_CODE: Record<string, AppAction> = {
  'keys.exposed': { text: 'Pooch can make them private for you.', fix: true },
  'keys.missing': {
    text: 'Join the community again with a new invite link, or restore a backup of your Pooch folder.',
    fix: false,
  },
  'data.missing': { text: 'Start a community or join one with the + on the left.', fix: false },
  'community.none': { text: 'Start a community or join one with the + on the left.', fix: false },
  'reach.local_test': {
    text: 'This community was started in test mode. To invite people, start a new community without test mode.',
    fix: false,
  },
  'reach.lan_only': {
    text: "Turn on UPnP in your router's settings, then switch hosting off and on again.",
    fix: false,
  },
  'reach.mapped_partly': {
    text: "If someone can't join, open Pooch's TCP port in your router by hand.",
    fix: false,
  },
  'reach.double_nat': {
    text: 'Ask your internet provider for a public IPv4 address of your own.',
    fix: false,
  },
  'connection.refused': { text: "Ask the community's owner to let this device back in.", fix: false },
  'server.unreachable': {
    text: 'Ask the host whether their computer is on and running Pooch. If it is, check your own internet connection.',
    fix: false,
  },
  'network.offline': { text: 'Check your Wi-Fi or network cable.', fix: false },
  'profile.in_use': { text: '', fix: false },
};

/** The one thing to do about a finding, in app terms. */
export function appAction(f: DoctorFinding): AppAction {
  const kind = f.action_kind && f.action_kind !== 'none' ? BY_KIND[f.action_kind] : undefined;
  if (kind) return kind;
  const known = BY_CODE[f.code];
  if (known) return known;
  if (!f.action) return { text: '', fix: false };
  // Anything else: the core's words, without command-line syntax.
  return { text: f.action.replace(/`[^`]*`/g, (m) => m.slice(1, -1)), fix: false };
}

/** Hosting's reach, plus the one thing to do, in app terms. */
export function reachAction(r: HostReach): string {
  switch (r.case) {
    case 'this_computer':
      return 'Test mode: only this computer can join.';
    case 'internet':
    case 'router_opened':
      return 'People can join from anywhere with an invite link.';
    case 'address_entered':
      return "If people outside can't connect, look in your router's settings: its internet address must be this one, and both ports must lead to this computer.";
    case 'router_partly':
      return "Most people can join. If someone can't, open the TCP port below in your router by hand, and enter your public address.";
    case 'double_nat':
      return 'Ask your internet provider for a public IPv4 address of your own. Until then, only people on your network can join.';
    case 'backup_server':
      return 'People join through your backup server.';
    case 'same_network_only':
      return r.router_silent
        ? "Your router gave no answer. UPnP may be off in its settings, or a firewall on this computer kept the answer out. Look at both, then switch hosting off and on again. Or open the ports by hand."
        : "Turn on UPnP in your router's settings, then switch hosting off and on again. Or open the ports by hand.";
  }
}
