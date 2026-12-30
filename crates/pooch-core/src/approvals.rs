//! Agent approvals (spike 7; protocol-outline §11.5).
//!
//! An agent that wants to do something its owner should OK first asks:
//! [`MemberCore::request_approval`] posts an `approval_request` with the
//! hash of the **exact action** ([`action_hash`]), a summary in plain
//! words, the approvers (the agent's owner; with `admin`, admins too) and
//! an expiry. The request shows as a card with Approve and Deny buttons
//! for the approvers only; [`MemberCore::answer_approval`] posts the
//! answer.
//!
//! The agent's daemon releases the action only through
//! [`MemberCore::take_approval`]: it recomputes the hash from the action
//! it is about to run, finds the request with that hash, checks the
//! outcome (validated by `pooch-log`: right approver, same hash, answered
//! before the expiry) and the expiry by its own clock, and **consumes**
//! the approval, remembering it in `approvals_used.json` so the same
//! approval can't release the action twice.

use std::collections::BTreeSet;
use std::path::Path;

use pooch_log::{ApprovalState, ApprovalView};
use pooch_store::files::{Privacy, read_optional, write_atomic};
use pooch_wire::body::{ApprovalRequest, ApprovalResponse, Body, Role};
use pooch_wire::{EntryId, Hash, IdentityId, LogId};

use crate::error::CoreError;
use crate::member::MemberCore;
use crate::outbox::OutboxState;
use crate::send::{Draft, Posted};

/// The hash of an exact action: BLAKE3 over a fixed prefix and the
/// action's canonical text (whatever the agent will run, byte for byte).
pub fn action_hash(action: &str) -> Hash {
    let mut b = b"pooch-action-v1\0".to_vec();
    b.extend_from_slice(action.as_bytes());
    pooch_crypto::hash_blake3(&b)
}

/// What [`MemberCore::take_approval`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Approved: go ahead (this approval is now used up).
    Approved {
        /// Who approved.
        by: IdentityId,
    },
    /// Denied.
    Denied {
        /// Who denied.
        by: IdentityId,
    },
    /// No answer yet.
    Pending,
    /// Asked, but not sent yet (offline or keys not ready).
    NotSent,
    /// Nobody answered in time.
    Expired,
    /// This approval was already used once.
    Used,
    /// It was approved, but whoever did can't approve any more, or the
    /// device it was done on was removed. It counts for nothing.
    Withdrawn {
        /// Who had approved.
        by: IdentityId,
    },
}

fn used_path(dir: &Path) -> std::path::PathBuf {
    dir.join("approvals_used.json")
}

fn read_used(dir: &Path) -> Result<BTreeSet<String>, CoreError> {
    let p = used_path(dir);
    match read_optional(&p)? {
        None => Ok(BTreeSet::new()),
        Some(b) => serde_json::from_slice(&b).map_err(|e| CoreError::corrupt(&p, &e.to_string())),
    }
}

impl MemberCore {
    /// An agent asks for approval of `action` (its exact text) in `log`,
    /// with a plain `summary`, answerable until `expires_at` (ms). The
    /// approvers are the agent's owner and, with `admin`, the community's
    /// admins.
    pub fn request_approval(
        &mut self,
        log: LogId,
        action: &str,
        summary: &str,
        expires_at: u64,
        admin: bool,
    ) -> Result<Posted, CoreError> {
        let me = self.identity();
        let state = self.store().membership().state();
        let owner = state.agents.get(&me).map(|a| a.owner).ok_or_else(|| {
            CoreError::Cannot(
                "Only an approved agent can ask for approval.".into(),
                "Ask your owner to approve this agent first.",
            )
        })?;
        let summary = summary.trim();
        if summary.is_empty() || summary.chars().count() > pooch_log::MAX_SUMMARY_CHARS {
            return Err(CoreError::Cannot(
                "Say what the action is in a sentence (up to 500 characters).".into(),
                "Write a short summary of the action.",
            ));
        }
        let body = Body::ApprovalRequest(ApprovalRequest {
            action_hash: action_hash(action),
            summary: summary.into(),
            approvers: vec![owner],
            admin,
            expires_at,
        });
        self.queue(log, Draft::Approval(body))
    }

