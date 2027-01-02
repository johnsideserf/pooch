//! From the core's state to the app types in [`crate::types`].

use pooch_auth::MemberStatus;
use pooch_core::channels::ChannelKind as CoreKind;
use pooch_core::control::Ended;
use pooch_core::damage::Damage;
use pooch_core::due::Day;
use pooch_core::member::{AuthState, MemberCore};
use pooch_core::outbox::{OutboxItem, OutboxState, stand_in};
use pooch_core::people::{self, Seen};
use pooch_core::send::Target;
use pooch_core::threads::{Thread, safe_title};
use pooch_files::sniff::FileKind;
use pooch_files::stage::MAX_PICTURE;
use pooch_log::{ApprovalState, ApprovalView, ChannelView, MessageView, TaskChange};
use pooch_wire::body::{Body, TaskStatus};
use pooch_wire::file::Attachment;
use pooch_wire::{EntryId, Hash, IdentityId, LogId};

use crate::types::*;

pub(crate) fn hex(h: &Hash) -> String {
    h.to_hex()
}

pub(crate) fn person(core: &MemberCore, id: &IdentityId) -> Person {
    let b = pooch_auth::names::badge(&id.0);
    Person {
        id: hex(id),
        name: core.who(id),
        key_name: core.key_name(id),
        long_id: core.long_id(id),
        badge: Badge {
            hue: b.hue,
            emoji: b.emoji.concat(),
        },
        is_agent: core.state().agents.contains_key(id),
    }
}

/// Why to be careful about `id`, for your own screen.
fn caution(core: &MemberCore, id: &IdentityId) -> Option<Caution> {
    use pooch_core::faces::Caution as C;
    // As you'd say it: your nickname for them, or the name they chose. Not
    // `who`, which adds the ID.
    let plain = |id: &IdentityId| {
        let state = core.state();
        core.nicknames()
            .get(id)
            .map(str::to_string)
            .or_else(|| people::chosen_name(&state, id))
            .unwrap_or_else(|| core.key_name(id))
    };
    let (kind, like) = match core.caution(id)? {
        C::Differs => (CautionKind::Differs, None),
        C::LikeChecked(o) => (CautionKind::LikeChecked, Some(o)),
        C::LikeYou => (CautionKind::LikeYou, Some(core.identity())),
        C::LikeOwner(o) => (CautionKind::LikeOwner, Some(o)),
        C::LikeAdmin(o) => (CautionKind::LikeAdmin, Some(o)),
        C::Misleading => (CautionKind::Misleading, None),
    };
    Some(Caution {
        kind,
        name: like.map(|o| plain(&o)),
    })
}

pub(crate) fn presence(p: Seen) -> Presence {
    match p {
        Seen::Online => Presence::Online,
        Seen::Idle => Presence::Idle,
        Seen::Offline => Presence::Offline,
    }
}

/// Everyone online or idle.
pub(crate) fn here(core: &MemberCore) -> Vec<MemberPresence> {
    core.presence()
        .keys()
        .filter_map(|id| match core.presence_of(id) {
            Seen::Offline => None,
            p => Some(MemberPresence {
                id: hex(id),
                presence: presence(p),
            }),
        })
        .collect()
}

pub(crate) fn trust_tag(t: pooch_auth::TrustTag) -> TrustTag {
    match t {
        pooch_auth::TrustTag::OwnerVerified => TrustTag::OwnerVerified,
        pooch_auth::TrustTag::DelegatedCommand => TrustTag::DelegatedCommand,
        pooch_auth::TrustTag::DelegatedAsk => TrustTag::DelegatedAsk,
        pooch_auth::TrustTag::Untrusted => TrustTag::Untrusted,
    }
}

fn is_admin(core: &MemberCore) -> bool {
    core.state().role(&core.identity()) >= Some(pooch_wire::body::Role::Admin)
}

pub(crate) fn is_mod(core: &MemberCore) -> bool {
    core.ended().is_none()
        && core.state().role(&core.identity()) >= Some(pooch_wire::body::Role::Mod)
}

fn offers(core: &MemberCore, id: &IdentityId) -> ModOffers {
    // Most people can do nothing about anybody: don't ask the rules.
    if !is_mod(core) {
        return ModOffers::default();
    }
    let o = core.offers(id);
    ModOffers {
        remove: o.remove,
        ban: o.ban,
        unban: o.unban,
        roles: o.roles.into_iter().map(role).collect(),
    }
}

