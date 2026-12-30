//! Removing hidden details from pictures: where and when a photo was
//! taken, with which phone, by whom, and small copies of the uncropped
//! original.
//!
//! The pixels are never decoded or re-compressed: only the containers'
//! segments are filtered, by an **allow list** (what draws the picture
//! stays, everything else goes), and anything after the end of the picture
//! is cut off. A picture this module can't follow to its end is an error,
//! and Pooch then says it couldn't clean it.
//!
//! A photo's rotation is stored in the EXIF block that goes. If it isn't
//! "as is", a new EXIF block holding that one number is written back.

use image::metadata::Orientation;
use img_parts::jpeg::{Jpeg, JpegSegment};
use img_parts::png::Png;
use img_parts::riff::{RiffChunk, RiffContent};
use img_parts::webp::WebP;
use img_parts::{Bytes, ImageEXIF};

use crate::sniff::FileKind;

/// A cleaned picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cleaned {
    /// The picture's new bytes.
    pub bytes: Vec<u8>,
    /// How to turn the stored pixels for display.
    pub orientation: Orientation,
}

/// The picture couldn't be followed to its end, so nothing is promised
/// about what it hides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CantClean;

/// Removes everything from a JPEG, PNG, GIF or WebP that isn't needed to
/// draw it.
pub fn clean(kind: FileKind, bytes: &[u8]) -> Result<Cleaned, CantClean> {
    match kind {
        FileKind::Jpeg => jpeg(bytes),
        FileKind::Png => png(bytes),
        FileKind::Gif => gif(bytes).map(|bytes| Cleaned {
            bytes,
            orientation: Orientation::NoTransforms,
        }),
        FileKind::Webp => webp(bytes),
        _ => Err(CantClean),
    }
}

/// How the stored pixels must be turned, read from the picture's EXIF.
pub fn orientation(kind: FileKind, bytes: &[u8]) -> Orientation {
    let b = Bytes::copy_from_slice(bytes);
    let exif = match kind {
        FileKind::Jpeg => Jpeg::from_bytes(b).ok().and_then(|p| p.exif()),
        FileKind::Png => Png::from_bytes(b).ok().and_then(|p| p.exif()),
        FileKind::Webp => WebP::from_bytes(b).ok().and_then(|p| p.exif()),
        _ => None,
    };
    exif.and_then(|e| Orientation::from_exif_chunk(&e))
        .unwrap_or(Orientation::NoTransforms)
}

/// An EXIF block with nothing but the orientation, or `None` if the
/// picture is shown as stored.
fn orientation_only(o: Orientation) -> Option<Bytes> {
    if o == Orientation::NoTransforms {
        return None;
    }
    let mut b = b"II*\0\x08\0\0\0".to_vec(); // little-endian TIFF, IFD at 8
    b.extend_from_slice(&[1, 0]); // one tag
    b.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0]); // orientation, one SHORT
    b.extend_from_slice(&[o.to_exif(), 0, 0, 0]);
    b.extend_from_slice(&[0; 4]); // no next IFD
    Some(Bytes::from(b))
}

// ---------------------------------------------------------------------------
// JPEG
// ---------------------------------------------------------------------------

const APP0: u8 = 0xE0;
const APP2: u8 = 0xE2;
const APP14: u8 = 0xEE;
const APP15: u8 = 0xEF;
const COM: u8 = 0xFE;
const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;

/// The segment as it may stay, if it may.
fn jpeg_segment(s: &JpegSegment) -> Option<JpegSegment> {
    let c = s.contents();
    match s.marker() {
        APP0 => {
            // JFIF: version, units and density stay; its thumbnail goes.
            // (JFXX is only a thumbnail.)
            if !c.starts_with(b"JFIF\0") || c.len() < 14 {
                return None;
            }
            let mut b = c[..14].to_vec();
            b[12] = 0;
            b[13] = 0;
            Some(JpegSegment::new_with_contents(APP0, Bytes::from(b)))
        }
        // The colour profile. (Also APP2: the index of further pictures.)
        APP2 if c.starts_with(b"ICC_PROFILE\0") => Some(s.clone()),
        // Adobe's colour transform: needed to get CMYK and RGB right.
        APP14 if c.starts_with(b"Adobe") && c.len() >= 12 => {
            Some(JpegSegment::new_with_contents(APP14, c.slice(..12)))
        }
        APP0..=APP15 | COM => None,
        _ => Some(s.clone()),
    }
}

