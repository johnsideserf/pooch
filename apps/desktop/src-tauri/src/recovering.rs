//! Recovery codes in the app (spike 17): what [`Backend`] does for the
//! screens that show, check, replace and use one. As thin as the rest: the
//! rules are in the core, and `pooch_client` says how they are used.
//!
//! **A code is in here only on its way through.** It comes from the window as
//! a [`Typed`] and goes to it as a [`ShownSheet`]; neither prints itself. No
//! event, error or setting has one in it.
//!
//! **Getting back in** takes two steps ([`Backend::recover_begin`],
//! [`Backend::recover_finish`]) with a person's decision between them. What
//! the first one found is held here, one at a time, until it is used, or
//! dropped by [`Backend::recover_cancel`], the next try or quitting. The
//! community's folder can only be used once at a time, so if that community
//! is open in the app (a device that another one removed), it is closed
//! meanwhile and opened again when it comes to nothing.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pooch_client::recovery::{CodeSheet, Recover, Recovering};
use pooch_client::{CodeInfo, Community, MyChange, RecoverOutlook, Typed};
use serde::{Serialize, Serializer};
use tokio::sync::{Mutex, watch};

use crate::backend::{Backend, DEVICE_NAME, Saved, Snapshot, UiEvent, tidy_link};
use crate::error::UiError;

/// How long an owner's app waits for the community to hear that the code is
/// saved, so that the invite right after it works.
pub const CODE_HEARD_WAIT: Duration = Duration::from_secs(8);
/// How long commands that are still at work in a community get to end
/// before it is closed.
const LET_GO: Duration = Duration::from_secs(5);

/// The code for the one screen that shows it. Not `Clone`, and its `Debug`
/// has no code in it.
#[derive(Debug)]
pub struct ShownSheet(CodeSheet);

impl Serialize for ShownSheet {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut o = s.serialize_struct("CodeSheet", 3)?;
        o.serialize_field("code", self.0.code.as_str())?;
        o.serialize_field("address", &self.0.address)?;
        o.serialize_field("ask", &self.0.ask)?;
        o.end()
    }
}

/// What came of trying a code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Begun {
    /// The code is good, and nothing has changed yet.
    Ready {
        /// What using it would do.
        outlook: RecoverOutlook,
    },
    /// An earlier try had worked, and only the answer was lost.
    Done {
        /// The community, open.
        community: Box<Snapshot>,
    },
}

/// The one recovery that may be under way.
#[derive(Debug)]
pub(crate) struct Recoveries {
    /// Goes up whenever what is being asked no longer matters.
    turn: watch::Sender<u64>,
    /// Waits for the person's decision. Held locked while the community is
    /// being asked.
    ready: Mutex<Option<Box<Recover>>>,
    /// The community that was open and is closed because of it.
    closed: std::sync::Mutex<Option<String>>,
}

impl Recoveries {
    pub(crate) fn new() -> Recoveries {
        Recoveries {
            turn: watch::Sender::new(0),
            ready: Mutex::default(),
            closed: std::sync::Mutex::default(),
        }
    }

    fn next_turn(&self) -> u64 {
        let mut now = 0;
        self.turn.send_modify(|t| {
            *t += 1;
            now = *t;
        });
        now
    }

    fn closed(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.closed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether `id` must stay closed for now.
    pub(crate) fn keeps_closed(&self, id: &str) -> bool {
        self.closed().as_deref() == Some(id)
    }

    /// The app quits: nothing is asked or held any more. One that is being
    /// done at this moment gets `limit` to end; after that it is the core's
    /// job to find out next time what became of it.
    pub(crate) async fn stop(&self, limit: Duration) {
        self.next_turn();
        if let Ok(mut ready) = tokio::time::timeout(limit, self.ready.lock()).await {
            *ready = None;
        }
    }
}

/// The community didn't answer: the window asks again by itself with the
/// same code (`unreachable` in its `recovery.ts`), or cancels.
fn asks_again(e: &UiError) -> bool {
    matches!(
        e.code.as_str(),
        "net.unreachable" | "net.timeout" | "net.setup"
    )
}

impl Backend {
    /// Where you stand with your code. The event `code` says when that
    /// changes.
    pub async fn code_info(&self, id: &str) -> Result<CodeInfo, UiError> {
        Ok(self.community(id).await?.code_info().await?)
    }

    /// The code that waits to be saved.
    pub async fn code_sheet(&self, id: &str) -> Result<ShownSheet, UiError> {
        Ok(ShownSheet(self.community(id).await?.code_sheet().await?))
    }

    /// Writes it into a new file in `folder`, for this person only.
    pub async fn save_code_sheet(&self, id: &str, folder: &Path) -> Result<Saved, UiError> {
        let path = self.community(id).await?.save_code_sheet(folder).await?;
        Ok(Saved::at(&path))
    }

    /// You saved it, and prove it with two of its parts. For the owner this
    /// answers once the community has heard it, or after
    /// [`CODE_HEARD_WAIT`] with [`CodeInfo::heard`] false.
    pub async fn confirm_code(
        &self,
        id: &str,
        answers: Vec<(usize, Typed)>,
    ) -> Result<CodeInfo, UiError> {
        let c = self.community(id).await?;
        c.confirm_code(answers).await?;
        Ok(c.wait_code_heard(CODE_HEARD_WAIT).await?)
    }

