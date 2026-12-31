//! What the conflict rules say about one entry.
//!
//! Both sets of rules use it: permissions (`pooch-auth`, protocol-outline
//! §5.4), where concurrent removals can form circles, and identity chains
//! (`pooch-identity`, §4.1), where they can't.

/// The outcome for one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Label<R> {
    /// Valid.
    In,
    /// Part of a mutual removal: stands, with an effect of its own.
    Contested,
    /// Invalid, with the reason.
    Out(R),
}

impl<R> Label<R> {
    /// `In` or `Contested`: the entry takes effect.
    pub fn is_effective(&self) -> bool {
        matches!(self, Label::In | Label::Contested)
    }
}
