//! Files for the tests to upload, made here: pictures of each kind, with and without what a
//! camera writes beside one, other files the library takes, and files made to pass for what
//! they are not.

use std::io::{Cursor, Write};

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use img_parts::jpeg::{Jpeg, JpegSegment, markers};
use img_parts::png::{Png, PngChunk};
use img_parts::riff::{RiffChunk, RiffContent};
use img_parts::webp::WebP;
use img_parts::{Bytes, ImageEXIF, ImageICC};

/// Texts planted in what a camera writes beside a picture. None may be found in a stored file.
pub const SECRETS: [&str; 6] = [
    "SECRET-CAMERA-MAKE",
    "SECRET-GPS-51.5074N",
    "SECRET-XMP-GPS",
    "SECRET-COMMENT",
    "SECRET-IPTC",
    "SECRET-TEXT",
];

/// A colour profile's stand-in: kept, since a browser draws the picture's colours by it.
pub const PROFILE: &[u8] = b"KEPT-COLOUR-PROFILE";

/// Whether `bytes` holds the text `needle` anywhere.
pub fn holds(bytes: &[u8], needle: &str) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle.as_bytes())
}

/// A picture of `width` by `height` whose every pixel differs from its neighbours.
fn painted(width: u32, height: u32) -> DynamicImage {
    DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x * 7 % 256) as u8, (y * 5 % 256) as u8, ((x + y) * 3 % 256) as u8])
    }))
}

fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    painted(width, height).write_to(&mut bytes, format).expect("a picture");

    bytes.into_inner()
}

/// A plain JPEG, as an encoder writes it.
pub fn jpeg(width: u32, height: u32) -> Vec<u8> {
    encoded(width, height, ImageFormat::Jpeg)
}

/// A plain PNG.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    encoded(width, height, ImageFormat::Png)
}

/// A GIF of one frame.
pub fn gif(width: u32, height: u32) -> Vec<u8> {
    encoded(width, height, ImageFormat::Gif)
}

/// A WebP, without loss.
pub fn webp(width: u32, height: u32) -> Vec<u8> {
    encoded(width, height, ImageFormat::WebP)
}

/// A picture's pixels, decoded: what a browser draws, apart from which way up.
pub fn pixels(bytes: &[u8]) -> Vec<u8> {
    image::load_from_memory(bytes)
        .expect("a picture that can be decoded")
        .to_rgba8()
        .into_raw()
}

/// A picture's width and height as its rows are stored.
pub fn measures(bytes: &[u8]) -> (u32, u32) {
    let decoded = image::load_from_memory(bytes).expect("a picture that can be decoded");

    (decoded.width(), decoded.height())
}

/// The orientation a reader finds in a picture's file, as the number a camera writes: 1 when
/// there is none.
pub fn orientation(bytes: &[u8]) -> u8 {
    use image::ImageDecoder;

    let mut decoder = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .expect("a picture")
        .into_decoder()
        .expect("a picture's header");

    decoder.orientation().map_or(1, image::metadata::Orientation::to_exif)
}

/// What a camera records beside a photo: its make, which way up it was held, and where it was
/// taken.
pub fn camera_record(orientation: u16) -> Vec<u8> {
    let make = b"SECRET-CAMERA-MAKE\0";
    let mut record = Vec::new();
    record.extend_from_slice(b"II*\0");
    record.extend_from_slice(&8u32.to_le_bytes());
    // Three entries, in the order of their numbers.
    record.extend_from_slice(&3u16.to_le_bytes());
    let after_entries = 8 + 2 + 3 * 12 + 4;
    let place = after_entries + make.len() as u32 + 1;
    // The camera's make: text, kept after the entries.
    record.extend_from_slice(&0x010fu16.to_le_bytes());
    record.extend_from_slice(&2u16.to_le_bytes());
    record.extend_from_slice(&(make.len() as u32).to_le_bytes());
    record.extend_from_slice(&after_entries.to_le_bytes());
    // Which way up.
    record.extend_from_slice(&0x0112u16.to_le_bytes());
    record.extend_from_slice(&3u16.to_le_bytes());
    record.extend_from_slice(&1u32.to_le_bytes());
    record.extend_from_slice(&orientation.to_le_bytes());
    record.extend_from_slice(&0u16.to_le_bytes());
    // Where: a list of its own.
    record.extend_from_slice(&0x8825u16.to_le_bytes());
    record.extend_from_slice(&4u16.to_le_bytes());
    record.extend_from_slice(&1u32.to_le_bytes());
    record.extend_from_slice(&place.to_le_bytes());
    record.extend_from_slice(&0u32.to_le_bytes());
    record.extend_from_slice(make);
    record.push(0);
    // The place: north of the equator, and the rest as text a search finds.
    record.extend_from_slice(&1u16.to_le_bytes());
    record.extend_from_slice(&0x0001u16.to_le_bytes());
    record.extend_from_slice(&2u16.to_le_bytes());
    record.extend_from_slice(&2u32.to_le_bytes());
    record.extend_from_slice(b"N\0\0\0");
    record.extend_from_slice(&0u32.to_le_bytes());
    record.extend_from_slice(b"SECRET-GPS-51.5074N-0.1278W");

    record
}

