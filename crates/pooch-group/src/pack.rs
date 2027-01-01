//! Lists of bytes in openmls's values, stored as bytes.
//!
//! openmls hands over its values through `serde`, and Pooch writes them as
//! JSON (see [`crate::storage`]). JSON has no bytes: a key of 1,216 bytes
//! becomes a list of 1,216 numbers, `[104,7,255,…]`, and takes about 4,300.
//! A group's state is mostly keys.
//!
//! [`pack`] replaces each such list by the bytes themselves and leaves all
//! else as it is, and [`unpack`] gives back exactly the text from before:
//!
//! ```text
//! packed = part*
//! part   = n:varint  n/2 bytes     if n is even: text as it was
//!                                  if n is odd: a list of these numbers
//! varint = 7 bits at a time, the lowest first; the top bit says: more
//! ```
//!
//! It doesn't matter what the text is: a list that isn't written in just
//! this way stays text.

/// A shorter list stays text.
const SHORTEST: usize = 8;

fn put_number(out: &mut Vec<u8>, mut n: usize) {
    while n > 0x7f {
        out.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn take_number(data: &mut &[u8]) -> Option<usize> {
    let mut n = 0usize;
    for shift in (0..usize::BITS).step_by(7) {
        let (b, rest) = data.split_first()?;
        *data = rest;
        let part = usize::from(b & 0x7f);
        n |= part.checked_shl(shift).filter(|x| x >> shift == part)?;
        if b & 0x80 == 0 {
            return Some(n);
        }
    }
    None
}

/// The numbers of the list that `text` begins with, and how long the list
/// is, if every number is a byte and written as JSON writes it.
fn list(text: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut bytes = Vec::new();
    let mut at = 1;
    loop {
        let digits = text[at..].iter().take(4);
        let digits = digits.take_while(|b| b.is_ascii_digit()).count();
        if !(1..=3).contains(&digits) || (digits > 1 && text[at] == b'0') {
            return None;
        }
        let value = text[at..at + digits].iter();
        let value = value.fold(0u16, |v, d| v * 10 + u16::from(d - b'0'));
        bytes.push(u8::try_from(value).ok()?);
        at += digits + 1;
        match text.get(at - 1)? {
            b',' => {}
            b']' => return Some((bytes, at)),
            _ => return None,
        }
    }
}

/// `text` with its lists of bytes as bytes.
pub(crate) fn pack(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    // Up to where it is written, and up to where it has been looked at.
    let (mut done, mut at) = (0, 0);
    let plain = |out: &mut Vec<u8>, part: &[u8]| {
        if !part.is_empty() {
            put_number(out, part.len() << 1);
            out.extend_from_slice(part);
        }
    };
    while let Some(next) = text[at..].iter().position(|b| *b == b'[') {
        at += next;
        match list(&text[at..]) {
            Some((bytes, len)) if bytes.len() >= SHORTEST => {
                plain(&mut out, &text[done..at]);
                put_number(&mut out, bytes.len() << 1 | 1);
                out.extend_from_slice(&bytes);
                at += len;
                done = at;
            }
            _ => at += 1,
        }
    }
    plain(&mut out, &text[done..]);
    out
}

/// The text from before [`pack`]; `None` if `packed` isn't whole.
pub(crate) fn unpack(mut packed: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(packed.len() * 4);
    while !packed.is_empty() {
        let n = take_number(&mut packed)?;
        let (part, rest) = packed.split_at_checked(n >> 1)?;
        packed = rest;
        if n & 1 == 0 {
            out.extend_from_slice(part);
            continue;
        }
        let mut before = b'[';
        for b in part {
            out.push(before);
            if *b > 99 {
                out.push(b'0' + b / 100);
            }
            if *b > 9 {
                out.push(b'0' + b / 10 % 10);
            }
            out.push(b'0' + b % 10);
            before = b',';
        }
        out.push(b']');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_packed_comes_back_as_it_was() {
        let all: Vec<u8> = (0..=255).collect();
        let key = serde_json::to_string(&all).unwrap();
        let of = |text: &str, most: usize| {
            let packed = pack(text.as_bytes());
            let back = unpack(&packed).unwrap();
            assert_eq!(String::from_utf8(back).unwrap(), text);
            assert!(packed.len() <= most, "{text}: {}", packed.len());
        };
        of("", 0);
        of(&key, 258);
        of(&format!("{{\"a\":{key},\"b\":[{key},{key}]}}"), 800);
        // None of these is a list as JSON writes one, or only the last part.
        for odd in [
            "[1,2,3,4,5,6,7,256]",
            "[1,2,3,4,5,6,7,1000]",
            "[1,2,3,4,5,6,7,08]",
            "[1,2,3,4,5,6,7,8",
            "[1,2,3,4,5,6,7,",
            "[1,2,3,4,5,6,7,8,]",
            "[1, 2, 3, 4, 5, 6, 7, 8]",
            "[,1,2,3,4,5,6,7,8]",
            "[-1,2,3,4,5,6,7,8]",
            "[1.5,2,3,4,5,6,7,8]",
            "[1,2,3,4,5,6,7,8,null]",
            "[1,2,3,4,5,6,7]",
            "[]",
            "[",
            "\"[1,2,3,4,5,6,7,8]\"",
            "[[1,2,3,4,5,6,7,[1,2,3,4,5,6,7,8]]",
        ] {
            of(odd, odd.len() + 4);
        }
    }

    /// Any text comes back, made of parts that look like lists.
    #[test]
    fn whatever_it_is_comes_back() {
        let parts = [
            "[",
            "]",
            ",",
            "0",
            "7",
            "25",
            "256",
            "[1,2,3,4,5,6,7,8]",
            "\"",
            "{",
            "é",
        ];
        let mut seed = 1u64;
        for _ in 0..20_000 {
            let mut text = String::new();
            for _ in 0..12 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                text += parts[(seed >> 40) as usize % parts.len()];
            }
            let back = unpack(&pack(text.as_bytes())).unwrap();
            assert_eq!(String::from_utf8(back).unwrap(), text);
        }
    }

    #[test]
    fn what_is_cut_off_is_refused() {
        let packed = pack(b"{\"key\":[1,2,3,4,5,6,7,8,9]}");
        // (At the end of a part it can't be seen here; what is left isn't
        // JSON then, and the file has a checksum.)
        let whole = (0..packed.len()).filter(|n| unpack(&packed[..*n]).is_some());
        assert_eq!(whole.collect::<Vec<_>>(), [0, 8, 18]);
        assert!(unpack(&[0xff; 12]).is_none());
    }
}
