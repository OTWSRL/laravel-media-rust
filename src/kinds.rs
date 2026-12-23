//! The types of file the library takes: a list, and nothing that isn't on it.
//!
//! A file is named by its ending and known by its content, and the two have to agree. The
//! ending decides what a browser is told the file is, on a bucket and on a local disk alike:
//! both name the type from the ending. So a file is taken only when its ending is on this list
//! and its first bytes are those of the type the ending stands for. Nothing on the list is
//! something a browser runs: no HTML, no SVG, no XML, no script, no style sheet.

use std::io::{Read, Seek, SeekFrom};

use file_format::FileFormat;

/// What the "All media items" filter goes by, as WordPress groups its types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A picture.
    Image,
    /// Sound.
    Audio,
    /// A film.
    Video,
    /// A text document, a presentation or a PDF.
    Document,
    /// A spreadsheet.
    Spreadsheet,
}

impl Kind {
    /// Every kind, in the order the filter offers them.
    pub const ALL: [Self; 5] = [Self::Image, Self::Audio, Self::Video, Self::Document, Self::Spreadsheet];

    /// The kind as the table stores it and the filter's address carries it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Document => "document",
            Self::Spreadsheet => "spreadsheet",
        }
    }

    /// The kind as the filter shows it, in WordPress's words.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Image => "Images",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Document => "Documents",
            Self::Spreadsheet => "Spreadsheets",
        }
    }

    /// The kind a stored name stands for.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// A picture the library knows how to read: its size from its header, and what else it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Picture {
    Jpeg,
    Png,
    Gif,
    Webp,
}

/// One type of file the library takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Type {
    /// The ending of its name, in lowercase, without the dot.
    pub(crate) ending: &'static str,
    /// The type as the library shows it: what the ending stands for.
    pub(crate) mime: &'static str,
    pub(crate) kind: Kind,
    /// What a file of this type is by its content. A file whose first bytes say anything else
    /// is refused, whatever it is named.
    is: &'static [FileFormat],
    /// Set for a picture.
    pub(crate) picture: Option<Picture>,
    /// Set for an office document that is a ZIP: how such a document is laid out.
    pub(crate) layout: Option<Layout>,
}

/// How an office document that is a ZIP is laid out. A ZIP is an archive, and its first bytes
/// say no more than that: one entry with the right name made any archive pass for a document.
/// So a document is taken when it carries what every document of its format carries. What else
/// the archive holds is not looked at: a document is an archive by design.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    /// Office Open XML (Word, Excel, PowerPoint): the part that names its parts' types, and
    /// its main part, under the name given here.
    OpenXml(&'static str),
    /// OpenDocument: the first entry of the file is named `mimetype`, is stored as it is, and
    /// holds exactly the type's name, given here.
    OpenDocument(&'static str),
}

/// The part of an Office Open XML document that names its parts' types.
const CONTENT_TYPES: &str = "[Content_Types].xml";

/// The entry an OpenDocument file begins with.
const MIMETYPE: &str = "mimetype";

/// How much of a file the ZIP reader may read to find and list its entries. A document's list
/// is a few thousand bytes. An archive made to cost its reader has a list as long as the file.
const MOST_OF_A_LIST: u64 = 4 * 1024 * 1024;

/// A file of which no more than so many bytes are read, in all.
struct Bounded<R> {
    file: R,
    left: u64,
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 && !buffer.is_empty() {
            return Err(std::io::Error::other(
                "an archive's list of entries is longer than a document's",
            ));
        }
        let most = usize::try_from(self.left).unwrap_or(usize::MAX).min(buffer.len());
        let read = self.file.read(&mut buffer[..most])?;
        self.left = self.left.saturating_sub(read as u64);

        Ok(read)
    }
}

impl<R: Seek> Seek for Bounded<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

