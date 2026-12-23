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