/// A JPEG as a phone writes one: with the camera's record, an editing program's notes, a
/// comment, a caption block and a colour profile.
pub fn jpeg_from_a_phone(width: u32, height: u32, orientation: u16) -> Vec<u8> {
    let mut jpeg = Jpeg::from_bytes(Bytes::from(jpeg(width, height))).expect("a JPEG");
    jpeg.set_icc_profile(Some(Bytes::from_static(PROFILE)));
    jpeg.set_exif(Some(Bytes::from(camera_record(orientation))));
    let notes =
        |marker: u8, contents: &'static [u8]| JpegSegment::new_with_contents(marker, Bytes::from_static(contents));
    let segments = jpeg.segments_mut();
    segments.insert(
        1,
        notes(
            markers::APP1,
            b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>SECRET-XMP-GPS</x:xmpmeta>",
        ),
    );
    segments.insert(1, notes(markers::COM, b"SECRET-COMMENT <script>alert(1)</script>"));
    segments.insert(1, notes(markers::APP13, b"Photoshop 3.0\08BIM SECRET-IPTC"));
    segments.insert(1, notes(markers::APP11, b"JP\0\0 SECRET-TEXT in a box nobody reads"));
    let mut bytes = Vec::new();
    jpeg.encoder().write_to(&mut bytes).expect("a JPEG");

    bytes
}

/// A PNG with text, a time stamp, the camera's record and a chunk of an application's own.
pub fn png_with_notes(width: u32, height: u32, orientation: u16) -> Vec<u8> {
    let mut png = Png::from_bytes(Bytes::from(png(width, height))).expect("a PNG");
    png.set_icc_profile(Some(Bytes::from_static(PROFILE)));
    png.set_exif(Some(Bytes::from(camera_record(orientation))));
    let chunk = |kind: &[u8; 4], contents: &'static [u8]| PngChunk::new(*kind, Bytes::from_static(contents));
    let chunks = png.chunks_mut();
    chunks.insert(1, chunk(b"tEXt", b"Comment\0SECRET-COMMENT"));
    chunks.insert(
        1,
        chunk(
            b"iTXt",
            b"XML:com.adobe.xmp\0\0\0\0\0<x:xmpmeta>SECRET-XMP-GPS</x:xmpmeta>",
        ),
    );
    chunks.insert(1, chunk(b"tIME", &[7, 234, 12, 23, 5, 6, 7]));
    chunks.insert(1, chunk(b"prVt", b"SECRET-TEXT of some program's own"));
    let mut bytes = Vec::new();
    png.encoder().write_to(&mut bytes).expect("a PNG");

    bytes
}

/// A WebP with the camera's record and an editing program's notes.
pub fn webp_with_notes(width: u32, height: u32, orientation: u16) -> Vec<u8> {
    let mut webp = WebP::from_bytes(Bytes::from(webp(width, height))).expect("a WebP");
    webp.set_exif(Some(Bytes::from(camera_record(orientation))));
    webp.chunks_mut().push(RiffChunk::new(
        *b"XMP ",
        RiffContent::Data(Bytes::from_static(b"<x:xmpmeta>SECRET-XMP-GPS</x:xmpmeta>")),
    ));
    let mut bytes = Vec::new();
    webp.encoder().write_to(&mut bytes).expect("a WebP");

    bytes
}