pub(crate) fn role(r: pooch_wire::body::Role) -> Role {
    match r {
        pooch_wire::body::Role::Owner => Role::Owner,
        pooch_wire::body::Role::Admin => Role::Admin,
        pooch_wire::body::Role::Mod => Role::Mod,
        pooch_wire::body::Role::Member => Role::Member,
    }
}

pub(crate) fn member(core: &MemberCore, id: &IdentityId) -> MemberInfo {
    let view = core.store().membership();
    let state = core.state();
    let role = match state.members.get(id) {
        Some(MemberStatus::Member(r)) => self::role(*r),
        _ => Role::Removed,
    };
    let owner = view.identities().agent_of(view.graph(), id);
    let me = core.identity();
    let is_agent = owner.is_some();
    let profile = state.profiles.get(id).filter(|_| !is_agent);
    MemberInfo {
        person: person(core, id),
        role,
        is_agent,
        agent_owner: owner.map(|o| person(core, &o)),
        is_you: *id == me,
        handle: core.label(id),
        profile_name: profile.map(|p| p.name.clone()),
        avatar: profile.and_then(|p| p.avatar.clone()),
        nickname: core.nicknames().get(id).map(str::to_string),
        lookalike: core.looks_like_another(id),
        check: core.checks().get(id).map(|c| Check {
            matched: c.matched,
            ts: c.ts,
        }),
        check_changed: core.checks().changed(id),
        caution: caution(core, id),
        mixed: profile.is_some_and(|p| pooch_auth::names::mixes_alphabets(&p.name)),
        presence: presence(core.presence_of(id)),
        paused: state.paused.contains(id),
        muted: state.muted.contains(id),
        can_pause: is_agent && owner == Some(me) && role != Role::Removed,
        can_mute: is_agent && role != Role::Removed && is_admin(core),
        files: core.agent_attachments(id).map(|a| AgentFiles {
            owner: a.owner,
            admins: a.admins,
        }),
        can_set_files: is_agent && role != Role::Removed && (owner == Some(me) || is_admin(core)),
        banned: state.is_banned(id),
        stopped: is_agent && role != Role::Removed && core.stopped_with_owner(id),
        can: offers(core, id),
    }
}

/// The files of a message, as an app shows them. Everything the sender
/// wrote is made safe here.
pub(crate) fn files(core: &MemberCore, files: &[Attachment]) -> Vec<FileInfo> {
    files
        .iter()
        .enumerate()
        .map(|(index, a)| {
            let name = pooch_files::name::safe_name(&a.name);
            let kind = FileKind::from_mime(&a.kind);
            let picture = kind.is_picture()
                && a.size <= MAX_PICTURE
                && a.dims.is_some_and(pooch_files::picture::reasonable);
            FileInfo {
                index,
                id: hex(&a.id),
                extension: pooch_files::name::extension(&name).map(str::to_string),
                name,
                kind: kind.words().into(),
                size: a.size,
                size_words: pooch_files::size_words(a.size),
                picture,
                dims: a.dims.filter(|_| picture),
                alt: a.alt.as_deref().map(plain_line),
                preview: a
                    .thumb
                    .as_ref()
                    .filter(|_| picture)
                    .map(|t| (t.width, t.height)),
                here: core.transfer(&a.id).is_some_and(|t| t.complete),
            }
        })
        .collect()
}

/// A description on one line, without characters that hide or turn text.
fn plain_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control()
                && !matches!(u32::from(*c), 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0x061C)
        })
        .collect()
}

/// Text for a place outside the app, such as a desktop notification: one
/// line, without characters that hide something or change the direction of
/// what stands around it. Joiners stay: some scripts and emoji need them.
pub fn plain_words(s: &str) -> String {
    let spelled = |c: char| matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE0F}');
    let kept: String = s
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !c.is_control() && (spelled(c) || !pooch_auth::names::is_hidden(c)))
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn progress(t: pooch_core::files::member::Transfer) -> FileProgress {
    FileProgress {
        done: t.done,
        total: t.total,
        complete: t.complete,
        failed: t.failed,
    }
}

/// Every member (not the servers), the owner first.
pub(crate) fn members(core: &MemberCore) -> Vec<MemberInfo> {
    let state = core.store().membership().state();
    let mut out: Vec<MemberInfo> = state
        .members
        .keys()
        .filter(|id| !state.servers.contains(id))
        .map(|id| member(core, id))
        .collect();
    out.sort_by_key(|m| {
        (
            m.role != Role::Owner,
            m.role == Role::Removed,
            m.person.name.clone(),
        )
    });
    out
}

