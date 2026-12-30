// Getting a picked, pasted or dropped file to the Rust side (spike 9).
//
// The window has no access to the disk, so it reads the file it was given
// in slices and hands them over one at a time: a big file is never whole
// in memory. Rust then says what it is, what to warn about, and (for a
// picture) makes the preview.

import { api, toUiError } from './api';
import type { FileCheck, UiError } from './types';

/** Bytes per slice (Rust takes at most 4 MB). */
export const SLICE = 1024 * 1024;

/** A file in the composer. */
export interface Attached {
  /** Tells it apart in the list. */
  key: number;
  file: File;
  name: string;
  size: number;
  state: 'reading' | 'ready' | 'failed';
  /** Bytes read so far. */
  done: number;
  /** Rust's handle, once it's ready. */
  handle: string | null;
  check: FileCheck | null;
  /** The preview's bytes, for a picture. */
  preview: Uint8Array<ArrayBuffer> | null;
  error: UiError | null;
  /** Send the exact file, hidden details and all. Off every time. */
  keepOriginal: boolean;
  /** A description, for pictures. */
  alt: string;
}

export function newAttached(key: number, file: File): Attached {
  return {
    key,
    file,
    name: file.name,
    size: file.size,
    state: 'reading',
    done: 0,
    handle: null,
    check: null,
    preview: null,
    error: null,
    keepOriginal: false,
    alt: '',
  };
}

const UNREADABLE: UiError = {
  code: 'app.unreadable',
  message: "Pooch couldn't read that file.",
  action: "Check that it's still there, then try again.",
};

export interface Read {
  handle: string;
  check: FileCheck;
  preview: Uint8Array<ArrayBuffer> | null;
}

/**
 * Hands a file over. `on` hears how far it is and answers whether it's
 * still wanted; if not, this lets go of it and returns null. Throws a
 * UiError.
 */
export async function readIn(community: string, file: File, on: (done: number) => boolean): Promise<Read | null> {
  const handle = await api.attachStart(community, file.name, file.size);
  let kept = false;
  try {
    let done = 0;
    while (done < file.size) {
      if (!on(done)) return null;
      let bytes: Uint8Array<ArrayBuffer>;
      try {
        bytes = new Uint8Array(await file.slice(done, done + SLICE).arrayBuffer());
      } catch {
        throw UNREADABLE;
      }
      if (!bytes.length) throw UNREADABLE;
      await api.attachData(handle, done, bytes);
      done += bytes.length;
    }
    if (!on(done)) return null;
    const check = await api.attachCheck(community, handle);
    // Without a preview (a damaged picture, say) it shows as an icon.
    const preview = check.picture ? await api.attachPreview(handle).then((b) => new Uint8Array(b), () => null) : null;
    kept = on(done);
    return kept ? { handle, check, preview } : null;
  } catch (e) {
    throw toUiError(e);
  } finally {
    if (!kept) void api.attachRemove(handle).catch(() => undefined);
  }
}
