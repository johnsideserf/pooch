// What a name looks like (spike 14), as pooch-auth's looks.rs works it out.
// Rust says which people look alike; the window needs this only for agents,
// whose names it checks itself, and the pretend backend for everyone.
//
// The table is the same as crates/pooch-auth/src/lookalikes.txt, without its
// comments, and the examples in crates/pooch-auth/tests/vectors/looks.txt
// hold for both: tests/lookalikes.test.ts checks that.

export const TABLE = `
a: 0410 0430 0391 03B1 0251 2C6D 1D00 13AA AB7A 2C80 2C81 A4EE
b: 0412 0432 042C 044C 0392 03B2 00DF 1E9E 0299 0180 0253 13CF AB9F 13F4 13FC 2C82 A4D0
c: 0421 0441 04AA 04AB 03F9 03F2 1D04 13DF ABAF 2CA4 2CA5 A4DA
d: 0501 1D05 0110 0111 00F0 0256 0257 13A0 AB70 13E7 ABB7 A4D3
e: 0415 0435 0404 0454 04BC 04BD 0395 03B5 025B 0190 1D07 212E 13AC AB7C 2C88 2C89 A4F0
f: 03DC 0192 A730 A4DD
g: 050C 050D 0260 0261 0262 0581 13C0 AB90 13F3 13FB A4D6
h: 041D 043D 04A2 04A3 04BA 04BB 0397 0126 0127 029C 0570 13BB AB8B 13C2 AB92 2C8E 2C8F A4E7
i: 0456 03B9 0131 0197 0268 0269 026A 13A5 AB75
j: 0408 0458 03F3 037F 0575 0237 1D0A 13AB AB7B A4D9
k: 041A 043A 049A 049B 049C 049D 04A0 04A1 039A 03BA 0198 0199 1D0B 13E6 ABB6 2C94 2C95 A4D7
l: 0049 0031 007C 0399 0406 04C0 04CF 01C0 0196 029F 0141 0142 2223 053C 056C 13DE ABAE 2C92 2C93 A4F2 A4E1
m: 041C 043C 039C 03FA 03FB 1D0D 13B7 AB87 2C98 2C99 A4DF
n: 043F 039D 03B7 0274 014A 014B 0578 2C9A 2C9B A4E0
o: 0030 041E 043E 039F 03BF 03C2 03C3 1D0F 00D8 00F8 0555 0585 2C9E 2C9F 3007 A4F3
p: 0420 0440 03A1 03C1 1D18 01BF 13E2 ABB2 2CA2 2CA3 A4D1
q: 051A 051B 0566
r: 0433 0280 13A1 AB71 13D2 ABA2 A4E3
s: 0405 0455 A731 054F 13D5 ABA5 13DA ABAA A4E2
t: 0422 0442 04AC 04AD 03A4 03C4 0166 0167 1D1B 13A2 AB72 2CA6 2CA7 A4D4
u: 03C5 03BC 0289 1D1C 054D 057D A4F4
v: 0474 0475 03BD 028B 1D20 13D9 ABA9 A4E6
w: 051C 051D 03C9 0561 026F 1D21 13B3 AB83 13D4 ABA4 A4EA
x: 0425 0445 04B2 04B3 03A7 03C7 00D7 2CAC 2CAD A4EB
y: 0423 0443 04AE 04AF 04B0 04B1 03A5 03B3 028F 13A9 AB79 13BD AB8D 2CA8 2CA9 A4EC
z: 0396 01B5 01B6 1D22 13C3 AB93 A4DC
ae: 00C6 00E6 04D4 04D5
oe: 0152 0153
3: 0417 0437 04E0 04E1 01B7 0292 021C 021D
4: 0427 13CE AB9E
6: 0431 13EE ABBE
σ: 03A3
A-Z: 1F150 1F170
drop: 02B9 02BA 02BB 02BC 02BD 02BE 02BF 02C8 02CA 02CB 0559 A78B A78C
`;

const MAP = new Map<string, string>();
for (const line of TABLE.trim().split('\n')) {
  const [to, from] = line.split(': ');
  for (const hex of from.split(' ')) {
    const at = parseInt(hex, 16);
    if (to === 'A-Z') for (let i = 0; i < 26; i++) MAP.set(String.fromCodePoint(at + i), String.fromCharCode(97 + i));
    else MAP.set(String.fromCodePoint(at), to === 'drop' ? '' : to);
  }
}

/** Marks a letter can do without and still be read as the same one. */
const ACCENTS =
  /[\u0300-\u036F\u0483-\u0489\u0591-\u05C7\u064B-\u065F\u0670\u06D6-\u06ED\u1AB0-\u1AFF\u1DC0-\u1DFF\u20D0-\u20FF\uFE20-\uFE2F]/gu;
const HIDDEN = /[\p{Cf}\p{Default_Ignorable_Code_Point}]/gu;

const takenApart = (name: string) => name.normalize('NFKD').replace(ACCENTS, '').replace(HIDDEN, '');

function plain(name: string): string {
  const out = [...name].map((c) => MAP.get(c) ?? c).join('').toLowerCase();
  const letters = out.replace(/[^\p{Alphabetic}\p{N}\p{M}]/gu, '');
  return (letters || out.replace(/\s/gu, '')).replaceAll('rn', 'm').replaceAll('vv', 'w');
}

/** What a name looks like, as one or two keys: names that share one could be
 * mistaken for each other. (Two, because a capital I looks like a small l,
 * but "IVAN" is also just "ivan".) */
export function looks(name: string): string[] {
  const apart = takenApart(name);
  return [...new Set([plain(apart), plain(apart.toLowerCase())])];
}

/** Could the two names be mistaken for each other? */
export function alike(a: string, b: string): boolean {
  const other = looks(b);
  return looks(a).some((k) => other.includes(k));
}

const TICK = /[\u221A\u237B\u23B7\u2611\u2705\u2713\u2714\uAA9C\u{1F197}\u{1F5F8}\u{1F5F9}\u{1F6E1}]/u;

/** Does the name say something only Pooch can say? */
export function misleading(name: string): boolean {
  return TICK.test(name) || looks(name).some((k) => k === 'you' || /checked|verified|^(?:member|agent|owner)[0-9a-fol]{6}/.test(k));
}
