//! What a file is, from its first bytes: never from its name, and never
//! from what its sender says.

/// Bytes [`sniff`] wants to see (fewer is fine for a shorter file).
pub const HEAD: usize = 4096;

/// A kind of file, as far as Pooch cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// JPEG picture.
    Jpeg,
    /// PNG picture.
    Png,
    /// GIF picture.
    Gif,
    /// WebP picture.
    Webp,
    /// HEIC, HEIF or AVIF picture. Not shown.
    Heic,
    /// TIFF picture (many camera raw files too). Not shown.
    Tiff,
    /// SVG: a document that can carry scripts. Never shown.
    Svg,
    /// HTML. Never shown.
    Html,
    /// PDF.
    Pdf,
    /// A video.
    Video,
    /// A sound file.
    Audio,
    /// A Word, Excel, PowerPoint or OpenDocument file.
    Office,
    /// A ZIP or other archive.
    Archive,
    /// Plain text.
    Text,
    /// Something else.
    Other,
}

impl FileKind {
    /// The type written into a message, and served to the web view for the
    /// four pictures Pooch shows.
    pub fn mime(self) -> &'static str {
        match self {
            FileKind::Jpeg => "image/jpeg",
            FileKind::Png => "image/png",
            FileKind::Gif => "image/gif",
            FileKind::Webp => "image/webp",
            FileKind::Heic => "image/heic",
            FileKind::Tiff => "image/tiff",
            FileKind::Svg => "image/svg+xml",
            FileKind::Html => "text/html",
            FileKind::Pdf => "application/pdf",
            FileKind::Video => "video/unknown",
            FileKind::Audio => "audio/unknown",
            FileKind::Office => "application/vnd.pooch.office",
            FileKind::Archive => "application/zip",
            FileKind::Text => "text/plain",
            FileKind::Other => "application/octet-stream",
        }
    }

    /// The kind a message claims. Anything unknown is [`FileKind::Other`].
    pub fn from_mime(m: &str) -> FileKind {
        const ALL: [FileKind; 14] = [
            FileKind::Jpeg,
            FileKind::Png,
            FileKind::Gif,
            FileKind::Webp,
            FileKind::Heic,
            FileKind::Tiff,
            FileKind::Svg,
            FileKind::Html,
            FileKind::Pdf,
            FileKind::Video,
            FileKind::Audio,
            FileKind::Office,
            FileKind::Archive,
            FileKind::Text,
        ];
        ALL.into_iter()
            .find(|k| k.mime() == m)
            .unwrap_or(FileKind::Other)
    }

    /// In a few plain words, for a file card.
    pub fn words(self) -> &'static str {
        match self {
            FileKind::Jpeg | FileKind::Png | FileKind::Gif | FileKind::Webp => "Picture",
            FileKind::Heic => "HEIC picture",
            FileKind::Tiff => "TIFF picture",
            FileKind::Svg => "SVG drawing",
            FileKind::Html => "Web page",
            FileKind::Pdf => "PDF",
            FileKind::Video => "Video",
            FileKind::Audio => "Audio",
            FileKind::Office => "Office document",
            FileKind::Archive => "Archive",
            FileKind::Text => "Text",
            FileKind::Other => "File",
        }
    }

    /// One of the four pictures Pooch shows.
    pub fn is_picture(self) -> bool {
        matches!(
            self,
            FileKind::Jpeg | FileKind::Png | FileKind::Gif | FileKind::Webp
        )
    }

    /// Files of this kind often carry details their sender doesn't see
    /// (place, author, device), and Pooch can't remove them.
    pub fn may_hide_details(self) -> bool {
        !self.is_picture() && self != FileKind::Text
    }
}

fn starts(b: &[u8], at: usize, what: &[u8]) -> bool {
    b.get(at..).is_some_and(|b| b.starts_with(what))
}

fn iso_media(b: &[u8]) -> Option<FileKind> {
    if !starts(b, 4, b"ftyp") {
        return None;
    }
    let brand = b.get(8..12)?;
    Some(match brand {
        b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"avif"
        | b"avis" => FileKind::Heic,
        b"M4A " | b"M4B " => FileKind::Audio,
        _ => FileKind::Video,
    })
}

/// Text that is markup: the first tag decides, after any byte-order mark,
/// blanks, comments and declarations.
fn markup(b: &[u8]) -> Option<FileKind> {
    let text = String::from_utf8_lossy(b).to_lowercase();
    let t = text.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    if !t.starts_with('<') {
        return None;
    }
    // Anywhere in the head: a comment or a DOCTYPE can come first.
    if t.contains("<svg") || t.contains(":svg") {
        return Some(FileKind::Svg);
    }
    [
        "<!doctype html",
        "<html",
        "<head",
        "<body",
        "<script",
        "<iframe",
        "<img",
        "<style",
    ]
    .iter()
    .any(|w| t.contains(w))
    .then_some(FileKind::Html)
}

