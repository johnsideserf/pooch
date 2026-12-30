//! Recovery codes for an app with a window (spike 17): where you stand and
//! what your devices changed as plain data, the words for the file, and the
//! event when any of it changes. What is done is in [`crate::recovery`].
//!
//! No code is in any type here that can be printed or serialized. The one
//! that comes from the window is a [`Typed`], which can only be read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use pooch_core::member::AuthState;
use pooch_core::recovery::{read_address, wipe};
use serde::{Deserialize, Serialize};

use crate::convert::{hex, parse_id, role};
use crate::devices::LAST_TIME;
use crate::files::blocking;
use crate::recovery::{
    Change, CodeReplacement, CodeSheet, CodeStatus, Outlook, Recover, RecoveryCode, Undo,
    code_or_why,
};
use crate::types::{Event, Role};
use crate::{Actor, Client, ClientError, Community};

/// Without a connection there is nobody to hear of a saved code. This long
/// is left for one that is just coming up.
const STILL_AWAY: Duration = Duration::from_secs(2);

/// Counts every [`CodeInfo`] in this run of Pooch.
static TURN: AtomicU64 = AtomicU64::new(1);

/// Something typed or pasted that is a recovery code or a part of one. It
/// doesn't print itself and is overwritten when dropped.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct Typed(String);

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Typed(..)")
    }
}

impl Drop for Typed {
    fn drop(&mut self) {
        wipe(&mut std::mem::take(&mut self.0).into_bytes());
    }
}

impl From<String> for Typed {
    fn from(s: String) -> Typed {
        Typed(s)
    }
}

impl Typed {
    /// What was typed.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The code it is, or what is wrong with it. Asks nobody.
    pub fn code(&self) -> Result<RecoveryCode, ClientError> {
        code_or_why(RecoveryCode::parse(&self.0))
    }
}

/// [`CodeStatus`] as an app gets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeStanding {
    /// An agent, which has no code.
    None,
    /// It is on this device, and you haven't saved it.
    Waiting,
    /// You joined or used your code here, and the new one can be shown once
    /// this device has caught up.
    OnItsWay,
    /// You said here that you saved it.
    Saved,
    /// You said here that you don't want it.
    Skipped,
    /// It was made on another device, which knows more.
    Elsewhere,
}

impl From<CodeStatus> for CodeStanding {
    fn from(s: CodeStatus) -> CodeStanding {
        match s {
            CodeStatus::None => CodeStanding::None,
            CodeStatus::Waiting => CodeStanding::Waiting,
            CodeStatus::OnItsWay => CodeStanding::OnItsWay,
            CodeStatus::Saved => CodeStanding::Saved,
            CodeStatus::Skipped => CodeStanding::Skipped,
            CodeStatus::Elsewhere => CodeStanding::Elsewhere,
        }
    }
}

/// A new code that was asked for and isn't yours (yet).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Replacing {
    /// The community hasn't taken it: the old one is the one that works.
    Waiting,
    /// It didn't take it. Known until Pooch is closed.
    Refused,
}

/// Where you stand with your recovery code in a community. Never the code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeInfo {
    /// Where it is, and what you said about it.
    pub status: CodeStanding,
    /// You're the owner: nobody can be invited before you've saved it.
    pub must: bool,
    /// False only while you're the owner, have saved the code, and the
    /// community hasn't heard of that: until then it makes no invite links.
    pub heard: bool,
    /// What became of the last replacement, if it isn't settled well.
    pub replacing: Option<Replacing>,
    /// Counts up with every change: of two of these, the one with the
    /// higher number is the newer one, whichever came in first.
    pub turn: u64,
}

/// What an open community last said about your code.
#[derive(Debug)]
pub(crate) struct CodeWatch {
    last: Option<CodeInfo>,
    /// The community has heard that the owner saved it.
    heard: bool,
    replaced: CodeReplacement,
    /// The membership log changed since the last look.
    pub(crate) due: bool,
}

impl CodeWatch {
    pub(crate) fn new() -> CodeWatch {
        CodeWatch {
            last: None,
            heard: false,
            replaced: CodeReplacement::None,
            due: true,
        }
    }
}

impl Actor {
    fn server_heard(&self) -> bool {
        *self.s.core.auth() == AuthState::Ready && self.s.core.code_heard()
    }

