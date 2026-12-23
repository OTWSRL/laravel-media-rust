//! A picture as it is uploaded: how large it is, which way up, and what else its file carries.
//!
//! Nothing here decodes a picture's pixels. Its width, its height and its orientation are read
//! from its header by the `image` crate, and its file is taken apart into its segments and put
//! together again by `img-parts`, which reads no pixel either. So the work is bounded by the
//! size of the file, and the picture that is stored is, pixel for pixel, the one that was sent.
//!
//! What is left out on the way is what a camera, a phone or an editing program writes beside
//! the picture: where it was taken, when, with what, by whom, comments, thumbnails of what was
//! cropped away. Two things stay, because a browser draws the picture by them: its colour
//! profile, and which way up it is.
//!
//! Which parts of a file stay is a list of the parts that are kept, for each kind of picture.
//! A part on the list is kept as it is: what it holds is not read here. A colour profile, a
//! table or the picture's own data can carry bytes that are no part of the picture.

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

/// The most pixels a picture may have, however many the application says it takes: the most
/// Spatie's conversions decode. A picture over it would be taken and never get a size.
pub(crate) const MOST_PIXELS: u64 = 64_000_000;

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
    /// Its pixels are within the limit, and decoded it takes more memory than a picture of
    /// that many pixels may: so many bytes, as its header says. A picture of sixteen bits a
    /// channel takes twice what one of eight does.
    TooMuchToDecode(u64),
    /// It moves, and its frames together have more pixels than the library takes: so many
    /// frames. Asked only where the worker resizes such a picture, every frame of it.
    TooManyFrames(u32),
    /// It is a JPEG whose end can't be found: its file was cut short, or a part of it says it
    /// is longer than the file. What would be stored could not be told from what follows it.
    Unfinished,
}

/// What a picture of the most pixels the library takes may come to when it is decoded: four
/// bytes for each pixel, which is eight bits for each of red, green, blue and what shows through.
pub(crate) const fn most_decoded(max_pixels: u64) -> u64 {
    max_pixels.saturating_mul(4)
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

/// What a picture's header says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    /// Its width and height as its rows are stored.
    wide: u32,
    high: u32,
    orientation: Orientation,
    /// How many bytes it is when it is decoded, as the decoder that will decode it reports:
    /// its pixels times the bytes each takes.
    decoded: u64,
}

/// A picture's width, height, orientation and decoded size, from its header. No pixel is decoded.
fn header(picture: Picture, bytes: &[u8]) -> Result<Header, Unread> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format(picture));
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_HEADER_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| Unread::NotAPicture)?;
    let (wide, high) = decoder.dimensions();
    let decoded = decoder.total_bytes();
    // An orientation that can't be read is none: the picture is drawn as its rows are stored.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);

    Ok(Header {
        wide,
        high,
        orientation,
        decoded,
    })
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

/// A JPEG's plain header (`JFIF`) as it is stored: its version, the unit and the density of its
/// pixels, and a thumbnail of no width and no height. The header that was sent may carry a
/// small copy of the picture after those; it is not copied. `None` when the segment is too
/// short to be that header.
fn plain_header(contents: &[u8]) -> Option<JpegSegment> {
    // The name and its zero, two bytes of version, one of unit, two and two of density.
    const FIXED: usize = 12;
    let mut header = contents.get(..FIXED)?.to_vec();
    // It did have the two bytes that follow: the thumbnail's width and height.
    contents.get(FIXED..FIXED + 2)?;
    header.extend_from_slice(&[0, 0]);

    Some(JpegSegment::new_with_contents(markers::APP0, Bytes::from(header)))
}

/// How Adobe's programs say which colours a JPEG's numbers are, as it is stored: the record's
/// twelve bytes (its name, a version, two flags and the transform) and nothing after them.
/// `None` when the segment is too short to be that record.
fn adobe_record(contents: &[u8]) -> Option<JpegSegment> {
    const FIXED: usize = 12;
    let record = contents.get(..FIXED)?.to_vec();

    Some(JpegSegment::new_with_contents(markers::APP14, Bytes::from(record)))
}