/// A PNG whose header claims `width` by `height`, whatever its rows hold: a picture too large
/// to resize, in a file small enough to send.
pub fn png_claiming(width: u32, height: u32) -> Vec<u8> {
    let mut png = Png::from_bytes(Bytes::from(png(4, 4))).expect("a PNG");
    let header = png.chunks()[0].contents().to_vec();
    let mut claimed = Vec::new();
    claimed.extend_from_slice(&width.to_be_bytes());
    claimed.extend_from_slice(&height.to_be_bytes());
    claimed.extend_from_slice(&header[8..]);
    png.chunks_mut()[0] = PngChunk::new(*b"IHDR", Bytes::from(claimed));
    let mut bytes = Vec::new();
    png.encoder().write_to(&mut bytes).expect("a PNG");

    bytes
}

/// A small PDF.
pub fn pdf() -> Vec<u8> {
    b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\n\
      trailer\n<< /Root 1 0 R >>\n%%EOF\n"
        .to_vec()
}

/// A second of silence, as a WAV.
pub fn wav() -> Vec<u8> {
    let samples = vec![0u8; 800];
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    // Plain samples, one channel, 8000 a second, a byte each.
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&samples);

    bytes
}

fn zipped(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in entries {
        archive
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("an entry");
        archive.write_all(contents.as_bytes()).expect("an entry's contents");
    }

    archive.finish().expect("an archive").into_inner()
}

/// A word processor's document: the ZIP of parts that it is.
pub fn docx() -> Vec<u8> {
    zipped(&[
        (
            "[Content_Types].xml",
            "<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>",
        ),
        ("_rels/.rels", "<?xml version=\"1.0\"?><Relationships/>"),
        ("word/document.xml", "<?xml version=\"1.0\"?><w:document/>"),
    ])
}

/// A plain archive.
pub fn zip() -> Vec<u8> {
    zipped(&[("readme.txt", "hello"), ("index.html", "<script>alert(1)</script>")])
}

/// A page a browser would run.
pub fn html() -> Vec<u8> {
    b"<!DOCTYPE html><html><body><script>alert(document.domain)</script></body></html>".to_vec()
}

/// A drawing a browser would run.
pub fn svg() -> Vec<u8> {
    b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"><script>alert(document.domain)</script></svg>"
        .to_vec()
}

/// A page that begins as a GIF does: what a careless reader takes for a picture, and a
/// careless browser for a page.
pub fn page_that_begins_as_a_gif() -> Vec<u8> {
    let mut bytes = b"GIF89a".to_vec();
    bytes.extend_from_slice(b"/*<html><body><script>alert(document.domain)</script></body></html>*/=1;alert(1);");

    bytes
}

/// A page that begins as a JPEG does.
pub fn page_that_begins_as_a_jpeg() -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
    bytes.extend_from_slice(b"<html><body><script>alert(document.domain)</script></body></html>");

    bytes
}

/// A page that begins as a PNG does.
pub fn page_that_begins_as_a_png() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(b"<html><body><script>alert(document.domain)</script></body></html>");

    bytes
}

/// A whole PNG with an archive after its end: a picture to whoever reads it from the front,
/// and an archive to whoever reads it from the back.
pub fn png_then_an_archive() -> Vec<u8> {
    let mut bytes = png(200, 120);
    bytes.extend_from_slice(&zip());

    bytes
}

/// A GIF whose first picture is whole and whose rest is a page: a picture to whoever reads
/// its header and its first frame, and no GIF to whoever reads it to its end.
pub fn gif_that_turns_into_a_page() -> Vec<u8> {
    let mut bytes = gif(20, 20);
    // Without the byte that ends a GIF, what follows is read as its next block.
    assert_eq!(bytes.pop(), Some(0x3b));
    bytes.extend_from_slice(b"<html><body><script>alert(document.domain)</script></body></html>");

    bytes
}

/// A GIF cut off in the middle of its picture.
pub fn gif_cut_short() -> Vec<u8> {
    let mut bytes = gif(60, 60);
    bytes.truncate(bytes.len() * 2 / 3);

    bytes
}