pub(crate) fn channel(core: &MemberCore, log: &LogId) -> Option<ChannelInfo> {
    let keys_ready = core.can_post(log).is_ok();
    if let Some(c) = core.channels().into_iter().find(|c| c.id == *log) {
        return Some(ChannelInfo {
            id: hex(&c.id),
            kind: match c.kind {
                CoreKind::Open => ChannelKind::Open,
                CoreKind::Restricted => ChannelKind::Restricted,
                CoreKind::Dm => ChannelKind::Dm,
            },
            label: c.label,
            name: c.name,
            topic: c.topic,
            members: c.members.iter().map(|m| person(core, m)).collect(),
            parent: None,
            keys_ready,
            can_manage: c.kind != CoreKind::Dm && is_admin(core),
            can_moderate: c.kind != CoreKind::Dm && is_mod(core),
        });
    }
    // A thread in a channel this member can see.
    let t = core.thread_info(log)?;
    let parent = channel(core, &t.channel)?;
    Some(ChannelInfo {
        id: hex(&t.log),
        kind: ChannelKind::Thread,
        label: format!("\"{}\" in {}", t.title, core.log_label(&t.channel)),
        name: t.title,
        topic: String::new(),
        members: parent.members,
        keys_ready: parent.keys_ready,
        can_manage: false,
        // The parent is a channel or a DM.
        can_moderate: parent.can_moderate,
        parent: Some(parent.id),
    })
}

pub(crate) fn thread(core: &MemberCore, t: Thread) -> ThreadInfo {
    ThreadInfo {
        id: hex(&t.log),
        channel: hex(&t.channel),
        root: match t.root {
            Target::Entry(e) => MessageRef::Id(hex(&e)),
            Target::Queued(i) => MessageRef::Pending(i),
        },
        active_ts: t.active_ts(),
        by: person(core, &t.by),
        ts: t.ts,
        task: t.task.map(|k| {
            let assigned = k.assigned_in.and_then(|e| core.store().get(&e));
            TaskInfo {
                status: status_name(k.status).into(),
                assignee: k.assignee.map(|a| person(core, &a)),
                assigned_by: assigned.map(|e| Box::new(person(core, &e.entry().author))),
                assigned_ts: assigned.map(|e| e.entry().ts),
                due: k.due.map(|d| d.to_string()),
                changed_ts: k.changed_ts,
                waiting: k.waiting,
            }
        }),
        title: t.title,
        replies: t.replies,
        last_by: t.last.map(|l| person(core, &l.0)),
        last_ts: t.last.map(|l| l.1),
        others_ts: t.others_ts,
        mention_ts: t.mention_ts,
        joined: t.joined,
        waiting: t.waiting,
        was: t.was.as_ref().map(hex),
    }
}

/// The lines about a task's changes, oldest first.
pub(crate) fn changes(core: &MemberCore, v: &ChannelView) -> Vec<TaskChangeInfo> {
    let one = |(n, c): (usize, &TaskChange)| TaskChangeInfo {
        id: hex(&c.id),
        by: person(core, &c.by),
        ts: c.ts,
        first: n == 0,
        status: c.status.map(|s| status_name(s).into()),
        assigned: c.assignee.map(|who| Assigned {
            to: who.map(|w| person(core, &w)),
        }),
        due: c.due.map(|d| DueSet {
            day: d.and_then(Day::from_wire).map(|d| d.to_string()),
        }),
    };
    v.task_changes.iter().enumerate().map(one).collect()
}

/// Your agents that may read `channel`, for trust tags.
pub(crate) fn my_agents(core: &MemberCore, channel: &LogId) -> Vec<IdentityId> {
    let me = core.identity();
    let state = core.state();
    state
        .agents
        .iter()
        .filter(|(id, a)| a.owner == me && state.is_member(id))
        .filter(|(id, _)| {
            pooch_auth::effective_agent_caps(&state, id)
                .is_some_and(|c| c.channels.contains(channel))
        })
        .map(|(id, _)| *id)
        .collect()
}

