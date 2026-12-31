//! What a community's store takes on the stack.

use std::mem::size_of;

use pooch_auth::MembershipView;
use pooch_log::CommunityStore;

/// The store is moved about by value, several times over in one function of
/// the app, and without optimisation each of those has its own place on the
/// stack. When a view was some kilobytes, the desktop app's threads ran out
/// of theirs. (Now they are 744 and 1,624 bytes on Linux; with 2,896 and
/// 6,664 it was too much.)
#[test]
fn a_store_is_small_enough_to_be_moved_about() {
    let (view, store) = (size_of::<MembershipView>(), size_of::<CommunityStore>());
    println!("view {view}, store {store}");
    assert!(view <= 1024, "{view}");
    assert!(store <= 2048, "{store}");
}