    /// Looks where you stand, and tells the app if that has changed.
    pub(crate) fn look_at_code(&mut self) -> Result<CodeInfo, ClientError> {
        self.code.due = false;
        let status = CodeStanding::from(self.s.core.code_status()?);
        let replaced = self.s.core.replacement_so_far();
        self.code.replaced = replaced;
        let must = self.s.core.is_owner();
        let saved = must && status == CodeStanding::Saved;
        self.code.heard = saved && (self.code.heard || self.server_heard());
        let mut now = CodeInfo {
            status,
            must,
            heard: !saved || self.code.heard,
            replacing: match replaced {
                CodeReplacement::Waiting => Some(Replacing::Waiting),
                CodeReplacement::Refused => Some(Replacing::Refused),
                CodeReplacement::None | CodeReplacement::Taken => None,
            },
            turn: self.code.last.map_or(0, |c| c.turn),
        };
        if self.code.last != Some(now) {
            now.turn = TURN.fetch_add(1, Ordering::Relaxed);
            // (The first look says nothing new.)
            if self.code.last.replace(now).is_some() {
                self.emit(Event::Code { code: now });
            }
        }
        Ok(now)
    }

    /// After everything that happens: looks again if it may matter for the
    /// code. Cheap if not.
    pub(crate) fn watch_code(&mut self) {
        let unheard = self.code.last.is_some_and(|c| !c.heard);
        if self.code.due
            || self.s.core.replacement_so_far() != self.code.replaced
            || (unheard && self.server_heard())
        {
            // (Whoever asks for the code is told what is wrong with it.)
            let _ = self.look_at_code();
        }
    }
}

/// Something one of your devices did in the community.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnChange {
    /// To undo it by ([`Community::undo_by_id`]).
    pub id: String,
    /// By that device's clock (ms), which can be wrong.
    pub when: u64,
    /// `device-3fa2c1`.
    pub by: String,
    /// In plain words.
    pub what: String,
}

impl From<Change> for OwnChange {
    fn from(c: Change) -> OwnChange {
        OwnChange {
            id: hex(&c.id),
            when: c.when.min(LAST_TIME),
            by: c.by,
            what: c.what,
        }
    }
}

/// [`Undo`] as an app gets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UndoState {
    /// You can undo it.
    Can,
    /// Somebody changed it since.
    Changed,
    /// Not with your role.
    NotYou {
        /// Why.
        why: String,
    },
    /// Nothing does the opposite.
    Never {
        /// What there is instead.
        instead: String,
    },
}

impl From<Undo> for UndoState {
    fn from(u: Undo) -> UndoState {
        match u {
            Undo::Can => UndoState::Can,
            Undo::Changed => UndoState::Changed,
            Undo::NotYou(why) => UndoState::NotYou { why },
            Undo::Never(instead) => UndoState::Never {
                instead: instead.into(),
            },
        }
    }
}

/// A change with whether you can undo it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyChange {
    /// The change.
    pub change: OwnChange,
    /// Whether, with the role you have now.
    pub undo: UndoState,
}

/// A device that is signed out by a recovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingDevice {
    /// `device-3fa2c1`.
    pub id: String,
    /// When it was added (ms); `None` for the first one.
    pub added: Option<u64>,
}

/// What using a code would do, before it does anything ([`Outlook`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverOutlook {
    /// The community's name.
    pub community: String,
    /// Your name there, if you chose one.
    pub name: Option<String>,
    /// `None` if you were removed: you come back as an ordinary member.
    pub role: Option<Role>,
    /// The devices that go.
    pub devices: Vec<OutgoingDevice>,
    /// How many more there are.
    pub more_devices: u32,
    /// What your devices changed, latest first.
    pub changes: Vec<OwnChange>,
    /// How many more there are.
    pub more_changes: u32,
}

impl From<Outlook> for RecoverOutlook {
    fn from(o: Outlook) -> RecoverOutlook {
        RecoverOutlook {
            community: o.community,
            name: o.name,
            role: o.role.map(role),
            devices: o
                .devices
                .into_iter()
                .map(|d| OutgoingDevice {
                    id: d.id,
                    added: d.added.map(|ts| ts.min(LAST_TIME)),
                })
                .collect(),
            more_devices: o.more_devices,
            changes: o.changes.into_iter().map(OwnChange::from).collect(),
            more_changes: o.more_changes,
        }
    }
}

impl Recover {
    /// [`Recover::outlook`] as plain data.
    pub fn plain_outlook(&self) -> Result<RecoverOutlook, ClientError> {
        Ok(self.outlook()?.into())
    }
}

/// What the saved file says. The app's Copy has the same words
/// (`sheetText` in the desktop app's `recovery.ts`; a test there compares).
fn sheet_text(community: &str, s: &CodeSheet) -> Vec<u8> {
    let lines = [
        "Pooch recovery code for ",
        community,
        "\n",
        s.code.as_str(),
        "\n\nCommunity address (not secret)\n",
        &s.address,
        "\n\nWhoever has the code can take over your account. Keep it like a house key.\n",
    ];
    // At its full size from the start: growing would leave copies behind.
    let mut out = Vec::with_capacity(lines.iter().map(|l| l.len()).sum());
    for l in lines {
        out.extend_from_slice(l.as_bytes());
    }
    out
}

