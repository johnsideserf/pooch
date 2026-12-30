import { describe, expect, it } from 'vitest';
import { applyOutbox, deliveryWords, refOf, upsertEntry } from '../src/lib/outbox';
import { ANA, ME, SAM, entry, msg } from './fixtures';

describe('outbox states', () => {
  it('shows a queued post as "sending…" at the end, as yours', () => {
    const m = msg();
    const e = entry({ text: 'on its way' });
    const v = applyOutbox([m], [e], ME);
    expect(v).toHaveLength(2);
    expect(v[1]).toMatchObject({ key: `q${e.item}`, text: 'on its way', mine: true, delivery: 'sending', id: null });
    expect(deliveryWords(v[1])).toBe('Sending… (waiting to connect)');
    expect(refOf(v[1])).toEqual({ pending: e.item });
  });

  it('shows a post that ran out of time as not sent, with the reason', () => {
    const e = entry({ status: { state: 'not_sent', reason: "It couldn't be sent within 7 days." } });
    const [v] = applyOutbox([], [e], ME);
    expect(v.delivery).toBe('not_sent');
    expect(deliveryWords(v)).toBe("Not sent. It couldn't be sent within 7 days.");
  });

  it('hands over to the real message once it is in the channel', () => {
    const m = msg({ author: ME, mine: true, text: 'hello' });
    const e = entry({ status: { state: 'sent', message_id: m.id } });
    const v = applyOutbox([m], [e], ME);
    expect(v).toHaveLength(1);
    expect(v[0]).toMatchObject({ id: m.id, item: e.item, delivery: 'sent' });
  });

  it('keeps a sent post on screen until its message arrives', () => {
    const e = entry({ status: { state: 'sent', message_id: 'abc' } });
    const [v] = applyOutbox([], [e], ME);
    expect(v).toMatchObject({ id: 'abc', delivery: 'sent' });
    expect(deliveryWords(v)).toBeNull();
  });

  it('drops discarded posts', () => {
    expect(applyOutbox([], [entry({ status: { state: 'discarded' } })], ME)).toEqual([]);
  });

  it('shows a waiting edit at once, marked edited', () => {
    const m = msg({ author: ME, mine: true, text: 'teh' });
    const e = entry({ kind: 'edit', text: 'the', target: { id: m.id } });
    const [v] = applyOutbox([m], [e], ME);
    expect(v.text).toBe('the');
    expect(v.edited).toBe(true);
    expect(v.changes).toEqual([{ item: e.item, kind: 'edit', state: 'sending', reason: null }]);
  });

  it('keeps the old text when an edit was not sent, and says so', () => {
    const m = msg({ author: ME, mine: true, text: 'teh' });
    const e = entry({ kind: 'edit', text: 'the', target: { id: m.id }, status: { state: 'not_sent', reason: 'Too late.' } });
    const [v] = applyOutbox([m], [e], ME);
    expect(v.text).toBe('teh');
    expect(v.changes[0]).toMatchObject({ state: 'not_sent', reason: 'Too late.' });
  });

  it('hides a message whose delete is waiting', () => {
    const m = msg({ author: ME, mine: true });
    expect(applyOutbox([m], [entry({ kind: 'delete', text: null, target: { id: m.id } })], ME)).toEqual([]);
  });

  it("someone else's leaves the mark everyone will see, unless it couldn't be deleted", () => {
    const m = msg({ text: 'rude', edited: true });
    const e = entry({ kind: 'delete', text: null, target: { id: m.id } });
    expect(applyOutbox([m], [e], ME)[0]).toMatchObject({ removedBy: ME, text: '', edited: false });
    const failed = { ...e, status: { state: 'not_sent' as const, reason: 'No.' } };
    expect(applyOutbox([m], [failed], ME)[0]).toMatchObject({ removedBy: null, text: 'rude' });
  });

  it('a message its author deleted goes; one a moderator removed leaves a mark', () => {
    const gone = msg({ deleted: true, text: '' });
    const removed = msg({ deleted: true, text: '', removed_by: ANA });
    const views = applyOutbox([gone, removed], [], ME);
    expect(views.map((v) => [v.id, v.removedBy])).toEqual([[removed.id, ANA]]);
  });

  it('shows a waiting reaction straight away, and taking one away', () => {
    const m = msg({ reactions: [{ emoji: '👍', by: [SAM, ME], mine: true }] });
    const add = entry({ kind: 'reaction', text: '🎉', target: { id: m.id }, reaction_on: true });
    const remove = entry({ kind: 'reaction', text: '👍', target: { id: m.id }, reaction_on: false });
    const [v] = applyOutbox([m], [add, remove], ME);
    expect(v.reactions).toEqual([
      { emoji: '👍', count: 1, mine: false, by: [SAM], pending: true },
      { emoji: '🎉', count: 1, mine: true, by: [ME], pending: true },
    ]);
  });

  it('lays changes over a queued post by its item number', () => {
    const post = entry({ text: 'first' });
    const react = entry({ kind: 'reaction', text: '👍', target: { pending: post.item }, reaction_on: true });
    const [v] = applyOutbox([], [react, post], ME);
    expect(v.reactions.map((r) => r.emoji)).toEqual(['👍']);
  });

  it('keeps the latest status per item and forgets finished ones', () => {
    const a = entry();
    let list = upsertEntry([], a);
    list = upsertEntry(list, { ...a, status: { state: 'not_sent', reason: 'x' } });
    expect(list).toHaveLength(1);
    expect(list[0].status.state).toBe('not_sent');
    list = upsertEntry(list, { ...a, status: { state: 'delivered', message_id: 'm' } });
    expect(list).toEqual([]);
  });
});