/// Follows the compressed data from the first scan to the end-of-image
/// marker: keeps scans and tables, drops application and comment segments
/// between them, and cuts off whatever follows the end.
fn jpeg_scans(b: &[u8]) -> Result<Vec<u8>, CantClean> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    loop {
        let run = b
            .get(i..)
            .and_then(|r| r.iter().position(|c| *c == 0xFF))
            .ok_or(CantClean)?;
        out.extend_from_slice(&b[i..i + run]);
        i += run;
        let marker = *b.get(i + 1).ok_or(CantClean)?;
        match marker {
            // A stuffed 0xFF, or a restart marker: part of the scan.
            0x00 | 0xD0..=0xD7 => {
                out.extend_from_slice(&b[i..i + 2]);
                i += 2;
            }
            // Fill byte.
            0xFF => i += 1,
            EOI => {
                out.extend_from_slice(&[0xFF, EOI]);
                return Ok(out);
            }
            _ => {
                let len = b.get(i + 2..i + 4).ok_or(CantClean)?;
                let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
                let seg = b.get(i..i + 2 + len).ok_or(CantClean)?;
                if len < 2 {
                    return Err(CantClean);
                }
                if !matches!(marker, APP0..=APP15 | COM) {
                    out.extend_from_slice(seg);
                }
                i += 2 + len;
            }
        }
    }
}

fn jpeg(bytes: &[u8]) -> Result<Cleaned, CantClean> {
    let input = Bytes::copy_from_slice(bytes);
    let mut pic = Jpeg::from_bytes(input.clone()).map_err(|_| CantClean)?;
    let orientation = pic
        .exif()
        .and_then(|e| Orientation::from_exif_chunk(&e))
        .unwrap_or(Orientation::NoTransforms);
    // The library keeps everything after the first scan header as one
    // piece; find where it starts in the input and follow it ourselves.
    let sos = pic
        .segments()
        .iter()
        .find(|s| s.marker() == SOS)
        .ok_or(CantClean)?
        .clone();
    let tail = sos.len_with_entropy() - sos.len();
    let scans = jpeg_scans(&bytes[bytes.len() - tail..])?;
    let kept: Vec<JpegSegment> = pic
        .segments()
        .iter()
        .filter(|s| s.marker() != SOS)
        .filter_map(jpeg_segment)
        .collect();
    *pic.segments_mut() = kept;
    pic.segments_mut().push(JpegSegment::new_with_entropy(
        SOS,
        sos.contents().clone(),
        Bytes::from(scans),
    ));
    if let Some(e) = orientation_only(orientation) {
        pic.set_exif(Some(e));
    }
    Ok(Cleaned {
        bytes: pic.encoder().bytes().to_vec(),
        orientation,
    })
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

/// Chunks that draw the picture (and its animation) or say how to show its
/// colours and proportions.
const PNG_KEEP: [&[u8; 4]; 18] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"cHRM", b"gAMA", b"iCCP", b"sBIT", b"sRGB",
    b"cICP", b"mDCV", b"cLLI", b"bKGD", b"pHYs", b"acTL", b"fcTL", b"fdAT",
];

fn png(bytes: &[u8]) -> Result<Cleaned, CantClean> {
    let mut pic = Png::from_bytes(Bytes::copy_from_slice(bytes)).map_err(|_| CantClean)?;
    let ends = pic.chunks().last().is_some_and(|c| c.kind() == *b"IEND");
    if !ends || pic.chunk_by_type(*b"IDAT").is_none() {
        return Err(CantClean);
    }
    let orientation = pic
        .exif()
        .and_then(|e| Orientation::from_exif_chunk(&e))
        .unwrap_or(Orientation::NoTransforms);
    pic.chunks_mut()
        .retain(|c| PNG_KEEP.iter().any(|k| **k == c.kind()));
    if let Some(e) = orientation_only(orientation) {
        pic.set_exif(Some(e));
    }
    Ok(Cleaned {
        bytes: pic.encoder().bytes().to_vec(),
        orientation,
    })
}

