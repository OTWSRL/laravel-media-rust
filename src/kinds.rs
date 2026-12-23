//! The types of file the library takes: a list, and nothing that isn't on it.
//!
//! A file is named by its ending and known by its content, and the two have to agree. The
//! ending decides what a browser is told the file is, on a bucket and on a local disk alike:
//! both name the type from the ending. So a file is taken only when its ending is on this list
//! and its first bytes are those of the type the ending stands for. Nothing on the list is
//! something a browser runs: no HTML, no SVG, no XML, no script, no style sheet.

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
}

const fn of(ending: &'static str, mime: &'static str, kind: Kind, is: &'static [FileFormat]) -> Type {
    Type {
        ending,
        mime,
        kind,
        is,
        picture: None,
    }
}

const fn picture(ending: &'static str, mime: &'static str, is: &'static [FileFormat], picture: Picture) -> Type {
    Type {
        ending,
        mime,
        kind: Kind::Image,
        is,
        picture: Some(picture),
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
    of(
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Kind::Document,
        &[FileFormat::OfficeOpenXmlDocument],
    ),
    of(
        "xls",
        "application/vnd.ms-excel",
        Kind::Spreadsheet,
        &[FileFormat::MicrosoftExcelSpreadsheet],
    ),
    of(
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Kind::Spreadsheet,
        &[FileFormat::OfficeOpenXmlSpreadsheet],
    ),
    of(
        "ppt",
        "application/vnd.ms-powerpoint",
        Kind::Document,
        &[FileFormat::MicrosoftPowerpointPresentation],
    ),
    of(
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Kind::Document,
        &[FileFormat::OfficeOpenXmlPresentation],
    ),
    of(
        "ppsx",
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
        Kind::Document,
        &[FileFormat::OfficeOpenXmlPresentation],
    ),
    of(
        "odt",
        "application/vnd.oasis.opendocument.text",
        Kind::Document,
        &[FileFormat::OpendocumentText],
    ),
    of(
        "ods",
        "application/vnd.oasis.opendocument.spreadsheet",
        Kind::Spreadsheet,
        &[FileFormat::OpendocumentSpreadsheet],
    ),
    of(
        "odp",
        "application/vnd.oasis.opendocument.presentation",
        Kind::Document,
        &[FileFormat::OpendocumentPresentation],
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
