<script lang="ts">
  // Settings: the theme, and for the community you're in, your profile
  // there (name and picture: signed, so everyone in it sees them),
  // whether you appear offline, the community's icon (only on this
  // computer), your recovery code (spike 17) and your devices there (spike
  // 16), and the downloaded files kept here (spike 11).
  import { COMMUNITY_COLORS, COMMUNITY_EMOJI, hashId } from '../lib/colors';
  import { app, ensure } from '../lib/state.svelte';
  import type { ShowInNotices } from '../lib/types';
  import AboutPooch from './AboutPooch.svelte';
  import Avatar from './Avatar.svelte';
  import CodeSettings from './CodeSettings.svelte';
  import DeviceList from './DeviceList.svelte';
  import KeptFilesForm from './KeptFilesForm.svelte';
  import Modal from './Modal.svelte';

  let { cid, title = 'Settings', at }: { cid: string | null; title?: string; at?: 'downloaded' | 'about' } = $props();

  const c = $derived(cid ? app.communities[cid] : null);
  // svelte-ignore state_referenced_locally
  let myName = $state(cid ? app.myName(cid) : '');
  // svelte-ignore state_referenced_locally
  let avatar: string | null = $state(c?.me.avatar ?? null);
  let saving = $state(false);
  let saved = $state(false);

  /** What a notification shows (spike 13). */
  const SHOWS: [ShowInNotices, string][] = [
    ['who', 'Who it is from, and where'],
    ['text', 'Show message text in notifications'],
    ['little', 'Only “New message in Pooch”'],
  ];

  const AVATAR_EMOJI = ['🦊', '🐻', '🐼', '🐸', '🦉', '🐙', '🌻', '🍄', '⚡', '🎸', '🧩', '🛹'];
  const changed = $derived(!!c && (myName.trim() !== (c.me.profile_name ?? '') || avatar !== (c.me.avatar ?? null)));

  async function saveProfile(e: SubmitEvent) {
    e.preventDefault();
    if (!cid || saving) return;
    saving = true;
    saved = false;
    if (await app.setProfile(cid, myName.trim(), avatar)) {
      saved = true;
      myName = app.myName(cid);
    }
    saving = false;
  }

  function look(): { color: string; emoji?: string } {
    const l = cid ? app.prefs.looks?.[cid] : undefined;
    return { color: l?.color ?? COMMUNITY_COLORS[hashId(cid ?? '') % COMMUNITY_COLORS.length], emoji: l?.emoji };
  }

  function setLook(change: { color?: string; emoji?: string | null }) {
    if (!cid) return;
    const now = look();
    const looks = ensure(app.prefs, 'looks', () => ({}));
    looks[cid] = {
      color: change.color ?? now.color,
      emoji: change.emoji === null ? undefined : (change.emoji ?? now.emoji),
    };
    app.savePrefs();
  }
</script>