/// A whole WebP with an archive after its end.
pub fn webp_then_an_archive() -> Vec<u8> {
    let mut bytes = webp(120, 80);
    bytes.extend_from_slice(&zip());

    bytes
}

/// A whole JPEG with an archive after its end.
pub fn jpeg_then_an_archive() -> Vec<u8> {
    let mut bytes = jpeg(120, 80);
    bytes.extend_from_slice(&zip());

    bytes
}

/// A real PNG of sixteen bits a channel, with or without what shows through: twice the bytes
/// of one of eight when it is decoded.
pub fn png_of_sixteen_bits(width: u32, height: u32, shows_through: bool) -> Vec<u8> {
    let picture = if shows_through {
        DynamicImage::ImageRgba16(image::ImageBuffer::from_fn(width, height, |x, y| {
            image::Rgba([(x * 257) as u16, (y * 513) as u16, ((x + y) * 31) as u16, u16::MAX])
        }))
    } else {
        DynamicImage::ImageRgb16(image::ImageBuffer::from_fn(width, height, |x, y| {
            image::Rgb([(x * 257) as u16, (y * 513) as u16, ((x + y) * 31) as u16])
        }))
    };
    let mut bytes = Cursor::new(Vec::new());
    picture.write_to(&mut bytes, ImageFormat::Png).expect("a picture");

    bytes.into_inner()
}

/// A real PNG of eight bits a channel with what shows through: four bytes a pixel.
pub fn png_that_shows_through(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(painted(width, height).to_rgba8())
        .write_to(&mut bytes, ImageFormat::Png)
        .expect("a picture");

    bytes.into_inner()
}

/// One chunk of a PNG, with the sum that ends it.
fn png_chunk(kind: &[u8; 4], contents: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::new();
    PngChunk::new(*kind, Bytes::copy_from_slice(contents))
        .encoder()
        .write_to(&mut chunk)
        .expect("a chunk");

    chunk
}

/// A PNG with a true header, of `bits` a channel and the colour type `colours` (2 is red, green
/// and blue, 6 the same with what shows through), and `data` where its picture should be.
pub fn png_with_data(width: u32, height: u32, bits: u8, colours: u8, data: &[u8]) -> Vec<u8> {
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[bits, colours, 0, 0, 0]);
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend(png_chunk(b"IHDR", &header));
    bytes.extend(png_chunk(b"IDAT", data));
    bytes.extend(png_chunk(b"IEND", b""));

    bytes
}

/// A PNG with a true header and no picture in its data: every reader of headers takes it, and
/// no decoder makes a picture of it.
pub fn png_whose_data_is_no_picture(width: u32, height: u32) -> Vec<u8> {
    png_with_data(width, height, 8, 2, b"this is no picture at all")
}

/// The data of a GIF's frame of `pixels` pixels, all of the first colour, packed as a GIF packs
/// them: a few thousand bytes for millions of pixels.
fn gif_frame_of_one_colour(pixels: u64) -> Vec<u8> {
    const MIN_CODE: u32 = 2;
    let (clear, end) = (1u32 << MIN_CODE, (1u32 << MIN_CODE) + 1);
    let mut packed = Vec::new();
    let (mut held, mut bits) = (0u64, 0u32);
    let mut emit = |code: u32, size: u32, packed: &mut Vec<u8>| {
        held |= u64::from(code) << bits;
        bits += size;
        while bits >= 8 {
            packed.push((held & 0xff) as u8);
            held >>= 8;
            bits -= 8;
        }
    };
    let mut size = MIN_CODE + 1;
    let mut next = end + 1;
    emit(clear, size, &mut packed);
    // A run of k pixels of the first colour gets a code once it was seen, and the runs grow by one.
    let mut codes = std::collections::BTreeMap::new();
    let (mut left, mut run) = (pixels, 1u64);
    while left > 0 {
        let take = run.min(left);
        let code = if take == 1 { 0 } else { codes[&take] };
        emit(code, size, &mut packed);
        left -= take;
        if next < 4096 {
            codes.insert(take + 1, next);
            next += 1;
            if next > (1 << size) && size < 12 {
                size += 1;
            }
            if take == run {
                run = take + 1;
            }
        } else {
            emit(clear, size, &mut packed);
            size = MIN_CODE + 1;
            next = end + 1;
            codes.clear();
            run = 1;
        }
    }
    emit(end, size, &mut packed);
    // Whatever is left of the last byte.
    emit(0, 7, &mut packed);
    let mut blocks = vec![MIN_CODE as u8];
    for part in packed.chunks(255) {
        blocks.push(part.len() as u8);
        blocks.extend_from_slice(part);
    }
    blocks.push(0);

    blocks
}

