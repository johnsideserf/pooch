//! For tests that need to invite somebody: a community's owner has to save
//! their recovery code first (spike 17).

#![allow(clippy::unwrap_used)]

use pooch_client::Client;

/// The owner of the only community of `c` saves the recovery code, before
/// the community runs.
pub fn save_code(c: &Client) {
    let code = c.new_owners_code(None).unwrap().text();
    let answers = [0, 5].map(|n| (n, code.group(n)));
    c.new_owners_code_saved(None, &answers).unwrap();
}
