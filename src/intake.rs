//! The door every uploaded file comes through, before Spatie's media library sees it.
//!
//! A file is taken when all of these hold, asked in this order:
//!
//! 1. its name is a name, with one ending, and the ending is on the list of types the library
//!    takes ([`name`](crate::name), [`kinds`](crate::kinds));
//! 2. it is not empty and no larger than the largest file taken;
//! 3. its content, read from its first bytes, is the type its ending stands for: the ending
//!    decides what a browser is later told the file is, so a file that is one thing by name
//!    and another by content is refused whatever either is; an office document that is a ZIP
//!    is also laid out as that kind of document ([`kinds`](crate::kinds));
//! 4. when it is a picture, its header and its structure can be read as that kind of picture,
//!    and it has no more pixels than the library takes, and takes no more memory decoded than
//!    a picture of that many pixels may.
//!
//! Nothing here writes anything that outlives the request: a refusal leaves no row and no file.

use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use file_format::FileFormat;

use crate::kinds::Picture;
use crate::name::{self, Named, Unnamed};
use crate::picture::{self, Unread};
use crate::sizes::{self, Planned};

/// The largest picture taken, in bytes, however large the largest file is set. A picture is
/// held in memory whole while it is uploaded, and again by each job that makes a size of it;
/// a film is not. An application that takes films of a gigabyte doesn't thereby take pictures
/// of one.
pub(crate) const MAX_PICTURE_BYTES: u64 = 64 * 1024 * 1024;

/// How many uploads are looked at and stored at once in one process. Each may hold a picture
/// in memory twice over, so this, times twice the largest picture, is what uploads can take of
/// a copy's memory. Further uploads wait their turn.
const AT_ONCE: usize = 4;

static TURNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(AT_ONCE);

/// A turn at the door: held from before a file is looked at until it is stored or refused.
pub(crate) type Turn = tokio::sync::SemaphorePermit<'static>;

/// Waits for a turn. Whoever stops waiting, because their request ended, takes none.
pub(crate) async fn turn() -> laravel::Result<Turn> {
    TURNS
        .acquire()
        .await
        .map_err(|closed| laravel::Error::msg(format!("the library takes no more uploads: {closed}")))
}

/// What a file is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    /// The largest file taken, in bytes.
    pub(crate) max_bytes: u64,
    /// The largest picture taken, in bytes: never more than the largest file.
    pub(crate) max_picture_bytes: u64,
    /// The most pixels a picture may have.
    pub(crate) max_pixels: u64,
    /// Whether the worker can resize a GIF and a WebP too.
    pub(crate) resizes_every_picture: bool,
}

/// Why a file isn't taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Its name is no name.
    NoName,
    /// Its ending is none the library takes.
    NotTaken,
    /// Its name has two endings.
    TwoEndings,
    /// It holds nothing.
    Empty,
    /// It is larger than the largest file taken.
    TooBig,
    /// It is a picture, and larger than the largest picture taken.
    PictureTooBig,
    /// Its content is not what its name says it is.
    NotWhatItSays,
    /// It is named as a picture and can't be read as one.
    NotAPicture,
    /// It is a picture with more pixels than the library takes.
    TooManyPixels,
    /// It is a picture whose pixels are within the limit and which, decoded, takes more memory
    /// than a picture of that many pixels may: so many bytes.
    TooMuchToDecode(u64),
    /// It is a picture that moves, and its frames together have more pixels than the library
    /// takes: so many frames.
    TooManyFrames(u32),
    /// It is a JPEG whose end can't be found.
    Unfinished,
}

/// A file's name as a message may say it: short, and with nothing in it that isn't printed.
pub(crate) fn sayable(name: &str) -> String {
    let plain: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .take(80)
        .collect();
    let plain = plain.trim();

    if plain.is_empty() {
        "This file".to_owned()
    } else {
        format!("“{plain}”")
    }
}