fn agent_trust(core: &MemberCore, agents: &[IdentityId], id: &EntryId) -> Vec<AgentTrust> {
    let Some(e) = core.store().get(id) else {
        return Vec::new();
    };
    let f = e.entry();
    let Some(channel) = core.store().channel_of(&f.log) else {
        return Vec::new();
    };
    let now = pooch_core::entries::now_ms();
    let view = core.store().membership();
    agents
        .iter()
        .map(|a| {
            let t = view.trust_tag(
                a,
                &pooch_auth::MessageRef {
                    author: f.author,
                    device: f.device,
                    auth_heads: &f.auth_heads,
                    channel,
                },
                now,
            );
            AgentTrust {
                agent: person(core, a),
                tag: trust_tag(t),
                words: t.to_string(),
            }
        })
        .collect()
}

pub(crate) fn approval(core: &MemberCore, a: &ApprovalView) -> ApprovalInfo {
    let now = pooch_core::entries::now_ms();
    let status = match &a.state {
        ApprovalState::Approved { by, .. } => ApprovalStatus::Approved {
            by: person(core, by),
        },
        ApprovalState::Denied { by, .. } => ApprovalStatus::Denied {
            by: person(core, by),
        },
        ApprovalState::Pending if a.expired(now) => ApprovalStatus::Expired,
        ApprovalState::Pending => ApprovalStatus::Pending,
    };
    ApprovalInfo {
        id: hex(&a.id),
        agent: person(core, &a.author),
        summary: a.summary.clone(),
        action_hash: hex(&a.action_hash),
        approvers: a.approvers.iter().map(|p| person(core, p)).collect(),
        admins_too: a.admin,
        ts: a.ts,
        expires_at: a.expires_at,
        you_can_answer: status == ApprovalStatus::Pending && core.may_answer(a),
        status,
    }
}

pub(crate) fn channels(core: &MemberCore) -> Vec<ChannelInfo> {
    core.channels()
        .iter()
        .filter_map(|c| channel(core, &c.id))
        .collect()
}

pub(crate) fn status_name(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Open => "open",
        TaskStatus::InProgress => "in progress",
        TaskStatus::Blocked => "blocked",
        TaskStatus::Done => "done",
    }
}

pub(crate) fn message(core: &MemberCore, v: &ChannelView, m: &MessageView) -> MessageItem {
    let me = core.identity();
    MessageItem {
        id: hex(&m.id),
        author: person(core, &m.author),
        ts: m.ts,
        text: m.text.clone(),
        edited: m.edited,
        deleted: m.deleted,
        removed_by: m.removed_by().map(|by| person(core, &by)),
        flagged: m.flagged.is_some(),
        pending: m.pending,
        reply_to: m.reply_to.as_ref().map(hex),
        mentions: m.mentions.iter().map(|p| person(core, p)).collect(),
        mentions_you: m.mentions.contains(&me) && m.author != me,
        reactions: m
            .reactions
            .iter()
            .map(|(emoji, who)| Reaction {
                emoji: emoji.clone(),
                by: who.iter().map(|w| person(core, w)).collect(),
                mine: who.contains(&me),
            })
            .collect(),
        threads: v
            .threads
            .iter()
            .filter(|t| t.root == m.id)
            .map(|t| ThreadRef {
                id: hex(&t.thread),
                title: safe_title(&t.title),
            })
            .collect(),
        mine: m.author == me,
        trust: {
            let channel = core
                .store()
                .get(&m.id)
                .and_then(|e| core.store().channel_of(&e.entry().log));
            match channel {
                Some(c) => agent_trust(core, &my_agents(core, &c), &m.id),
                None => Vec::new(),
            }
        },
        // Spike 8: nothing of a pending message's files is shown.
        files: if m.pending {
            Vec::new()
        } else {
            files(core, &m.files)
        },
        files_note: (m.pending && !m.files.is_empty()).then(|| {
            "This message has files. Pooch shows them once it has checked the message.".into()
        }),
    }
}

/// Spike 8: a message that was shown as pending and then rejected (its
/// author was stopped or removed before the community saw it), as a
/// deleted message, so the app drops it.
pub(crate) fn gone_message(core: &MemberCore, id: &EntryId) -> Option<MessageItem> {
    let e = core.store().get(id)?;
    let author = e.entry().author;
    Some(MessageItem {
        id: hex(id),
        author: person(core, &author),
        ts: e.entry().ts,
        text: String::new(),
        edited: false,
        deleted: true,
        removed_by: None,
        flagged: false,
        pending: false,
        reply_to: None,
        mentions: Vec::new(),
        mentions_you: false,
        reactions: Vec::new(),
        threads: Vec::new(),
        mine: author == core.identity(),
        trust: Vec::new(),
        files: Vec::new(),
        files_note: None,
    })
}

