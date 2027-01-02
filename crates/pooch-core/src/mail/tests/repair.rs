//! Files that are damaged, can't be read or can't be written for a while:
//! what goes on then, and what is said.

use super::desk::Desk;
use super::findings::{a_desk, were, who};
use super::screens::{disk, view};
use super::*;
use crate::error::CoreError;

/// A copy from this morning looks whole and isn't: what came since is gone
/// without a word. So nobody is told to put one back.
#[test]
fn nobody_is_told_to_put_a_copy_back() {
    let e = CoreError::Private(PrivateTrouble::Damaged);
    assert!(e.action().starts_with("Start anew."), "{}", e.action());
    assert!(!e.action().contains("copy") && !e.action().contains("back"));
}