impl Layout {
    /// Whether `file`, a ZIP of `size` bytes, is laid out as this kind of document. The ZIP is
    /// read by the `zip` crate, the reader Spatie's library is built with, and no entry is
    /// unpacked. Anything that can't be read is not a document.
    pub(crate) fn is_the_layout_of<R: Read + Seek>(self, file: R, size: u64) -> bool {
        let bounded = Bounded {
            file,
            left: MOST_OF_A_LIST.min(size.saturating_mul(2)),
        };
        let Ok(mut archive) = zip::ZipArchive::new(bounded) else {
            return false;
        };
        match self {
            Self::OpenXml(main) => {
                archive.index_for_name(CONTENT_TYPES).is_some() && archive.index_for_name(main).is_some()
            }
            Self::OpenDocument(mime) => {
                let Ok(mut first) = archive.by_index_raw(0) else {
                    return false;
                };
                let named = first.name().is_ok_and(|name| name == MIMETYPE);
                let plain = first.compression() == zip::CompressionMethod::Stored
                    && first.header_start() == 0
                    && first.size() == mime.len() as u64
                    && first.compressed_size() == mime.len() as u64;
                if !named || !plain {
                    return false;
                }
                let mut said = Vec::with_capacity(mime.len() + 1);
                let read = (&mut first).take(mime.len() as u64 + 1).read_to_end(&mut said);

                read.is_ok() && said == mime.as_bytes()
            }
        }
    }
}

const fn of(ending: &'static str, mime: &'static str, kind: Kind, is: &'static [FileFormat]) -> Type {
    Type {
        ending,
        mime,
        kind,
        is,
        picture: None,
        layout: None,
    }
}

/// An office document that is a ZIP, and how it is laid out.
const fn zipped(
    ending: &'static str,
    mime: &'static str,
    kind: Kind,
    is: &'static [FileFormat],
    layout: Layout,
) -> Type {
    Type {
        ending,
        mime,
        kind,
        is,
        picture: None,
        layout: Some(layout),
    }
}

const fn picture(ending: &'static str, mime: &'static str, is: &'static [FileFormat], picture: Picture) -> Type {
    Type {
        ending,
        mime,
        kind: Kind::Image,
        is,
        picture: Some(picture),
        layout: None,
    }
}