/// A segment from before a JPEG's first scan as it is stored, or `None` when it is left out.
///
/// This is the list of what is kept. The segments a decoder needs: the frame's header, the
/// tables (Huffman, arithmetic, quantisation), the restart interval and the header of the
/// first scan. And three an application writes, each known by its name: the plain header, a
/// colour profile, and Adobe's record of the colours. Every other segment is left out, whatever
/// its mark: a camera's record, an editing program's notes, a comment, a thumbnail, and every
/// mark this list doesn't name.
fn jpeg_kept(segment: &JpegSegment) -> Option<JpegSegment> {
    let contents = segment.contents();
    match segment.marker() {
        markers::SOF0..=markers::SOF3
        | markers::SOF5..=markers::SOF7
        | markers::SOF9..=markers::SOF11
        | markers::SOF13..=markers::SOF15
        | markers::DHT
        | markers::DAC
        | markers::DQT
        | markers::DRI
        | markers::SOS => Some(segment.clone()),
        markers::APP0 if contents.starts_with(b"JFIF\0") => plain_header(contents),
        // A colour profile: kept as it is, and not read.
        markers::APP2 if contents.starts_with(b"ICC_PROFILE\0") => Some(segment.clone()),
        // Without it some pictures are drawn in the wrong colours.
        markers::APP14 if contents.starts_with(b"Adobe") => adobe_record(contents),
        _ => None,
    }
}

/// Where a JPEG's picture ends, in what follows the header of its first scan: just past the
/// mark that ends it. `None` when no such mark is found: the file was cut short, or a segment
/// says it is longer than what is left of the file, and whatever lies behind that length,
/// an end mark and anything after it, can't be told from the picture. Such a file is refused.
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

/// A PNG's chunks that are the picture, its colours as a browser draws them, or its animation.
/// Text, time stamps, the camera's record and every chunk this list doesn't name are left out:
/// among them the ones no browser draws with (`hIST`, `sBIT`, `bKGD`).
const PNG_KEEPS: [&[u8; 4]; 16] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"pHYs", b"acTL", b"fcTL",
    b"fdAT", b"cICP", b"mDCV", b"cLLI",
];

/// A PNG's colour profile.
const PNG_PROFILE: &[u8; 4] = b"iCCP";

/// One frame of a WebP that moves.
const WEBP_FRAME: &[u8; 4] = b"ANMF";

