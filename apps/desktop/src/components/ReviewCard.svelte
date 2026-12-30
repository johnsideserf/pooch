<script lang="ts">
  // People who removed or banned each other while disconnected (spike 10):
  // what happened, and for the owner, a choice about each. Upholding asks
  // once more; dismissing leaves them where they are now.
  import { app } from '../lib/state.svelte';
  import type { Review, UiError } from '../lib/types';
  import Avatar from './Avatar.svelte';
  import NameMarks from './NameMarks.svelte';

  let { cid, r }: { cid: string; r: Review } = $props();

  let busy = $state(false);
  let error: UiError | null = $state(null);

  async function dismiss(id: string) {
    busy = true;
    error = await app.decideReview(cid, id, false);
    busy = false;
  }
</script>

<section class="review" aria-label={r.you_decide ? 'Waiting for you to decide' : 'Waiting for the owner to decide'}>
  <p class="text">{r.text}</p>
  {#if r.you_decide}
    <ul>
      {#each r.people as p (p.person.id)}
        {const w = $derived(app.who(cid, p.person))}
        {const name = $derived(app.nameOf(cid, p.person))}
        <li>
          <Avatar {cid} person={p.person} size={24} />
          <span class="who">
            <strong>{w.name}</strong><NameMarks {w} apart />{#if w.tag}<span class="sub">{w.tag}</span>{/if}
            <span class="sub">{p.ban ? 'banned' : 'removed'} by {p.by.map((b) => app.nameOf(cid, b)).join(' and ')}</span>
          </span>
          <span class="buttons">
            <button type="button" class="btn" disabled={busy} aria-label={`Dismiss: ${name} stays`} onclick={() => void dismiss(p.person.id)}
              >Dismiss</button
            >
            <button
              type="button"
              class="btn outline"
              disabled={busy}
              aria-label={p.ban ? `Uphold the ban on ${name}` : `Uphold the removal of ${name}`}
              onclick={() => app.show({ kind: 'person', act: 'uphold', member: p.person.id })}
              >{p.ban ? 'Uphold the ban' : 'Uphold the removal'}</button
            >
          </span>
        </li>
      {/each}
    </ul>
    <p class="hint">Dismiss: they stay, as an ordinary member. Uphold: they're out. You can decide differently about each.</p>
    {#if error}<p class="error-text" role="alert">{error.message} {error.action}</p>{/if}
  {/if}
</section>

<style>
  .review {
    flex: none;
    margin: 12px 16px 4px;
    padding: 12px 14px;
    border: 1px solid var(--border);
    border-left: 4px solid var(--accent);
    border-radius: 8px;
    background: var(--bg-elev);
    max-height: 45vh;
    overflow-y: auto;
  }

  p {
    margin: 0;
  }

  .text {
    color: var(--heading);
    overflow-wrap: anywhere;
  }

  ul {
    list-style: none;
    margin: 8px 0;
    padding: 0;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 5px 0;
  }

  .who {
    flex: 1 1 200px;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .sub {
    margin-left: 6px;
    font-size: 13px;
    color: var(--text-muted);
  }

  .buttons {
    display: flex;
    gap: 8px;
  }

  .btn {
    min-height: 32px;
    padding: 5px 12px;
    font-size: 14px;
  }
</style>
