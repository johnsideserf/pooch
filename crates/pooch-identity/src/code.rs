//! Recovery codes (spike 17): what a person keeps on paper, and the key
//! that is made from it.
//!
//! - **The code** is 128 random bits and a 32-bit checksum, written as 32
//!   characters in groups of four: `1KQ7-M3XP-…`. Crockford base32: no
//!   `I`, `L`, `O` or `U`; case, spaces and dashes don't matter. A typing
//!   error is noticed at once, except one in four billion.
//! - **The key** that signs an `identity_recover` is derived from the code
//!   **and the address key of the community's server**
//!   ([`RecoveryCode::key_for`]). Every community has its own, so the same
//!   code gives another key in each. Without the code nobody can tell that
//!   two of them belong together: they are outputs of a keyed hash under a
//!   secret of 128 bits.
//! - It can't be bound to the community ID instead: the founder's key is in
//!   the very entry whose hash is that ID. The address key is there before
//!   that, and it is in every invite link: with the code and any link to
//!   the community, there is nothing else to know.
//!
//! No password stretching: there is nothing to guess in 128 random bits.

use core::fmt;

use pooch_crypto::{RandomError, SigningKey, derive_key, random_bytes, wipe};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SECRET: usize = 16;
const CHECK: usize = 4;
/// Characters in a code, without the dashes.
const CHARS: usize = (SECRET + CHECK) * 8 / 5;
/// Characters per group.
const GROUP: usize = 4;
/// Groups in a code.
pub const GROUPS: usize = CHARS / GROUP;

/// The longest line [`RecoveryCode::read_line`] looks at.
const LINE: usize = 1024;

/// The secret half of an identity's recovery. Whoever has it can take the
/// account over, so it is never printed by accident (`Debug` hides it), and
/// it is overwritten when dropped.
#[derive(Clone)]
pub struct RecoveryCode([u8; SECRET]);

/// A written-out code, overwritten when dropped.
pub struct CodeText(Vec<u8>);

/// Why something typed isn't a code. Never says what was typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeError {
    /// This many letters and digits instead of 32.
    Length(usize),
    /// A character that no code has.
    Character,
    /// Everything looks right but the checksum: a typing error.
    Typo,
}

impl fmt::Display for CodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodeError::Length(n) => write!(
                f,
                "A recovery code has {CHARS} letters and digits; that was {n}."
            ),
            CodeError::Character => {
                f.write_str("That has a character that isn't in any recovery code.")
            }
            CodeError::Typo => {
                f.write_str("There's a typing mistake somewhere in that recovery code.")
            }
        }
    }
}

impl std::error::Error for CodeError {}

impl fmt::Debug for RecoveryCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryCode(..)")
    }
}

impl Drop for RecoveryCode {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl fmt::Debug for CodeText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CodeText(..)")
    }
}

impl Drop for CodeText {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl CodeText {
    /// The text, `1KQ7-M3XP-…`, for the one place that shows it.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0).unwrap_or_default()
    }

    /// Group `n` (from 0) of [`GROUPS`].
    pub fn group(&self, n: usize) -> &str {
        self.as_str().split('-').nth(n).unwrap_or_default()
    }

    /// Whether `typed` is group `n`, read as forgivingly as a whole code.
    pub fn group_is(&self, n: usize, typed: &str) -> bool {
        let mut want = self.group(n).bytes().map(value);
        let mut got = typed.bytes().filter(|b| !skipped(*b)).map(value);
        n < GROUPS && (0..GROUP).all(|_| want.next() == got.next()) && got.next().is_none()
    }
}

fn skipped(b: u8) -> bool {
    b == b'-' || b.is_ascii_whitespace()
}

fn value(b: u8) -> Option<u8> {
    let b = match b.to_ascii_uppercase() {
        b'O' => b'0',
        b'I' | b'L' => b'1',
        b => b,
    };
    let at = ALPHABET.iter().position(|&a| a == b)?;
    u8::try_from(at).ok()
}

fn checksum(secret: &[u8; SECRET]) -> [u8; CHECK] {
    let mut k = derive_key("pooch recovery code checksum v1", secret);
    let mut out = [0; CHECK];
    out.copy_from_slice(&k[..CHECK]);
    wipe(&mut k);
    out
}

