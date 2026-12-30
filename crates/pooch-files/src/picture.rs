//! Reading a picture's size safely, and making previews.
//!
//! A few hundred bytes can claim to be a picture of four billion pixels.
//! So the size is always read from the header first, and nothing over
//! [`MAX_PIXELS`] or [`MAX_SIDE`] is decoded, here or in the web view.

use std::io::Cursor;

use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use pooch_wire::file::MAX_THUMB;

use crate::sniff::{FileKind, HEAD, sniff};

/// Most pixels Pooch decodes or shows.
pub const MAX_PIXELS: u64 = 50_000_000;
/// Longest side Pooch decodes or shows.
pub const MAX_SIDE: u32 = 16_384;
/// Longest side of a preview.
pub const THUMB_SIDE: u32 = 480;
/// Longest side accepted for a preview someone else made.
pub const MAX_THUMB_SIDE: u32 = 1024;
/// Memory a decoder may use.
const MAX_ALLOC: u64 = 512 * 1024 * 1024;

fn format(kind: FileKind) -> Option<ImageFormat> {
    Some(match kind {
        FileKind::Jpeg => ImageFormat::Jpeg,
        FileKind::Png => ImageFormat::Png,
        FileKind::Gif => ImageFormat::Gif,
        FileKind::Webp => ImageFormat::WebP,
        _ => return None,
    })
}

/// Width and height from the header, without decoding.
pub fn dimensions(kind: FileKind, bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::with_format(Cursor::new(bytes), format(kind)?)
        .into_dimensions()
        .ok()
        .filter(|(w, h)| *w > 0 && *h > 0)
}

/// True if a picture this size may be decoded and shown.
pub fn reasonable((w, h): (u32, u32)) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && u64::from(w) * u64::from(h) <= MAX_PIXELS
}

/// Checks bytes that claim to be a picture before anything shows them: one
/// of the four types by content, with a reasonable size in its header, no
/// side over `max_side`. Returns the type found.
pub fn check(bytes: &[u8], max_side: u32) -> Option<FileKind> {
    let kind = sniff(&bytes[..bytes.len().min(HEAD)]);
    let dims = dimensions(kind, bytes)?;
    (reasonable(dims) && dims.0 <= max_side && dims.1 <= max_side).then_some(kind)
}

/// A preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// JPEG, or PNG with transparency.
    pub bytes: Vec<u8>,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The full picture's width and height, the right way up.
    pub full: (u32, u32),
}

/// Makes a picture's preview, the right way up: `None` if the picture is
/// unreasonably large or doesn't decode. It is encoded from pixels alone,
/// so it carries no metadata.
pub fn preview(kind: FileKind, bytes: &[u8], orientation: Orientation) -> Option<Preview> {
    if !reasonable(dimensions(kind, bytes)?) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format(kind)?);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut img = reader.decode().ok()?;
    img.apply_orientation(orientation);
    let full = (img.width(), img.height());
    if img.width() > THUMB_SIDE || img.height() > THUMB_SIDE {
        img = img.thumbnail(THUMB_SIDE, THUMB_SIDE);
    }
    let (width, height) = (img.width(), img.height());
    let bytes = encode_preview(&img)?;
    Some(Preview {
        bytes,
        width,
        height,
        full,
    })
}

