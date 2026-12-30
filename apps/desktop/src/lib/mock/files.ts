// What the pretend backend knows about files (spike 9): the kinds it can
// tell from the first bytes, and the shapes of files on messages. The
// real rules are in Rust (crates/pooch-files); these are simplified.

import { sizeWords } from '../files';
import type { FileCheck, FileInfo } from '../types';

export const HIDDEN_DETAILS = 'This file may include details such as where it was taken.';

/** A file handed over by the window, slice by slice. */
export interface Handed {
  community: string;
  name: string;
  size: number;
  parts: Uint8Array[];
  got: number;
}

/** From the content only, never the name. */
export function kindOf(b: Uint8Array): { kind: string; picture: boolean } {
  const s = String.fromCharCode(...b.slice(0, 256));
  const pic = (kind: string) => ({ kind, picture: true });
  const other = (kind: string) => ({ kind, picture: false });
  if (s.startsWith('\u0089PNG')) return pic('Picture');
  if (s.startsWith('\u00ff\u00d8\u00ff')) return pic('Picture');
  if (s.startsWith('GIF8')) return pic('Picture');
  if (s.startsWith('RIFF') && s.slice(8, 12) === 'WEBP') return pic('Picture');
  if (s.startsWith('%PDF-')) return other('PDF');
  if (s.startsWith('PK\u0003\u0004')) return other('Archive');
  if (s.slice(4, 8) === 'ftyp') return other(s.slice(8, 12) === 'heic' ? 'HEIC picture' : 'Video');
  if (/^\s*(<\?xml[^>]*>\s*)?<svg/i.test(s)) return other('SVG drawing');
  if (/^\s*(<!doctype html|<html)/i.test(s)) return other('Web page');
  // eslint-disable-next-line no-control-regex
  if (!/[\u0000-\u0008\u000e-\u001f]/.test(s)) return other('Text');
  return other('File');
}

/** Without path parts or characters that hide or turn text around. */
export function safeName(name: string): string {
  const last = name.split(/[\\/]/).pop() ?? '';
  // eslint-disable-next-line no-control-regex
  return last.replace(/[\u0000-\u001f\u007f\u200b-\u200f\u202a-\u202e\u2066-\u2069]/g, '').trim() || 'file';
}

export function extensionOf(name: string): string | null {
  return /[^.]\.([A-Za-z0-9]{1,10})$/.exec(name)?.[1].toLowerCase() ?? null;
}

export function bytesOf(f: Handed): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(f.got);
  let at = 0;
  for (const p of f.parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export function checkOf(f: Handed): FileCheck {
  const { kind, picture } = kindOf(f.parts[0] ?? new Uint8Array());
  return {
    name: safeName(f.name),
    kind,
    size: f.size,
    size_words: sizeWords(f.size),
    picture,
    cleanable: picture,
    warning: picture || kind === 'Text' ? null : HIDDEN_DETAILS,
  };
}

/** A file on a message. Pictures are all 1200 by 800, like the art. */
export function fileInfo(over: Partial<FileInfo> & Pick<FileInfo, 'index' | 'id' | 'name'>): FileInfo {
  const picture = over.picture ?? /\.(png|jpe?g|gif|webp)$/i.test(over.name);
  const size = over.size ?? 1_258_291;
  return {
    extension: extensionOf(over.name),
    kind: picture ? 'Picture' : 'File',
    size,
    size_words: sizeWords(size),
    picture,
    dims: picture ? [1200, 800] : null,
    alt: null,
    preview: picture ? [480, 320] : null,
    here: false,
    ...over,
  };
}

/** `photo (1).jpg`, as saving numbers a name that's taken. */
export function numbered(name: string, n: number): string {
  if (!n) return name;
  const ext = extensionOf(name);
  return ext ? `${name.slice(0, -ext.length - 1)} (${n})${name.slice(-ext.length - 1)}` : `${name} (${n})`;
}