/// The list. WordPress's usual one, without what a browser runs and without plain text, which
/// nothing can tell from a page's source.
pub(crate) const TYPES: [Type; 27] = [
    picture(
        "jpg",
        "image/jpeg",
        &[FileFormat::JointPhotographicExpertsGroup],
        Picture::Jpeg,
    ),
    picture(
        "jpeg",
        "image/jpeg",
        &[FileFormat::JointPhotographicExpertsGroup],
        Picture::Jpeg,
    ),
    picture("png", "image/png", &[FileFormat::PortableNetworkGraphics], Picture::Png),
    picture(
        "gif",
        "image/gif",
        &[FileFormat::GraphicsInterchangeFormat],
        Picture::Gif,
    ),
    picture("webp", "image/webp", &[FileFormat::Webp], Picture::Webp),
    of(
        "pdf",
        "application/pdf",
        Kind::Document,
        &[FileFormat::PortableDocumentFormat],
    ),
    of("mp3", "audio/mpeg", Kind::Audio, &[FileFormat::Mpeg12AudioLayer3]),
    of(
        "m4a",
        "audio/mp4",
        Kind::Audio,
        &[FileFormat::AppleItunesAudio, FileFormat::Mpeg4Part14Audio],
    ),
    of(
        "ogg",
        "audio/ogg",
        Kind::Audio,
        &[FileFormat::OggVorbis, FileFormat::OggOpus],
    ),
    of("wav", "audio/wav", Kind::Audio, &[FileFormat::WaveformAudio]),
    of("flac", "audio/flac", Kind::Audio, &[FileFormat::FreeLosslessAudioCodec]),
    of(
        "mp4",
        "video/mp4",
        Kind::Video,
        &[
            FileFormat::Mpeg4Part14Video,
            FileFormat::Mpeg4Part14,
            FileFormat::AppleItunesVideo,
        ],
    ),
    of(
        "m4v",
        "video/mp4",
        Kind::Video,
        &[FileFormat::AppleItunesVideo, FileFormat::Mpeg4Part14Video],
    ),
    of("mov", "video/quicktime", Kind::Video, &[FileFormat::AppleQuicktime]),
    of("webm", "video/webm", Kind::Video, &[FileFormat::Webm]),
    of("ogv", "video/ogg", Kind::Video, &[FileFormat::OggTheora]),
    of(
        "doc",
        "application/msword",
        Kind::Document,
        &[FileFormat::MicrosoftWordDocument],
    ),
    zipped(
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Kind::Document,
        &[FileFormat::OfficeOpenXmlDocument],
        Layout::OpenXml("word/document.xml"),
    ),
    of(
        "xls",
        "application/vnd.ms-excel",
        Kind::Spreadsheet,
        &[FileFormat::MicrosoftExcelSpreadsheet],
    ),
    zipped(
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Kind::Spreadsheet,
        &[FileFormat::OfficeOpenXmlSpreadsheet],
        Layout::OpenXml("xl/workbook.xml"),
    ),
    of(
        "ppt",
        "application/vnd.ms-powerpoint",
        Kind::Document,
        &[FileFormat::MicrosoftPowerpointPresentation],
    ),
    zipped(
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Kind::Document,
        &[FileFormat::OfficeOpenXmlPresentation],
        Layout::OpenXml("ppt/presentation.xml"),
    ),
    zipped(
        "ppsx",
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
        Kind::Document,
        &[FileFormat::OfficeOpenXmlPresentation],
        Layout::OpenXml("ppt/presentation.xml"),
    ),
    zipped(
        "odt",
        "application/vnd.oasis.opendocument.text",
        Kind::Document,
        &[FileFormat::OpendocumentText],
        Layout::OpenDocument("application/vnd.oasis.opendocument.text"),
    ),
    zipped(
        "ods",
        "application/vnd.oasis.opendocument.spreadsheet",
        Kind::Spreadsheet,
        &[FileFormat::OpendocumentSpreadsheet],
        Layout::OpenDocument("application/vnd.oasis.opendocument.spreadsheet"),
    ),
    zipped(
        "odp",
        "application/vnd.oasis.opendocument.presentation",
        Kind::Document,
        &[FileFormat::OpendocumentPresentation],
        Layout::OpenDocument("application/vnd.oasis.opendocument.presentation"),
    ),
    // A second spelling of an ending already on the list.
    of(
        "oga",
        "audio/ogg",
        Kind::Audio,
        &[FileFormat::OggVorbis, FileFormat::OggOpus],
    ),
];

/// The type an ending stands for, when the library takes it. The ending is compared in
/// lowercase, as it is stored.
pub(crate) fn of_ending(ending: &str) -> Option<&'static Type> {
    TYPES.iter().find(|known| known.ending == ending)
}

/// Whether `ending` is one the list knows, in any capitals: the ending of a type of file.
pub(crate) fn is_an_ending(ending: &str) -> bool {
    TYPES.iter().any(|known| known.ending.eq_ignore_ascii_case(ending))
}

/// The endings the list takes, for the file chooser.
pub(crate) fn endings() -> Vec<&'static str> {
    TYPES.iter().map(|known| known.ending).collect()
}

