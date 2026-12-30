//! Randomness from the operating system (`getrandom`), for keys, invite
//! secrets and challenges. Nothing else in Pooch reads randomness for
//! security purposes.

/// The operating system could not provide randomness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RandomError;

impl core::fmt::Display for RandomError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the operating system did not provide random numbers")
    }
}

impl std::error::Error for RandomError {}

/// `N` random bytes.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], RandomError> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|_| RandomError)?;
    Ok(out)
}

/// Overwrites a secret that isn't needed any more (spike 17). As good as
/// it gets without unsafe code: `black_box` keeps the compiler from
/// leaving the write out because nobody reads it. It can't reach copies
/// the system made, such as in swap.
pub fn wipe(secret: &mut [u8]) {
    secret.fill(0);
    core::hint::black_box(secret);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wiped_secret_is_gone() {
        let mut s = [7u8; 16];
        wipe(&mut s);
        assert_eq!(s, [0; 16]);
    }

    #[test]
    fn bytes_differ() {
        let a = random_bytes::<32>().unwrap();
        let b = random_bytes::<32>().unwrap();
        assert_ne!(a, b);
    }
}
