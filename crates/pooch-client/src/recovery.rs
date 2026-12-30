//! Recovery codes (spike 17), for an app and the commands. What they can do
//! is in `pooch-identity`, how a device handles them in
//! `pooch_core::recovery`.
//!
//! A code is a [`RecoveryCode`] or a [`CodeText`], never a `String`: neither
//! prints itself in a debug line, both are overwritten when dropped, and
//! neither can be serialized, so none gets into an event, a log or what an
//! agent sees by accident.

use std::time::{Duration, Instant};

use pooch_core::CoreError;
use pooch_core::member::MemberCore;
use pooch_core::net::{Begun, recover_begin, recover_finish};
pub use pooch_core::recovery::{Change, CodeReplacement, CodeStatus, OldDevice, Outlook, Undo};
use pooch_core::recovery::{Recovery, read_address};
use pooch_store::paths;
use pooch_wire::EntryId;

pub use pooch_auth::{CODE_GROUPS, CodeError, CodeText, RecoveryCode};

use crate::{Client, ClientError, Community, CommunityInfo, JOIN_WAIT, Session, Typed};

/// The code and where to use it, to be written down.
#[derive(Debug)]
pub struct CodeSheet {
    /// The code.
    pub code: CodeText,
    /// The address of the community's server ([`read_address`] reads it).
    /// Not secret, and says nothing about you.
    pub address: String,
    /// Two groups of the code, from 0, to ask back.
    pub ask: [usize; 2],
}

/// What [`Client::recover`] found.
#[derive(Debug)]
pub enum Recovering {
    /// The code is good. Nothing has changed yet.
    Ready(Box<Recover>),
    /// An earlier try on this device had worked, but the answer got lost.
    Done(Community),
}

/// A recovery waiting for your decision.
#[derive(Debug)]
pub struct Recover {
    client: Client,
    recovery: Recovery,
}

/// The code somebody typed ([`RecoveryCode::parse`] or
/// [`RecoveryCode::read_line`]), or what is wrong with it.
pub fn code_or_why(typed: Result<RecoveryCode, CodeError>) -> Result<RecoveryCode, ClientError> {
    typed.map_err(|e| {
        CoreError::Recovery(
            "recovery.typo",
            e.to_string(),
            "Compare it with what you wrote down, group by group. Nothing was sent.",
        )
        .into()
    })
}

/// The code that waits in `core` to be saved, for a command that works with
/// the core directly.
pub fn sheet(core: &mut MemberCore) -> Result<CodeSheet, ClientError> {
    let code = core.code_to_save()?;
    Ok(CodeSheet {
        code: code.text(),
        address: core.address_to_write_down(),
        ask: MemberCore::code_questions()?,
    })
}

impl Community {
    /// Where you stand with your recovery code here.
    pub async fn code_status(&self) -> Result<CodeStatus, ClientError> {
        self.try_call(|a| Ok(a.s.core.code_status()?)).await
    }

    /// Whether you're the owner, who must save a code before inviting
    /// people.
    pub async fn code_is_a_must(&self) -> Result<bool, ClientError> {
        self.call(|a| a.s.core.is_owner()).await
    }

    /// The code that waits to be saved, for the one screen that shows it.
    pub async fn code_sheet(&self) -> Result<CodeSheet, ClientError> {
        self.try_call(|a| sheet(&mut a.s.core)).await
    }

    /// You saved the code, and prove it with the groups that were asked
    /// ([`CodeSheet::ask`]). It is deleted from this device. An owner's
    /// community has to hear of it before anybody can be invited:
    /// [`Community::wait_code_heard`].
    pub async fn confirm_code(
        &self,
        answers: Vec<(usize, impl Into<Typed>)>,
    ) -> Result<(), ClientError> {
        let answers: Vec<(usize, Typed)> =
            answers.into_iter().map(|(n, s)| (n, s.into())).collect();
        self.try_call(move |a| {
            let answers: Vec<_> = answers.iter().map(|(n, s)| (*n, s.as_str())).collect();
            a.s.core.confirm_code(&answers)?;
            a.look_at_code()?;
            Ok(())
        })
        .await
    }

    /// You don't want a code. It is deleted, and there can't be another.
    pub async fn skip_code(&self) -> Result<(), ClientError> {
        self.try_call(|a| {
            a.s.core.skip_code()?;
            a.look_at_code()?;
            Ok(())
        })
        .await
    }

