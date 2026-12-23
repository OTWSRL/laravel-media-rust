//! A picture as it is uploaded: how large it is, which way up, and what else its file carries.
//!
//! Nothing here decodes a picture's pixels. Its width, its height and its orientation are read
//! from its header by the `image` crate, and its file is taken apart into its segments and put
//! together again by `img-parts`, which reads no pixel either. So the work is bounded by the
//! size of the file, and the picture that is stored is, pixel for pixel, the one that was sent.
//!
//! What is left out on the way is everything a camera, a phone or an editing program writes
//! beside the picture: where it was taken, when, with what, by whom, comments, thumbnails of
//! what was cropped away. Two things stay, because a browser draws the picture by them: its
//! colour profile, and which way up it is.

use std::io::Cursor;

use image::metadata::Orientation;
use image::{ImageDecoder, ImageFormat, ImageReader, Limits};
use img_parts::jpeg::{Jpeg, JpegSegment, markers};
use img_parts::png::Png;
use img_parts::webp::WebP;
use img_parts::{Bytes, ImageEXIF};

use crate::kinds::Picture;

/// The longest side a picture may have. It is what Spatie's conversions take, too.
pub(crate) const MAX_SIDE: u32 = 32_768;

/// The most a picture's header may make its reader set aside. A header holds a few numbers,
/// a palette and at most a colour profile.
const MAX_HEADER_ALLOC: u64 = 32 * 1024 * 1024;

/// Why a file isn't taken as a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// Its header or its structure can't be read as the kind of picture its name says.
    NotAPicture,
    /// It has more pixels than the library takes, or a side longer than any picture's.
    TooLarge,
}

/// A picture that was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Its width and height as a browser draws it: a photo taken with the camera on its side
    /// is as wide as it looks, not as its rows are stored.
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// The file as it is stored.
    pub(crate) bytes: Vec<u8>,
}

const fn format(picture: Picture) -> ImageFormat {
    match picture {
        Picture::Jpeg => ImageFormat::Jpeg,
        Picture::Png => ImageFormat::Png,
        Picture::Gif => ImageFormat::Gif,
        Picture::Webp => ImageFormat::WebP,
    }
}

/// A picture's width, height and orientation, from its header.
fn header(picture: Picture, bytes: &[u8]) -> Result<(u32, u32, Orientation), Unread> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format(picture));
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_HEADER_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| Unread::NotAPicture)?;
    let (width, height) = decoder.dimensions();
    // An orientation that can't be read is none: the picture is drawn as its rows are stored.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);

    Ok((width, height, orientation))
}

/// Whether the orientation turns the picture on its side, so that its width is its rows' height.
const fn on_its_side(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH
    )
}

/// The one thing kept of what a camera writes beside a picture: which way up it is. It is
/// written here, as the smallest record a reader of such data takes: a header, one entry, and
/// the entry's value. Nothing of the record that was sent is copied.
fn orientation_record(orientation: Orientation) -> Bytes {
    let mut record = Vec::with_capacity(26);
    // Little-endian, the number 42, and where the first list of entries starts.
    record.extend_from_slice(b"II*\0");
    record.extend_from_slice(&8u32.to_le_bytes());
    // One entry: the orientation (0x0112), a short (3), one of them, and its value.
    record.extend_from_slice(&1u16.to_le_bytes());
    record.extend_from_slice(&0x0112u16.to_le_bytes());
    record.extend_from_slice(&3u16.to_le_bytes());
    record.extend_from_slice(&1u32.to_le_bytes());
    record.extend_from_slice(&u16::from(orientation.to_exif()).to_le_bytes());
    record.extend_from_slice(&0u16.to_le_bytes());
    // No further list.
    record.extend_from_slice(&0u32.to_le_bytes());

    Bytes::from(record)
}

/// Whether a JPEG's segment is part of the picture or of how its colours are read. Everything
/// else an application or a camera wrote (`APPn`), and every comment, is left out.
fn jpeg_keeps(marker: u8, contents: &[u8]) -> bool {
    match marker {
        // The plain header every JPEG reader knows, without the thumbnail its extension carries.
        markers::APP0 => contents.starts_with(b"JFIF\0"),
        // A colour profile.
        markers::APP2 => contents.starts_with(b"ICC_PROFILE\0"),
        // How Adobe's programs say which colours the numbers are: without it some pictures
        // are drawn in the wrong colours.
        markers::APP14 => contents.starts_with(b"Adobe"),
        markers::APP1 | markers::APP3..=markers::APP13 | markers::APP15 | markers::COM => false,
        _ => true,
    }
}