    /// You don't want one. Final.
    pub async fn skip_code(&self, id: &str) -> Result<CodeInfo, UiError> {
        let c = self.community(id).await?;
        c.skip_code().await?;
        Ok(c.code_info().await?)
    }

    /// Asks the community for a new code in place of `old`. Answers before
    /// it has taken it: [`CodeInfo::replacing`] and the event say how it
    /// went.
    pub async fn replace_code(&self, id: &str, old: &Typed) -> Result<CodeInfo, UiError> {
        let old = old.code()?;
        let c = self.community(id).await?;
        c.replace_code(old).await?;
        Ok(c.code_info().await?)
    }

    /// Where a community this computer knows is.
    pub fn community_address(&self, id: &str) -> Result<String, UiError> {
        Ok(self.client.address_of(Some(id))?)
    }

    /// What your devices changed, latest first.
    pub async fn my_changes(&self, id: &str) -> Result<Vec<MyChange>, UiError> {
        Ok(self.community(id).await?.plain_changes().await?)
    }

    /// Undoes one of them.
    pub async fn undo_change(&self, id: &str, change: &str) -> Result<(), UiError> {
        Ok(self.community(id).await?.undo_by_id(change).await?)
    }

    /// Proves a code to the community at `address` (or an invite link to
    /// it), and tells what using it would do. Changes nothing. Ends the try
    /// before it, if there is one.
    pub async fn recover_begin(&self, address: &str, code: &Typed) -> Result<Begun, UiError> {
        let code = code.code()?;
        let address = tidy_link(address);
        let known = self.client.community_at(&address)?;
        let mine = self.recovering.next_turn();
        let mut turns = self.recovering.turn.subscribe();
        let mut ready = self.recovering.ready.lock().await;
        *ready = None;
        if *turns.borrow_and_update() != mine {
            return Err(UiError::stopped());
        }
        if *self.recovering.closed() != known {
            self.open_again().await;
        }
        if let Some(id) = &known {
            self.close_for_recovery(id).await?;
        }
        let asked = tokio::select! {
            r = self.client.recover(&address, &code) => r,
            // (Whoever stopped this one opens the community again.)
            _ = turns.wait_for(|t| *t != mine) => return Err(UiError::stopped()),
        };
        match asked {
            Ok(Recovering::Ready(r)) => match r.plain_outlook() {
                Ok(outlook) => {
                    *ready = Some(r);
                    Ok(Begun::Ready { outlook })
                }
                Err(e) => Err(self.came_to_nothing(e.into()).await),
            },
            Ok(Recovering::Done(c)) => Ok(Begun::Done {
                community: Box::new(self.back_in(c).await?),
            }),
            Err(e) => Err(self.came_to_nothing(e.into()).await),
        }
    }

    /// Does what [`Backend::recover_begin`] told. Nothing takes it back
    /// once it has begun.
    pub async fn recover_finish(&self) -> Result<Snapshot, UiError> {
        let mut ready = self.recovering.ready.lock().await;
        let r = ready.take().ok_or_else(UiError::nothing_to_recover)?;
        match r.go(DEVICE_NAME).await {
            Ok(c) => self.back_in(c).await,
            Err(e) => Err(self.came_to_nothing(e.into()).await),
        }
    }

    /// Lets go of it. Nothing has changed.
    pub async fn recover_cancel(&self) {
        self.recovering.next_turn();
        let mut ready = self.recovering.ready.lock().await;
        *ready = None;
        self.open_again().await;
    }

    /// The community is open again as it was, unless the window goes on
    /// asking: then it stays closed until that ends.
    async fn came_to_nothing(&self, e: UiError) -> UiError {
        if !asks_again(&e) {
            self.open_again().await;
        }
        e
    }

    async fn back_in(&self, c: Community) -> Result<Snapshot, UiError> {
        *self.recovering.closed() = None;
        self.take_in(c).await
    }

    /// Closes a community if it is open here. What it was sending gets a
    /// few seconds to go out; the rest is saved and goes out later.
    async fn close_for_recovery(&self, id: &str) -> Result<(), UiError> {
        let mut c = {
            let mut open = self.open.lock().await;
            let Some(c) = open.remove(id) else {
                return Ok(());
            };
            *self.recovering.closed() = Some(id.to_string());
            c
        };
        let until = Instant::now() + LET_GO;
        loop {
            match Arc::try_unwrap(c) {
                Ok(c) => {
                    c.close().await;
                    return Ok(());
                }
                Err(busy) if Instant::now() >= until => {
                    // Back to how it was.
                    self.open.lock().await.insert(id.to_string(), busy);
                    *self.recovering.closed() = None;
                    return Err(UiError::still_busy());
                }
                Err(busy) => c = busy,
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Opens the community again that was closed for a recovery. The window
    /// heard nothing from it meanwhile, so it is told to look again; if it
    /// can't be opened, that says why.
    async fn open_again(&self) {
        let Some(id) = self.recovering.closed().take() else {
            return;
        };
        let _ = self.open_community(&id).await;
        self.emit(UiEvent::Resync { community: id });
    }
}
