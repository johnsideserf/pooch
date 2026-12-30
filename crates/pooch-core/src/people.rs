//! People (spike 7): display names, private nicknames, presence, and the
//! owner's and admins' stop switches for agents.
//!
//! - **Names.** A member sets their own name with a signed `profile_set`
//!   ([`MemberCore::set_profile`]); the rules are in
//!   [`pooch_auth::names`]. Names aren't unique. [`MemberCore::label`]
//!   shows the chosen name, with a long form of the short ID after it when
//!   another member's name looks the same ([`crate::faces`]); apps also
//!   show the badge ([`pooch_auth::names::badge()`]) next to every name. An
//!   agent can't set a profile: it is always shown by its handle and its
//!   owner's name for it, `agent-645e26 (helper)`, with the agent badge.
//! - **Nicknames** are private: kept in `nicknames.json` in this profile's
//!   folder, never signed or sent ([`Nicknames`]).
//! - **Presence** comes from the server over the control channel (see
//!   [`crate::control`]); "appear offline" is kept in `profile.json`.
//! - **Pause** (the agent's owner) and **mute** (admins) are signed
//!   entries; the resolver rejects a stopped agent's posts, and the MCP
//!   server refuses them first, in plain words.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pooch_auth::CommunityState;
use pooch_auth::names::{self, NameError};
use pooch_store::files::{Privacy, read_optional, write_atomic};
use pooch_wire::body::{AgentCap, AgentCaps, AgentFlag, Body, ProfileSet, Role};
use pooch_wire::{EntryId, IdentityId};

use crate::control::PresenceStatus;
use crate::error::CoreError;
use crate::member::{AuthState, MemberCore};

/// A name typed by someone, normalised, or refused in plain words.
pub fn check_display_name(name: &str) -> Result<String, CoreError> {
    names::normalize_name(name).map_err(name_error)
}

fn name_error(e: NameError) -> CoreError {
    CoreError::Cannot(
        format!("{}.", crate::channels::capitalise(e.words())),
        "Pick a name of up to 32 letters, digits, spaces or punctuation.",
    )
}

/// The name a person chose (not an agent: agents are named by their
/// owner's cert).
pub fn chosen_name(state: &CommunityState, id: &IdentityId) -> Option<String> {
    if state.agents.contains_key(id) {
        return None;
    }
    state.profiles.get(id).map(|p| p.name.clone())
}

/// The name an agent's owner gave it (`local:NAME` in the cert).
pub fn agent_name(state: &CommunityState, id: &IdentityId) -> Option<String> {
    state
        .agents
        .get(id)
        .and_then(|a| a.cert.provider.strip_prefix("local:"))
        .map(str::to_string)
}

/// Private nicknames, on this device only.
#[derive(Debug, Default)]
pub struct Nicknames {
    path: PathBuf,
    map: BTreeMap<IdentityId, String>,
    /// What each looks like ([`names::looks`]).
    looks: BTreeMap<IdentityId, Vec<String>>,
}

impl Nicknames {
    /// Reads `nicknames.json` in `dir` (none yet: empty).
    pub fn open(dir: &Path) -> Result<Nicknames, CoreError> {
        let path = dir.join("nicknames.json");
        let map: BTreeMap<IdentityId, String> = match read_optional(&path)? {
            None => BTreeMap::new(),
            Some(b) => {
                let raw: BTreeMap<String, String> = serde_json::from_slice(&b)
                    .map_err(|e| CoreError::corrupt(&path, &e.to_string()))?;
                raw.into_iter()
                    .filter_map(|(k, v)| crate::profile::parse_hash(&k).map(|id| (id, v)))
                    .collect()
            }
        };
        let looks = map.iter().map(|(k, v)| (*k, names::looks(v))).collect();
        Ok(Nicknames { path, map, looks })
    }

    /// The nickname for `id`, if any.
    pub fn get(&self, id: &IdentityId) -> Option<&str> {
        self.map.get(id).map(String::as_str)
    }

    /// What the nickname for `id` looks like; empty if there is none.
    pub(crate) fn looks(&self, id: &IdentityId) -> &[String] {
        self.looks.get(id).map_or(&[], Vec::as_slice)
    }

    /// Every nickname.
    pub fn all(&self) -> &BTreeMap<IdentityId, String> {
        &self.map
    }

