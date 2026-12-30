//! Approval requests and responses (spike 7; protocol-outline §11.5).
//!
//! An agent that wants to do something its owner should OK first posts an
//! `approval_request` naming the **hash of the exact action**, a summary
//! in plain words, who may answer and when the request expires. An
//! approver answers with an `approval_response` repeating the hash.
//!
//! The rules, the same for plaintext entries (at insert) and sealed ones
//! (when the view opens them):
//!
//! - a request must come from an agent and name at least one approver
//!   (at most [`MAX_APPROVERS`]), with a summary of 1 to
//!   [`MAX_SUMMARY_CHARS`] characters;
//! - a response must come after its request in the same log, from one of
//!   the named approvers (or, if the request allows it, from an admin or
//!   the owner, by their role at the response's `auth_heads`), repeat the
//!   request's action hash exactly, and be written no later than the
//!   expiry by its author's clock.
//!
//! The outcome: **any valid "deny" wins**; otherwise the first valid
//! "approve" in display order approves. A response can't be moved to
//! another request (it names the request, and the signature covers it);
//! the agent's daemon additionally releases each approval only once (see
//! `pooch-mcp`), so a replayed `get_approval` can't run an action twice.

use pooch_wire::body::{ApprovalRequest, ApprovalResponse, Role};
use pooch_wire::{EntryId, Hash, IdentityId};

use crate::error::Invalid;

/// The most approvers one request may name.
pub const MAX_APPROVERS: usize = 16;
/// The longest summary, in characters.
pub const MAX_SUMMARY_CHARS: usize = 500;

/// Where a request stands, from the responses seen so far. Expiry is the
/// reader's to judge, with its own clock: see [`ApprovalView::expires_at`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalState {
    /// No valid answer yet.
    Pending,
    /// Approved.
    Approved {
        /// Who approved.
        by: IdentityId,
        /// The response entry.
        response: EntryId,
    },
    /// Denied (a deny beats any approval).
    Denied {
        /// Who denied.
        by: IdentityId,
        /// The response entry.
        response: EntryId,
    },
}

/// A request as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalView {
    /// The request entry.
    pub id: EntryId,
    /// The agent asking.
    pub author: IdentityId,
    /// When it asked (its clock).
    pub ts: u64,
    /// What it wants to do.
    pub summary: String,
    /// The exact action's hash.
    pub action_hash: Hash,
    /// Who may answer.
    pub approvers: Vec<IdentityId>,
    /// Admins (and the owner) may answer too.
    pub admin: bool,
    /// After this (ms) answers don't count.
    pub expires_at: u64,
    /// The outcome so far.
    pub state: ApprovalState,
}

/// The rule for a request.
pub fn request_rule(req: &ApprovalRequest, author_is_agent: bool) -> Result<(), Invalid> {
    let n = req.summary.chars().count();
    if !author_is_agent
        || req.approvers.is_empty()
        || req.approvers.len() > MAX_APPROVERS
        || n == 0
        || n > MAX_SUMMARY_CHARS
    {
        return Err(Invalid::BadRequest);
    }
    Ok(())
}

/// The rule for a response to `req` by `author` (with `role` at the
/// response's `auth_heads`), written at `ts` by its author's clock.
pub fn response_rule(
    req: &ApprovalRequest,
    resp: &ApprovalResponse,
    author: &IdentityId,
    role: Option<Role>,
    ts: u64,
) -> Result<(), Invalid> {
    let named = req.approvers.contains(author);
    let as_admin = req.admin && role >= Some(Role::Admin);
    if !named && !as_admin {
        return Err(Invalid::NotApprover);
    }
    if resp.action_hash != req.action_hash {
        return Err(Invalid::ActionMismatch);
    }
    if ts > req.expires_at {
        return Err(Invalid::Expired);
    }
    Ok(())
}

impl ApprovalView {
    /// A fresh view of a request, pending.
    pub(crate) fn new(id: EntryId, author: IdentityId, ts: u64, req: &ApprovalRequest) -> Self {
        ApprovalView {
            id,
            author,
            ts,
            summary: req.summary.clone(),
            action_hash: req.action_hash,
            approvers: req.approvers.clone(),
            admin: req.admin,
            expires_at: req.expires_at,
            state: ApprovalState::Pending,
        }
    }

    /// Applies a valid response, in display order.
    pub(crate) fn answer(&mut self, by: IdentityId, response: EntryId, approve: bool) {
        match (&self.state, approve) {
            (ApprovalState::Denied { .. }, _) => {}
            (_, false) => self.state = ApprovalState::Denied { by, response },
            (ApprovalState::Pending, true) => self.state = ApprovalState::Approved { by, response },
            (ApprovalState::Approved { .. }, true) => {}
        }
    }

    /// True if answers no longer count at `now_ms`.
    pub fn expired(&self, now_ms: u64) -> bool {
        now_ms > self.expires_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(n: u8) -> Hash {
        Hash([n; 32])
    }

    fn req() -> ApprovalRequest {
        ApprovalRequest {
            action_hash: h(9),
            summary: "Delete branch".into(),
            approvers: vec![h(1)],
            admin: false,
            expires_at: 1_000,
        }
    }

    fn resp(hash: Hash) -> ApprovalResponse {
        ApprovalResponse {
            request: h(7),
            action_hash: hash,
            approve: true,
        }
    }

    #[test]
    fn requests_come_from_agents_with_approvers() {
        assert_eq!(request_rule(&req(), true), Ok(()));
        assert_eq!(request_rule(&req(), false), Err(Invalid::BadRequest));
        let none = ApprovalRequest {
            approvers: vec![],
            ..req()
        };
        assert_eq!(request_rule(&none, true), Err(Invalid::BadRequest));
    }

    #[test]
    fn wrong_approver_wrong_hash_and_late_answers_fail() {
        let r = req();
        assert_eq!(response_rule(&r, &resp(h(9)), &h(1), None, 500), Ok(()));
        assert_eq!(
            response_rule(&r, &resp(h(9)), &h(2), Some(Role::Admin), 500),
            Err(Invalid::NotApprover)
        );
        assert_eq!(
            response_rule(&r, &resp(h(8)), &h(1), None, 500),
            Err(Invalid::ActionMismatch)
        );
        assert_eq!(
            response_rule(&r, &resp(h(9)), &h(1), None, 1_001),
            Err(Invalid::Expired)
        );
        let admins = ApprovalRequest { admin: true, ..r };
        assert_eq!(
            response_rule(&admins, &resp(h(9)), &h(2), Some(Role::Admin), 500),
            Ok(())
        );
        assert_eq!(
            response_rule(&admins, &resp(h(9)), &h(2), Some(Role::Mod), 500),
            Err(Invalid::NotApprover)
        );
    }

    #[test]
    fn a_deny_beats_approvals() {
        let mut v = ApprovalView::new(h(7), h(5), 0, &req());
        v.answer(h(1), h(20), true);
        assert!(matches!(v.state, ApprovalState::Approved { .. }));
        v.answer(h(2), h(21), false);
        assert!(matches!(v.state, ApprovalState::Denied { by, .. } if by == h(2)));
        v.answer(h(1), h(22), true);
        assert!(matches!(v.state, ApprovalState::Denied { .. }));
        assert!(v.expired(1_001));
        assert!(!v.expired(1_000));
    }
}