pub(crate) fn outbox_kind(b: &Body) -> (OutboxKind, Option<String>) {
    match b {
        Body::Message(m) => (OutboxKind::Message, Some(m.text.clone())),
        Body::Edit(e) => (OutboxKind::Edit, Some(e.text.clone())),
        Body::Delete(_) => (OutboxKind::Delete, None),
        Body::React(r) => (OutboxKind::Reaction, Some(r.emoji.clone())),
        Body::TaskSet(_) => (OutboxKind::Task, None),
        Body::ThreadOpen(t) => (OutboxKind::Thread, Some(t.title.clone())),
        Body::ApprovalResponse(r) => (
            OutboxKind::Approval,
            Some(if r.approve { "approve" } else { "deny" }.into()),
        ),
        Body::ApprovalRequest(r) => (OutboxKind::Approval, Some(r.summary.clone())),
        _ => (OutboxKind::Other, None),
    }
}

/// What a queued body refers to: the queued item it waits for, or the
/// sent message it names.
fn outbox_target(i: &OutboxItem) -> Option<MessageRef> {
    if let Some(t) = i.target_item {
        return Some(MessageRef::Pending(t));
    }
    let id = match &i.body {
        Body::Message(m) => m.reply_to?,
        Body::Edit(e) => e.target,
        Body::Delete(d) => d.target,
        Body::React(r) => r.target,
        Body::ThreadOpen(t) => t.root,
        _ => return None,
    };
    Some(MessageRef::Id(hex(&id)))
}

pub(crate) fn outbox_entry(core: &MemberCore, i: &OutboxItem) -> OutboxEntry {
    let (kind, text) = outbox_kind(&i.body);
    let reaction_on = match &i.body {
        Body::React(r) => Some(r.on),
        _ => None,
    };
    let status = match &i.state {
        OutboxState::Queued => OutboxStatus::Sending {
            waiting: core
                .outbox()
                .waiting(i.id)
                .map(|w| w.words())
                .unwrap_or("waiting to send")
                .into(),
        },
        OutboxState::Sent(e) => OutboxStatus::Sent { message_id: hex(e) },
        OutboxState::NotSent(r) => OutboxStatus::NotSent { reason: r.clone() },
    };
    OutboxEntry {
        item: i.id,
        channel: hex(&i.log),
        kind,
        text,
        target: outbox_target(i),
        thread: matches!(i.body, Body::ThreadOpen(_)).then(|| hex(&stand_in(&i.log, i.id))),
        reaction_on,
        queued_at: i.queued_ms,
        status,
        files: match &i.body {
            Body::Message(m) => files(core, &m.files),
            _ => Vec::new(),
        },
        upload: core.upload_progress(i.id).map(progress),
    }
}

/// An outbox entry for something that has left the outbox and wasn't
/// noted: all that's known is its number.
pub(crate) fn gone_entry(item: u64, channel: String, kind: OutboxKind) -> OutboxEntry {
    OutboxEntry {
        item,
        channel,
        kind,
        text: None,
        target: None,
        thread: None,
        reaction_on: None,
        queued_at: 0,
        status: OutboxStatus::Discarded,
        files: Vec::new(),
        upload: None,
    }
}

pub(crate) fn host_reach(r: &pooch_core::reach::ReachReport) -> HostReach {
    use pooch_core::reach::Case;
    let case = match &r.case {
        Case::Loopback => ReachCase::ThisComputer,
        Case::PublicIp(_) => ReachCase::Internet,
        Case::Mapped {
            relay_mapped: true, ..
        } => ReachCase::RouterOpened,
        Case::Mapped { .. } => ReachCase::RouterPartly,
        Case::DoubleNat { .. } => ReachCase::DoubleNat,
        Case::BackupRelay(_) => ReachCase::BackupServer,
        Case::LanOnly(_) => ReachCase::SameNetworkOnly,
    };
    HostReach {
        case,
        summary: r.summary(),
        outside_can_join: matches!(
            case,
            ReachCase::Internet
                | ReachCase::RouterOpened
                | ReachCase::RouterPartly
                | ReachCase::BackupServer
        ),
    }
}