/// Where a JPEG's picture ends, in what follows the header of its first scan: just past the
/// mark that ends it. `None` when no such mark is found, as in a file that was cut short:
/// then nothing follows the picture, and nothing is cut.
///
/// What is walked is JPEG's own outermost layer and nothing inside it. In a scan's data a
/// byte of all ones is followed by a zero, which makes the two a byte of data, or by a restart
/// mark, or by more bytes of all ones, which are padding. Anything else after it is a mark:
/// the end of the picture, or the beginning of a segment that says its own length, such as
/// the tables and the header of the next scan of a picture stored in several.
fn end_of_jpeg(rest: &[u8]) -> Option<usize> {
    let mut at = 0;
    loop {
        at += rest.get(at..)?.iter().position(|byte| *byte == markers::P)?;
        let mark = *rest.get(at + 1)?;
        match mark {
            markers::EOI => return Some(at + 2),
            // Padding: the mark, if this is one, starts at the next byte.
            markers::P => at += 1,
            markers::Z | markers::RST0..=markers::RST7 => at += 2,
            // A segment that says its own length: tables, the header of a further scan, an
            // application's own. These are the marks `img-parts` reads a length after.
            markers::SOF0..=markers::SOF15
            | markers::SOS..=markers::EXP
            | markers::APP0..=markers::APP15
            | markers::JPG0..=markers::JPG13
            | markers::COM => {
                let length = usize::from(u16::from_be_bytes([*rest.get(at + 2)?, *rest.get(at + 3)?]));
                if length < 2 {
                    return None;
                }
                at += 2 + length;
            }
            // Any other mark stands alone.
            _ => at += 2,
        }
    }
}

/// A PNG's chunks that are the picture, its colours or its animation. Text, time stamps, the
/// camera's record and every chunk this list doesn't name are left out.
const PNG_KEEPS: [&[u8; 4]; 19] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"sBIT", b"bKGD", b"pHYs",
    b"hIST", b"acTL", b"fcTL", b"fdAT", b"cICP", b"mDCV", b"cLLI",
];

