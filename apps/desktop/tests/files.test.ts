// Files on messages (spike 9): the plain functions.

import { describe, expect, it } from 'vitest';
import {
  agentFilesWords,
  altOf,
  droppedFiles,
  filesWords,
  fit,
  hasFiles,
  messageLine,
  pastedFiles,
  percent,
  sizeWords,
} from '../src/lib/files';
import { art } from '../src/lib/mock/art';
import { kindOf, numbered, safeName } from '../src/lib/mock/files';
import { deliveryWords } from '../src/lib/outbox';

const bytes = (s: string) => Uint8Array.from(s, (c) => c.charCodeAt(0));
const progress = (done: number, total: number, complete = false) => ({ done, total, complete, failed: null });

describe('sizes and progress in words', () => {
  it('says sizes as the Rust side does, rounded down', () => {
    // The same cases as crates/pooch-files' size_words.
    expect(sizeWords(0)).toBe('0 bytes');
    expect(sizeWords(1)).toBe('1 byte');
    expect(sizeWords(1023)).toBe('1023 bytes');
    expect(sizeWords(1024)).toBe('1 KB');
    expect(sizeWords(1536)).toBe('1.5 KB');
    expect(sizeWords(100 * 1024 * 1024)).toBe('100 MB');
    expect(sizeWords(100 * 1024 * 1024 - 1)).toBe('99.9 MB');
    expect(sizeWords(10 * 1024 ** 3)).toBe('10 GB');
    expect(sizeWords(3 * 1024 ** 4)).toBe('3 TB');
  });

  it('only says 100% when it is done', () => {
    expect(percent(progress(0, 0))).toBe(0);
    expect(percent(progress(999, 1000))).toBe(99);
    expect(percent(progress(1000, 1000))).toBe(99);
    expect(percent(progress(1000, 1000, true))).toBe(100);
    expect(percent(progress(-5, 10))).toBe(0);
  });

  it('says how far an upload is next to the message', () => {
    const f = { index: 0 } as never;
    const v = { delivery: 'sending', waiting: 'uploading', reason: null, upload: progress(30, 100) } as const;
    expect(deliveryWords({ ...v, files: [f] })).toBe('Uploading 1 file… 30%');
    expect(deliveryWords({ ...v, files: [f, f] })).toBe('Uploading 2 files… 30%');
    expect(deliveryWords({ ...v, files: [f], waiting: 'waiting to connect' })).toBe('Sending… (waiting to connect)');
  });
});

describe('pictures', () => {
  it('fit inside the space, keep their shape, and never grow', () => {
    expect(fit([1200, 800], 400, 300)).toEqual([400, 267]);
    expect(fit([800, 1200], 400, 300)).toEqual([200, 300]);
    expect(fit([20, 10], 400, 300)).toEqual([20, 10]);
    // A very long one keeps at least a pixel.
    expect(fit([16000, 1], 400, 300)).toEqual([400, 1]);
  });

  it('get a plain box when the sender gives silly numbers', () => {
    for (const d of [null, [0, 10], [-1, 5], [1e9, 1e9], [NaN, 4]] as ([number, number] | null)[]) {
      expect(fit(d, 400, 300)).toEqual([240, 180]);
    }
  });

  it('are described by the sender, or by their name', () => {
    expect(altOf({ alt: ' a cat ', name: 'IMG_1.jpg' })).toBe('a cat');
    expect(altOf({ alt: '  ', name: 'IMG_1.jpg' })).toBe('IMG_1.jpg');
    expect(altOf({ alt: null, name: 'IMG_1.jpg' })).toBe('IMG_1.jpg');
  });
});

describe('messages with only files', () => {
  it('are named after what they have', () => {
    const p = { picture: true, name: 'a.png' };
    const d = { picture: false, name: 'plan.pdf' };
    expect(filesWords([p])).toBe('a picture');
    expect(filesWords([p, p])).toBe('2 pictures');
    expect(filesWords([d])).toBe('plan.pdf');
    expect(filesWords([p, d])).toBe('2 files');
    expect(messageLine({ text: 'hi', files: [p] })).toBe('hi');
    expect(messageLine({ text: '', files: [p] })).toBe('Sent a picture');
    expect(messageLine({ text: '' })).toBe('');
    // Folded away in the conversation: a reply to it, a notification and
    // the screen reader don't give it away either.
    const folded = messageLine({ text: 'vile words', files: [d], flagged: true });
    expect(folded).toBe('Written while its author was being removed from the community.');
  });
});

describe('what counts as attaching', () => {
  const f = new File(['x'], 'x.png');
  const list = (...files: File[]) => files as unknown as FileList;

  it('a pasted picture, but not the picture office programs put beside copied text', () => {
    expect(pastedFiles(null)).toEqual([]);
    expect(pastedFiles({ files: list(), types: ['text/plain'] })).toEqual([]);
    expect(pastedFiles({ files: list(f), types: ['Files'] })).toEqual([f]);
    // Copied from a web page: a picture and its <img>.
    expect(pastedFiles({ files: list(f), types: ['text/html', 'Files'] })).toEqual([f]);
    expect(pastedFiles({ files: list(f), types: ['text/plain', 'text/html', 'Files'] })).toEqual([]);
  });

  it('dropped files, but not folders, text or links', () => {
    expect(hasFiles({ types: ['text/uri-list'] })).toBe(false);
    expect(hasFiles({ types: ['Files'] })).toBe(true);
    const item = (isDirectory: boolean) => ({
      kind: 'file',
      webkitGetAsEntry: () => ({ isDirectory }),
      getAsFile: () => f,
    });
    const items = [item(false), item(true), { kind: 'string' }] as unknown as DataTransferItemList;
    expect(droppedFiles({ files: list(f, f), items })).toEqual({ files: [f], folders: 1 });
  });
});

describe('agents and files', () => {
  it('says who still has to allow it', () => {
    expect(agentFilesWords({ owner: true, admins: true })).toMatch(/^It can open files/);
    expect(agentFilesWords({ owner: true, admins: false })).toMatch(/an admin has to allow it too.*can't read/);
    expect(agentFilesWords({ owner: false, admins: true })).toMatch(/its owner has to allow it too.*can't read/);
    expect(agentFilesWords({ owner: false, admins: false })).toMatch(/^It can't open files.*can't read/);
  });
});

describe('the pretend backend', () => {
  it('goes by content, not by name', () => {
    expect(kindOf(bytes('\u0089PNG\r\n\u001a\n')).picture).toBe(true);
    expect(kindOf(bytes('<svg xmlns="x">'))).toEqual({ kind: 'SVG drawing', picture: false });
    expect(kindOf(bytes('<!DOCTYPE html><p>'))).toEqual({ kind: 'Web page', picture: false });
    expect(kindOf(bytes('%PDF-1.7'))).toEqual({ kind: 'PDF', picture: false });
    expect(kindOf(bytes('hello')).kind).toBe('Text');
  });

  it('makes names safe and numbers them', () => {
    expect(safeName('../../etc/passwd')).toBe('passwd');
    expect(safeName('photo\u202egpj.exe')).toBe('photogpj.exe');
    expect(numbered('a.b.jpg', 1)).toBe('a.b (1).jpg');
    expect(numbered('notes', 2)).toBe('notes (2)');
  });

  it('draws pictures without taking anything from the address into them', () => {
    const s = art('/pooch-file/c/"><script>alert(1)</script>/0/full');
    expect(s).not.toContain('script');
    expect(s).not.toContain('NaN');
  });
});