pub(crate) fn connection(auth: &AuthState, working_offline: bool) -> ConnectionStatus {
    // Spike 10: being removed or banned is neither a fault nor "offline".
    if let AuthState::Refused { code, message } = auth
        && let Some(e) = Ended::from_code(code)
    {
        return ConnectionStatus::Ended {
            how: match e {
                Ended::Removed => EndedHow::Removed,
                Ended::Banned => EndedHow::Banned,
                Ended::AgentStopped => EndedHow::AgentStopped,
                Ended::DeviceRemoved => EndedHow::DeviceRemoved,
                Ended::Recovered => EndedHow::Recovered,
            },
            message: message.clone(),
        };
    }
    if working_offline {
        return ConnectionStatus::WorkingOffline;
    }
    match auth {
        AuthState::Offline => ConnectionStatus::Offline { no_network: false },
        AuthState::Authenticating => ConnectionStatus::Connecting,
        AuthState::Ready => ConnectionStatus::Online,
        AuthState::Refused { message, .. } => ConnectionStatus::Refused {
            message: message.clone(),
        },
    }
}

/// The warning when the server said no to this device, for a reason that
/// isn't the end of the person's time there.
pub(crate) fn turned_away(code: &str, message: &str) -> DoctorFinding {
    // The owner can't help with an old app (spike 17).
    let old = code == pooch_core::host::APP_TOO_OLD;
    let (code, message, action, action_kind) = if old {
        (
            code,
            message.to_string(),
            "Install the newest Pooch on this device.",
            ActionKind::None,
        )
    } else {
        (
            "connection.refused",
            format!("The community turned this device away: {message}"),
            "Run `pooch doctor`, or ask the community's owner.",
            ActionKind::AskOwner,
        )
    };
    DoctorFinding {
        code: code.into(),
        level: Level::Problem,
        message,
        action: Some(action.into()),
        action_kind,
    }
}

/// What to say about a damaged file.
pub(crate) fn damaged(d: &Damage) -> DoctorFinding {
    let (code, message, action) = match d {
        Damage::Waiting { kept } => (
            "outbox.damaged",
            match kept {
                0 => "The file with your unsent messages was damaged. What you wrote before and that wasn't sent yet may be gone.".to_string(),
                1 => "The file with your unsent messages was damaged. Some may be gone. One is still there, and it wasn't sent.".to_string(),
                n => format!("The file with your unsent messages was damaged. Some may be gone. {n} are still there, and they weren't sent."),
            },
            match kept {
                0 => "Look whether your last messages are there, and write again what is missing.",
                _ => "Look at the ones marked \"Not sent\": send them again, or delete them.",
            },
        ),
        Damage::Keys => (
            "keys.lost",
            "This device has lost its encryption keys for at least one conversation. You can't write there or read anything new. What you could read before is still there.".to_string(),
            "If you have another device here, remove this one there and add it again. Otherwise use your recovery code. Without one, ask an admin to remove you from the community, and join again with a new invite link.",
        ),
    };
    DoctorFinding {
        code: code.into(),
        level: Level::Problem,
        message,
        action: Some(action.into()),
        action_kind: ActionKind::None,
    }
}

pub(crate) fn finding(f: &pooch_doctor::Finding) -> DoctorFinding {
    DoctorFinding {
        code: f.code.into(),
        level: match f.level {
            pooch_doctor::Level::Ok => Level::Ok,
            pooch_doctor::Level::Note => Level::Note,
            pooch_doctor::Level::Problem => Level::Problem,
        },
        message: f.message.clone(),
        action: f.action.clone(),
        action_kind: action_kind(f.action_kind),
    }
}

fn action_kind(k: pooch_doctor::ActionKind) -> ActionKind {
    use pooch_doctor::ActionKind as D;
    match k {
        D::None => ActionKind::None,
        D::RunFix => ActionKind::RunFix,
        D::StartOrJoin => ActionKind::StartOrJoin,
        D::CheckDataFolder => ActionKind::CheckDataFolder,
        D::RestoreOrRejoin => ActionKind::RestoreOrRejoin,
        D::RelinkDevice => ActionKind::RelinkDevice,
        D::SetClock => ActionKind::SetClock,
        D::CheckHostOnline => ActionKind::CheckHostOnline,
        D::LeaveTestMode => ActionKind::LeaveTestMode,
        D::AskJoinerToCheck => ActionKind::AskJoinerToCheck,
        D::UseBackupServer => ActionKind::UseBackupServer,
        D::EnableRouterMapping => ActionKind::EnableRouterMapping,
        D::SelfRepairs => ActionKind::SelfRepairs,
        D::MakeRoomForFiles => ActionKind::MakeRoomForFiles,
    }
}

/// Parses a full hex ID.
pub(crate) fn parse_id(s: &str) -> Option<EntryId> {
    pooch_core::profile::parse_hex32(s).map(Hash)
}
