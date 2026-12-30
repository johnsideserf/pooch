//! File names are untrusted: they come from someone else's computer, and
//! end up on screens and in the Downloads folder.
//!
//! [`safe_name`] is applied when a file is attached and again when one is
//! shown or saved, whatever the sender's app did.

/// Longest name in characters.
const MAX_CHARS: usize = 120;
/// Longest name in bytes: room for " (99)" within the 255 most file
/// systems allow.
const MAX_BYTES: usize = 240;
/// Longest extension kept when a long name is shortened.
const MAX_EXT: usize = 20;

/// Characters that draw nothing or change the direction of the text around
/// them, so a name can read as something it isn't.
fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(u32::from(c),
            0x00AD | 0x034F | 0x061C | 0x115F..=0x1160 | 0x17B4..=0x17B5
            | 0x180B..=0x180F | 0x200B..=0x200F | 0x2028..=0x202E
            | 0x2060..=0x206F | 0x2800 | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF
            | 0xFFA0 | 0xFFF0..=0xFFFB | 0xE000..=0xF8FF | 0xE0000..=0x10FFFF)
}

/// Names Windows gives to devices, whatever the extension.
fn reserved(stem: &str) -> bool {
    let s = stem.trim_end().to_uppercase();
    if matches!(
        s.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    let Some(rest) = s.strip_prefix("COM").or_else(|| s.strip_prefix("LPT")) else {
        return false;
    };
    let mut c = rest.chars();
    matches!(
        (c.next(), c.next()),
        (Some('0'..='9' | '¹' | '²' | '³'), None)
    )
}

/// The extension that decides what a computer does with the file: what
/// follows the last dot, if it looks like one.
pub fn extension(name: &str) -> Option<&str> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty()
        && !ext.is_empty()
        && ext.chars().count() <= MAX_EXT
        && !ext.contains(char::is_whitespace))
    .then_some(ext)
}

/// A version of `name` that is safe to show and to save: no folders, no
/// invisible or direction-changing characters, nothing Windows refuses, at
/// most 120 characters. Never empty.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut out = String::with_capacity(last.len());
    let mut space = false;
    for c in last.chars() {
        // Runs of blanks could push the real extension out of sight.
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if invisible(c) {
            continue;
        }
        if std::mem::take(&mut space) && !out.is_empty() {
            out.push(' ');
        }
        out.push(match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            // Look-alikes of the path separators and the dot.
            '\u{2044}' | '\u{2215}' | '\u{29F8}' | '\u{FF0F}' | '\u{FF3C}' => '_',
            '\u{2024}' | '\u{FF0E}' => '.',
            c => c,
        });
    }
    let trimmed = |s: &str| s.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    let mut out = trimmed(&out);
    if out.is_empty() {
        return "file".into();
    }
    if reserved(out.split('.').next().unwrap_or("")) {
        out.insert(0, '_');
    }
    shorten(&out)
}

/// Cuts the middle out of a long name, keeping its extension.
fn shorten(name: &str) -> String {
    if name.chars().count() <= MAX_CHARS && name.len() <= MAX_BYTES {
        return name.to_string();
    }
    let ext = extension(name).map(|e| format!(".{e}")).unwrap_or_default();
    let stem = &name[..name.len() - ext.len()];
    let mut out = String::new();
    for c in stem.chars() {
        if out.chars().count() + 1 + ext.chars().count() >= MAX_CHARS
            || out.len() + c.len_utf8() + '…'.len_utf8() + ext.len() > MAX_BYTES
        {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out + &ext
}

/// `name` with a number before the extension: `photo (2).jpg`.
pub fn numbered(name: &str, n: u32) -> String {
    match extension(name) {
        Some(ext) => {
            let stem = &name[..name.len() - ext.len() - 1];
            format!("{stem} ({n}).{ext}")
        }
        None => format!("{name} ({n})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn ordinary_names_are_left_alone() {
        for n in [
            "photo.jpg",
            "Résumé 2026.pdf",
            "写真.png",
            "notes",
            "archive.tar.gz",
            "a-b_c (1).txt",
        ] {
            assert_eq!(safe_name(n), n);
        }
    }

    #[test]
    fn path_parts_are_dropped() {
        for (n, want) in [
            ("../../etc/passwd", "passwd"),
            ("..\\..\\Windows\\win.ini", "win.ini"),
            ("/etc/cron.d/x", "x"),
            ("C:\\Users\\a\\b.txt", "b.txt"),
            ("..", "file"),
            ("a/", "file"),
            ("", "file"),
            (".bashrc", "bashrc"),
        ] {
            assert_eq!(safe_name(n), want, "{n}");
        }
    }

    #[test]
    fn bidi_and_invisible_characters_are_removed() {
        // Reads as "photoexe.jpg" with the override in place.
        assert_eq!(safe_name("photo\u{202E}gpj.exe"), "photogpj.exe");
        assert_eq!(safe_name("a\u{200B}b\u{2066}c\u{0}\u{7}.txt"), "abc.txt");
        assert_eq!(
            safe_name("photo.jpg                              .exe"),
            "photo.jpg .exe"
        );
    }

    #[test]
    fn windows_names_are_defused() {
        for (n, want) in [
            ("CON", "_CON"),
            ("con.txt", "_con.txt"),
            ("nul.tar.gz", "_nul.tar.gz"),
            ("LPT1.jpg", "_LPT1.jpg"),
            ("COM10.txt", "COM10.txt"),
            ("console.txt", "console.txt"),
            ("a:b?.txt", "a_b_.txt"),
            ("trailing. . ", "trailing"),
        ] {
            assert_eq!(safe_name(n), want, "{n}");
        }
    }

    #[test]
    fn a_double_extension_stays_visible() {
        assert_eq!(safe_name("photo.jpg.exe"), "photo.jpg.exe");
        assert_eq!(extension("photo.jpg.exe"), Some("exe"));
        let long = format!("{}.jpg.exe", "a".repeat(500));
        let s = safe_name(&long);
        assert!(s.ends_with("….exe"), "{s}");
        assert_eq!(s.chars().count(), 120);
        assert_eq!(extension("README"), None);
        assert_eq!(extension("v1. final notes"), None);
    }

    #[test]
    fn numbering_goes_before_the_extension() {
        assert_eq!(numbered("photo.jpg", 1), "photo (1).jpg");
        assert_eq!(numbered("notes", 2), "notes (2)");
    }

    proptest! {
        #[test]
        fn any_name_comes_out_safe(n in any::<String>()) {
            let s = safe_name(&n);
            prop_assert!(!s.is_empty() && s.len() <= 241 && s.chars().count() <= 121);
            prop_assert!(!s.contains(['/', '\\', ':', '\0']));
            prop_assert!(!s.chars().any(invisible));
            prop_assert!(!s.starts_with(['.', ' ']) && !s.ends_with(['.', ' ']));
            prop_assert_eq!(safe_name(&s), s.clone(), "cleaning twice changes nothing");
        }
    }
}