/// Decides what a file is from its first [`HEAD`] bytes.
pub fn sniff(b: &[u8]) -> FileKind {
    if starts(b, 0, &[0xFF, 0xD8, 0xFF]) {
        return FileKind::Jpeg;
    }
    if starts(b, 0, b"\x89PNG\r\n\x1a\n") {
        return FileKind::Png;
    }
    if starts(b, 0, b"GIF87a") || starts(b, 0, b"GIF89a") {
        return FileKind::Gif;
    }
    if starts(b, 0, b"RIFF") {
        return match b.get(8..12) {
            Some(b"WEBP") => FileKind::Webp,
            Some(b"AVI ") => FileKind::Video,
            Some(b"WAVE") => FileKind::Audio,
            _ => FileKind::Other,
        };
    }
    if starts(b, 0, b"II*\0") || starts(b, 0, b"MM\0*") {
        return FileKind::Tiff;
    }
    if let Some(k) = iso_media(b) {
        return k;
    }
    if b.windows(5).take(1024).any(|w| w == b"%PDF-") {
        return FileKind::Pdf;
    }
    if starts(b, 0, &[0x1A, 0x45, 0xDF, 0xA3]) || starts(b, 0, &[0, 0, 1, 0xBA]) {
        return FileKind::Video;
    }
    if starts(b, 0, b"ID3")
        || starts(b, 0, b"OggS")
        || starts(b, 0, b"fLaC")
        || matches!(
            b.get(..2),
            Some([0xFF, 0xFB | 0xF3 | 0xF2 | 0xFA | 0xF1 | 0xF9])
        )
    {
        return FileKind::Audio;
    }
    if starts(b, 0, &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return FileKind::Office;
    }
    if starts(b, 0, b"PK\x03\x04") {
        let has = |w: &[u8]| b.windows(w.len()).any(|x| x == w);
        return if has(b"[Content_Types].xml")
            || has(b"application/vnd.oasis.opendocument")
            || has(b"word/")
            || has(b"xl/")
            || has(b"ppt/")
        {
            FileKind::Office
        } else {
            FileKind::Archive
        };
    }
    if starts(b, 0, &[0x1F, 0x8B])
        || starts(b, 0, b"7z\xBC\xAF\x27\x1C")
        || starts(b, 0, b"Rar!")
        || starts(b, 0, b"PK\x05\x06")
        || starts(b, 0, &[0xFD, b'7', b'z', b'X', b'Z', 0])
    {
        return FileKind::Archive;
    }
    if let Some(k) = markup(b) {
        return k;
    }
    let text = match core::str::from_utf8(b) {
        Ok(_) => true,
        // A character cut in half at the end of the head is still text.
        Err(e) => e.error_len().is_none() && b.len() >= HEAD,
    };
    let odd = b
        .iter()
        .any(|c| *c < 0x20 && !matches!(c, b'\t' | b'\n' | b'\r' | 0x0C));
    if text && !odd && !b.is_empty() {
        FileKind::Text
    } else {
        FileKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_decides() {
        let cases: &[(&[u8], FileKind)] = &[
            (&[0xFF, 0xD8, 0xFF, 0xE0], FileKind::Jpeg),
            (b"\x89PNG\r\n\x1a\nxxxx", FileKind::Png),
            (b"GIF89a....", FileKind::Gif),
            (b"RIFF\x10\0\0\0WEBPVP8 ", FileKind::Webp),
            (b"RIFF\x10\0\0\0WAVEfmt ", FileKind::Audio),
            (b"\0\0\0\x18ftypheic\0\0", FileKind::Heic),
            (b"\0\0\0\x18ftypisom\0\0", FileKind::Video),
            (b"%PDF-1.7\n", FileKind::Pdf),
            (b"PK\x03\x04....[Content_Types].xml", FileKind::Office),
            (b"PK\x03\x04....a.txt", FileKind::Archive),
            (b"MZ\x90\0\x03", FileKind::Other),
            (b"hello\n", FileKind::Text),
            (b"", FileKind::Other),
        ];
        for (b, k) in cases {
            assert_eq!(sniff(b), *k, "{b:?}");
        }
    }

    #[test]
    fn svg_and_html_are_recognised_however_they_start() {
        for s in [
            "<svg xmlns='http://www.w3.org/2000/svg'/>",
            "\u{feff}  <?xml version='1.0'?><!-- hi --><SVG onload=alert(1)>",
            "<?xml version='1.0'?><s:svg xmlns:s='http://www.w3.org/2000/svg'/>",
        ] {
            assert_eq!(sniff(s.as_bytes()), FileKind::Svg, "{s}");
        }
        for s in [
            "<!DOCTYPE html><p>",
            "<html>",
            "\n<script>alert(1)</script>",
        ] {
            assert_eq!(sniff(s.as_bytes()), FileKind::Html, "{s}");
        }
        assert!(!FileKind::Svg.is_picture() && !FileKind::Html.is_picture());
    }

    #[test]
    fn claims_map_back_and_unknown_ones_are_just_files() {
        for k in [
            FileKind::Jpeg,
            FileKind::Pdf,
            FileKind::Office,
            FileKind::Text,
        ] {
            assert_eq!(FileKind::from_mime(k.mime()), k);
        }
        assert_eq!(FileKind::from_mime("image/evil"), FileKind::Other);
    }
}
