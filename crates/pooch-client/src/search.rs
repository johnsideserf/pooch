//! Searching through the app API (spike 11). It runs on this device alone:
//! nothing is asked of the community, and nothing about it is written down.
//! The first search gets ready in short steps ([`STEP`]), between which
//! the background task goes on with everything else.

use std::collections::BTreeMap;
use std::time::Duration;

use pooch_core::member::MemberCore;
use pooch_core::search::filter::{Filter, Found, Kind, Typed, apply, parse};
use pooch_core::search::{Hit, Query};
use pooch_wire::LogId;

use crate::convert::{hex, parse_id, person};
use crate::types::*;
use crate::{Actor, Community};

/// How long a search may keep the background task to itself at once.
const STEP: Duration = Duration::from_millis(12);
/// The most results on a page.
const MAX_PAGE: usize = 100;

/// What each channel and DM is called.
type Labels = BTreeMap<LogId, String>;

fn label(labels: &Labels, channel: &LogId) -> String {
    labels.get(channel).cloned().unwrap_or_default()
}

fn hit(core: &MemberCore, labels: &Labels, h: Hit) -> SearchHit {
    let channel = label(labels, &h.channel);
    SearchHit {
        id: hex(&h.id),
        channel: SearchChannel {
            id: hex(&h.log),
            label: match &h.task {
                Some(t) => format!("{t} in {channel}"),
                None => channel,
            },
            parent: h.task.as_ref().map(|_| hex(&h.channel)),
        },
        author: person(core, &h.author),
        ts: h.ts,
        text: h.text,
        files: h.files,
        edited: h.edited,
        flagged: h.flagged,
        pending: h.pending,
    }
}

fn filter(core: &MemberCore, labels: &Labels, f: &Filter) -> SearchFilter {
    let (mut people, mut channels) = (Vec::new(), Vec::new());
    match &f.found {
        Found::People(p) => people = p.iter().map(|id| person(core, id)).collect(),
        Found::Channels(c) => {
            let one = |id| SearchChannel {
                id: hex(id),
                label: label(labels, id),
                parent: None,
            };
            channels = c.iter().map(one).collect();
        }
        Found::Files => {}
    }
    SearchFilter {
        kind: match f.typed.kind {
            Kind::From => SearchFilterKind::From,
            Kind::In => SearchFilterKind::In,
            Kind::HasFile => SearchFilterKind::HasFile,
        },
        value: f.typed.value.clone(),
        rest: f.typed.rest.clone(),
        clear: f.found.is_clear(),
        people,
        channels,
    }
}

impl Actor {
    /// `None`: not ready yet, ask again.
    fn search(&mut self, s: &SearchQuery) -> Option<SearchPage> {
        let core = &mut self.s.core;
        if !core.search_ready(STEP) {
            return None;
        }
        let parsed = parse(&s.text);
        let mut q = Query {
            terms: parsed.terms,
            files: s.files,
            ..Query::default()
        };
        // Chosen ones come as IDs; names mean the same as typed ones.
        let mut typed = parsed.filters;
        let mut named = |kind, value: &String| {
            typed.push(Typed {
                kind,
                value: value.clone(),
                rest: s.text.clone(),
            });
        };
        for who in &s.from {
            match parse_id(who) {
                Some(id) => q.from.push(id),
                None => named(Kind::From, who),
            }
        }
        for channel in &s.channels {
            match parse_id(channel) {
                Some(id) => q.channels.push(core.store().channel_of(&id).unwrap_or(id)),
                None => named(Kind::In, channel),
            }
        }
        let filters = core.read_filters(&typed);
        let labels: Labels = core
            .channels()
            .into_iter()
            .map(|c| (c.id, c.label))
            .collect();
        let mut page = SearchPage {
            filters: filters.iter().map(|f| filter(core, &labels, f)).collect(),
            ..SearchPage::default()
        };
        let Some(q) = apply(q, &filters).filter(|q| !q.is_empty()) else {
            return Some(page);
        };
        let before = s
            .before
            .as_ref()
            .and_then(|b| Some((b.ts, parse_id(&b.id)?)));
        let found = core.search(&q, before, s.limit.clamp(1, MAX_PAGE));
        page.searched = true;
        page.found = found.found;
        page.next = found
            .hits
            .last()
            .filter(|_| found.more)
            .map(|h| SearchPlace {
                ts: h.ts,
                id: hex(&h.id),
            });
        page.unreadable = found.unreadable;
        page.missing = core.messages_missing();
        page.hits = found
            .hits
            .into_iter()
            .filter(|h| !crate::private::is_old_log(core, &h.channel))
            .map(|h| hit(core, &labels, h))
            .collect();
        Some(page)
    }
}

impl Community {
    /// Searches the messages on this device: in every channel, DM and task
    /// you can read, newest first. Nothing leaves this device because of
    /// it, and it works without a connection. For the next page, ask again
    /// with `before` = [`SearchPage::next`].
    pub async fn search(&self, query: &SearchQuery) -> Result<SearchPage, ClientError> {
        loop {
            let q = query.clone();
            if let Some(page) = self.call(move |a| a.search(&q)).await? {
                return Ok(page);
            }
            // The background task takes what is waiting for it in no
            // particular order: give it time for more than searching.
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}
