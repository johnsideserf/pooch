//! Errors as the window shows them: one plain sentence, plus the one thing
//! to do (protocol-outline §2 rule 6).
//!
//! Every command returns `Result<T, UiError>`. Errors from `pooch-client`
//! are already in plain words and pass through unchanged; errors the app
//! layer makes itself (a community that isn't open, an empty name, a
//! settings file that can't be saved) are written here in the same style.
//! Nothing technical (paths aside) reaches the window.

use pooch_client::ClientError;
use serde::{Deserialize, Serialize};

/// An error for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiError {
    /// Stable code (from the core, or `app.*` for the app's own).
    pub code: String,
    /// One plain sentence.
    pub message: String,
    /// What to do about it (may be empty).
    pub action: String,
}

impl std::fmt::Display for UiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UiError {}

impl From<ClientError> for UiError {
    fn from(e: ClientError) -> Self {
        UiError {
            code: e.code,
            message: strip_cli(&e.message),
            action: strip_cli(&e.action),
        }
    }
}

impl UiError {
    fn new(code: &str, message: impl Into<String>, action: &str) -> UiError {
        UiError {
            code: code.into(),
            message: message.into(),
            action: action.into(),
        }
    }

    /// The community isn't open in this window.
    pub fn not_open() -> UiError {
        UiError::new(
            "app.not_open",
            "That community isn't open in the app.",
            "Pick it again from the list on the left.",
        )
    }

    /// A required name was empty or too long.
    pub fn bad_name(what: &str, max: usize) -> UiError {
        UiError::new(
            "app.bad_name",
            format!("The {what} needs between 1 and {max} characters."),
            "Type a shorter name, or one that isn't empty.",
        )
    }

    /// No invite link was given.
    pub fn no_link() -> UiError {
        UiError::new(
            "app.no_link",
            "Paste the invite link you were sent.",
            "It starts with https://pooch.chat/i#",
        )
    }

    /// A message over the size limit.
    pub fn too_long(len: usize, max: usize) -> UiError {
        UiError::new(
            "app.too_long",
            format!("That message is too long ({len} characters; the limit is {max})."),
            "Split it into a few messages.",
        )
    }

    /// Hosting isn't running for a community that needs it.
    pub fn not_hosting() -> UiError {
        UiError::new(
            "app.not_hosting",
            "This computer isn't hosting that community.",
            "Turn hosting on in the community's menu.",
        )
    }

    /// This computer doesn't host that community.
    pub fn not_host() -> UiError {
        UiError::new(
            "app.not_host",
            "That community is hosted on someone else's computer.",
            "Only the computer that hosts a community can turn hosting on or off.",
        )
    }

    /// Settings couldn't be read or saved.
    pub fn prefs(what: &str) -> UiError {
        UiError::new(
            "app.settings",
            format!("Pooch couldn't {what} its settings on this computer."),
            "Check that your disk isn't full, then try again.",
        )
    }

    /// The window named a file that isn't attached (any more).
    pub fn not_attached() -> UiError {
        UiError::new(
            "app.not_attached",
            "That file isn't attached any more.",
            "Attach it again.",
        )
    }

    /// A file didn't arrive as it was announced.
    pub fn file_changed() -> UiError {
        UiError::new(
            "app.file_changed",
            "That file changed while Pooch was reading it.",
            "Attach it again.",
        )
    }

    /// More files are being attached than anyone needs.
    pub fn too_many_attached() -> UiError {
        UiError::new(
            "app.too_many_attached",
            "There are too many files attached at once.",
            "Send or remove some first.",
        )
    }

    /// No room to keep an attached file until it is sent.
    pub fn attach_disk() -> UiError {
        UiError::new(
            "app.attach_disk",
            "Pooch couldn't keep a copy of that file to send.",
            "Check that your disk isn't full, then try again.",
        )
    }

    /// The system doesn't say where downloads go.
    pub fn no_downloads() -> UiError {
        UiError::new(
            "app.no_downloads",
            "Pooch couldn't find your Downloads folder.",
            "Check that it exists, then try again.",
        )
    }

    /// Getting back in with a recovery code was cancelled, or another try
    /// took its place (spike 17). The window asked for that.
    pub fn stopped() -> UiError {
        UiError::new("app.stopped", "Stopped. Nothing was changed.", "Try again.")
    }

    /// The window wants to go on with a recovery that isn't held here.
    pub fn nothing_to_recover() -> UiError {
        UiError::new(
            "app.nothing_to_recover",
            "Pooch has to ask the community again first. Nothing was changed.",
            "Start again with the same code.",
        )
    }

    /// The community is closed while a recovery code is used for it.
    pub fn getting_back_in() -> UiError {
        UiError::new(
            "app.getting_back_in",
            "You're getting back into that community with your code right now.",
            "Finish that or stop it first.",
        )
    }