/// A GIF that moves: `frames` frames, each as large as its screen of `width` by `height` and
/// of one colour. A megabyte holds sixty frames of twenty-five million pixels.
pub fn gif_of_frames(width: u16, height: u16, frames: usize) -> Vec<u8> {
    gif_whose_frames_say((width, height), (width, height), frames)
}

/// A GIF whose screen is `screen` and whose `frames` frames each say they are `frame`, wide by
/// high: nothing in a GIF holds a frame to its screen.
pub fn gif_whose_frames_say(screen: (u16, u16), frame: (u16, u16), frames: usize) -> Vec<u8> {
    let mut bytes = b"GIF89a".to_vec();
    bytes.extend_from_slice(&screen.0.to_le_bytes());
    bytes.extend_from_slice(&screen.1.to_le_bytes());
    // Two colours for everything: black and white.
    bytes.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff]);
    // It repeats for ever.
    bytes.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00");
    let mut one = b"\x21\xf9\x04\x00\x02\x00\x00\x00\x2c\x00\x00\x00\x00".to_vec();
    one.extend_from_slice(&frame.0.to_le_bytes());
    one.extend_from_slice(&frame.1.to_le_bytes());
    one.push(0);
    one.extend(gif_frame_of_one_colour(u64::from(frame.0) * u64::from(frame.1)));
    for _ in 0..frames {
        bytes.extend_from_slice(&one);
    }
    bytes.push(0x3b);

    bytes
}

/// A WebP that moves: `frames` frames, each the picture of `width` by `height`.
pub fn webp_of_frames(width: u32, height: u32, frames: usize) -> Vec<u8> {
    webp_whose_frames_say(width, height, (width, height), frames)
}

/// A WebP that moves, whose canvas is `width` by `height` and whose `frames` frames each say
/// they are `says`, wide by high, whatever the picture inside them is.
pub fn webp_whose_frames_say(width: u32, height: u32, says: (u32, u32), frames: usize) -> Vec<u8> {
    let still = WebP::from_bytes(Bytes::from(webp(width, height))).expect("a WebP");
    let mut picture = Vec::new();
    still.chunks()[0]
        .clone()
        .encoder()
        .write_to(&mut picture)
        .expect("a frame's picture");
    let three = |number: u32| number.to_le_bytes()[..3].to_vec();
    // The canvas: it moves (the second bit), and its width and height, each less one.
    let mut canvas = vec![0x02, 0, 0, 0];
    canvas.extend(three(width - 1));
    canvas.extend(three(height - 1));
    let mut chunks = vec![
        RiffChunk::new(*b"VP8X", RiffContent::Data(Bytes::from(canvas))),
        // No colour behind it, and it repeats for ever.
        RiffChunk::new(*b"ANIM", RiffContent::Data(Bytes::from_static(&[0, 0, 0, 0, 0, 0]))),
    ];
    for _ in 0..frames {
        // Where the frame lies, how large it is, how long it is shown, and the frame itself.
        let mut frame = vec![0, 0, 0, 0, 0, 0];
        frame.extend(three(says.0 - 1));
        frame.extend(three(says.1 - 1));
        frame.extend(three(100));
        frame.push(0);
        frame.extend_from_slice(&picture);
        chunks.push(RiffChunk::new(*b"ANMF", RiffContent::Data(Bytes::from(frame))));
    }
    let mut moving = still;
    *moving.chunks_mut() = chunks;
    let mut bytes = Vec::new();
    moving.encoder().write_to(&mut bytes).expect("a WebP");

    bytes
}

