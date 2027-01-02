//! Core errors. Each has a stable [`CoreError::code`], a plain message
//! ([`std::fmt::Display`]) and one suggested action
//! ([`CoreError::action`]), as protocol-outline §2 requires of every core
//! error.

use std::fmt;
use std::path::{Path, PathBuf};

use pooch_files::FilesError;
use pooch_invite::InviteError;
use pooch_pairing::{CodeError, PairError};
use pooch_store::StoreError;

use crate::control::Ended;
use crate::joining::LinkScope;
use crate::mail::PrivateTrouble;

/// Something went wrong.
#[derive(Debug)]
pub enum CoreError {
    /// Disk trouble.
    Store(StoreError),
    /// A bad invite link.
    Invite(InviteError),
    /// The community said no.
    Refused {
        /// Stable code from the host.
        code: String,
        /// The host's plain message.
        message: String,
    },
    /// Device pairing failed.
    Pair(PairError),
    /// A pairing code could not be read.
    Code(CodeError),
    /// The network could not be set up.
    Network(String),
    /// The community's server didn't answer while joining, up to the time
    /// limit.
    Unreachable {
        /// From where the link can work at all.
        scope: LinkScope,
        /// Details (for `--verbose`).
        detail: String,
    },
    /// Timed out waiting for something.
    Timeout(&'static str),
    /// No profile in this directory.
    NoProfile(PathBuf),
    /// A profile already exists there.
    AlreadyExists(PathBuf),
    /// A key file is missing.
    MissingKey(PathBuf),
    /// A file is damaged.
    Corrupt {
        /// Which file.
        what: String,
        /// Details (for `--verbose`).
        detail: String,
    },
    /// The entry log has no genesis.
    EmptyLog,
    /// No OS randomness.
    NoRandomness,
    /// Not allowed (permissions, caps).
    NotAllowed(String),
    /// Can't be done as asked, for a reason that isn't permission (a bad
    /// name, nothing to change): the message and the one thing to do.
    Cannot(String, &'static str),
    /// Something about a recovery code that an app has words of its own for
    /// (spike 17): a stable code, the message and the one thing to do.
    Recovery(&'static str, String, &'static str),
    /// Something named does not exist (channel, task, agent).
    NotFound(String),
    /// A name that could mean several things: the message lists them, a
    /// line each (spike 12).
    Ambiguous(String),
    /// A choice that isn't built yet.
    NotYet(&'static str),
    /// An entry was refused locally.
    Rejected(String),
    /// Encryption keys aren't ready for this yet (spike 4): retry shortly.
    NotReady(String),
    /// A profile folder written by an earlier version, which this one can't
    /// read ([`crate::profile::VERSION`]).
    OldFormat(PathBuf),
    /// Something about a file (spike 9).
    Files(FilesError),
    /// The private messages on this device can't be read or written.
    Private(crate::mail::PrivateTrouble),
    /// A crash simulated by a test at a named point (never in normal use).
    #[doc(hidden)]
    SimulatedCrash(&'static str),
}

impl CoreError {
    pub(crate) fn corrupt(what: impl AsRef<Path>, detail: &str) -> CoreError {
        CoreError::Corrupt {
            what: what.as_ref().display().to_string(),
            detail: detail.to_string(),
        }
    }

    /// A stable code.
    pub fn code(&self) -> String {
        match self {
            CoreError::Store(e) => e.code().into(),
            CoreError::Invite(e) => e.code().into(),
            CoreError::Refused { code, .. } => code.clone(),
            CoreError::Pair(_) => "pair.failed".into(),
            CoreError::Code(_) => "pair.bad_code".into(),
            CoreError::Network(_) => "net.setup".into(),
            CoreError::Unreachable { .. } => "net.unreachable".into(),
            CoreError::Timeout(_) => "net.timeout".into(),
            CoreError::NoProfile(_) => "profile.missing".into(),
            CoreError::AlreadyExists(_) => "profile.exists".into(),
            CoreError::MissingKey(_) => "keys.missing".into(),
            CoreError::Corrupt { .. } => "store.corrupt".into(),
            CoreError::EmptyLog => "store.empty".into(),
            CoreError::NoRandomness => "os.random".into(),
            CoreError::NotAllowed(_) => "auth.not_allowed".into(),
            CoreError::Cannot(..) => "input.cannot".into(),
            CoreError::Recovery(code, ..) => (*code).into(),
            CoreError::NotFound(_) => "not_found".into(),
            CoreError::Ambiguous(_) => "name.ambiguous".into(),
            CoreError::NotYet(_) => "not_yet".into(),
            CoreError::Rejected(_) => "entry.rejected".into(),
            CoreError::NotReady(_) => "keys.not_ready".into(),
            CoreError::OldFormat(_) => "profile.old_format".into(),
            CoreError::Files(e) => e.code().into(),
            CoreError::Private(PrivateTrouble::Damaged) => "private.damaged".into(),
            CoreError::Private(PrivateTrouble::Newer) => "private.newer".into(),
            CoreError::Private(PrivateTrouble::Disk) => "private.disk".into(),
            CoreError::SimulatedCrash(_) => "test.crash".into(),
        }
    }

    /// The one thing to do about it.
    pub fn action(&self) -> &'static str {
        match self {
            CoreError::Store(StoreError::Locked(_)) => {
                "Close the other Pooch window or command, then try again."
            }
            CoreError::Store(_) | CoreError::Corrupt { .. } | CoreError::EmptyLog => {
                "Run `pooch doctor` to check this computer's Pooch data."
            }
            CoreError::Refused { code, .. } if code == crate::host::SAVE_CODE_FIRST => {
                "The owner saves it with `pooch recovery save`. Then ask for a link again."
            }
            CoreError::Refused { code, .. } if code == crate::host::APP_TOO_OLD => {
                "Install the newest Pooch on this device."
            }
            CoreError::Refused { code, .. } if code == crate::member::HOST_TOO_OLD => {
                "Ask whoever runs the community to install the newest Pooch there."
            }
            CoreError::Refused { code, .. } if code == Ended::Recovered.code() => {
                "If it wasn't you, ask the owner or an admin to put your account out of the community."
            }
            CoreError::Refused { code, .. } if code.starts_with("recovery.") => {
                "Look at what you wrote down, and run `pooch recovery use` again."
            }
            CoreError::Refused { code, .. } if code == Ended::DeviceRemoved.code() => {
                "If you didn't do this, look at `pooch device list` on another of your devices."
            }
            CoreError::Invite(_) | CoreError::Refused { .. } => {
                "Ask the person who invited you for a new link."
            }
            CoreError::Pair(_) | CoreError::Code(_) => {
                "Run `pooch device add` again on the device that's already set up, and enter the new code on the new one."
            }
            CoreError::Network(_) | CoreError::Timeout(_) => {
                "Check that the host is running and this computer is online, then try again. `pooch doctor` can help."
            }
            CoreError::Unreachable { scope, .. } => {
                unreachable_action(*scope, cfg!(target_os = "macos"))
            }
            CoreError::NoProfile(_) => "Join a community first with `pooch join <link>`.",
            CoreError::AlreadyExists(_) => {
                "Use the existing community, or pick another data folder."
            }
            CoreError::MissingKey(_) => {
                "Restore the data folder from a backup, or link this device again with `pooch device link`."
            }
            CoreError::NoRandomness => "Restart the computer and try again.",
            CoreError::NotAllowed(_) => "Ask an admin or the owner if you need this.",
            CoreError::Cannot(_, action) | CoreError::Recovery(_, _, action) => action,
            CoreError::NotFound(_) => {
                "Check the name with `pooch channel list` (channels and DMs) or `pooch members`."
            }
            CoreError::Ambiguous(_) => {
                "Use the ID at the start of the right line instead of the title."
            }
            CoreError::NotYet(_) => "Use the default for now; this is coming in a later version.",
            CoreError::Rejected(_) => "Run `pooch doctor`, then try again.",
            CoreError::NotReady(_) => "Wait a few seconds while connected, then try again.",
            CoreError::OldFormat(_) => {
                "Move that folder out of the way first. If you host this community, start a new one and invite everybody again. If not, ask its host for a new invite link and join with it: `pooch join <link>`."
            }
            CoreError::Private(why) => match why {
                PrivateTrouble::Damaged => {
                    "If you have a copy of Pooch's folder from today, put it back. Otherwise start anew: Pooch keeps what can still be read, and the damaged files stay beside it."
                }
                PrivateTrouble::Newer => "Update Pooch.",
                PrivateTrouble::Disk => {
                    "Pooch keeps trying. Check that the disk isn't full and that nothing else has the folder locked."
                }
            },
            CoreError::Files(e) => match e {
                FilesError::Empty => "Pick another file.",
                FilesError::TooBig { .. } => {
                    "Send a smaller file, or ask whoever runs the community to raise the limit."
                }
                FilesError::Changed => "Wait until nothing is writing to it, then attach it again.",
                FilesError::Damaged | FilesError::Unknown => {
                    "Ask the person who sent it to send it again."
                }
                FilesError::Incomplete => "Stay connected until it has finished.",
                FilesError::NoRandomness => "Restart the computer and try again.",
                FilesError::Io { .. } => {
                    "Check that the file and the folder exist and that the disk isn't full."
                }
            },
            CoreError::SimulatedCrash(_) => "Restart Pooch.",
        }
    }

    /// Detail for `--verbose`.
    pub fn detail(&self) -> String {
        match self {
            CoreError::Store(e) => format!("{e:?}"),
            CoreError::Invite(InviteError::Damaged(d)) => d.clone(),
            CoreError::Network(d)
            | CoreError::Rejected(d)
            | CoreError::Unreachable { detail: d, .. } => d.clone(),
            CoreError::Corrupt { detail, .. } => detail.clone(),
            other => format!("{other:?}"),
        }
    }
}

/// What to do when the community can't be reached while joining. A Mac can
/// keep an app off the local network without the app being told.
fn unreachable_action(scope: LinkScope, mac: bool) -> &'static str {
    macro_rules! mac {
        ($s:literal) => {
            concat!(
                $s,
                " On this Mac, also check that Pooch is switched on under System Settings > Privacy & Security > Local Network."
            )
        };
    }
    macro_rules! say {
        ($s:literal) => {
            if mac { mac!($s) } else { $s }
        };
    }
    match scope {
        LinkScope::Anywhere => say!(
            "Ask the host whether Pooch is open and hosting, and whether a firewall on their computer lets it through. Check that you're online. Then try the same link again."
        ),
        LinkScope::HomeNetwork => say!(
            "Connect to the same Wi-Fi or router as the host, and ask whether Pooch is open and hosting there, and whether a firewall on that computer lets it through. Then try the same link again."
        ),
        LinkScope::ThisComputer => {
            "Open it on that computer, or ask the host for a link that works from yours."
        }
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::Store(e) => write!(f, "{e}"),
            CoreError::Invite(e) => write!(f, "{e}"),
            CoreError::Refused { message, .. } => f.write_str(message),
            CoreError::Pair(e) => write!(f, "{e}"),
            CoreError::Code(e) => write!(f, "{e}"),
            CoreError::Network(_) => f.write_str("Pooch couldn't start its network connection."),
            CoreError::Unreachable { scope, .. } => f.write_str(match scope {
                LinkScope::Anywhere => {
                    "Pooch couldn't reach the community. The host's computer may be off or offline."
                }
                LinkScope::HomeNetwork => {
                    "Pooch couldn't reach the community. This link works only on the host's own network, and the host's computer may be off."
                }
                LinkScope::ThisComputer => {
                    "Pooch couldn't reach the community. This link works only on the computer that hosts it."
                }
            }),
            CoreError::Timeout(what) => write!(f, "Pooch gave up waiting for {what}."),
            CoreError::NoProfile(p) => write!(f, "There's no Pooch community in {}.", p.display()),
            CoreError::AlreadyExists(p) => {
                write!(f, "There's already a Pooch community in {}.", p.display())
            }
            CoreError::MissingKey(p) => write!(
                f,
                "This device's key file is missing ({}), so Pooch can't sign as you.",
                p.display()
            ),
            CoreError::Corrupt { what, .. } => write!(f, "A Pooch data file is damaged: {what}."),
            CoreError::EmptyLog => f.write_str("This community's saved data is empty."),
            CoreError::NoRandomness => {
                f.write_str("This computer couldn't produce random numbers for new keys.")
            }
            CoreError::NotAllowed(m)
            | CoreError::Cannot(m, _)
            | CoreError::Recovery(_, m, _)
            | CoreError::NotFound(m)
            | CoreError::Ambiguous(m)
            | CoreError::NotReady(m) => f.write_str(m),
            CoreError::NotYet(m) => f.write_str(m),
            CoreError::Rejected(_) => f.write_str("Pooch refused to save that change."),
            CoreError::OldFormat(p) => write!(
                f,
                "The profile in {} was made by an older test version of Pooch. This version can't read it, so it can't be opened. Nothing in it was changed.",
                p.display()
            ),
            CoreError::Files(e) => write!(f, "{e}"),
            CoreError::Private(why) => f.write_str(match why {
                PrivateTrouble::Damaged => {
                    "The private messages on this device are damaged. Nothing was deleted."
                }
                PrivateTrouble::Newer => {
                    "A newer version of Pooch has written the private messages on this device."
                }
                PrivateTrouble::Disk => {
                    "Pooch can't open or save the private messages on this device at the moment."
                }
            }),
            CoreError::SimulatedCrash(at) => write!(f, "Simulated crash ({at})."),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<StoreError> for CoreError {
    fn from(e: StoreError) -> Self {
        CoreError::Store(e)
    }
}

impl From<FilesError> for CoreError {
    fn from(e: FilesError) -> Self {
        CoreError::Files(e)
    }
}

impl From<InviteError> for CoreError {
    fn from(e: InviteError) -> Self {
        CoreError::Invite(e)
    }
}

impl From<PairError> for CoreError {
    fn from(e: PairError) -> Self {
        CoreError::Pair(e)
    }
}

impl From<CodeError> for CoreError {
    fn from(e: CodeError) -> Self {
        CoreError::Code(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_community_that_cannot_be_reached_is_said_so_and_where_the_link_works() {
        use LinkScope::*;
        let words = |scope| {
            CoreError::Unreachable {
                scope,
                detail: String::new(),
            }
            .to_string()
        };
        for scope in [Anywhere, HomeNetwork, ThisComputer] {
            assert!(words(scope).contains("couldn't reach the community"));
            assert!(!words(scope).contains("network connection"));
        }
        assert!(words(Anywhere).contains("may be off"));
        assert!(!words(Anywhere).contains("only"));
        assert!(words(HomeNetwork).contains("only on the host's own network"));
        assert!(words(ThisComputer).contains("only on the computer that hosts it"));

        // A Mac's own switch, on a Mac only, and not for a link that never
        // leaves the computer.
        for scope in [Anywhere, HomeNetwork] {
            let on_a_mac = unreachable_action(scope, true);
            assert!(on_a_mac.contains("Privacy & Security > Local Network"));
            assert!(on_a_mac.starts_with(unreachable_action(scope, false)));
            assert!(!unreachable_action(scope, false).contains("Mac"));
        }
        assert!(!unreachable_action(ThisComputer, true).contains("Mac"));
    }
}