impl RecoveryCode {
    /// A fresh random code.
    pub fn generate() -> Result<RecoveryCode, RandomError> {
        random_bytes::<SECRET>().map(RecoveryCode)
    }

    /// The code with these secret bytes (what a device keeps until the code
    /// was saved).
    pub fn from_bytes(secret: [u8; SECRET]) -> RecoveryCode {
        RecoveryCode(secret)
    }

    /// The secret bytes, to be kept until the code was saved.
    pub fn as_bytes(&self) -> &[u8; SECRET] {
        &self.0
    }

    /// Reads one line that somebody types, and overwrites it afterwards. The
    /// reader's own buffer and the terminal may keep a copy: that can't be
    /// helped from here.
    pub fn read_line(from: &mut impl std::io::BufRead) -> Result<RecoveryCode, CodeError> {
        // Never grows, so nothing is left behind in an old buffer.
        let mut line = Vec::with_capacity(LINE);
        let limit = u64::try_from(LINE).unwrap_or(u64::MAX);
        let mut from = std::io::Read::take(from, limit);
        let got = std::io::BufRead::read_until(&mut from, b'\n', &mut line);
        let code = match (got, core::str::from_utf8(&line)) {
            (Ok(_), Ok(s)) => RecoveryCode::parse(s),
            (Ok(_), Err(_)) => Err(CodeError::Character),
            (Err(_), _) => Err(CodeError::Length(0)),
        };
        wipe(&mut line);
        code
    }