/// A picture the tests don't make themselves: see `tests/fixtures/README.txt`.
pub fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).expect("a fixture")
}

/// A JPEG's segment `marker` holding `contents`, put before the picture's first scan.
pub fn jpeg_with_segment(jpeg: &[u8], marker: u8, contents: &[u8]) -> Vec<u8> {
    let mut parts = Jpeg::from_bytes(Bytes::copy_from_slice(jpeg)).expect("a JPEG");
    let before_the_scan = parts.segments().len() - 1;
    parts.segments_mut().insert(
        before_the_scan,
        JpegSegment::new_with_contents(marker, Bytes::copy_from_slice(contents)),
    );
    let mut bytes = Vec::new();
    parts.encoder().write_to(&mut bytes).expect("a JPEG");

    bytes
}

/// A JPEG whose plain header carries a small copy of the picture: a thumbnail of `width` by
/// `height`, whose bytes are `thumbnail` over and over.
pub fn jpeg_with_a_thumbnail_in_its_header(jpeg: &[u8], width: u8, height: u8, thumbnail: &[u8]) -> Vec<u8> {
    let mut parts = Jpeg::from_bytes(Bytes::copy_from_slice(jpeg)).expect("a JPEG");
    let header = parts
        .segments()
        .iter()
        .position(|segment| segment.marker() == markers::APP0 && segment.contents().starts_with(b"JFIF\0"))
        .expect("a JPEG with a plain header");
    let mut contents = parts.segments()[header].contents()[..12].to_vec();
    contents.extend_from_slice(&[width, height]);
    contents.extend(
        thumbnail
            .iter()
            .cycle()
            .take(3 * usize::from(width) * usize::from(height)),
    );
    parts.segments_mut()[header] = JpegSegment::new_with_contents(markers::APP0, Bytes::from(contents));
    let mut bytes = Vec::new();
    parts.encoder().write_to(&mut bytes).expect("a JPEG");

    bytes
}

/// A ZIP of entries as an OpenDocument file has them: `first` stored as it is, the rest packed.
fn zipped_after(first: (&str, &str), stored: bool, rest: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let method = if stored {
        zip::CompressionMethod::Stored
    } else {
        zip::CompressionMethod::Deflated
    };
    archive
        .start_file(
            first.0,
            zip::write::SimpleFileOptions::default().compression_method(method),
        )
        .expect("an entry");
    archive.write_all(first.1.as_bytes()).expect("an entry's contents");
    for (name, contents) in rest {
        archive
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("an entry");
        archive.write_all(contents.as_bytes()).expect("an entry's contents");
    }

    archive.finish().expect("an archive").into_inner()
}

/// A text document as LibreOffice writes one: its type first, stored as it is.
pub fn odt() -> Vec<u8> {
    zipped_after(
        ("mimetype", "application/vnd.oasis.opendocument.text"),
        true,
        &[
            ("content.xml", "<office:document-content/>"),
            ("META-INF/manifest.xml", "<manifest:manifest/>"),
        ],
    )
}

/// An archive that says it is a text document where a careless reader looks: an entry named
/// `mimetype`, with `said` in it, `stored` as it is or packed, and whatever else beside it.
pub fn archive_naming_a_type(said: &str, stored: bool) -> Vec<u8> {
    zipped_after(("mimetype", said), stored, &[("evil.exe", "MZ this is a program")])
}

/// An archive with one entry under the name of a document's folder, and a program beside it.
pub fn archive_with_an_entry(name: &str) -> Vec<u8> {
    zipped(&[(name, "x"), ("evil.exe", "MZ this is a program")])
}

/// An archive with two such entries, and the program.
pub fn archive_with_two_entries(first: &str, second: &str) -> Vec<u8> {
    zipped(&[(first, "x"), (second, "x"), ("evil.exe", "MZ this is a program")])
}

/// A spreadsheet and a presentation, as the programs that write them lay them out.
pub fn office(main: &str) -> Vec<u8> {
    zipped(&[
        ("[Content_Types].xml", "<?xml version=\"1.0\"?><Types/>"),
        ("_rels/.rels", "<?xml version=\"1.0\"?><Relationships/>"),
        (main, "<?xml version=\"1.0\"?><main/>"),
    ])
}