impl Type {
    /// Whether content of the format `found` is a file of this type.
    pub(crate) fn is(&self, found: FileFormat) -> bool {
        self.is.contains(&found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_a_browser_runs_is_on_the_list() {
        for run in [
            "html", "htm", "xhtml", "shtml", "svg", "svgz", "xml", "xsl", "js", "mjs", "css", "swf", "php", "phtml",
            "jsp", "asp", "aspx", "cgi", "pl", "py", "sh", "exe", "bat", "cmd", "com", "jar", "txt", "csv", "json",
            "htaccess", "zip", "ico", "bmp", "tiff", "avif", "heic", "",
        ] {
            assert!(of_ending(run).is_none(), "`{run}` is taken");
            assert!(!is_an_ending(run), "`{run}` is taken");
        }
        for known in TYPES {
            for format in known.is {
                let said = format.media_type();
                assert!(
                    !said.starts_with("text/") && !said.contains("xml") || said.contains("openxmlformats"),
                    "{} is read as {said}",
                    known.ending
                );
                assert!(
                    !said.contains("html") && !said.contains("svg") && !said.contains("script"),
                    "{said}"
                );
            }
            // Every type is shown as what it is, and none as something a browser reads as a page.
            assert!(
                ["image/", "audio/", "video/", "application/"]
                    .iter()
                    .any(|family| known.mime.starts_with(family)),
                "{}",
                known.mime
            );
            assert_eq!(known.ending, known.ending.to_ascii_lowercase());
            assert_eq!(known.picture.is_some(), known.kind == Kind::Image, "{}", known.ending);
        }
    }

    /// A file that counts what is read of it.
    struct Counted<R> {
        file: R,
        read: std::rc::Rc<std::cell::Cell<u64>>,
    }

    impl<R: Read> Read for Counted<R> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let read = self.file.read(buffer)?;
            self.read.set(self.read.get() + read as u64);

            Ok(read)
        }
    }

    impl<R: Seek> Seek for Counted<R> {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.file.seek(to)
        }
    }

    #[test]
    fn an_archive_whose_list_of_entries_is_longer_than_a_documents_is_not_read_to_its_end() {
        use std::io::Write;

        // A document's two parts, and sixty thousand more entries under long names: a list
        // of entries of nine megabytes.
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for name in [CONTENT_TYPES, "word/document.xml"] {
            archive.start_file(name, stored).unwrap();
            archive.write_all(b"<x/>").unwrap();
        }
        for number in 0..60_000 {
            archive.start_file(format!("{number:0>120}"), stored).unwrap();
        }
        let bytes = archive.finish().unwrap().into_inner();
        let layout = Layout::OpenXml("word/document.xml");
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = Counted {
            file: std::io::Cursor::new(&bytes),
            read: read.clone(),
        };

        assert!(!layout.is_the_layout_of(counted, bytes.len() as u64));
        assert!(
            read.get() <= MOST_OF_A_LIST,
            "{} bytes of the archive were read",
            read.get()
        );
        assert!(bytes.len() as u64 > 3 * MOST_OF_A_LIST);
    }

    #[test]
    fn every_office_document_that_is_a_zip_has_a_layout_and_nothing_else_has() {
        for known in TYPES {
            let zipped = matches!(
                known.is[0],
                FileFormat::OfficeOpenXmlDocument
                    | FileFormat::OfficeOpenXmlSpreadsheet
                    | FileFormat::OfficeOpenXmlPresentation
                    | FileFormat::OpendocumentText
                    | FileFormat::OpendocumentSpreadsheet
                    | FileFormat::OpendocumentPresentation
            );
            assert_eq!(known.layout.is_some(), zipped, "{}", known.ending);
            if let Some(Layout::OpenDocument(mime)) = known.layout {
                assert_eq!(mime, known.mime, "{}", known.ending);
            }
        }
    }

    #[test]
    fn an_ending_is_on_the_list_once() {
        for (index, known) in TYPES.iter().enumerate() {
            assert!(
                TYPES[..index].iter().all(|earlier| earlier.ending != known.ending),
                "{} is listed twice",
                known.ending
            );
        }
        assert!(is_an_ending("JPG") && is_an_ending("Pdf"));
        assert!(
            of_ending("JPG").is_none(),
            "an ending is looked up as it is stored: in lowercase"
        );
        assert_eq!(endings().len(), TYPES.len());
    }

    #[test]
    fn a_kind_is_known_by_its_stored_name() {
        for kind in Kind::ALL {
            assert_eq!(Kind::named(kind.name()), Some(kind));
        }
        for other in ["", "Image", "images", "archive", "image "] {
            assert_eq!(Kind::named(other), None, "{other:?}");
        }
    }
}