/// A count of bytes in words: `10 MB`.
pub(crate) fn in_words(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut unit = 0;
    let mut whole = bytes;
    let mut tenths = 0;
    while whole >= 1024 && unit < UNITS.len() - 1 {
        tenths = (whole % 1024) * 10 / 1024;
        whole /= 1024;
        unit += 1;
    }

    if tenths == 0 || whole >= 10 {
        format!("{whole} {}", UNITS[unit])
    } else {
        format!("{whole}.{tenths} {}", UNITS[unit])
    }
}

impl Refused {
    /// The refusal in words for the person who chose the file, in WordPress's where it has them.
    pub(crate) fn said(self, name: &str, limits: &Limits) -> String {
        let file = sayable(name);
        match self {
            Self::NoName => {
                "This file has no name the library can keep. Give it a name and upload it again.".to_owned()
            }
            Self::NotTaken => "Sorry, you are not allowed to upload this file type.".to_owned(),
            Self::TwoEndings => format!(
                "{file} has two endings in its name, such as “.php.jpg”. Rename it so that it has one, and upload it again."
            ),
            Self::Empty => format!("{file} is empty. Please try another."),
            Self::TooBig => format!(
                "{file} exceeds the maximum upload size for this site, which is {}.",
                in_words(limits.max_bytes)
            ),
            Self::PictureTooBig => format!(
                "{file} is too large a file for a picture: at most {} are taken.",
                in_words(limits.max_picture_bytes)
            ),
            Self::NotWhatItSays => {
                format!(
                    "{file} is not the type of file its name says it is. Sorry, you are not allowed to upload this file."
                )
            }
            Self::NotAPicture => format!("{file} can't be read as the kind of picture its name says it is."),
            Self::TooManyPixels => format!(
                "{file} is too large a picture: at most {} megapixels are taken, and no side longer than {} pixels.",
                limits.max_pixels / 1_000_000,
                picture::MAX_SIDE
            ),
            Self::TooMuchToDecode(decoded) => format!(
                "{file} is too large a picture for the depth of its colours: opened, it takes {}, and at most {} \
                 are taken. A picture of 16 bits a channel takes twice what one of 8 does: save it with 8, or \
                 smaller, and upload it again.",
                in_words(decoded),
                in_words(picture::most_decoded(limits.max_pixels))
            ),
            Self::TooManyFrames(frames) => format!(
                "{file} is too large a moving picture: its {frames} frames together may have at most {} megapixels.",
                limits.max_pixels / 1_000_000
            ),
            Self::Unfinished => format!(
                "{file} is incomplete: the end of the picture can't be found in it. Open it in a picture program, \
                 save it again, and upload that."
            ),
        }
    }
}

impl From<Unnamed> for Refused {
    fn from(unnamed: Unnamed) -> Self {
        match unnamed {
            Unnamed::NoName => Self::NoName,
            Unnamed::NotTaken => Self::NotTaken,
            Unnamed::TwoEndings => Self::TwoEndings,
        }
    }
}

/// A file that passed, and what the library does with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Taken {
    /// The name it is stored under, the title it starts with and its type.
    pub(crate) named: Named,
    /// A picture's file as it is stored: without what a camera wrote beside the picture.
    /// `None` for any other file, which is stored as it was sent, from where it lies.
    pub(crate) bytes: Option<Vec<u8>>,
    /// How large the stored file is, in bytes.
    pub(crate) size: u64,
    /// A picture's width and height, as a browser draws it.
    pub(crate) measures: Option<(u32, u32)>,
    /// The smaller sizes the worker makes of it.
    pub(crate) planned: Vec<Planned>,
}

/// What can go wrong while a file is looked at that is nobody's doing: the disk.
pub(crate) type Looked = std::io::Result<Result<Taken, Refused>>;

