// Drawn stand-ins for the pictures on messages, for the pretend backend
// (spike 9). The real app serves pictures through its own scheme
// (src-tauri/src/files.rs); in a plain browser, vite.config.ts answers
// the same paths under /pooch-file/ with these.
//
// They are SVG only because this is our own art, made here as text. The
// real app never renders anyone's SVG.

export const ART_PATH = '/pooch-file/';

/** A little landscape, 1200 by 800; its colours come from the message ID
 * and the file's number, so each picture looks different. */
export function art(path: string): string {
  const [, message = '', index = '0'] = path.split('?')[0].slice(ART_PATH.length).split('/');
  let h = (Number(index) || 0) * 97;
  for (const c of message.slice(0, 16)) h = (h * 31 + c.charCodeAt(0)) % 3600;
  const hue = h % 360;
  const c = (dh: number, s: number, l: number) => `hsl(${(hue + dh) % 360} ${s}% ${l}%)`;
  return [
    '<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="800" viewBox="0 0 1200 800">',
    `<rect width="1200" height="800" fill="${c(0, 60, 78)}"/>`,
    `<circle cx="${300 + (h % 600)}" cy="210" r="90" fill="${c(40, 90, 88)}"/>`,
    `<path d="M0 560 L260 300 L470 520 L700 260 L1200 600 V800 H0Z" fill="${c(20, 40, 52)}"/>`,
    `<path d="M0 660 Q300 560 620 660 T1200 640 V800 H0Z" fill="${c(80, 40, 38)}"/>`,
    '</svg>',
  ].join('');
}
