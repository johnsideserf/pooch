// The keyboard shortcuts, as the "Keyboard shortcuts" window lists them.
// They are handled in App, Composer, MessagePane, MessageRow and Sidebar.

export interface Shortcut {
  what: string;
  /** Each way to do it, as the keys to press together. For a pair of arrows
   * the second is only the arrow: "Alt + ↑ or ↓". */
  keys: string[][];
}

export interface ShortcutGroup {
  title: string;
  rows: Shortcut[];
}

/** On a Mac, ⌘ does what Ctrl does elsewhere. */
export function isMac(platform: string = navigator.platform): boolean {
  return /^Mac/i.test(platform);
}

export function SHORTCUTS(mac: boolean): ShortcutGroup[] {
  const ctrl = mac ? '⌘' : 'Ctrl';
  const alt = mac ? '⌥' : 'Alt';
  const shift = mac ? '⇧' : 'Shift';
  return [
    {
      title: 'Getting around',
      rows: [
        { what: 'Jump to a channel, person or community', keys: [[ctrl, 'K']] },
        { what: 'Search messages', keys: [[ctrl, 'F']] },
        { what: 'Previous or next channel', keys: [[alt, '↑'], ['↓']] },
        { what: 'Previous or next unread channel', keys: [[alt, shift, '↑'], ['↓']] },
        { what: 'Previous or next community', keys: [[ctrl, alt, '↑'], ['↓']] },
        { what: 'Close or cancel', keys: [['Esc']] },
        { what: 'Show these shortcuts', keys: [[ctrl, '/']] },
      ],
    },
    {
      title: 'Writing a message',
      rows: [
        { what: 'Send', keys: [['Enter']] },
        { what: 'New line', keys: [[shift, 'Enter']] },
        { what: 'Edit your last message (box empty)', keys: [['↑']] },
      ],
    },
    {
      title: 'On a selected message',
      rows: [
        { what: 'Move to another message', keys: [['↑'], ['↓']] },
        { what: 'Reply', keys: [['R']] },
        { what: 'React', keys: [['+']] },
        { what: 'Start a thread', keys: [['T']] },
        { what: 'Edit (your own)', keys: [['E']] },
        { what: 'Delete', keys: [['Delete']] },
      ],
    },
    {
      title: 'On a channel, thread or community',
      rows: [{ what: 'Notification settings', keys: mac ? [[shift, 'F10']] : [[shift, 'F10'], ['Menu']] }],
    },
  ];
}