    /// Approval requests in `log`, oldest first, with their outcome.
    pub fn approvals(&self, log: &LogId) -> Vec<ApprovalView> {
        self.view(log).map(|v| v.approvals).unwrap_or_default()
    }

    /// True if you may answer `req` (named approver, or an admin when it
    /// allows admins).
    pub fn may_answer(&self, req: &ApprovalView) -> bool {
        let me = self.identity();
        req.approvers.contains(&me)
            || (req.admin && self.store().membership().state().role(&me) >= Some(Role::Admin))
    }

    /// Approves (`true`) or denies a request in `log`.
    pub fn answer_approval(
        &mut self,
        log: LogId,
        request: EntryId,
        approve: bool,
    ) -> Result<Posted, CoreError> {
        let Some(req) = self.approvals(&log).into_iter().find(|v| v.id == request) else {
            return Err(CoreError::NotFound(
                "There's no approval request like that here.".into(),
            ));
        };
        if !self.may_answer(&req) {
            return Err(CoreError::NotAllowed(
                "Only the agent's owner (or, if it asked them, an admin) can answer this.".into(),
            ));
        }
        if req.expired((self.clock)()) {
            return Err(CoreError::Cannot(
                "This request has expired.".into(),
                "The agent can ask again.",
            ));
        }
        if !matches!(req.state, ApprovalState::Pending) {
            return Err(CoreError::Cannot(
                "This request was already answered.".into(),
                "Nothing to do.",
            ));
        }
        let body = Body::ApprovalResponse(ApprovalResponse {
            request,
            action_hash: req.action_hash,
            approve,
        });
        self.queue(log, Draft::Approval(body))
    }

    /// Whether whoever approved could still do so: a member and, unless
    /// named, an admin, on a device that is still theirs. A stolen phone's
    /// "yes" must not outlive the phone.
    fn still_approver(&self, req: &ApprovalView, by: &IdentityId, response: &EntryId) -> bool {
        let Some(e) = self.store().get(response) else {
            return false;
        };
        let e = e.entry();
        let view = self.store().membership();
        let state = view.state();
        state.is_member(by)
            && !view.removed_since(by, &e.auth_heads)
            && view.device_valid_at(by, &e.device, &view.heads())
            && (req.approvers.contains(by) || (req.admin && state.role(by) >= Some(Role::Admin)))
    }

    /// The agent's daemon, about to run `action`: is it approved? An
    /// approval is used up the first time this returns
    /// [`Outcome::Approved`].
    pub fn take_approval(
        &mut self,
        log: &LogId,
        action: &str,
        now_ms: u64,
    ) -> Result<Outcome, CoreError> {
        let me = self.identity();
        let hash = action_hash(action);
        let mine: Vec<ApprovalView> = self
            .approvals(log)
            .into_iter()
            .filter(|v| v.author == me && v.action_hash == hash)
            .collect();
        let Some(req) = mine.last() else {
            let queued = self.outbox().items().any(|i| {
                i.log == *log
                    && !matches!(i.state, OutboxState::Sent(_))
                    && matches!(&i.body, Body::ApprovalRequest(r) if r.action_hash == hash)
            });
            return if queued {
                Ok(Outcome::NotSent)
            } else {
                Err(CoreError::NotFound(
                    "This agent hasn't asked for approval of that action here.".into(),
                ))
            };
        };
        let dir = self.profile().dir().to_path_buf();
        let mut used = read_used(&dir)?;
        let key = req.id.to_hex();
        if used.contains(&key) {
            return Ok(Outcome::Used);
        }
        match req.state {
            ApprovalState::Denied { by, .. } => Ok(Outcome::Denied { by }),
            _ if req.expired(now_ms) => Ok(Outcome::Expired),
            ApprovalState::Pending => Ok(Outcome::Pending),
            ApprovalState::Approved { by, response }
                if !self.still_approver(req, &by, &response) =>
            {
                Ok(Outcome::Withdrawn { by })
            }
            ApprovalState::Approved { by, .. } => {
                used.insert(key);
                let json = serde_json::to_vec_pretty(&used)
                    .map_err(|e| CoreError::corrupt(used_path(&dir), &e.to_string()))?;
                write_atomic(&used_path(&dir), &json, Privacy::OwnerOnly)?;
                Ok(Outcome::Approved { by })
            }
        }
    }
}