fn encode_preview(img: &DynamicImage) -> Option<Vec<u8>> {
    let fits = |b: &Vec<u8>| b.len() as u64 <= MAX_THUMB;
    let rgba = img.to_rgba8();
    if rgba.pixels().any(|p| p.0[3] < 255) {
        let mut out = Vec::new();
        rgba.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .ok()?;
        if fits(&out) {
            return Some(out);
        }
    }
    // Opaque, or too detailed for a PNG: a JPEG, on white where it was
    // see-through.
    let rgb = image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let on_white = |c: u8| {
            let (c, a) = (u32::from(c), u32::from(a));
            u8::try_from((c * a + 255 * (255 - a)) / 255).unwrap_or(255)
        };
        image::Rgb([on_white(r), on_white(g), on_white(b)])
    });
    for quality in [82, 60, 35] {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
            .encode_image(&rgb)
            .ok()?;
        if fits(&out) {
            return Some(out);
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A picture whose four corners differ, so a wrong turn shows: red top
    /// left, green top right, blue bottom left, white bottom right.
    pub(crate) fn picture(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb(match (x < w / 2, y < h / 2) {
                (true, true) => [230, 20, 20],
                (false, true) => [20, 200, 20],
                (true, false) => [20, 20, 230],
                (false, false) => [250, 250, 250],
            })
        }))
    }

    pub(crate) fn encode(img: &DynamicImage, f: ImageFormat) -> Vec<u8> {
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), f).unwrap();
        out
    }

    /// A PNG header claiming any size, with nothing behind it.
    pub(crate) fn png_claiming(w: u32, h: u32) -> Vec<u8> {
        let mut b = encode(&picture(2, 2), ImageFormat::Png);
        b[16..20].copy_from_slice(&w.to_be_bytes());
        b[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = crc32(&b[12..29]);
        b[29..33].copy_from_slice(&crc.to_be_bytes());
        b
    }

    fn crc32(b: &[u8]) -> u32 {
        let mut c = u32::MAX;
        for x in b {
            c ^= u32::from(*x);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    fn near(p: image::Rgba<u8>, want: [u8; 3]) -> bool {
        (0..3).all(|i| p.0[i].abs_diff(want[i]) < 60)
    }

    #[test]
    fn a_preview_is_small_upright_and_has_no_metadata() {
        for (kind, dirty) in [
            (FileKind::Jpeg, crate::clean::tests::dirty_jpeg(6)),
            (FileKind::Png, crate::clean::tests::dirty_png(6)),
            (FileKind::Webp, crate::clean::tests::dirty_webp(6)),
        ] {
            let o = crate::clean::orientation(kind, &dirty);
            let p = preview(kind, &dirty, o).unwrap();
            // 64x32 turned a quarter.
            assert_eq!((p.width, p.height), (32, 64), "{kind:?}");
            assert_eq!(p.full, (32, 64));
            let img = image::load_from_memory(&p.bytes).unwrap().to_rgba8();
            // Turned clockwise: bottom left comes to the top left.
            assert!(near(*img.get_pixel(3, 3), [20, 20, 230]), "{kind:?}");
            assert!(near(*img.get_pixel(28, 3), [230, 20, 20]), "{kind:?}");
            let hidden = |w: &[u8]| p.bytes.windows(w.len()).any(|x| x == w);
            assert!(!hidden(crate::clean::tests::SECRET) && !hidden(b"Exif"));
        }
    }

    #[test]
    fn large_pictures_are_scaled_and_transparent_ones_stay_so() {
        let big = encode(&picture(2000, 1000), ImageFormat::Png);
        let p = preview(FileKind::Png, &big, Orientation::NoTransforms).unwrap();
        assert_eq!((p.width, p.height), (480, 240));
        assert_eq!(p.full, (2000, 1000));
        assert_eq!(sniff(&p.bytes), FileKind::Jpeg);
        let clear = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            40,
            40,
            image::Rgba([10, 200, 10, 90]),
        ));
        let p = preview(
            FileKind::Png,
            &encode(&clear, ImageFormat::Png),
            Orientation::NoTransforms,
        )
        .unwrap();
        assert_eq!(sniff(&p.bytes), FileKind::Png);
    }

    #[test]
    fn huge_declared_dimensions_are_not_decoded() {
        for (w, h) in [
            (u32::MAX >> 1, 2),
            (60_000, 60_000),
            (16_385, 1),
            (10_000, 10_000),
        ] {
            let b = png_claiming(w, h);
            assert!(!reasonable((w, h)));
            assert_eq!(preview(FileKind::Png, &b, Orientation::NoTransforms), None);
            assert_eq!(check(&b, MAX_SIDE), None, "{w}x{h}");
        }
        let fine = encode(&picture(20, 10), ImageFormat::Png);
        assert_eq!(check(&fine, MAX_SIDE), Some(FileKind::Png));
        assert_eq!(check(&fine, 19), None);
    }

    #[test]
    fn svg_or_html_renamed_to_png_is_never_a_picture() {
        for b in [
            &b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>"[..],
            b"<!doctype html><script>alert(1)</script>",
        ] {
            assert_eq!(check(b, MAX_SIDE), None);
            assert_eq!(preview(FileKind::Png, b, Orientation::NoTransforms), None);
        }
    }
}