<Modal {title} onclose={() => app.show(null)} wide>
  <fieldset>
    <legend>Theme</legend>
    <div class="themes" role="radiogroup" aria-label="Theme">
      {#each [['dark', 'Dark'], ['light', 'Light'], ['system', 'Match my computer']] as [value, label] (value)}
        <label class="theme">
          <input
            type="radio"
            name="theme"
            checked={(app.prefs.theme ?? 'dark') === value}
            onchange={() => app.setTheme(value as 'dark' | 'light' | 'system')}
            data-autofocus={at !== 'about' && (app.prefs.theme ?? 'dark') === value ? '' : undefined}
          />
          {label}
        </label>
      {/each}
    </div>
  </fieldset>

  <fieldset>
    <legend>Notifications show</legend>
    <div class="shows" role="radiogroup" aria-label="Notifications show" aria-describedby="shows-hint">
      {#each SHOWS as [value, label] (value)}
        <label class="show">
          <input type="radio" name="shows" checked={app.notices.showing === value} onchange={() => app.notices.setShowing(value)} />
          {label}
        </label>
      {/each}
    </div>
    <p class="hint" id="shows-hint">
      Your computer may keep notifications in a list of its own, outside Pooch, even after a message is deleted.
    </p>
  </fieldset>

  {#if app.tray}
    <fieldset>
      <legend>When you close the window</legend>
      <div class="shows" role="radiogroup" aria-label="When you close the window" aria-describedby="on-close-hint">
        {#each [['keep', 'Keep Pooch running in the background'], ['close', 'Close Pooch']] as [value, label] (value)}
          <label class="show">
            <input
              type="radio"
              name="on-close"
              checked={app.prefs.onClose === value}
              onchange={() => app.setOnClose(value as 'keep' | 'close')}
            />
            {label}
          </label>
        {/each}
      </div>
      <p class="hint" id="on-close-hint">
        {#if !app.prefs.onClose}Pooch asks the first time.{/if}
        If you host a community, nobody can connect to it while Pooch is closed.
      </p>
    </fieldset>
  {/if}

  {#if c && cid}
    <!-- Removed or banned here (spike 10): nobody would get a new profile. -->
    {#if !app.out(cid)}
    <form class="profile" onsubmit={saveProfile} aria-label={`Your profile in ${c.info.name}`}>
      <fieldset>
        <legend>You in {c.info.name}</legend>
        <div class="who">
          <Avatar {cid} person={c.me.person} size={40} preview={{ name: myName || c.me.handle, avatar }} />
          <div class="field grow">
            <label class="label" for="settings-my-name">Your name</label>
            <input
              id="settings-my-name"
              class="input"
              bind:value={myName}
              maxlength="32"
              placeholder={c.me.person.key_name ?? c.me.handle}
              aria-describedby="settings-my-name-hint"
            />
          </div>
        </div>
        <span id="settings-my-name-hint" class="hint plain">
          Everyone in {c.info.name} sees it, with your badge
          {#if c.me.person.badge}<span class="key-badge">{c.me.person.badge.emoji}</span>{/if}
          next to it, which helps tell people with similar names apart. Names don't have to be unique. Leave it empty to go by
          {c.me.person.key_name ?? 'your short ID'}.
        </span>
        <div class="field">
          <span class="label">Picture (a colour with your initials, or an emoji)</span>
          {#if c.me.lookalike}
            <span class="hint plain">
              Someone else here has a name that looks like yours, so your badge is shown instead of your picture for now.
            </span>
          {/if}
          <div class="swatches" role="radiogroup" aria-label="Your colour">
            {#each COMMUNITY_COLORS as col, i (col)}
              <button
                type="button"
                role="radio"
                class="swatch {col}"
                aria-checked={avatar === `hue:${i}` ? 'true' : 'false'}
                aria-label={`Your colour ${i + 1}`}
                onclick={() => (avatar = `hue:${i}`)}
              ></button>
            {/each}
          </div>
          <div class="emoji" role="radiogroup" aria-label="Your picture">
            <button
              type="button"
              role="radio"
              aria-checked={avatar === null || avatar.startsWith('hue:') ? 'true' : 'false'}
              aria-label="Initials"
              onclick={() => (avatar = avatar?.startsWith('hue:') ? avatar : null)}>Aa</button
            >
            {#each AVATAR_EMOJI as em (em)}
              <button
                type="button"
                role="radio"
                aria-checked={avatar === em ? 'true' : 'false'}
                aria-label={`Picture ${em}`}
                onclick={() => (avatar = em)}>{em}</button
              >
            {/each}
          </div>
        </div>
        <div class="save-row">
          {#if saved && !changed}<span class="hint plain" role="status">Saved. Everyone sees it now.</span>{/if}
          <button type="submit" class="btn primary" disabled={saving || !changed}>Save profile</button>
        </div>
        <label class="check">
          <input
            type="checkbox"
            checked={c.appearOffline}
            onchange={(e) => void app.setAppearOffline(cid, e.currentTarget.checked)}
          />
          <span>Appear offline <span class="hint plain">(you stay connected; others see you as offline)</span></span>
        </label>
      </fieldset>
    </form>
    {/if}

    <fieldset>
      <legend>{c.info.name}'s icon</legend>
      <div class="field">
        <span class="label">Icon (only you see it)</span>
        <div class="swatches" role="radiogroup" aria-label="Colour">
          {#each COMMUNITY_COLORS as col, i (col)}
            <button
              type="button"
              role="radio"
              class="swatch {col}"
              aria-checked={look().color === col ? 'true' : 'false'}
              aria-label={`Colour ${i + 1}`}
              onclick={() => setLook({ color: col })}
            ></button>
          {/each}
        </div>
        <div class="emoji" role="radiogroup" aria-label="Picture">
          <button type="button" role="radio" aria-checked={!look().emoji ? 'true' : 'false'} onclick={() => setLook({ emoji: null })}
            >Aa</button
          >
          {#each COMMUNITY_EMOJI as em (em)}
            <button
              type="button"
              role="radio"
              aria-checked={look().emoji === em ? 'true' : 'false'}
              aria-label={`Picture ${em}`}
              onclick={() => setLook({ emoji: em })}>{em}</button
            >
          {/each}
        </div>
      </div>
    </fieldset>
  {/if}

  {#if cid && c}{#key cid}<CodeSettings {cid} /><DeviceList {cid} /><KeptFilesForm {cid} focus={at === 'downloaded'} />{/key}{/if}

  <AboutPooch focus={at === 'about'} />
</Modal>

<style>
  fieldset {
    border: 0;
    padding: 0;
    margin: 0 0 20px;
  }

  legend {
    font-weight: 700;
    color: var(--heading);
    margin-bottom: 10px;
  }

  .themes {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }

  .theme {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    background: var(--bg-elev);
    border-radius: 8px;
  }

  .theme input {
    accent-color: var(--accent);
  }

  .shows {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-bottom: 8px;
  }

  .show {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .show input {
    accent-color: var(--accent);
  }

  .plain {
    text-transform: none;
    font-weight: 400;
    letter-spacing: 0;
    font-size: 13px;
  }

  .swatches,
  .emoji {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .swatch {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    border: 2px solid transparent;
  }

  .swatch[aria-checked='true'] {
    border-color: var(--heading);
  }

  .emoji button {
    width: 34px;
    height: 34px;
    border-radius: 8px;
    border: 2px solid transparent;
    background: var(--bg-input);
    font-size: 18px;
  }

  .emoji button[aria-checked='true'] {
    border-color: var(--accent-text);
  }

  .profile .swatches {
    margin-bottom: 6px;
  }

  .who {
    display: flex;
    align-items: flex-end;
    gap: 12px;
  }

  .grow {
    flex: 1;
    margin-bottom: 0;
  }

  .key-badge {
    font-size: 14px;
  }

  .save-row {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 10px;
    margin-bottom: 8px;
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .check input {
    width: 18px;
    height: 18px;
    accent-color: var(--accent);
  }
</style>