/// A WebP's chunks that are the picture, its colours or its animation.
const WEBP_KEEPS: [&[u8; 4]; 7] = [b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF", b"ICCP"];

/// The picture's file without what was written beside the picture, with its orientation
/// written back when it has one. `None` when the file can't be taken apart as its kind.
fn without_the_rest(picture: Picture, bytes: Vec<u8>, orientation: Orientation) -> Option<Vec<u8>> {
    let kept = (orientation != Orientation::NoTransforms).then(|| orientation_record(orientation));
    let mut stored = Vec::with_capacity(bytes.len());
    match picture {
        Picture::Jpeg => {
            let sent = Bytes::from(bytes);
            let mut jpeg = Jpeg::from_bytes(sent.clone()).ok()?;
            jpeg.segments_mut()
                .retain(|segment| jpeg_keeps(segment.marker(), segment.contents()));
            // The last segment read holds the first scan and, as one piece, the rest of the
            // file: the further scans, the mark that ends the picture, and whatever follows
            // it. It is given back cut off at that mark.
            if let Some(scans) = jpeg.segments_mut().last_mut().filter(|last| last.has_entropy()) {
                let rest = scans.len_with_entropy() - scans.len();
                let rest = sent.slice(sent.len().checked_sub(rest)?..);
                if let Some(end) = end_of_jpeg(&rest) {
                    *scans = JpegSegment::new_with_entropy(scans.marker(), scans.contents().clone(), rest.slice(..end));
                }
            }
            jpeg.set_exif(kept);
            jpeg.encoder().write_to(&mut stored).ok()?;
        }
        Picture::Png => {
            let mut png = Png::from_bytes(Bytes::from(bytes)).ok()?;
            png.chunks_mut()
                .retain(|chunk| PNG_KEEPS.iter().any(|keeps| **keeps == chunk.kind()));
            png.set_exif(kept);
            png.encoder().write_to(&mut stored).ok()?;
        }
        Picture::Webp => {
            let mut webp = WebP::from_bytes(Bytes::from(bytes)).ok()?;
            webp.chunks_mut()
                .retain(|chunk| WEBP_KEEPS.iter().any(|keeps| **keeps == chunk.id()));
            // Setting the record, or its absence, also puts the header's flags in step with
            // the chunks that are left.
            webp.set_exif(kept);
            webp.encoder().write_to(&mut stored).ok()?;
        }
        // A GIF has no such record to take out, and no writer here takes one apart: it is
        // walked from its first block to its last, and kept as it is.
        Picture::Gif => {
            let mut options = gif::DecodeOptions::new();
            options.skip_frame_decoding(true);
            options.set_memory_limit(gif::MemoryLimit::Bytes(
                std::num::NonZeroU64::new(MAX_HEADER_ALLOC).unwrap_or(std::num::NonZeroU64::MIN),
            ));
            let mut decoder = options.read_info(Cursor::new(&bytes)).ok()?;
            let mut frames = 0u32;
            while decoder.next_frame_info().ok()?.is_some() {
                frames += 1;
            }
            if frames == 0 {
                return None;
            }

            return Some(bytes);
        }
    }

    Some(stored)
}

/// Reads an uploaded picture and makes the file that is stored for it.
///
/// `bytes` is the whole file, which the caller has already held to the library's largest size.
/// A picture with more than `max_pixels` pixels is refused before anything else is done with
/// it: its size is the one number a resize's memory grows with.
pub(crate) fn read(picture: Picture, bytes: Vec<u8>, max_pixels: u64) -> Result<Seen, Unread> {
    let (rows_wide, rows_high, orientation) = header(picture, &bytes)?;
    if rows_wide == 0 || rows_high == 0 {
        return Err(Unread::NotAPicture);
    }
    if rows_wide > MAX_SIDE || rows_high > MAX_SIDE || u64::from(rows_wide) * u64::from(rows_high) > max_pixels {
        return Err(Unread::TooLarge);
    }
    let stored = without_the_rest(picture, bytes, orientation).ok_or(Unread::NotAPicture)?;
    // What is stored is read once more, as a browser will read it: the same picture, the same
    // way up. A file that doesn't come back as it went in is not stored.
    let (again_wide, again_high, again) = header(picture, &stored)?;
    if (again_wide, again_high, again) != (rows_wide, rows_high, orientation) {
        return Err(Unread::NotAPicture);
    }
    let (width, height) = if on_its_side(orientation) {
        (rows_high, rows_wide)
    } else {
        (rows_wide, rows_high)
    };

    Ok(Seen {
        width,
        height,
        bytes: stored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jpegs_picture_ends_at_the_mark_that_ends_it_and_at_no_byte_that_looks_like_one() {
        // Data, then the end.
        assert_eq!(end_of_jpeg(&[1, 2, 3, 0xff, 0xd9]), Some(5));
        assert_eq!(end_of_jpeg(&[0xff, 0xd9, 9, 9, 9]), Some(2));
        // A byte of all ones in the data is followed by a zero, and the two are data: an end
        // mark's second byte after them is data too.
        assert_eq!(end_of_jpeg(&[0xff, 0x00, 0xd9, 0xff, 0xd9, 7]), Some(5));
        // Restart marks and padding are passed over.
        assert_eq!(
            end_of_jpeg(&[1, 0xff, 0xd0, 2, 0xff, 0xd7, 0xff, 0xff, 0xff, 0xd9, 7]),
            Some(10)
        );
        // A segment between two scans says its own length, and what it holds is not read:
        // here it holds the two bytes of an end mark.
        assert_eq!(
            end_of_jpeg(&[1, 0xff, 0xc4, 0x00, 0x04, 0xff, 0xd9, 2, 0xff, 0xd9, 7, 7]),
            Some(10)
        );
        // The header of a further scan likewise, and the data after it is walked as data.
        assert_eq!(
            end_of_jpeg(&[0xff, 0xda, 0x00, 0x03, 0xd9, 5, 0xff, 0x00, 0xff, 0xd9]),
            Some(10)
        );
        // No end: a file cut short, a length that runs past the end, a length that is none.
        for cut in [
            &[][..],
            &[1, 2, 3],
            &[1, 0xff],
            &[0xff, 0x00, 0xd9],
            &[0xff, 0xc4, 0x00, 0x09, 0xff, 0xd9],
            &[0xff, 0xc4, 0x00],
            &[0xff, 0xc4, 0x00, 0x01, 0xff, 0xd9],
            &[0xff, 0xff, 0xff],
        ] {
            assert_eq!(end_of_jpeg(cut), None, "{cut:?}");
        }
    }

    #[test]
    fn the_walk_reads_each_byte_once_however_the_file_is_made() {
        // Megabytes of the bytes that make a walk go on: none takes longer than its length.
        for unit in [
            &[0xff][..],
            &[0xff, 0x00],
            &[0xff, 0xd0],
            &[0xff, 0xc4, 0x00, 0x02],
            &[0x00],
        ] {
            let long: Vec<u8> = unit.iter().copied().cycle().take(8 * 1024 * 1024).collect();
            let started = std::time::Instant::now();
            assert_eq!(end_of_jpeg(&long), None);
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "{unit:?}");
        }
    }
}
