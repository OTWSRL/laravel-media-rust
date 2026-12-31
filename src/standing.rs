//! The address that a file of the library has on this site: `/media/file-57/<uuid>/medium/photo-medium.jpg`.
//!
//! A private bucket opens a file only at an address that was signed for it, and such an address ends after a while: it
//! belongs in no page and in no text. So pages show a private file with an address on this site, which stays the same
//! for as long as the file is there. Whoever opens it is sent on to one that was signed at that moment.
//!
//! It asks nobody who they are: whoever has the address can open the file. What keeps others out is the uuid in it,
//! which nobody can guess. The number alone opens nothing.
//!
//! It answers for every file of the library, wherever that lies. A text that shows a private file goes on showing it
//! after the file was moved to a public storage.

use std::fmt::Write as _;

use laravel::container::Inject;
use laravel::http::{Redirect, header};
use laravel::routing::Params;
use spatie_medialibrary::{Media, MediaLibrary, MediaRecord};

use crate::place::{self, Shows};
use crate::records;
use crate::said::Hidden;
use crate::shown;
use crate::sizes::OWNER;

/// The route. Nothing under `/media/` that doesn't begin like this and have these four parts is taken from the
/// application: the framework can't hand a request on once a route has matched.
pub(crate) const ROUTE: &str = "/media/file-{id}/{uuid}/{size}/{name}";

/// What each of these addresses begins with.
pub(crate) const BEGINS: &str = "/media/file-";

/// The file itself, where a size stands: the word WordPress has for it.
const ITSELF: &str = "full";

/// How long a signed address lasts, in seconds.
const LASTS: u64 = 60 * 60;

/// The same for a film or a sound. A browser asks for the rest of one at the address it began with, and would be
/// refused in the middle of it.
const A_FILM_LASTS: u64 = 12 * LASTS;

/// How long a browser may go by an answer, in seconds.
const KEPT: u64 = 30 * 60;

/// The address of the file at `path` of `media`: the file itself, for no `size`, or the smaller one of that name.
pub(crate) fn address(media: &Media, size: &str, path: &str) -> String {
    let size = if size.is_empty() { ITSELF } else { size };

    format!(
        "{BEGINS}{}/{}/{}/{}",
        media.id,
        media.uuid,
        encoded(size),
        encoded(name_in(path))
    )
}

/// The last part of a file's path.
fn name_in(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `part` as one part of an address, with everything written as `%` and two digits that isn't a plain character.
fn encoded(part: &str) -> String {
    part.bytes()
        .fold(String::with_capacity(part.len()), |mut written, byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                written.push(char::from(byte));
            } else {
                let _ = write!(written, "%{byte:02X}");
            }

            written
        })
}

/// A record's key, written as [`address`] writes it.
fn key(id: &str) -> Option<i64> {
    let plain = !id.starts_with('0') && id.bytes().all(|byte| byte.is_ascii_digit());

    plain.then(|| id.parse().ok()).flatten()
}

/// Whether `uuid` can be one, as [`address`] writes it.
fn is_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f' | b'-'))
}

/// What is answered where there is no such file: the same for each reason, and nothing that anybody keeps. The file
/// may be there a moment later.
fn no_such_file() -> laravel::Error {
    laravel::abort(404).with_header(header::CACHE_CONTROL, "no-store")
}

/// The same where the file is there and can't be opened at this moment.
fn not_now() -> laravel::Error {
    laravel::abort(503).with_header(header::CACHE_CONTROL, "no-store")
}

/// Sends whoever asks to where the file lies at this moment.
///
/// It reads the file's record, and the storages where it lies in one that was added on the Media Settings screen.
pub(crate) async fn answers(
    Params((id, uuid, size, name)): Params<(String, String, String, String)>,
    library: Inject<MediaLibrary>,
) -> laravel::Result<Redirect> {
    let Some(id) = key(&id).filter(|_| is_uuid(&uuid)) else {
        return Err(no_such_file());
    };
    let Some(media) = record(id).await?.filter(|media| media.uuid.to_string() == uuid) else {
        return Err(no_such_file());
    };
    let size = if size == ITSELF { "" } else { size.as_str() };
    let disk = match library.get_path(&media, size) {
        Ok((disk, path)) if name_in(path) == name => disk,
        _ => return Err(no_such_file()),
    };
    match place::shows(disk).await? {
        Shows::Files => {}
        Shows::Never => return Err(no_such_file()),
        Shows::NotNow => {
            tracing::warn!(
                media = %media.id,
                disk = %disk,
                "Media: a file was asked for and can't be opened: the keys of its storage can't be read, or the row \
                 of the storage can't. Look at Media Settings"
            );

            return Err(not_now());
        }
    }
    let to = if place::is_private(disk).await? {
        signed(&library, &media, size).await?
    } else {
        To {
            address: shown::plain(&library, &media, size).await?,
            kept: format!("private, max-age={KEPT}"),
        }
    };

    Ok(Redirect::to(to.address).with_header(header::CACHE_CONTROL, to.kept))
}