/// A PNG with the chunk `kind` put after its header.
pub fn png_with_chunk(png: &[u8], kind: &[u8; 4], contents: &[u8]) -> Vec<u8> {
    let mut parts = Png::from_bytes(Bytes::copy_from_slice(png)).expect("a PNG");
    parts
        .chunks_mut()
        .insert(1, PngChunk::new(*kind, Bytes::copy_from_slice(contents)));
    let mut bytes = Vec::new();
    parts.encoder().write_to(&mut bytes).expect("a PNG");

    bytes
}

/// A JPEG whose header says no height and leaves it to a segment after its scan, as the
/// format allows and next to no program writes.
pub fn jpeg_whose_height_comes_later() -> Vec<u8> {
    let mut parts = Jpeg::from_bytes(Bytes::from(fixture("grey.jpg"))).expect("a JPEG");
    let frame = parts
        .segments()
        .iter()
        .position(|segment| segment.marker() == markers::SOF0)
        .expect("a baseline JPEG");
    let mut header = parts.segments()[frame].contents().to_vec();
    let height = [header[1], header[2]];
    header[1] = 0;
    header[2] = 0;
    parts.segments_mut()[frame] = JpegSegment::new_with_contents(markers::SOF0, Bytes::from(header));
    let mut bytes = Vec::new();
    parts.encoder().write_to(&mut bytes).expect("a JPEG");
    // The number of lines, between the scan's data and the mark that ends the picture.
    assert_eq!(bytes.split_off(bytes.len() - 2), [0xff, markers::EOI]);
    bytes.extend_from_slice(&[0xff, markers::DNL, 0, 4, height[0], height[1], 0xff, markers::EOI]);

    bytes
}

/// The class Word writes on the root entry of the compound files it makes, as the file holds
/// it, and the one Windows' installer writes on a package of programs.
pub const WORDS_CLASS: [u8; 16] = [0x06, 0x09, 0x02, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
pub const INSTALLERS_CLASS: [u8; 16] = [0x84, 0x10, 0x0c, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];

/// `document`, a compound file, with `class` written on its root entry in place of its own:
/// sixteen bytes, eighty bytes into the first entry of the directory, which the header says
/// begins in which sector of 512 bytes.
pub fn with_the_class(document: &[u8], class: [u8; 16]) -> Vec<u8> {
    let mut bytes = document.to_vec();
    let first = u32::from_le_bytes([bytes[48], bytes[49], bytes[50], bytes[51]]) as usize;
    let at = (first + 1) * 512 + 80;
    bytes[at..at + 16].copy_from_slice(&class);

    bytes
}

/// `megabytes` megabytes of zeros, deflated as a PNG's chunks hold deflated data: about a
/// kilobyte for each megabyte.
///
/// One megabyte is deflated twice, with the deflater's work handed out after each. The second
/// piece is a megabyte of zeros that follows zeros, so it is the same bytes however often it is
/// said again; the end, and the sum of all that was said, are written after the last.
pub fn deflated_zeros(megabytes: usize) -> Vec<u8> {
    let megabyte = vec![0u8; 1024 * 1024];
    let mut deflater = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    deflater.write_all(&megabyte).expect("deflated data");
    deflater.flush().expect("deflated data");
    let first = deflater.get_ref().len();
    deflater.write_all(&megabyte).expect("deflated data");
    deflater.flush().expect("deflated data");
    let (first, again) = deflater.get_ref().split_at(first);
    let mut deflated = first.to_vec();
    for _ in 1..megabytes {
        deflated.extend_from_slice(again);
    }
    // A last block that holds nothing, and the sum: of zeros it is one, and how many there were.
    deflated.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    let sum = (((megabytes as u64 * 1024 * 1024) % 65521) as u32) << 16 | 1;
    deflated.extend_from_slice(&sum.to_be_bytes());

    deflated
}

/// A PNG's colour profile chunk: a name, a zero, the method, and `profile` deflated.
pub fn png_profile(profile: &[u8]) -> Vec<u8> {
    let mut deflater = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    deflater.write_all(profile).expect("a deflated profile");

    [&b"A profile\0\0"[..], &deflater.finish().expect("a deflated profile")].concat()
}