/// A WebP's chunks that are the picture, its colours or its animation.
const WEBP_KEEPS: [&[u8; 4]; 7] = [b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF", b"ICCP"];

/// The most a PNG's colour profile may come to when it is inflated, for the profile to be
/// kept. A profile is stored deflated, and a few hundred kilobytes can say they are hundreds
/// of megabytes, which whoever opens the picture then inflates. The largest profile among the
/// ones Adobe's and Apple's programs install is under two megabytes (`JapanColor2011Coated`,
/// 1,979,304 bytes); the usual ones for a screen are a few kilobytes. Twice the largest.
const MOST_OF_A_PROFILE: u64 = 4 * 1024 * 1024;

/// Whether a PNG's colour profile chunk inflates to no more than [`MOST_OF_A_PROFILE`]: its
/// name, a zero, the method, and the deflated profile. It is inflated by the inflater the PNG
/// reader itself is built with, into nothing, and no further than one byte past the most. A
/// chunk that can't be inflated is no profile.
fn is_a_profile_of_a_size(chunk: &[u8]) -> bool {
    use std::io::Read;

    let Some(name_ends) = chunk.iter().take(80).position(|byte| *byte == 0) else {
        return false;
    };
    // After the name's zero, the method, of which there is one: deflate, written as zero.
    let Some((0, deflated)) = chunk.get(name_ends + 1..).and_then(<[u8]>::split_first) else {
        return false;
    };
    let mut inflated = flate2::read::ZlibDecoder::new(deflated).take(MOST_OF_A_PROFILE + 1);
    let mut piece = [0u8; 16 * 1024];
    let mut in_all = 0u64;
    loop {
        match inflated.read(&mut piece) {
            Ok(0) => return in_all > 0,
            Ok(read) => {
                in_all += read as u64;
                if in_all > MOST_OF_A_PROFILE {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

/// What is left of a picture's file when what was written beside the picture is taken out.
struct Kept {
    /// The file as it is stored.
    bytes: Vec<u8>,
    /// How many frames it has.
    frames: u32,
    /// The pixels of all its frames together: each frame at its own size or at the size of
    /// the whole picture, whichever is larger. A frame of a GIF and of a WebP says a size of
    /// its own, and a program that opens every frame sets aside what each one says.
    pixels: u64,
}

/// The picture's file without what was written beside the picture, with its orientation
/// written back when it has one. `screen` is the pixels of the whole picture.
fn without_the_rest(
    picture: Picture,
    mut bytes: Vec<u8>,
    orientation: Orientation,
    screen: u64,
) -> Result<Kept, Unread> {
    let kept = (orientation != Orientation::NoTransforms).then(|| orientation_record(orientation));
    let mut stored = Vec::with_capacity(bytes.len());
    let mut frames = 1;
    let mut pixels = screen;
    match picture {
        Picture::Jpeg => {
            let sent = Bytes::from(bytes);
            let mut jpeg = Jpeg::from_bytes(sent.clone()).map_err(|_| Unread::NotAPicture)?;
            let kept_segments: Vec<JpegSegment> = jpeg.segments().iter().filter_map(jpeg_kept).collect();
            *jpeg.segments_mut() = kept_segments;
            // The last segment read holds the first scan and, as one piece, the rest of the
            // file: the further scans, the mark that ends the picture, and whatever follows
            // it. It is given back cut off at that mark.
            // A file whose picture has an end that can't be found is not stored: nothing says
            // where the picture stops and what was put behind it begins.
            if let Some(scans) = jpeg.segments_mut().last_mut().filter(|last| last.has_entropy()) {
                let rest = scans.len_with_entropy() - scans.len();
                let rest = sent.slice(sent.len().checked_sub(rest).ok_or(Unread::NotAPicture)?..);
                let end = end_of_jpeg(&rest).ok_or(Unread::Unfinished)?;
                *scans = JpegSegment::new_with_entropy(scans.marker(), scans.contents().clone(), rest.slice(..end));
            }
            jpeg.set_exif(kept);
            jpeg.encoder().write_to(&mut stored).map_err(|_| Unread::NotAPicture)?;
        }
        Picture::Png => {
            let mut png = Png::from_bytes(Bytes::from(bytes)).map_err(|_| Unread::NotAPicture)?;
            // A picture has one colour profile, and a file can say thousands: each would be
            // inflated to learn its size. So the first is looked at, and every further one is
            // left out unread.
            let mut profiles = 0u32;
            png.chunks_mut().retain(|chunk| {
                if !PNG_KEEPS.iter().any(|keeps| **keeps == chunk.kind()) {
                    return false;
                }
                if chunk.kind() != *PNG_PROFILE {
                    return true;
                }
                profiles += 1;
                // A colour profile is kept when it is one of a profile's size, and left out,
                // with the picture taken, when it is not.
                profiles == 1 && is_a_profile_of_a_size(chunk.contents())
            });
            png.set_exif(kept);
            png.encoder().write_to(&mut stored).map_err(|_| Unread::NotAPicture)?;
        }
        Picture::Webp => {
            let mut webp = WebP::from_bytes(Bytes::from(bytes)).map_err(|_| Unread::NotAPicture)?;
            webp.chunks_mut()
                .retain(|chunk| WEBP_KEEPS.iter().any(|keeps| **keeps == chunk.id()));
            let moving: Vec<u64> = webp
                .chunks()
                .iter()
                .filter(|chunk| chunk.id() == *WEBP_FRAME)
                .map(|chunk| webp_frame_pixels(chunk.content().data().map_or(&[][..], |data| &data[..])))
                .collect();
            if !moving.is_empty() {
                frames = u32::try_from(moving.len()).unwrap_or(u32::MAX);
                pixels = moving
                    .iter()
                    .fold(0u64, |in_all, frame| in_all.saturating_add((*frame).max(screen)));
            }
            // Setting the record, or its absence, also puts the header's flags in step with
            // the chunks that are left.
            webp.set_exif(kept);
            webp.encoder().write_to(&mut stored).map_err(|_| Unread::NotAPicture)?;
        }
        // A GIF has no such record to take out, and no writer here takes one apart: it is
        // walked from its first block to the mark that ends it, by the `gif` crate's own
        // reader, and kept as it is up to that mark. What follows the mark is no part of it.
        Picture::Gif => {
            let mut options = gif::DecodeOptions::new();
            options.skip_frame_decoding(true);
            options.set_memory_limit(gif::MemoryLimit::Bytes(
                std::num::NonZeroU64::new(MAX_HEADER_ALLOC).unwrap_or(std::num::NonZeroU64::MIN),
            ));
            let end = {
                let mut decoder = options
                    .read_info(Cursor::new(&bytes))
                    .map_err(|_| Unread::NotAPicture)?;
                frames = 0;
                pixels = 0;
                // Each frame says where on the screen it lies and how large it is, and what
                // it says is not held to the screen by anything: the reader hands it on as
                // it is written.
                while let Some(frame) = decoder.next_frame_info().map_err(|_| Unread::NotAPicture)? {
                    frames = frames.saturating_add(1);
                    let its_own = u64::from(frame.width) * u64::from(frame.height);
                    pixels = pixels.saturating_add(its_own.max(screen));
                }
                if frames == 0 {
                    return Err(Unread::NotAPicture);
                }
                // The reader stopped at the mark that ends a GIF. How far it came is what was
                // taken from the file, less what it had taken and not yet read.
                let reader = decoder.into_inner();
                let unread = u64::try_from(reader.buffer().len()).map_err(|_| Unread::NotAPicture)?;
                reader
                    .get_ref()
                    .position()
                    .checked_sub(unread)
                    .and_then(|end| usize::try_from(end).ok())
                    .ok_or(Unread::NotAPicture)?
            };
            if end > bytes.len() {
                return Err(Unread::NotAPicture);
            }
            bytes.truncate(end);

            return Ok(Kept { bytes, frames, pixels });
        }
    }

    Ok(Kept {
        bytes: stored,
        frames,
        pixels,
    })
}

/// The pixels one frame of a moving WebP says it has: its width and its height, each written
/// as one less in three bytes, after the three bytes each of where it lies. Nothing, when the
/// frame is too short to say.
fn webp_frame_pixels(frame: &[u8]) -> u64 {
    let side = |at: usize| {
        frame.get(at..at + 3).map_or(0, |bytes| {
            u64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])) + 1
        })
    };
    if frame.len() < 12 {
        return 0;
    }

    side(6) * side(9)
}

/// Whether the file that would be stored is the picture that was sent: read once more, as a
/// browser will read it, it is as wide and as high, the same way up, and as large decoded.
fn is_the_picture_that_was_sent(picture: Picture, stored: &[u8], sent: Header) -> bool {
    header(picture, stored).is_ok_and(|stored| stored == sent)
}

/// Reads an uploaded picture and makes the file that is stored for it.
///
/// `bytes` is the whole file, which the caller has already held to the library's largest size.
/// A picture with more than `max_pixels` pixels is refused before anything else is done with
/// it, and so is one that takes more memory decoded than a picture of that many pixels may:
/// those are the numbers a resize's memory grows with. With `every_frame`, a picture that
/// moves is held to the same limit for all its frames together, each at the size it says or
/// at the picture's own, whichever is larger: the worker then hands it to a program that
/// opens every one, at the size each says.
pub(crate) fn read(picture: Picture, bytes: Vec<u8>, max_pixels: u64, every_frame: bool) -> Result<Seen, Unread> {
    let sent = header(picture, &bytes)?;
    if sent.wide == 0 || sent.high == 0 {
        return Err(Unread::NotAPicture);
    }
    let pixels = u64::from(sent.wide) * u64::from(sent.high);
    if sent.wide > MAX_SIDE || sent.high > MAX_SIDE || pixels > max_pixels {
        return Err(Unread::TooLarge);
    }
    if sent.decoded > most_decoded(max_pixels) {
        return Err(Unread::TooMuchToDecode(sent.decoded));
    }
    let kept = without_the_rest(picture, bytes, sent.orientation, pixels)?;
    if every_frame && kept.pixels > max_pixels {
        return Err(Unread::TooManyFrames(kept.frames));
    }
    let stored = kept.bytes;
    // What is stored is read once more, as a browser will read it: the same picture, the same
    // way up, as large decoded. A file that doesn't come back as it went in is not stored.
    if !is_the_picture_that_was_sent(picture, &stored, sent) {
        return Err(Unread::NotAPicture);
    }
    let (width, height) = if on_its_side(sent.orientation) {
        (sent.high, sent.wide)
    } else {
        (sent.wide, sent.high)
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
    fn of_every_mark_a_jpeg_can_have_before_its_first_scan_only_the_listed_ones_are_kept() {
        let kept: Vec<u8> = (0..=u8::MAX)
            .filter(|marker| {
                jpeg_kept(&JpegSegment::new_with_contents(
                    *marker,
                    Bytes::from_static(b"anything"),
                ))
                .is_some()
            })
            .collect();
        // The frame headers, the Huffman and arithmetic tables between them, the first scan's
        // header, the quantisation tables and the restart interval: checked against the marks'
        // numbers in the JPEG standard (ITU T.81, table B.1), not against the names used above.
        assert_eq!(
            kept,
            [
                0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc9, 0xca, 0xcb, 0xcc, 0xcd, 0xce, 0xcf, 0xda, 0xdb,
                0xdd
            ]
        );
        // The three an application writes are kept by their names, and by nothing else.
        let named = |marker: u8, contents: &'static [u8]| {
            jpeg_kept(&JpegSegment::new_with_contents(marker, Bytes::from_static(contents)))
                .map(|kept| kept.contents().to_vec())
        };
        assert_eq!(
            named(0xe0, b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\x02\x02twelve bytes"),
            Some(b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\0\0".to_vec())
        );
        assert_eq!(named(0xe0, b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\x00"), None);
        assert_eq!(named(0xe0, b"JFXX\0\x10 a thumbnail"), None);
        assert_eq!(named(0xe0, b"jfif\0\x01\x02\x01\x00\x48\x00\x48\0\0"), None);
        assert_eq!(named(0xe1, b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\0\0"), None);
        assert_eq!(
            named(0xe2, b"ICC_PROFILE\0\x01\x01 kept as it is"),
            Some(b"ICC_PROFILE\0\x01\x01 kept as it is".to_vec())
        );
        assert_eq!(named(0xe2, b"ICC_PROFILE"), None);
        assert_eq!(named(0xe2, b"MPF\0"), None);
        assert_eq!(named(0xe3, b"ICC_PROFILE\0\x01\x01"), None);
        assert_eq!(
            named(0xee, b"Adobe\0\x64\0\0\0\0\x02 and what follows"),
            Some(b"Adobe\0\x64\0\0\0\0\x02".to_vec())
        );
        assert_eq!(named(0xee, b"Adobe\0\x64"), None);
        assert_eq!(named(0xed, b"Adobe\0\x64\0\0\0\0\x02"), None);
    }

    #[test]
    fn of_a_png_and_a_webp_these_chunks_are_kept_and_no_other() {
        let png: Vec<&str> = PNG_KEEPS
            .iter()
            .map(|kind| std::str::from_utf8(&kind[..]).unwrap())
            .collect();
        assert_eq!(
            png,
            [
                "IHDR", "PLTE", "IDAT", "IEND", "tRNS", "gAMA", "cHRM", "sRGB", "iCCP", "pHYs", "acTL", "fcTL", "fdAT",
                "cICP", "mDCV", "cLLI"
            ]
        );
        let webp: Vec<&str> = WEBP_KEEPS
            .iter()
            .map(|id| std::str::from_utf8(&id[..]).unwrap())
            .collect();
        assert_eq!(webp, ["VP8 ", "VP8L", "VP8X", "ALPH", "ANIM", "ANMF", "ICCP"]);
    }

    #[test]
    fn the_end_of_a_jpeg_is_found_past_a_number_of_lines() {
        // Scan data, the segment that says how many lines there were, and the end.
        assert_eq!(
            end_of_jpeg(&[1, 2, 0xff, 0xdc, 0x00, 0x04, 0xff, 0xd9, 0xff, 0xd9, 7]),
            Some(10)
        );
    }

    /// A picture of one colour, as the `image` crate writes it.
    fn png_of(wide: u32, high: u32, sixteen: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        let picture = if sixteen {
            image::DynamicImage::ImageRgb16(image::ImageBuffer::new(wide, high))
        } else {
            image::DynamicImage::ImageRgb8(image::ImageBuffer::new(wide, high))
        };
        picture
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();

        bytes
    }

    #[test]
    fn what_would_be_stored_is_read_once_more_and_held_to_what_was_sent() {
        let sent = header(Picture::Png, &png_of(8, 6, false)).unwrap();
        assert!(is_the_picture_that_was_sent(Picture::Png, &png_of(8, 6, false), sent));
        // Wider, higher, or as large and twice as much decoded: not the picture that was sent.
        assert!(!is_the_picture_that_was_sent(Picture::Png, &png_of(9, 6, false), sent));
        assert!(!is_the_picture_that_was_sent(Picture::Png, &png_of(8, 7, false), sent));
        assert!(!is_the_picture_that_was_sent(Picture::Png, &png_of(8, 6, true), sent));
        // Nor is what can't be read as that kind of picture at all.
        assert!(!is_the_picture_that_was_sent(Picture::Png, b"not a picture", sent));
        assert!(!is_the_picture_that_was_sent(Picture::Jpeg, &png_of(8, 6, false), sent));
    }

    /// The second reading has something to refuse: a WebP whose header says that the picture
    /// shows through, over a picture that does not. Decoded it would take four bytes a pixel as
    /// it was sent; written again from its parts, its header says what its parts are, and it
    /// takes three. What would be stored is not the picture that was sent, and it is not stored.
    #[test]
    fn a_picture_that_would_not_be_stored_as_it_was_sent_is_refused() {
        use img_parts::riff::{RiffChunk, RiffContent};

        let mut plain = Vec::new();
        image::DynamicImage::ImageRgb8(image::ImageBuffer::new(8, 6))
            .write_to(&mut Cursor::new(&mut plain), ImageFormat::WebP)
            .unwrap();
        let with_a_header_that_says = |flags: u8| {
            let still = WebP::from_bytes(Bytes::from(plain.clone())).unwrap();
            // The flags, three bytes that say nothing, and the width and the height, each less one.
            let canvas = vec![flags, 0, 0, 0, 7, 0, 0, 5, 0, 0];
            let mut chunks = vec![RiffChunk::new(*b"VP8X", RiffContent::Data(Bytes::from(canvas)))];
            chunks.extend(still.chunks().iter().cloned());
            let mut made = still;
            *made.chunks_mut() = chunks;
            let mut bytes = Vec::new();
            made.encoder().write_to(&mut bytes).unwrap();
            bytes
        };
        // As it is, and with a header that says nothing it isn't: taken.
        assert!(read(Picture::Webp, plain.clone(), 1_000, false).is_ok());
        assert!(read(Picture::Webp, with_a_header_that_says(0x00), 1_000, false).is_ok());
        // With a header that says it shows through: read as four bytes a pixel, 192 in all.
        let says_more = with_a_header_that_says(0x10);
        assert_eq!(header(Picture::Webp, &says_more).map(|sent| sent.decoded), Ok(192));
        assert_eq!(read(Picture::Webp, says_more, 1_000, false), Err(Unread::NotAPicture));
    }

    #[test]
    fn a_frame_of_a_moving_webp_says_its_own_size() {
        // Where it lies (three bytes each way), then its width and its height, each less one.
        assert_eq!(
            webp_frame_pixels(&[0, 0, 0, 0, 0, 0, 0x8f, 0x01, 0, 0x2b, 0x01, 0, 9, 9]),
            400 * 300
        );
        assert_eq!(webp_frame_pixels(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), 1);
        assert_eq!(
            webp_frame_pixels(&[0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
            (1u64 << 24) * (1u64 << 24)
        );
        // Too short to say: counted as the canvas, by whoever asks.
        assert_eq!(webp_frame_pixels(&[0, 0, 0, 0, 0, 0, 0x8f, 0x01, 0, 0x2b, 0x01]), 0);
    }

    #[test]
    fn a_profile_is_one_of_a_size_when_it_inflates_to_no_more_than_the_most() {
        use std::io::Write;

        let chunk = |profile: &[u8]| {
            let mut deflater = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            deflater.write_all(profile).unwrap();
            [&b"a name\0\0"[..], &deflater.finish().unwrap()].concat()
        };
        assert!(is_a_profile_of_a_size(&chunk(b"a profile")));
        assert!(is_a_profile_of_a_size(&chunk(&vec![1; MOST_OF_A_PROFILE as usize])));
        assert!(!is_a_profile_of_a_size(&chunk(&vec![
            1;
            MOST_OF_A_PROFILE as usize + 1
        ])));
        // Nothing inflated, nothing that inflates, another method, no end of the name: no profile.
        assert!(!is_a_profile_of_a_size(&chunk(b"")));
        assert!(!is_a_profile_of_a_size(b"a name\0\0not deflated"));
        assert!(!is_a_profile_of_a_size(b"a name\0\x01"));
        assert!(!is_a_profile_of_a_size(&[b'n'; 200]));
        assert!(!is_a_profile_of_a_size(b""));
    }

    #[test]
    fn a_picture_is_held_to_what_it_takes_decoded() {
        assert_eq!(most_decoded(40_000_000), 160_000_000);
        assert_eq!(most_decoded(u64::MAX), u64::MAX);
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