/// What the file is called. A folder in a community's name isn't one.
fn sheet_name(community: &str) -> String {
    let plain: String = community
        .chars()
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .take(48)
        .collect();
    format!("Pooch recovery code for {}.txt", plain.trim())
}

impl Community {
    /// Where you stand with your recovery code. [`Event::Code`] says when
    /// that changes, also by itself.
    pub async fn code_info(&self) -> Result<CodeInfo, ClientError> {
        self.try_call(Actor::look_at_code).await
    }

    /// Waits up to `limit` until the community has heard that its owner
    /// saved the code, so that it makes invite links. Without a connection
    /// it doesn't wait for long. See [`CodeInfo::heard`] for how it went;
    /// Pooch goes on telling the community by itself.
    pub async fn wait_code_heard(&self, limit: Duration) -> Result<CodeInfo, ClientError> {
        let start = Instant::now();
        loop {
            let now = self.code_info().await?;
            let away = self
                .call(|a| {
                    matches!(
                        a.s.core.auth(),
                        AuthState::Offline | AuthState::Refused { .. }
                    )
                })
                .await?;
            let limit = if away { limit.min(STILL_AWAY) } else { limit };
            if now.heard || start.elapsed() >= limit {
                return Ok(now);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Writes the code that waits, with the address, into a new file in
    /// `folder` that nobody else on this computer may read. Returns where
    /// it went. The code still waits: only you know if the file is safe.
    pub async fn save_code_sheet(&self, folder: &Path) -> Result<PathBuf, ClientError> {
        let sheet = self.code_sheet().await?;
        let name = self.info().name.clone();
        let folder = folder.to_path_buf();
        blocking(move || {
            let mut text = sheet_text(&name, &sheet);
            let saved = pooch_files::save::save_private(&folder, &sheet_name(&name), &text);
            wipe(&mut text);
            saved
        })
        .await
    }

    /// [`Community::my_changes`] as plain data.
    pub async fn plain_changes(&self) -> Result<Vec<MyChange>, ClientError> {
        let all = self.my_changes().await?.into_iter();
        Ok(all
            .map(|(change, undo)| MyChange {
                change: change.into(),
                undo: undo.into(),
            })
            .collect())
    }

    /// [`Community::undo_change`] by [`OwnChange::id`].
    pub async fn undo_by_id(&self, change: &str) -> Result<(), ClientError> {
        let id = parse_id(change).ok_or_else(|| {
            ClientError::not_found(
                "That isn't one of the changes.",
                "Look at the list again and pick one there.",
            )
        })?;
        self.undo_change(id).await
    }
}

impl Client {
    /// The ID of the community at `address` (written down, or any invite
    /// link), if you're in it on this computer. [`Client::recover`] needs
    /// that one closed.
    pub fn community_at(&self, address: &str) -> Result<Option<String>, ClientError> {
        let server = read_address(address)?;
        Ok(pooch_core::recovery::community_at(
            self.data_dir(),
            &server,
        )?)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_never_prints_itself_and_says_only_what_is_wrong() {
        let code = RecoveryCode::generate().unwrap().text();
        let part = code.group(0).to_string();
        let typed = Typed::from(code.as_str().to_string());
        assert!(!format!("{typed:?}").contains(&part));
        typed.code().unwrap();
        let mut wrong = code.as_str().to_string();
        let last = if wrong.ends_with('7') { "8" } else { "7" };
        wrong.replace_range(wrong.len() - 1.., last);
        let e = Typed::from(wrong).code().unwrap_err();
        assert_eq!(e.code, "recovery.typo");
        assert!(!format!("{e:?}").contains(&part), "{e:?}");
        assert_eq!(
            Typed::from("1KQ7".to_string()).code().unwrap_err().code,
            "recovery.typo"
        );
    }

    #[test]
    fn a_file_is_named_after_the_community_and_stays_in_its_folder() {
        assert_eq!(sheet_name("Pack"), "Pooch recovery code for Pack.txt");
        assert_eq!(
            sheet_name("../a/b\\c "),
            "Pooch recovery code for .._a_b_c.txt"
        );
        assert!(sheet_name(&"x".repeat(500)).len() < 100);
    }

    #[test]
    fn a_wrong_clock_stays_within_what_can_be_shown() {
        let c = OwnChange::from(Change {
            id: pooch_wire::Hash([7; 32]),
            when: u64::MAX,
            by: "device-3fa2c1".into(),
            what: "banned Ana".into(),
        });
        assert_eq!(c.when, LAST_TIME);
    }
}
