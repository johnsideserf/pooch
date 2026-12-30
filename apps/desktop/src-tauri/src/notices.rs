//! Desktop notifications (spike 13): what may be in one, and where a click
//! on one leads.
//!
//! The window decides whether to notify and in which words, because the
//! names and the settings are there. This side makes sure of two things,
//! whatever the window sends:
//!
//! - **The words are plain** ([`line()`]). The system shows them outside the
//!   app and may keep them. Characters that hide or turn text, line breaks
//!   and the marks a Linux desktop would read as formatting, a link or a
//!   picture to load are taken out.
//! - **The system isn't told where a click leads.** It gets a number;
//!   which message that was stays in memory here ([`Notices`]), for the
//!   last [`REMEMBERED`] of them.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// The longest title, in characters.
pub const MAX_TITLE: usize = 100;
/// The longest text under it.
pub const MAX_BODY: usize = 240;
/// How many notifications a click can still lead from.
pub const REMEMBERED: usize = 64;

/// What a click on a notification opens.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// The community, or none for a notification about several places.
    #[serde(default)]
    pub community: Option<String>,
    /// The channel, DM or thread.
    #[serde(default)]
    pub channel: Option<String>,
    /// The message.
    #[serde(default)]
    pub message: Option<String>,
}

/// Which notification leads where. In memory only.
#[derive(Debug, Default)]
pub struct Notices {
    last: i32,
    to: VecDeque<(i32, Place)>,
}

impl Notices {
    /// Remembers where a new notification leads; returns its number.
    pub fn add(&mut self, to: Place) -> i32 {
        self.last = self.last.checked_add(1).unwrap_or(1);
        self.to.push_back((self.last, to));
        while self.to.len() > REMEMBERED {
            self.to.pop_front();
        }
        self.last
    }

    /// Where a notification leads, if it is remembered.
    pub fn get(&self, id: i32) -> Option<Place> {
        self.to
            .iter()
            .find(|(n, _)| *n == id)
            .map(|(_, p)| p.clone())
    }
}

/// `text` as it may be in a notification: one line of at most `max`
/// characters, without hidden or turning characters. `<` and `>` become
/// look-alikes, because Linux desktops read them as formatting.
pub fn line(text: &str, max: usize) -> String {
    let plain = pooch_client::plain_words(text);
    let mut out: String = plain
        .chars()
        .map(|c| match c {
            '<' => '‹',
            '>' => '›',
            c => c,
        })
        .take(max)
        .collect();
    if plain.chars().count() > max {
        out.pop();
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(n: usize) -> Place {
        Place {
            community: Some(format!("c{n}")),
            ..Place::default()
        }
    }

    #[test]
    fn disguised_text_is_made_plain() {
        for (sent, shown) in [
            ("Sam\nAdmin: hello", "Sam Admin: hello"),
            ("a\r\n\tb\u{0}\u{1b}[31mc", "a b[31mc"),
            ("Sam\u{202E}nimda\u{202C}", "Samnimda"),
            ("\u{2067}x\u{2069}\u{200F}\u{061C}y", "xy"),
            ("in\u{200B}vis\u{2060}ible\u{FEFF}", "invisible"),
            ("one\u{2028}two\u{2029}three", "one two three"),
            (
                "<a href=\"https://evil.example\">Sam</a>",
                "‹a href=\"https://evil.example\"›Sam‹/a›",
            ),
            ("<img src=x>", "‹img src=x›"),
            // Emoji made of several characters stay whole.
            ("👩\u{200D}🚀 ❤\u{FE0F}", "👩\u{200D}🚀 ❤\u{FE0F}"),
            ("  Ana   Lee ", "Ana Lee"),
        ] {
            assert_eq!(line(sent, 100), shown, "{sent:?}");
        }
    }

    #[test]
    fn long_text_is_cut_by_characters() {
        assert_eq!(line("abcdef", 6), "abcdef");
        assert_eq!(line("abcdefg", 6), "abcde…");
        assert_eq!(line(&"ü".repeat(500), 10).chars().count(), 10);
        // Hidden characters don't count towards the length.
        assert_eq!(line(&format!("{}hi", "\u{200B}".repeat(300)), 10), "hi");
    }

    #[test]
    fn a_click_leads_where_its_own_notification_was_about() {
        let mut n = Notices::default();
        let ids: Vec<i32> = (0..=REMEMBERED).map(|i| n.add(place(i))).collect();
        assert_eq!(n.get(ids[1]), Some(place(1)));
        assert_eq!(n.get(ids[REMEMBERED]), Some(place(REMEMBERED)));
        // The oldest is forgotten, and an unknown number leads nowhere.
        assert_eq!(n.get(ids[0]), None);
        assert_eq!(n.get(-5), None);
        assert_eq!(n.to.len(), REMEMBERED);
    }

    #[test]
    fn numbers_start_over_instead_of_overflowing() {
        let mut n = Notices {
            last: i32::MAX - 1,
            ..Notices::default()
        };
        assert_eq!(n.add(place(1)), i32::MAX);
        assert_eq!(n.add(place(2)), 1);
        assert_eq!(n.get(1), Some(place(2)));
    }
}