    /// Asks the community to replace your code with a new one, using the old
    /// one. **Until it has, the old code is the one that works:**
    /// [`Community::code_replacement`] says where that stands, and
    /// [`Community::wait_code_replaced`] waits for it. Only then does the
    /// new one wait to be saved ([`Community::code_sheet`]).
    pub async fn replace_code(&self, old: RecoveryCode) -> Result<(), ClientError> {
        self.try_call(move |a| {
            a.s.core.replace_code(&old)?;
            a.look_at_code()?;
            Ok(())
        })
        .await
    }

    /// What became of the last [`Community::replace_code`].
    pub async fn code_replacement(&self) -> Result<CodeReplacement, ClientError> {
        self.try_call(|a| Ok(a.s.core.code_replacement()?)).await
    }

    /// Waits up to `limit` until the community has answered a
    /// [`Community::replace_code`]. [`CodeReplacement::Waiting`] if it
    /// hasn't: Pooch goes on asking while it is open and connected.
    pub async fn wait_code_replaced(
        &self,
        limit: Duration,
    ) -> Result<CodeReplacement, ClientError> {
        let until = Instant::now() + limit;
        loop {
            let now = self.code_replacement().await?;
            if now != CodeReplacement::Waiting || Instant::now() >= until {
                return Ok(now);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// What your devices changed in this community, latest first by their
    /// clocks, each with whether you can undo it. To look through after a
    /// recovery, or at any time.
    pub async fn my_changes(&self) -> Result<Vec<(Change, Undo)>, ClientError> {
        self.call(|a| a.s.core.my_changes()).await
    }

    /// Undoes one of them ([`Undo::Can`]) with the ordinary action that does
    /// the opposite, and the role you have now.
    pub async fn undo_change(&self, change: EntryId) -> Result<(), ClientError> {
        self.try_call(move |a| {
            a.s.core.undo(&change)?;
            Ok(())
        })
        .await
    }
}

impl Client {
    /// The address of a community this computer knows.
    pub fn address_of(&self, which: Option<&str>) -> Result<String, ClientError> {
        let me = self.created(which)?.me_dir;
        Ok(pooch_core::recovery::address_in(&me)?)
    }

    /// Uses a recovery code for the community at `address` (what was
    /// written down, or any invite link to it): proves it, and tells what
    /// using it would change. If you're in that community on this computer,
    /// it must not be open. Somebody who was removed there needs an invite
    /// link that was made since.
    pub async fn recover(
        &self,
        address: &str,
        code: &RecoveryCode,
    ) -> Result<Recovering, ClientError> {
        let server = read_address(address)?;
        match recover_begin(self.data_dir(), server, address, code, JOIN_WAIT).await? {
            Begun::Done(s) => Ok(Recovering::Done(self.recovered(*s))),
            Begun::Ready(r) => Ok(Recovering::Ready(Box::new(Recover {
                client: self.clone(),
                recovery: *r,
            }))),
        }
    }

    fn recovered(&self, s: Session) -> Community {
        let id = s.core.store().community().to_hex();
        let info = CommunityInfo {
            name: s.core.profile().config.community_name.clone(),
            hosted_here: paths::host_dir(self.data_dir(), &id)
                .join("profile.json")
                .exists(),
            member_here: true,
            id,
        };
        Community::spawn(s, info, self.clone())
    }

    /// The code of a new community's owner, before the community runs, to
    /// show it once. [`crate::Host`] makes no invite links until
    /// [`Client::new_owners_code_saved`] or [`Community::confirm_code`].
    pub fn new_owners_code(&self, which: Option<&str>) -> Result<RecoveryCode, ClientError> {
        Ok(self.created(which)?.code_to_save()?)
    }

    /// The owner has saved it, and proves it with two of its groups.
    pub fn new_owners_code_saved(
        &self,
        which: Option<&str>,
        answers: &[(usize, &str)],
    ) -> Result<(), ClientError> {
        Ok(self.created(which)?.code_saved(answers)?)
    }

    fn created(&self, which: Option<&str>) -> Result<pooch_core::setup::Created, ClientError> {
        let c = self.find(which)?;
        Ok(pooch_core::setup::Created {
            community: pooch_core::profile::parse_hash(&c.id).unwrap_or_default(),
            host_dir: paths::host_dir(self.data_dir(), &c.id),
            me_dir: paths::me_dir(self.data_dir(), &c.id),
        })
    }
}

impl Recover {
    /// What will change, and what your devices did.
    pub fn outlook(&self) -> Result<Outlook, ClientError> {
        Ok(self.recovery.outlook()?)
    }

    /// Does it. This device is your only one there afterwards, and the next
    /// code waits on it to be saved.
    pub async fn go(self, device_name: &str) -> Result<Community, ClientError> {
        let s = recover_finish(self.recovery, device_name, JOIN_WAIT).await?;
        Ok(self.client.recovered(s))
    }
}
