// Files on messages, as plain functions (spike 9): sizes and progress in
// words, how big to draw a picture, what a message with only files is
// called, and which pasted or dropped things are files to attach.

import type { AgentFiles, FileInfo, FileProgress } from './types';

/** The most files on one message (pooch-wire MAX_FILES). */
export const MAX_FILES = 10;

const UNITS = ['KB', 'MB', 'GB', 'TB'];

/** "1.4 MB", as the Rust side writes it (pooch-files size_words). */
export function sizeWords(bytes: number): string {
  if (bytes < 1024) return `${bytes} byte${bytes === 1 ? '' : 's'}`;
  let unit = 0;
  let div = 1024;
  while (unit + 1 < UNITS.length && bytes / div >= 1024) {
    div *= 1024;
    unit += 1;
  }
  // Rounded down, so a file just over a limit never reads as the limit.
  const tenths = Math.floor((bytes * 10) / div);
  const whole = Math.floor(tenths / 10);
  const tenth = tenths % 10;
  return whole >= 100 || tenth === 0 ? `${whole} ${UNITS[unit]}` : `${whole}.${tenth} ${UNITS[unit]}`;
}

/** Whole percent done; never 100 before it's complete. */
export function percent(p: Pick<FileProgress, 'done' | 'total' | 'complete'>): number {
  if (p.complete) return 100;
  if (!(p.total > 0)) return 0;
  return Math.max(0, Math.min(99, Math.floor((p.done / p.total) * 100)));
}

/** The size to draw a picture at: inside max width × height, its own shape,
 * never enlarged. The numbers come from the sender, so silly ones get a
 * plain box. */
export function fit(size: [number, number] | null, maxW: number, maxH: number): [number, number] {
  const [w, h] = size ?? [0, 0];
  if (!(w >= 1 && h >= 1 && w <= 65535 && h <= 65535)) return [Math.min(maxW, 240), Math.min(maxH, 180)];
  const k = Math.min(1, maxW / w, maxH / h);
  return [Math.max(1, Math.round(w * k)), Math.max(1, Math.round(h * k))];
}

/** What a picture shows, for people who can't see it: the sender's words,
 * or its name. */
export function altOf(f: Pick<FileInfo, 'alt' | 'name'>): string {
  return f.alt?.trim() || f.name;
}

/** "a picture", "3 pictures", "plan.pdf", "4 files". */
export function filesWords(files: Pick<FileInfo, 'picture' | 'name'>[]): string {
  const n = files.length;
  if (!n) return '';
  if (files.every((f) => f.picture)) return n === 1 ? 'a picture' : `${n} pictures`;
  return n === 1 ? files[0].name : `${n} files`;
}

/** Stands in for what someone wrote around their removal, wherever it isn't
 * unfolded on purpose. */
const FOLDED = 'Written while its author was being removed from the community.';

/** A message in a line: its text, or what files it has. */
export function messageLine(m: { text: string; files?: Pick<FileInfo, 'picture' | 'name'>[]; flagged?: boolean }): string {
  if (m.flagged) return FOLDED;
  if (m.text.trim()) return m.text;
  const words = filesWords(m.files ?? []);
  return words ? `Sent ${words}` : '';
}

/** The files to attach from a paste. Office programs put a picture of the
 * copied text next to the text itself: then it's the text you want. */
export function pastedFiles(d: Pick<DataTransfer, 'files' | 'types'> | null): File[] {
  if (!d || !d.files.length) return [];
  const types = [...d.types];
  if (types.includes('text/plain') && types.includes('text/html')) return [];
  return [...d.files];
}

/** Is someone dragging files (not text or a link)? */
export function hasFiles(d: Pick<DataTransfer, 'types'> | null): boolean {
  return !!d && [...d.types].includes('Files');
}

/** The files in a drop, and how many folders came with them (those can't
 * be sent). */
export function droppedFiles(d: Pick<DataTransfer, 'files' | 'items'> | null): { files: File[]; folders: number } {
  if (!d) return { files: [], folders: 0 };
  const files: File[] = [];
  let folders = 0;
  const items = [...(d.items ?? [])].filter((i) => i.kind === 'file');
  if (!items.length) return { files: [...d.files], folders: 0 };
  for (const i of items) {
    if (i.webkitGetAsEntry?.()?.isDirectory) {
      folders += 1;
      continue;
    }
    const f = i.getAsFile();
    if (f) files.push(f);
  }
  return { files, folders };
}

/** What an agent may do with files, in plain words. */
export function agentFilesWords(f: AgentFiles): string {
  if (f.owner && f.admins) return 'It can open files people send where it can read.';
  const sees = 'For now it only sees "has attachments you can\'t read".';
  if (f.owner) return `Its owner lets it open files, but an admin has to allow it too. ${sees}`;
  if (f.admins) return `The admins let it open files, but its owner has to allow it too. ${sees}`;
  return `It can't open files people send. It only sees "has attachments you can't read".`;
}
