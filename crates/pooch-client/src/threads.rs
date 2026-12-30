//! Threads and tasks for the app (spike 12). What the rules are is in
//! `pooch_core::threads`; this turns names into IDs and back.

use pooch_core::due::Day;
use pooch_core::send::Draft;
use pooch_core::threads::suggest_title;
use pooch_wire::body::TaskSet;

use crate::convert::*;
use crate::types::*;
use crate::{Actor, Community, parse_status};

impl Actor {
    fn started(
        &mut self,
        posted: pooch_core::send::Posted,
        log: pooch_wire::LogId,
    ) -> Result<StartedThread, ClientError> {
        self.translate();
        let core = &self.s.core;
        let info = core.thread_info(&log).ok_or_else(|| {
            ClientError::not_found(
                "The thread wasn't started.",
                "Try again on the same message.",
            )
        })?;
        let entry = match core.outbox().get(posted.item) {
            Some(i) => outbox_entry(core, i),
            None => gone_entry(posted.item, hex(&info.channel), OutboxKind::Thread),
        };
        Ok(StartedThread {
            thread: thread(core, info),
            entry,
        })
    }
}

impl Community {
    /// The threads in a channel or DM, the one where something happened
    /// last first. Yours that aren't sent yet are there too.
    pub async fn threads(&self, channel: &str) -> Result<Vec<ThreadInfo>, ClientError> {
        let channel = channel.to_string();
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let core = &a.s.core;
            let list = core.threads(&log).into_iter();
            Ok(list.map(|t| thread(core, t)).collect())
        })
        .await
    }

    /// Starts a thread on a message in a channel or DM. Works offline: the
    /// thread can be opened and written in right away.
    pub async fn start_thread(
        &self,
        channel: &str,
        root: MessageRef,
        title: &str,
    ) -> Result<StartedThread, ClientError> {
        let root = self.target(channel, root).await?;
        let (channel, title) = (channel.to_string(), title.to_string());
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let (posted, thread) = a.s.core.start_thread(log, root, &title)?;
            a.started(posted, thread)
        })
        .await
    }

    /// Opens a task in one go: a message that says so, a thread on it and
    /// the status "open". Works offline.
    pub async fn open_task(
        &self,
        channel: &str,
        title: &str,
    ) -> Result<StartedThread, ClientError> {
        let (channel, title) = (channel.to_string(), title.to_string());
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let (posted, thread) = a.s.core.queue_task(log, &title)?;
            a.started(posted, thread)
        })
        .await
    }

    /// A title to start from, for a thread on this message.
    pub async fn suggest_title(&self, channel: &str, message: &str) -> Result<String, ClientError> {
        let (channel, message) = (channel.to_string(), message.to_string());
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let id = a.find_message(&log, &message)?;
            let v = a.s.core.view(&log);
            let text = v.and_then(|v| v.messages.into_iter().find(|m| m.id == id));
            Ok(suggest_title(&text.map(|m| m.text).unwrap_or_default()))
        })
        .await
    }

    /// Changes a thread's task. Setting a status on a plain thread makes
    /// it one. Everybody who may write there may do this.
    pub async fn update_task(
        &self,
        thread: &str,
        change: TaskUpdate,
    ) -> Result<OutboxEntry, ClientError> {
        let status = match change.status {
            None => None,
            Some(s) => Some(parse_status(&s).ok_or_else(|| ClientError {
                code: "task.bad_status".into(),
                message: format!("\"{s}\" isn't a task status."),
                action: "Use open, in progress, blocked or done.".into(),
            })?),
        };
        let due = match change.due.as_deref().map(str::trim) {
            None => None,
            Some("none") => Some(None),
            Some(d) => {
                let day = Day::parse(d).ok_or_else(|| ClientError {
                    code: "task.bad_date".into(),
                    message: format!("\"{d}\" isn't a date."),
                    action: "Write it as year-month-day, for example 2027-01-05, or none.".into(),
                })?;
                Some(Some(day.to_wire()))
            }
        };
        let assignee = match change.assignee {
            None => None,
            Some(w) if w == "nobody" || w == "none" => Some(None),
            Some(w) => Some(Some(self.try_call(move |a| a.member_id(&w)).await?)),
        };
        let set = TaskSet {
            status,
            assignee,
            due,
        };
        self.queue(thread, Draft::Task(set)).await
    }

    /// Who a task in a channel, DM or thread can be given to: those who can
    /// read it, agents included.
    pub async fn readers(&self, channel: &str) -> Result<Vec<MemberInfo>, ClientError> {
        let channel = channel.to_string();
        self.try_call(move |a| {
            let log = a.resolve(&channel)?;
            let core = &a.s.core;
            let parent = core.thread_info(&log).map_or(log, |t| t.channel);
            let mut all = members(core);
            all.retain(|m| parse_id(&m.person.id).is_some_and(|id| core.may_read(&id, &parent)));
            Ok(all)
        })
        .await
    }
}