    /// The community can't be closed: something in it is still at work.
    pub fn still_busy() -> UiError {
        UiError::new(
            "app.still_busy",
            "Pooch is still busy with something in that community. Nothing was changed.",
            "Try again in a moment.",
        )
    }

    /// The app's settings would be unreasonably large.
    pub fn prefs_too_big() -> UiError {
        UiError::new(
            "app.settings_too_big",
            "The app's settings grew too big to save.",
            "Clear a few long drafts, then try again.",
        )
    }
}

/// The core's actions are written for the command line (`pooch doctor`,
/// `pooch channel list`). In the app, a backticked command isn't
/// something to type, so it is replaced with the app's own wording.
pub fn strip_cli(action: &str) -> String {
    if !action.contains('`') {
        return action.to_string();
    }
    const APP: &[(&str, &str)] = &[
        (
            "see `pooch channel list` for yours",
            "see the channel list for yours",
        ),
        ("`pooch doctor` can help", "the Connection panel can help"),
        ("run `pooch doctor`", "open the Connection panel"),
        ("Run `pooch doctor`", "Open the Connection panel"),
        ("`pooch outbox`", "the message's retry and discard buttons"),
        (
            "with `pooch channel create NAME --restricted`",
            "with \"Create channel\", ticking \"Only some people\"",
        ),
        (
            "with `pooch channel list` (channels and DMs) or `pooch members`",
            "in the channel list or the member list",
        ),
        (
            "Check the list with `pooch members`",
            "Check the member list",
        ),
        (
            "See `pooch member banned`",
            "See the list of banned people under the members",
        ),
        (
            "The owner saves it with `pooch recovery save`",
            "The owner saves it in Pooch",
        ),
        (
            "Run `pooch recovery save` on the device you joined with",
            "Open Settings on the device you joined with",
        ),
        ("then try `pooch recovery save` again", "then try again"),
        (
            "replace it with `pooch recovery replace`",
            "replace it in Settings",
        ),
        ("Save it with `pooch recovery save`", "Save it in Settings"),
        (" (`pooch device add`)", ""),
    ];
    let mut out = action.to_string();
    for (cli, app) in APP {
        out = out.replace(cli, app);
    }
    // Anything left in backticks is still a command: show it plainly.
    out.replace('`', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_errors_pass_through_in_plain_words() {
        let e: UiError = ClientError {
            code: "invite.expired".into(),
            message: "This invite link has expired.".into(),
            action: "Ask the person who invited you for a new link.".into(),
        }
        .into();
        assert_eq!(e.code, "invite.expired");
        assert_eq!(e.message, "This invite link has expired.");
        assert_eq!(e.action, "Ask the person who invited you for a new link.");
    }

    #[test]
    fn cli_commands_become_app_words() {
        assert_eq!(
            strip_cli("Ask an admin to add you, or see `pooch channel list` for yours."),
            "Ask an admin to add you, or see the channel list for yours."
        );
        assert_eq!(
            strip_cli("Run `pooch doctor`, or ask the community's owner."),
            "Open the Connection panel, or ask the community's owner."
        );
        assert_eq!(
            strip_cli("Retry or discard it first (`pooch outbox`)."),
            "Retry or discard it first (the message's retry and discard buttons)."
        );
        assert_eq!(
            strip_cli("Nobody banned matches \"Bob\". See `pooch member banned`."),
            "Nobody banned matches \"Bob\". See the list of banned people under the members."
        );
        assert!(!strip_cli("Use `something else` here").contains('`'));
        assert_eq!(strip_cli("Nothing to change."), "Nothing to change.");
    }

    #[test]
    fn app_errors_have_a_message_and_an_action() {
        for e in [
            UiError::not_open(),
            UiError::bad_name("community name", 48),
            UiError::no_link(),
            UiError::too_long(5000, 4000),
            UiError::not_hosting(),
            UiError::not_host(),
            UiError::prefs("save"),
            UiError::prefs_too_big(),
            UiError::not_attached(),
            UiError::file_changed(),
            UiError::too_many_attached(),
            UiError::attach_disk(),
            UiError::no_downloads(),
            UiError::stopped(),
            UiError::nothing_to_recover(),
            UiError::getting_back_in(),
            UiError::still_busy(),
        ] {
            assert!(e.code.starts_with("app."), "{e:?}");
            assert!(e.message.ends_with('.'), "{e:?}");
            assert!(!e.action.is_empty(), "{e:?}");
            for jargon in ["MLS", "epoch", "peer", "key package", "Iroh"] {
                assert!(!e.message.contains(jargon) && !e.action.contains(jargon));
            }
        }
    }

    #[test]
    fn serialises_for_the_window() {
        let json = serde_json::to_value(UiError::not_open()).unwrap_or_default();
        assert_eq!(json["code"], "app.not_open");
        assert!(json["message"].is_string() && json["action"].is_string());
    }
}