/// Looks at one uploaded file. It reads the disk and may hold a whole picture in memory, so
/// it is called on a thread of its own, never on one that answers requests.
///
/// `path` is where the framework wrote the upload, `sent` the name the browser gave it.
pub(crate) fn look(path: &Path, sent: &str, limits: &Limits) -> Looked {
    let named = match name::of(sent) {
        Ok(named) => named,
        Err(unnamed) => return Ok(Err(unnamed.into())),
    };
    // The size is the opened file's own, not the one a request claimed.
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if size == 0 {
        return Ok(Err(Refused::Empty));
    }
    if size > limits.max_bytes {
        return Ok(Err(Refused::TooBig));
    }

    let Some(picture) = named.kind.picture else {
        // Read where it lies: its first bytes, and for a ZIP or a compound file the few
        // entries that tell a document from an archive.
        let found = FileFormat::from_reader(&mut file)?;
        if !named.kind.is(found) {
            return Ok(Err(Refused::NotWhatItSays));
        }
        // An office document that is a ZIP is one only when it is laid out as one.
        if let Some(layout) = named.kind.layout {
            file.rewind()?;
            if !layout.is_the_layout_of(&mut file, size) {
                return Ok(Err(Refused::NotWhatItSays));
            }
        }

        return Ok(Ok(Taken {
            named,
            bytes: None,
            size,
            measures: None,
            planned: Vec::new(),
        }));
    };

    // A picture is read whole, so it is held to a limit of its own first.
    let most = limits.max_picture_bytes.min(limits.max_bytes);
    if size > most {
        return Ok(Err(Refused::PictureTooBig));
    }
    // No more of the file than its size said, which is within the limit.
    let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    file.take(most.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most {
        return Ok(Err(Refused::PictureTooBig));
    }
    if !named.kind.is(FileFormat::from_bytes(&bytes)) {
        return Ok(Err(Refused::NotWhatItSays));
    }
    // A GIF and a WebP that move are resized frame by frame where the worker resizes them at all.
    let seen = match picture::read(picture, bytes, limits.max_pixels, limits.resizes_every_picture) {
        Ok(seen) => seen,
        Err(Unread::NotAPicture) => return Ok(Err(Refused::NotAPicture)),
        Err(Unread::TooLarge) => return Ok(Err(Refused::TooManyPixels)),
        Err(Unread::TooMuchToDecode(decoded)) => return Ok(Err(Refused::TooMuchToDecode(decoded))),
        Err(Unread::TooManyFrames(frames)) => return Ok(Err(Refused::TooManyFrames(frames))),
        Err(Unread::Unfinished) => return Ok(Err(Refused::Unfinished)),
    };
    // What comes out is still the picture its name says, and still within the limit.
    if seen.bytes.is_empty() || !named.kind.is(FileFormat::from_bytes(&seen.bytes)) {
        return Ok(Err(Refused::NotAPicture));
    }
    if seen.bytes.len() as u64 > limits.max_bytes {
        return Ok(Err(Refused::TooBig));
    }
    // A JPEG and a PNG are resized inside the application. A GIF and a WebP need a program
    // outside it, and are kept as they are unless the application says its worker has one.
    let resized = matches!(picture, Picture::Jpeg | Picture::Png) || limits.resizes_every_picture;
    let planned = if resized {
        sizes::planned(seen.width, seen.height)
    } else {
        Vec::new()
    };

    Ok(Ok(Taken {
        named,
        size: seen.bytes.len() as u64,
        measures: Some((seen.width, seen.height)),
        bytes: Some(seen.bytes),
        planned,
    }))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const LIMITS: Limits = Limits {
        max_bytes: 1_000,
        max_picture_bytes: 600,
        max_pixels: 1_000_000,
        resizes_every_picture: false,
    };

    /// Looks at a file that holds `bytes` and was sent as `name`.
    fn looked(name: &str, bytes: &[u8]) -> Result<Taken, Refused> {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        file.flush().unwrap();

        look(file.path(), name, &LIMITS).unwrap()
    }

    fn pdf(length: usize) -> Vec<u8> {
        let mut bytes = b"%PDF-1.4\n%%EOF\n".to_vec();
        bytes.resize(length, b'\n');
        bytes
    }

    #[test]
    fn the_door_measures_the_file_itself() {
        // Whatever let the file this far: the door asks the opened file how large it is.
        assert!(looked("fits.pdf", &pdf(1_000)).is_ok());
        assert_eq!(looked("over.pdf", &pdf(1_001)), Err(Refused::TooBig));
        assert_eq!(looked("empty.pdf", b""), Err(Refused::Empty));
        assert_eq!(looked("empty.png", b""), Err(Refused::Empty));
        // A picture over the limit is refused before a byte of it is read as one.
        let mut picture = b"\x89PNG\r\n\x1a\n".to_vec();
        picture.resize(1_001, 0);
        assert_eq!(looked("over.png", &picture), Err(Refused::TooBig));
        // And a picture has a limit of its own, below the largest file's: it is held in memory.
        picture.truncate(601);
        assert_eq!(looked("large.png", &picture), Err(Refused::PictureTooBig));
        picture.truncate(600);
        assert_eq!(looked("fits.png", &picture), Err(Refused::NotAPicture));
        assert!(looked("fits.pdf", &pdf(601)).is_ok());
    }

    #[test]
    fn only_so_many_uploads_have_a_turn_at_once() {
        let held: Vec<_> = (0..AT_ONCE).map(|_| TURNS.try_acquire().expect("a turn")).collect();
        assert!(TURNS.try_acquire().is_err(), "more than {AT_ONCE} uploads had a turn");
        drop(held);
        assert!(TURNS.try_acquire().is_ok());
    }

    #[test]
    fn the_door_asks_the_name_then_the_content() {
        assert_eq!(looked("page.html", &pdf(100)), Err(Refused::NotTaken));
        assert_eq!(looked("shell.php.pdf", &pdf(100)), Err(Refused::TwoEndings));
        assert_eq!(looked("..", &pdf(100)), Err(Refused::NoName));
        assert_eq!(looked("a/b.pdf", &pdf(100)), Err(Refused::NoName));
        assert_eq!(
            looked("paper.pdf", b"<html><script>alert(1)</script></html>"),
            Err(Refused::NotWhatItSays)
        );
        assert_eq!(looked("photo.png", &pdf(100)), Err(Refused::NotWhatItSays));
        assert_eq!(
            looked("photo.png", b"\x89PNG\r\n\x1a\n<html>"),
            Err(Refused::NotAPicture)
        );
        let taken = looked("My Paper.PDF", &pdf(100)).unwrap();
        assert_eq!(
            (taken.named.stored.as_str(), taken.named.title.as_str()),
            ("my-paper.pdf", "My Paper")
        );
        assert_eq!((taken.size, taken.bytes, taken.measures), (100, None, None));
        assert!(taken.planned.is_empty());
    }

    #[test]
    fn a_size_is_said_in_words() {
        for (bytes, said) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1 KB"),
            (1536, "1.5 KB"),
            (10 * 1024 * 1024, "10 MB"),
            (10 * 1024 * 1024 + 1, "10 MB"),
            (2 * 1024 * 1024 * 1024, "2 GB"),
            (5000 * 1024 * 1024 * 1024, "5000 GB"),
        ] {
            assert_eq!(in_words(bytes), said);
        }
    }

    #[test]
    fn a_name_in_a_message_is_short_and_printed_as_text() {
        assert_eq!(sayable("photo.jpg"), "“photo.jpg”");
        assert_eq!(sayable("a\nb\u{0}c\u{202e}d.jpg"), "“abcd.jpg”");
        assert_eq!(sayable(" \n "), "This file");
        assert_eq!(sayable(&"é".repeat(500)).chars().count(), 82);
    }
}