/// The record `id`, when it is a file of the library's and can be read.
async fn record(id: i64) -> laravel::Result<Option<Media>> {
    match MediaRecord::query().filter(MediaRecord::id.eq(id)).first().await {
        Ok(found) => Ok(found
            .map(|record| record.data)
            .filter(|media| media.owner.kind == OWNER)),
        Err(error) if records::cant_be_read(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Where a browser is sent, and what it may keep of that.
struct To {
    address: String,
    kept: String,
}

/// A signed address of the file, made now.
async fn signed(library: &MediaLibrary, media: &Media, size: &str) -> laravel::Result<To> {
    let plays = ["video/", "audio/"]
        .iter()
        .any(|kind| media.mime_type.starts_with(kind));
    let lasts = if plays { A_FILM_LASTS } else { LASTS };
    // A second more, since the one that has begun is counted whole.
    let until = laravel::now().timestamp().as_second().unsigned_abs() + lasts + 1;
    match library.get_temporary_url(media, size, until).await {
        Ok(address) => Ok(To {
            kept: kept(&address, lasts),
            address,
        }),
        Err(error) => {
            tracing::error!(
                media = %media.id,
                reason = %Hidden::of_the_settings().log(&error.into()),
                "Media: a private file was asked for, and no address could be signed for it"
            );

            Err(not_now())
        }
    }
}

/// What a browser may keep of the way to `address`, which lasts `lasts` seconds. Nothing that stands between it and the
/// site keeps any of it: others would be handed an address that was signed for somebody else, or of a file that is gone.
fn kept(address: &str, lasts: u64) -> String {
    // Signed with keys that a server was lent, it ends when those do, and nobody says when.
    if address.to_ascii_lowercase().contains("x-amz-security-token=") {
        "private, no-store".to_owned()
    } else {
        format!("private, max-age={}", KEPT.min(lasts / 2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_part_of_the_address_whatever_is_in_it() {
        assert_eq!(encoded("photo-medium_2.jpg"), "photo-medium_2.jpg");
        assert_eq!(encoded("a b/c?d#e%f"), "a%20b%2Fc%3Fd%23e%25f");
        assert_eq!(encoded("größe\n\"<"), "gr%C3%B6%C3%9Fe%0A%22%3C");
    }

    #[test]
    fn a_key_and_a_uuid_are_taken_only_as_they_are_written() {
        assert_eq!(key("57"), Some(57));
        assert_eq!(key("9223372036854775807"), Some(i64::MAX));
        for not_one in ["", "0", "057", "+57", "-57", "5 7", "57a", "٥٧", "9223372036854775808"] {
            assert_eq!(key(not_one), None, "{not_one}");
        }
        assert!(is_uuid("5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedb"));
        for not_one in [
            "",
            "5D7BA5BB-30D9-4747-AE32-1C8A0FC2DEDB",
            "5d7ba5bb30d94747ae321c8a0fc2dedb",
            "{5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedb}",
            "5d7ba5bb-30d9-4747-ae32-1c8a0fc2ded",
            "5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedg",
        ] {
            assert!(!is_uuid(not_one), "{not_one}");
        }
    }

    #[test]
    fn an_answer_is_kept_for_half_of_what_the_signature_lasts_at_most() {
        assert_eq!(
            kept("https://b.example/x?X-Amz-Signature=1", LASTS),
            "private, max-age=1800"
        );
        assert_eq!(kept("https://b.example/x", A_FILM_LASTS), "private, max-age=1800");
        assert_eq!(kept("https://b.example/x", 600), "private, max-age=300");
        assert_eq!(
            kept("https://b.example/x?X-Amz-Security-Token=t&X-Amz-Signature=1", LASTS),
            "private, no-store"
        );
    }
}
