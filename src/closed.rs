//! A private file and its smaller sizes are private together, or neither is.
//!
//! Spatie's library keeps the sizes of a picture on a disk of their own where the environment names one. With the file
//! in a closed bucket and its sizes on a disk that everybody may read, whoever has the address of a size can open a
//! picture of 1024 pixels of what is private. These are the ways to that, and what stands in each:
//!
//! - The environment names such a pair: the application doesn't start ([`refuses_halves`]).
//! - The application's own provider of disks answers with one: no file is stored, and none is moved there
//!   ([`are_private_together`]).
//! - A record says so, since before its disk was private. No size is made for it there any more
//!   ([`no_size_in_the_open`], [`why_no_size_is_made`]). `media:move` says what lies in the open already, and brings
//!   it together ([`mover`](crate::mover)).
//! - A move would take the file along to where its sizes go: [`moving`](crate::moving) leaves it where it is.
//!
//! A storage of the Media Settings screen takes a file and its sizes, so none of its files are apart.

use laravel::event::Event;
use spatie_medialibrary::{ConversionWillStart, Media};

use crate::MediaConfig;
use crate::place;
use crate::sizes::OWNER;

/// Why an application doesn't start whose library keeps files on `disk` and their smaller sizes on `sizes_disk`, by the
/// names of `private` disks. `None` where both are private, or neither is.
pub(crate) fn refuses_halves(disk: &str, sizes_disk: Option<&str>, private: &[String]) -> Option<String> {
    let sizes_disk = sizes_disk?;
    let is_private = |name: &str| private.iter().any(|private| private == name);
    let (shown, sizes_shown) = (disk.escape_debug(), sizes_disk.escape_debug());

    match (is_private(disk), is_private(sizes_disk)) {
        (true, false) => Some(format!(
            "MEDIA_PRIVATE_DISKS names `{shown}`, where the library's files go (MEDIA_DISK), and not `{sizes_shown}`, \
             where their smaller sizes go (MEDIA_CONVERSIONS_DISK): everybody could open a private picture's sizes \
             there. Leave MEDIA_CONVERSIONS_DISK out, and the sizes lie beside their files, or set it to a bucket that \
             MEDIA_PRIVATE_DISKS names as well. Sizes that are at `{sizes_shown}` already stay there until they are \
             moved: once the application starts, `media:move` says how."
        )),
        (false, true) => Some(format!(
            "MEDIA_PRIVATE_DISKS names `{sizes_shown}`, where the smaller sizes of pictures go \
             (MEDIA_CONVERSIONS_DISK), and not `{shown}`, where the files themselves go (MEDIA_DISK): everybody could \
             open a picture whose sizes are private. Leave MEDIA_CONVERSIONS_DISK out, and the sizes lie beside their \
             files, or set MEDIA_DISK to a bucket that MEDIA_PRIVATE_DISKS names as well."
        )),
        _ => None,
    }
}

/// Whether any disk of the application's settings is private.
pub(crate) fn is_any_private() -> bool {
    !laravel::config::config()
        .section::<MediaConfig>()
        .private_disks
        .is_empty()
}

/// That new files may go to `disk` and their smaller sizes to `sizes_disk`, two names that the application's own provider
/// of disks answered with.
///
/// # Errors
///
/// Fails where one of them is private and the other isn't.
pub(crate) fn are_private_together(disk: &str, sizes_disk: &str) -> laravel::Result<()> {
    let private = place::is_private_as_configured(disk);
    if private == place::is_private_as_configured(sizes_disk) {
        return Ok(());
    }
    let (named, not) = if private {
        ("which MEDIA_PRIVATE_DISKS names", "which it doesn't")
    } else {
        ("which MEDIA_PRIVATE_DISKS doesn't name", "which it does")
    };

    Err(laravel::Error::msg(format!(
        "the application's own provider of disks keeps the library's files at `{}`, {named}, and their smaller sizes at \
         `{}`, {not}. Both have to be private, or neither",
        disk.escape_debug(),
        sizes_disk.escape_debug()
    )))
}

/// Why no smaller size is made of `media`: it is a file of the library's that is private, and its record has its sizes lie
/// on a disk that isn't. A storage of the screen keeps both, so of a record that has its file there and its sizes
/// elsewhere nothing is known, and nothing is made.
pub(crate) fn why_no_size_is_made(media: &Media) -> Option<String> {
    let (disk, sizes_disk) = (&media.disk, &media.conversions_disk);
    if disk == sizes_disk || media.owner.kind != OWNER {
        return None;
    }
    let may_be_private = place::place_of(disk).is_some() || place::is_private_as_configured(disk);

    (may_be_private && !place::is_private_as_configured(sizes_disk)).then(|| {
        format!(
            "no smaller size of the file {} is made: the file is private, and its sizes would lie at `{}`, which isn't. \
             `media:move` says how to bring them together.",
            media.id,
            sizes_disk.escape_debug()
        )
    })
}

/// The listener that Spatie's library asks before it writes a size, whoever had it made: the worker, or a command. The
/// worker's job fails with the reason, and is kept: once the record was moved, `queue:retry` makes the size.
pub(crate) async fn no_size_in_the_open(event: Event<ConversionWillStart>) -> laravel::Result<()> {
    match why_no_size_is_made(&event.media) {
        Some(why) => Err(laravel::Error::msg(why)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::refuses_halves;

    #[test]
    fn a_file_and_its_sizes_are_private_both_or_neither_is() {
        let private = ["s3", "sizes"].map(str::to_owned);
        let says = |disk, sizes_disk| refuses_halves(disk, sizes_disk, &private);

        let sizes_open = says("s3", Some("public")).expect("a private file's sizes would be open");
        let file_open = says("public", Some("s3")).expect("the file would be open");

        for said in [&sizes_open, &file_open] {
            for name in [
                "MEDIA_PRIVATE_DISKS",
                "MEDIA_DISK",
                "MEDIA_CONVERSIONS_DISK",
                "`s3`",
                "`public`",
            ] {
                assert!(said.contains(name), "{name}: {said}");
            }
            assert!(said.contains("Leave MEDIA_CONVERSIONS_DISK out"), "{said}");
        }
        assert!(sizes_open.contains("set it to a bucket that MEDIA_PRIVATE_DISKS names as well"));
        assert!(file_open.contains("set MEDIA_DISK to a bucket that MEDIA_PRIVATE_DISKS names as well"));
        for (disk, sizes_disk) in [
            ("s3", None),
            ("public", None),
            ("s3", Some("s3")),
            ("s3", Some("sizes")),
            ("public", Some("other")),
        ] {
            assert_eq!(says(disk, sizes_disk), None, "{disk}, {sizes_disk:?}");
        }
        assert_eq!(refuses_halves("s3", Some("public"), &[]), None);
    }
}