// ---------------------------------------------------------------------------
// WebP
// ---------------------------------------------------------------------------

/// Bits of the `VP8X` flags.
const WEBP_EXIF: u8 = 0x08;
const WEBP_XMP: u8 = 0x04;

/// An animation frame: 16 bytes of placement, then its own chunks, of
/// which only the picture data stays.
fn webp_frame(data: &[u8]) -> Result<Vec<u8>, CantClean> {
    let mut out = data.get(..16).ok_or(CantClean)?.to_vec();
    let mut i = 16;
    while i < data.len() {
        let head = data.get(i..i + 8).ok_or(CantClean)?;
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let len = usize::try_from(len).map_err(|_| CantClean)?;
        let end = i
            .checked_add(8)
            .and_then(|x| x.checked_add(len))
            .ok_or(CantClean)?;
        let body = data.get(i..end).ok_or(CantClean)?;
        if matches!(&head[..4], b"ALPH" | b"VP8 " | b"VP8L") {
            out.extend_from_slice(body);
            if len % 2 == 1 {
                out.push(0);
            }
        }
        i = end + len % 2;
    }
    Ok(out)
}

fn webp(bytes: &[u8]) -> Result<Cleaned, CantClean> {
    let mut pic = WebP::from_bytes(Bytes::copy_from_slice(bytes)).map_err(|_| CantClean)?;
    let orientation = pic
        .exif()
        .and_then(|e| Orientation::from_exif_chunk(&e))
        .unwrap_or(Orientation::NoTransforms);
    let mut kept: Vec<RiffChunk> = Vec::new();
    for c in pic.chunks() {
        let data = c.content().data();
        match (&c.id(), data) {
            (b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ICCP", Some(_)) => kept.push(c.clone()),
            (b"VP8X", Some(d)) if d.len() >= 10 => {
                let mut d = d[..10].to_vec();
                d[0] &= !(WEBP_EXIF | WEBP_XMP);
                if orientation != Orientation::NoTransforms {
                    d[0] |= WEBP_EXIF;
                }
                kept.push(RiffChunk::new(*b"VP8X", RiffContent::Data(Bytes::from(d))));
            }
            (b"ANMF", Some(d)) => kept.push(RiffChunk::new(
                *b"ANMF",
                RiffContent::Data(Bytes::from(webp_frame(d)?)),
            )),
            _ => {}
        }
    }
    let has = |id: &[u8; 4]| kept.iter().any(|c| c.id() == *id);
    if !(has(b"VP8 ") || has(b"VP8L") || has(b"ANMF")) {
        return Err(CantClean);
    }
    if let Some(e) = orientation_only(orientation)
        && has(b"VP8X")
    {
        kept.push(RiffChunk::new(*b"EXIF", RiffContent::Data(e)));
    }
    *pic.chunks_mut() = kept;
    Ok(Cleaned {
        bytes: pic.encoder().bytes().to_vec(),
        orientation,
    })
}

// ---------------------------------------------------------------------------
// GIF
// ---------------------------------------------------------------------------

/// The sub-blocks at `i`: where they end.
fn gif_blocks(b: &[u8], mut i: usize) -> Result<usize, CantClean> {
    loop {
        let n = usize::from(*b.get(i).ok_or(CantClean)?);
        i += 1;
        if n == 0 {
            return Ok(i);
        }
        i += n;
    }
}

fn gif_table(flags: u8) -> usize {
    if flags & 0x80 == 0 {
        0
    } else {
        3 << ((flags & 7) + 1)
    }
}

fn gif(b: &[u8]) -> Result<Vec<u8>, CantClean> {
    let flags = *b.get(10).ok_or(CantClean)?;
    let mut i = 13 + gif_table(flags);
    let mut out = b.get(..i).ok_or(CantClean)?.to_vec();
    // A graphic control block belongs to the block after it.
    let mut control: Option<&[u8]> = None;
    loop {
        match *b.get(i).ok_or(CantClean)? {
            0x3B => {
                out.push(0x3B);
                return Ok(out);
            }
            0x2C => {
                let flags = *b.get(i + 9).ok_or(CantClean)?;
                // Descriptor, local colours, code size, data.
                let end = gif_blocks(b, i + 10 + gif_table(flags) + 1)?;
                out.extend_from_slice(control.take().unwrap_or_default());
                out.extend_from_slice(b.get(i..end).ok_or(CantClean)?);
                i = end;
            }
            0x21 => {
                let label = *b.get(i + 1).ok_or(CantClean)?;
                let end = gif_blocks(b, i + 2)?;
                let block = b.get(i..end).ok_or(CantClean)?;
                match label {
                    0xF9 => control = Some(block),
                    0xFF => {
                        // Only the loop count, as one 3-byte block.
                        let looping = block.len() == 19
                            && (block[3..14] == *b"NETSCAPE2.0" || block[3..14] == *b"ANIMEXTS1.0")
                            && block[14] == 3
                            && block[15] == 1;
                        if looping {
                            out.extend_from_slice(block);
                        }
                    }
                    // Comments, plain text and anything unknown.
                    _ => control = None,
                }
                i = end;
            }
            _ => return Err(CantClean),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::picture::tests::{encode, picture};
    use image::ImageFormat;

    /// Something recognisable that must never come out the other end.
    pub(crate) const SECRET: &[u8] = b"51.5033N 0.1196W alice's phone";

    /// EXIF as a camera writes it: orientation, a maker string, and a GPS
    /// position.
    pub(crate) fn gps_exif(orientation: u8) -> Vec<u8> {
        let mut b = b"II*\0\x08\0\0\0".to_vec();
        b.extend_from_slice(&3u16.to_le_bytes());
        let tag = |b: &mut Vec<u8>, id: u16, ty: u16, n: u32, v: [u8; 4]| {
            b.extend_from_slice(&id.to_le_bytes());
            b.extend_from_slice(&ty.to_le_bytes());
            b.extend_from_slice(&n.to_le_bytes());
            b.extend_from_slice(&v);
        };
        let secret_at = 8 + 2 + 3 * 12 + 4;
        let gps_at = secret_at + SECRET.len() as u32 + 1;
        tag(
            &mut b,
            0x010F,
            2,
            SECRET.len() as u32 + 1,
            u32::to_le_bytes(secret_at),
        );
        tag(&mut b, 0x0112, 3, 1, [orientation, 0, 0, 0]);
        tag(&mut b, 0x8825, 4, 1, gps_at.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(SECRET);
        b.push(0);
        // The GPS block: latitude reference N, longitude reference W.
        b.extend_from_slice(&2u16.to_le_bytes());
        tag(&mut b, 1, 2, 2, *b"N\0\0\0");
        tag(&mut b, 3, 2, 2, *b"W\0\0\0");
        b.extend_from_slice(&[0; 4]);
        b
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
        let mut s = vec![0xFF, marker];
        s.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
        s.extend_from_slice(body);
        s
    }

    /// A JPEG with every kind of hidden detail, including between the
    /// scans and after the end.
    pub(crate) fn dirty_jpeg(orientation: u8) -> Vec<u8> {
        let plain = encode(&picture(64, 32), ImageFormat::Jpeg);
        let mut out = plain[..2].to_vec();
        let exif = [b"Exif\0\0", &gps_exif(orientation)[..]].concat();
        out.extend(segment(0xE1, &exif));
        out.extend(segment(
            0xE1,
            &[b"http://ns.adobe.com/xap/1.0/\0", SECRET].concat(),
        ));
        out.extend(segment(0xED, &[b"Photoshop 3.0\0", SECRET].concat()));
        out.extend(segment(0xE2, &[b"MPF\0", SECRET].concat()));
        out.extend(segment(0xFE, SECRET));
        out.extend_from_slice(&plain[2..]);
        // A second picture behind the first, as phones do.
        out.extend_from_slice(SECRET);
        out.extend_from_slice(&plain);
        out
    }

    pub(crate) fn dirty_png(orientation: u8) -> Vec<u8> {
        let plain = encode(&picture(64, 32), ImageFormat::Png);
        let mut p = Png::from_bytes(Bytes::from(plain)).unwrap();
        p.set_exif(Some(Bytes::from(gps_exif(orientation))));
        let at = p.chunks().len() - 1;
        for k in [b"tEXt", b"iTXt", b"zTXt", b"tIME", b"prVt"] {
            let c = img_parts::png::PngChunk::new(*k, Bytes::from_static(SECRET));
            p.chunks_mut().insert(at, c);
        }
        let mut out = p.encoder().bytes().to_vec();
        out.extend_from_slice(SECRET);
        out
    }

    pub(crate) fn dirty_webp(orientation: u8) -> Vec<u8> {
        let plain = encode(&picture(64, 32), ImageFormat::WebP);
        let mut p = WebP::from_bytes(Bytes::from(plain)).unwrap();
        p.set_exif(Some(Bytes::from(gps_exif(orientation))));
        for k in [b"XMP ", b"junk"] {
            p.chunks_mut().push(RiffChunk::new(
                *k,
                RiffContent::Data(Bytes::from_static(SECRET)),
            ));
        }
        let mut out = p.encoder().bytes().to_vec();
        out.extend_from_slice(SECRET);
        out
    }

    fn check(kind: FileKind, dirty: &[u8], plain_kind: ImageFormat) {
        assert!(contains(dirty, SECRET));
        let before = image::load_from_memory_with_format(dirty, plain_kind).unwrap();
        let c = clean(kind, dirty).unwrap();
        assert!(!contains(&c.bytes, SECRET), "{kind:?}");
        assert_eq!(c.orientation, Orientation::Rotate90, "{kind:?}");
        // The pixels are the same ones, not re-compressed.
        let after = image::load_from_memory_with_format(&c.bytes, plain_kind).unwrap();
        assert_eq!(before.to_rgba8(), after.to_rgba8(), "{kind:?}");
        // It still says how to turn it, and nothing else.
        assert_eq!(orientation(kind, &c.bytes), Orientation::Rotate90);
        let exif = match kind {
            FileKind::Jpeg => Jpeg::from_bytes(Bytes::from(c.bytes.clone()))
                .unwrap()
                .exif(),
            FileKind::Png => Png::from_bytes(Bytes::from(c.bytes.clone()))
                .unwrap()
                .exif(),
            _ => WebP::from_bytes(Bytes::from(c.bytes.clone()))
                .unwrap()
                .exif(),
        };
        assert_eq!(exif.unwrap().len(), 26, "{kind:?}");
        // Cleaning a clean picture changes nothing.
        assert_eq!(clean(kind, &c.bytes).unwrap().bytes, c.bytes, "{kind:?}");
    }

    #[test]
    fn gps_in_a_jpeg_is_removed_and_it_stays_upright() {
        check(FileKind::Jpeg, &dirty_jpeg(6), ImageFormat::Jpeg);
    }

    #[test]
    fn gps_in_a_png_is_removed_and_it_stays_upright() {
        check(FileKind::Png, &dirty_png(6), ImageFormat::Png);
    }

    #[test]
    fn gps_in_a_webp_is_removed_and_it_stays_upright() {
        check(FileKind::Webp, &dirty_webp(6), ImageFormat::WebP);
    }

    #[test]
    fn an_upright_picture_ends_up_with_no_exif_at_all() {
        let c = clean(FileKind::Jpeg, &dirty_jpeg(1)).unwrap();
        assert!(!contains(&c.bytes, b"Exif"));
        let c = clean(FileKind::Png, &dirty_png(1)).unwrap();
        assert!(!contains(&c.bytes, b"eXIf"));
        let c = clean(FileKind::Webp, &dirty_webp(1)).unwrap();
        assert!(!contains(&c.bytes, b"EXIF"));
    }

    #[test]
    fn details_between_a_jpegs_scans_are_removed() {
        let plain = encode(&picture(64, 32), ImageFormat::Jpeg);
        // A comment between the scan data and the end marker.
        let mut dirty = plain[..plain.len() - 2].to_vec();
        dirty.extend(segment(0xFE, SECRET));
        dirty.extend_from_slice(&[0xFF, 0xD9]);
        let c = clean(FileKind::Jpeg, &dirty).unwrap();
        assert!(!contains(&c.bytes, SECRET));
    }

    #[test]
    fn comments_in_a_gif_are_removed_and_it_still_loops() {
        let frames = [picture(20, 10), picture(20, 10)];
        let mut plain = Vec::new();
        {
            let mut e = image::codecs::gif::GifEncoder::new(&mut plain);
            e.set_repeat(image::codecs::gif::Repeat::Infinite).unwrap();
            for f in frames {
                e.encode_frame(image::Frame::new(f.to_rgba8())).unwrap();
            }
        }
        // A comment and an XMP block before the end.
        let mut dirty = plain[..plain.len() - 1].to_vec();
        for (label, lead) in [(0xFE, &b""[..]), (0xFF, &b"\x0bXMP DataXMP"[..])] {
            dirty.extend_from_slice(&[0x21, label]);
            dirty.extend_from_slice(lead);
            dirty.push(SECRET.len() as u8);
            dirty.extend_from_slice(SECRET);
            dirty.push(0);
        }
        dirty.push(0x3B);
        dirty.extend_from_slice(SECRET);
        let c = clean(FileKind::Gif, &dirty).unwrap();
        assert!(!contains(&c.bytes, SECRET));
        assert!(contains(&c.bytes, b"NETSCAPE2.0"));
        let mut opts = image::load_from_memory_with_format(&c.bytes, ImageFormat::Gif).unwrap();
        assert_eq!((opts.width(), opts.height()), (20, 10));
        opts = image::load_from_memory_with_format(&plain, ImageFormat::Gif).unwrap();
        assert_eq!(opts.width(), 20);
    }

    #[test]
    fn a_picture_that_cant_be_followed_is_an_error() {
        let j = encode(&picture(64, 32), ImageFormat::Jpeg);
        for (k, b) in [
            (FileKind::Jpeg, &j[..j.len() - 20]),
            (FileKind::Jpeg, &j[..10]),
            (FileKind::Png, &b"\x89PNG\r\n\x1a\n"[..]),
            (FileKind::Gif, &b"GIF89a"[..]),
            (FileKind::Webp, &b"RIFF\x04\0\0\0WEBP"[..]),
            (FileKind::Pdf, &b"%PDF-"[..]),
        ] {
            assert_eq!(clean(k, b), Err(CantClean), "{k:?}");
        }
    }

    proptest::proptest! {
        /// Whatever the bytes, cleaning fails or succeeds; it never panics.
        #[test]
        fn damaged_pictures_never_panic(
            which in 0usize..4,
            at in 0usize..4000,
            with in proptest::collection::vec(proptest::prelude::any::<u8>(), 1..8),
            cut in 0usize..4000,
        ) {
            let (kind, mut b) = match which {
                0 => (FileKind::Jpeg, dirty_jpeg(6)),
                1 => (FileKind::Png, dirty_png(6)),
                2 => (FileKind::Webp, dirty_webp(6)),
                _ => (FileKind::Gif, encode(&picture(20, 10), ImageFormat::Gif)),
            };
            for (i, x) in with.iter().enumerate() {
                let n = b.len();
                b[(at + i) % n] = *x;
            }
            b.truncate(b.len() - cut % b.len());
            let _ = clean(kind, &b);
            let _ = orientation(kind, &b);
            let _ = crate::picture::dimensions(kind, &b);
        }
    }
}