    fn set(&mut self, id: IdentityId, nick: Option<String>) -> Result<(), CoreError> {
        match &nick {
            Some(n) => self.looks.insert(id, names::looks(n)),
            None => self.looks.remove(&id),
        };
        match nick {
            Some(n) => self.map.insert(id, n),
            None => self.map.remove(&id),
        };
        let raw: BTreeMap<String, &String> =
            self.map.iter().map(|(k, v)| (k.to_hex(), v)).collect();
        let json = serde_json::to_vec_pretty(&raw)
            .map_err(|e| CoreError::corrupt(&self.path, &e.to_string()))?;
        write_atomic(&self.path, &json, Privacy::OwnerOnly)?;
        Ok(())
    }
}

/// Someone's presence as this device sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Online.
    Online,
    /// Idle.
    Idle,
    /// Offline, appearing offline, or unknown (this device is offline).
    Offline,
}

impl MemberCore {
    /// Sets your display name (and avatar) in this community: a signed
    /// entry everyone in the community sees. An empty name goes back to
    /// the key-derived one. Agents can't: their name comes from their
    /// owner.
    pub fn set_profile(&mut self, name: &str, avatar: Option<&str>) -> Result<EntryId, CoreError> {
        let view = self.store().membership();
        if view
            .identities()
            .agent_of(view.graph(), &self.identity())
            .is_some()
        {
            return Err(CoreError::Cannot(
                "An agent's name is set by the person who runs it.".into(),
                "Ask its owner to add it again under another name.",
            ));
        }
        let name = if name.trim().is_empty() {
            String::new()
        } else {
            check_display_name(name)?
        };
        if let Some(a) = avatar {
            names::check_avatar(a).map_err(name_error)?;
        }
        let body = Body::ProfileSet(ProfileSet {
            name,
            avatar: avatar.map(str::to_string),
        });
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// Sets your display name now if your membership has synced, or as
    /// soon as it has (right after joining). Checked now either way.
    pub fn set_name_soon(&mut self, name: &str) -> Result<(), CoreError> {
        let name = check_display_name(name)?;
        if self.state().is_member(&self.identity()) {
            self.set_profile(&name, None)?;
            return Ok(());
        }
        self.profile.config.pending_name = Some(name);
        self.profile.save_config()
    }

    /// Signs the name given at join once this identity is a member.
    pub(crate) fn run_pending_name(&mut self) -> Result<(), CoreError> {
        let me = self.identity();
        if !self.state().is_member(&me) {
            return Ok(());
        }
        if let Some(name) = self.profile.config.pending_name.take() {
            // A refusal now (say an agent profile) just drops the name:
            // it was checked when given.
            let _ = self.set_profile(&name, None);
            self.profile.save_config()?;
        }
        Ok(())
    }

    /// The name you chose here, if any.
    pub fn my_profile(&self) -> Option<pooch_auth::Profile> {
        self.store()
            .membership()
            .state()
            .profiles
            .get(&self.identity())
            .cloned()
    }

    /// Sets (or with `None` clears) your private nickname for someone.
    /// Never leaves this device.
    pub fn set_nickname(&mut self, id: IdentityId, nick: Option<&str>) -> Result<(), CoreError> {
        let nick = match nick.map(str::trim) {
            None | Some("") => None,
            Some(n) => Some(check_display_name(n).or_else(|e| {
                // A nickname may look like a handle (it's private).
                if matches!(names::normalize_name(n), Err(NameError::Reserved)) {
                    Ok(n.to_string())
                } else {
                    Err(e)
                }
            })?),
        };
        self.nicknames.set(id, nick)
    }

    /// Your private nicknames.
    pub fn nicknames(&self) -> &Nicknames {
        &self.nicknames
    }

    /// The safety number you and `other` can compare to check that you see
    /// each other's real keys.
    pub fn safety_number(&self, other: &IdentityId) -> String {
        names::safety_number(&self.identity().0, &other.0)
    }

    /// How `id` appears now. You see yourself as you appear to others.
    pub fn presence_of(&self, id: &IdentityId) -> Seen {
        match self.presence.get(id) {
            Some(PresenceStatus::Online) => Seen::Online,
            Some(PresenceStatus::Idle) => Seen::Idle,
            _ => Seen::Offline,
        }
    }

    /// Who the server says is online or idle.
    pub fn presence(&self) -> &BTreeMap<IdentityId, PresenceStatus> {
        &self.presence
    }

    /// How this device asks to appear.
    pub fn my_presence(&self) -> PresenceStatus {
        self.my_presence
    }

    /// Online or idle (the app's inactivity timer). Ignored while you
    /// appear offline.
    pub fn set_idle(&mut self, idle: bool) {
        if self.my_presence == PresenceStatus::Hidden {
            return;
        }
        let want = if idle {
            PresenceStatus::Idle
        } else {
            PresenceStatus::Online
        };
        self.announce(want);
    }

    /// "Appear offline": stays connected, but nobody sees you online.
    /// Remembered on this device.
    pub fn set_appear_offline(&mut self, hidden: bool) -> Result<(), CoreError> {
        if self.profile.config.appear_offline != hidden {
            self.profile.config.appear_offline = hidden;
            self.profile.save_config()?;
        }
        self.announce(if hidden {
            PresenceStatus::Hidden
        } else {
            PresenceStatus::Online
        });
        Ok(())
    }

    /// True if you chose to appear offline.
    pub fn appears_offline(&self) -> bool {
        self.profile.config.appear_offline
    }

    fn announce(&mut self, status: PresenceStatus) {
        if self.my_presence == status {
            return;
        }
        self.my_presence = status;
        if *self.auth() == AuthState::Ready {
            self.send_presence();
        }
    }

    /// Pauses (`true`) or resumes one of your agents. While paused it
    /// can't post: its MCP server says so, and everyone's app rejects
    /// what it signs anyway.
    pub fn pause_agent(&mut self, agent: IdentityId, on: bool) -> Result<EntryId, CoreError> {
        let state = self.store().membership().state();
        if state.paused.contains(&agent) == on {
            return Err(CoreError::Cannot(
                format!(
                    "{} is already {}.",
                    self.label(&agent),
                    if on { "paused" } else { "running" }
                ),
                "Nothing to do.",
            ));
        }
        let body = Body::AgentPause(AgentFlag { agent, on });
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// Mutes (`true`) or unmutes an agent (admins). A muted agent can't
    /// post anywhere in the community.
    pub fn mute_agent(&mut self, agent: IdentityId, on: bool) -> Result<EntryId, CoreError> {
        let state = self.store().membership().state();
        if state.muted.contains(&agent) == on {
            return Err(CoreError::Cannot(
                format!(
                    "{} is already {}.",
                    self.label(&agent),
                    if on { "muted" } else { "unmuted" }
                ),
                "Nothing to do.",
            ));
        }
        let body = Body::AgentMute(AgentFlag { agent, on });
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// Whether an agent may open attachments: its owner and the admins
    /// each have to allow it. `None` if it isn't a certified agent.
    pub fn agent_attachments(&self, agent: &IdentityId) -> Option<AttachmentAccess> {
        let state = self.state();
        let info = state.agents.get(agent)?;
        Some(AttachmentAccess {
            owner: info.cert.requested.can_read_attachments,
            admins: state
                .agent_caps
                .get(agent)
                .is_some_and(|c| c.can_read_attachments),
        })
    }

    /// Allows (`true`) or forbids an agent to open attachments (spike 9),
    /// as its owner, as an admin, or as both if we are both. Returns what
    /// is allowed now.
    pub fn set_agent_attachments(
        &mut self,
        agent: IdentityId,
        on: bool,
    ) -> Result<AttachmentAccess, CoreError> {
        let state = self.state();
        let me = self.identity();
        let Some(info) = state.agents.get(&agent) else {
            return Err(CoreError::Cannot(
                format!("{} isn't an agent.", self.label(&agent)),
                "Pick one of the community's agents.",
            ));
        };
        let mine = info.owner == me;
        let admin = state.role(&me) >= Some(Role::Admin);
        if !mine && !admin {
            return Err(CoreError::NotAllowed(
                "Only the agent's owner and admins can do that.".into(),
            ));
        }
        if mine && info.cert.requested.can_read_attachments != on {
            let mut cert = info.cert.clone();
            cert.requested.can_read_attachments = on;
            let body = Body::AgentCert(cert);
            self.check_membership(&body)?;
            self.sign_and_add(None, &body)?;
        }
        let cap = state
            .agent_caps
            .get(&agent)
            .cloned()
            .unwrap_or_else(pooch_auth::default_agent_cap);
        if admin && cap.can_read_attachments != on {
            let body = Body::AgentCap(AgentCap {
                agent,
                caps: AgentCaps {
                    can_read_attachments: on,
                    ..cap
                },
            });
            self.check_membership(&body)?;
            self.sign_and_add(None, &body)?;
        }
        Ok(self.agent_attachments(&agent).unwrap_or_default())
    }
}

/// Who allows an agent to open attachments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttachmentAccess {
    /// Its owner does.
    pub owner: bool,
    /// The admins do.
    pub admins: bool,
}

impl AttachmentAccess {
    /// Both do, so it may.
    pub fn allowed(&self) -> bool {
        self.owner && self.admins
    }
}