    /// Reads what somebody typed.
    pub fn parse(typed: &str) -> Result<RecoveryCode, CodeError> {
        let count = typed.chars().filter(|c| !(*c == '-' || c.is_whitespace()));
        let count = count.count();
        if count != CHARS {
            return Err(CodeError::Length(count));
        }
        let mut raw = [0u8; SECRET + CHECK];
        let (mut acc, mut bits, mut at) = (0u32, 0, 0);
        for c in typed.chars().filter(|c| !(*c == '-' || c.is_whitespace())) {
            let v = u8::try_from(c).ok().and_then(value);
            let Some(v) = v else {
                wipe(&mut raw);
                return Err(CodeError::Character);
            };
            acc = (acc << 5) | u32::from(v);
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                raw[at] = (acc >> bits) as u8;
                acc &= (1 << bits) - 1;
                at += 1;
            }
        }
        let mut secret = [0u8; SECRET];
        secret.copy_from_slice(&raw[..SECRET]);
        let code = RecoveryCode(secret);
        wipe(&mut secret);
        let right = checksum(&code.0) == raw[SECRET..];
        wipe(&mut raw);
        if right {
            Ok(code)
        } else {
            Err(CodeError::Typo)
        }
    }

    /// The code as text.
    pub fn text(&self) -> CodeText {
        let mut raw = [0u8; SECRET + CHECK];
        raw[..SECRET].copy_from_slice(&self.0);
        raw[SECRET..].copy_from_slice(&checksum(&self.0));
        // Never grows, so nothing is left behind in an old buffer.
        let mut out = Vec::with_capacity(CHARS + GROUPS);
        let (mut acc, mut bits) = (0u32, 0);
        for b in raw {
            acc = (acc << 8) | u32::from(b);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                if out.len() % (GROUP + 1) == GROUP {
                    out.push(b'-');
                }
                out.push(ALPHABET[(acc >> bits) as usize & 31]);
                acc &= (1 << bits) - 1;
            }
        }
        wipe(&mut raw);
        CodeText(out)
    }

    /// The recovery key for the community whose server has the address key
    /// `server`. Its public half is in the identity's genesis, or in its
    /// last recovery.
    pub fn key_for(&self, server: &[u8; 32]) -> SigningKey {
        let mut material = [0u8; SECRET + 32];
        material[..SECRET].copy_from_slice(&self.0);
        material[SECRET..].copy_from_slice(server);
        let mut seed = derive_key("pooch recovery key v1", &material);
        let key = SigningKey::from_seed(seed);
        wipe(&mut material);
        wipe(&mut seed);
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(n: u8) -> RecoveryCode {
        RecoveryCode::from_bytes([n; SECRET])
    }

    /// The format is on paper, so it can't change: pinned.
    #[test]
    fn the_text_and_the_key_are_pinned() {
        let bytes: Vec<u8> = (0..16).collect();
        let c = RecoveryCode::from_bytes(bytes.try_into().unwrap());
        assert_eq!(c.text().as_str(), "000G-40R4-0M30-E209-185G-R38E-1YK2-CKX8");
        let key = c.key_for(&[7; 32]).public();
        assert_eq!(
            pooch_crypto::to_hex(&key.0),
            "d3b5fd4804cdc2585c8075cb68379914ecebe9ec4b02964e5389f090ce55185d"
        );
    }

    #[test]
    fn a_code_survives_paper() {
        let c = RecoveryCode::generate().unwrap();
        let text = c.text();
        assert_eq!(text.as_str().len(), CHARS + GROUPS - 1);
        for typed in [
            text.as_str().to_string(),
            text.as_str().to_lowercase(),
            text.as_str().replace('-', " "),
            text.as_str().replace('-', ""),
            format!("  {}\n", text.as_str().replace('0', "O").replace('1', "l")),
        ] {
            let back = RecoveryCode::parse(&typed).unwrap();
            assert_eq!(back.0, c.0);
        }
    }

    /// Every single wrong character and every swap of two neighbours.
    #[test]
    fn typing_errors_are_noticed() {
        for n in 0..8 {
            let right = code(n * 31 + 5).text().as_str().replace('-', "");
            for i in 0..right.len() {
                for a in ALPHABET {
                    let mut wrong = right.clone().into_bytes();
                    wrong[i] = *a;
                    let wrong = String::from_utf8(wrong).unwrap();
                    if wrong != right {
                        assert_eq!(
                            RecoveryCode::parse(&wrong).unwrap_err(),
                            CodeError::Typo,
                            "{wrong}"
                        );
                    }
                }
                let mut swapped = right.clone().into_bytes();
                swapped.swap(i, (i + 1) % right.len());
                let swapped = String::from_utf8(swapped).unwrap();
                assert!(swapped == right || RecoveryCode::parse(&swapped).is_err());
            }
            assert_eq!(
                RecoveryCode::parse(&right[1..]).unwrap_err(),
                CodeError::Length(CHARS - 1)
            );
            assert_eq!(
                RecoveryCode::parse(&right.replacen(&right[..1], "U", 1)).unwrap_err(),
                CodeError::Character
            );
            assert_eq!(
                RecoveryCode::parse(&format!("{}é", &right[1..])).unwrap_err(),
                CodeError::Character
            );
        }
    }

    #[test]
    fn part_of_a_code_can_be_asked_back() {
        let text = code(9).text();
        for n in 0..GROUPS {
            let g = text.group(n).to_string();
            assert!(text.group_is(n, &g) && text.group_is(n, &format!(" {} ", g.to_lowercase())));
            assert!(!text.group_is(n, &g[1..]) && !text.group_is(n, &format!("{g}0")));
            assert!(!text.group_is(n, "") && !text.group_is(n, "????"));
        }
        assert!(!text.group_is(GROUPS, ""));
    }

    /// G5: the same code, two identities: two keys with nothing in common.
    #[test]
    fn g5_the_same_code_gives_an_unrelated_key_in_every_community() {
        let c = code(3);
        let [a, b] = [1, 2].map(|n| c.key_for(&[n; 32]).public());
        assert_ne!(a, b);
        assert_ne!(a, code(4).key_for(&[1; 32]).public());
        let common = a.0.iter().zip(&b.0).filter(|(x, y)| x == y).count();
        assert!(common < 6, "{common} bytes the same");
    }

    #[test]
    fn nothing_prints_a_code_by_accident() {
        let c = code(0x41);
        let shown = format!("{c:?} {:?}", c.text());
        assert_eq!(shown, "RecoveryCode(..) CodeText(..)");
        for e in [CodeError::Length(3), CodeError::Character, CodeError::Typo] {
            assert!(!e.to_string().contains(c.text().group(0)));
        }
    }
}
