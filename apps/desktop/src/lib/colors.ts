// Colours derived from IDs, so a person or community looks the same on
// everyone's screen without anyone choosing (design-decisions §6: badges
// derived from keys help against lookalikes). Avatars use a class name
// (no inline styles: the CSP allows only the app's own stylesheet).

/** How many avatar colours the stylesheet defines (.hue-0 … .hue-9). */
export const HUES = 10;

/** A stable small hash of an ID. */
export function hashId(id: string): number {
  let h = 2166136261;
  for (let i = 0; i < id.length; i++) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/** The colour class for an ID. */
export function hueClass(id: string): string {
  return `hue-${hashId(id) % HUES}`;
}

/** Colour choices for a community (by class). */
export const COMMUNITY_COLORS = ['hue-0', 'hue-1', 'hue-2', 'hue-3', 'hue-4', 'hue-5', 'hue-6', 'hue-7', 'hue-8', 'hue-9'];

/** Emoji choices for a community's icon (system font, nothing downloaded). */
export const COMMUNITY_EMOJI = ['🐾', '🏕️', '🎲', '🎧', '🌱', '🛠️', '🚀', '📚', '🍕', '🦊', '🐟', '⭐'];
