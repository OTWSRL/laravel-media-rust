//! One file from one disk to another: copied piece by piece, read again where it was written, and compared.
//!
//! What a storage answers to a write says that it took something. Whether that is the file, only the file
//! itself says: so it is read back, and counted as copied when it has the length and the SHA-256 of what was
//! read at the old place. Nothing of a file is kept in memory but the piece that is on its way, however long
//! the file is, and nothing of the database is held meanwhile.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use laravel::storage::NotFound;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::place::Found;
use crate::said::whole;

/// How long not one piece of a file may go by before the copying of it is given up. Longer than the storage
/// client takes for a request with all its tries, each of which has two minutes, so that what still has a
/// chance is not cut. What it ends is a disk that never answers at all, such as a network folder whose
/// server is gone.
const STANDS_STILL: Duration = Duration::from_secs(10 * 60);

/// A file as it was read: how long it is, and its SHA-256 in hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sum {
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

/// What a storage did instead of what it was asked, as far as its answer can be recognised. The words are this
/// module's own: what a service answers is a stranger's text, and goes into the log only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    Full,
    Refused,
    NoSuchBucket,
    TooMuch,
    StoodStill,
    /// It failed in a way that has no words here.
    Failed,
}

impl Why {
    /// What `error` says, by the codes that services and systems use.
    pub(crate) fn of(error: &laravel::Error) -> Self {
        for cause in error.chain() {
            if let Some(error) = cause.downcast_ref::<std::io::Error>() {
                match error.kind() {
                    std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => return Self::Full,
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
                        return Self::Refused;
                    }
                    _ => {}
                }
            }
        }
        let said = whole(error);
        let says = |codes: &[&str]| codes.iter().any(|code| said.contains(code));
        if says(&["StorageFull", "QuotaExceeded", "EntityTooLarge", "InsufficientStorage"]) {
            Self::Full
        } else if says(&["NoSuchBucket"]) {
            Self::NoSuchBucket
        } else if says(&[
            "AccessDenied",
            "InvalidAccessKeyId",
            "SignatureDoesNotMatch",
            "Forbidden",
        ]) {
            Self::Refused
        } else if says(&[
            "SlowDown",
            "TooManyRequests",
            "ServiceUnavailable",
            "RequestLimitExceeded",
        ]) {
            Self::TooMuch
        } else {
            Self::Failed
        }
    }

    /// What it did, after the storage's name.
    pub(crate) const fn said(self) -> &'static str {
        match self {
            Self::Full => "says it is full",
            Self::Refused => "refused: check that its keys, or the folder's owner, may do this",
            Self::NoSuchBucket => "says there is no such bucket",
            Self::TooMuch => "says it was asked too much at once",
            Self::StoodStill => "gave no sign for ten minutes",
            Self::Failed => "failed: the application's log says with what",
        }
    }
}

/// Why a file is not copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotCopied {
    /// It isn't at the old place.
    Missing,
    /// The old place didn't give it, or not all of it.
    Unread(Why),
    /// The new place didn't take it.
    Unwritten(Why),
    /// The new place took it, and didn't give it back.
    UnreadThere(Why),
    /// The new place gives back something else than was written.
    AnotherFile,
}

/// What went by of a file so far.
struct Tally {
    sum: Sha256,
    bytes: u64,
    /// When the last piece went by.
    moved: Instant,
    /// What the reading failed with. The writer is told only that it did.
    unread: Option<laravel::Error>,
}

/// A tally that is written by a stream and read by whoever waits for it.
#[derive(Clone)]
struct Tallied(Arc<Mutex<Tally>>);

impl Tallied {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Tally {
            sum: Sha256::new(),
            bytes: 0,
            moved: Instant::now(),
            unread: None,
        })))
    }

    fn held(&self) -> MutexGuard<'_, Tally> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn piece(&self, piece: &[u8]) {
        let mut tally = self.held();
        tally.sum.update(piece);
        tally.bytes += piece.len() as u64;
        tally.moved = Instant::now();
    }

    fn sum(&self) -> Sum {
        let tally = self.held();
        let digits = tally.sum.clone().finalize();

        Sum {
            bytes: tally.bytes,
            sha256: digits.iter().fold(String::with_capacity(64), |mut text, byte| {
                // Writing into a text doesn't fail.
                let _ = write!(text, "{byte:02x}");
                text
            }),
        }
    }

    /// Waits for `work` for as long as pieces go by. `None` when none did for [`STANDS_STILL`].
    async fn while_it_moves<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut work = std::pin::pin!(work);
        loop {
            let still_until = self.held().moved + STANDS_STILL;
            tokio::select! {
                biased;
                done = &mut work => return Some(done),
                () = tokio::time::sleep_until(still_until) => {
                    if self.held().moved + STANDS_STILL <= Instant::now() {
                        return None;
                    }
                }
            }
        }
    }
}

/// Writes into the log what `disk` said when the file at `path` could not be read, written or whatever `what` says.
pub(crate) fn warned(what: &'static str, disk: &Found, path: &str, error: &laravel::Error) -> Why {
    tracing::warn!(
        disk = %disk.name,
        path = %path,
        reason = %disk.hidden.log(error),
        "Media: a file could not be {what}"
    );

    Why::of(error)
}

/// Copies the file at `path` of `from` to the same path of `to`, and says what it is, once it was read there
/// again and is the same.
pub(crate) async fn copy(from: &Found, to: &Found, path: &str) -> Result<Sum, NotCopied> {
    let tallied = Tallied::new();
    let written = tallied
        .while_it_moves(async {
            let read = match from.disk().read_stream(&from.path(path)).await {
                Ok(read) => read,
                Err(error) if error.is::<NotFound>() => return Err(NotCopied::Missing),
                Err(error) => return Err(NotCopied::Unread(warned("read", from, path, &error))),
            };
            let length = read.metadata.size;
            let counts = tallied.clone();
            let pieces = read.stream.map(move |piece| match piece {
                Ok(piece) => {
                    counts.piece(&piece);

                    Ok(piece)
                }
                Err(error) => {
                    counts.held().unread = Some(error);

                    Err(laravel::Error::msg("the file could not be read to its end"))
                }
            });
            let written = to.disk().write_stream(&to.path(path), pieces).await;
            if let Some(error) = tallied.held().unread.take() {
                return Err(NotCopied::Unread(warned("read", from, path, &error)));
            }
            written.map_err(|error| NotCopied::Unwritten(warned("written", to, path, &error)))?;
            if tallied.held().bytes != length {
                tracing::warn!(
                    disk = %from.name,
                    path = %path,
                    length,
                    read = tallied.held().bytes,
                    "Media: a file ended before its length was read"
                );

                return Err(NotCopied::Unread(Why::Failed));
            }

            Ok(tallied.sum())
        })
        .await
        .unwrap_or(Err(NotCopied::Unwritten(Why::StoodStill)))?;

    match sum_of(to, path).await {
        Ok(Some(read)) if read == written => Ok(written),
        Ok(_) => Err(NotCopied::AnotherFile),
        Err(why) => Err(NotCopied::UnreadThere(why)),
    }
}

/// What the file at `path` of `disk` is, read from its first byte to the last that comes. `None` when there is none. Whether
/// it is whole is for whoever knows what it should be.
pub(crate) async fn sum_of(disk: &Found, path: &str) -> Result<Option<Sum>, Why> {
    let tallied = Tallied::new();
    let read = async {
        let mut read = match disk.disk().read_stream(&disk.path(path)).await {
            Ok(read) => read,
            Err(error) if error.is::<NotFound>() => return Ok(None),
            Err(error) => return Err(warned("read", disk, path, &error)),
        };
        while let Some(piece) = read.stream.next().await {
            tallied.piece(&piece.map_err(|error| warned("read", disk, path, &error))?);
        }

        Ok(Some(tallied.sum()))
    };

    tallied.while_it_moves(read).await.unwrap_or(Err(Why::StoodStill))
}

/// Up to `most` files that lie on `disk`, by their paths there.
pub(crate) async fn some_files(disk: &Found, most: usize) -> Result<Vec<String>, Why> {
    let listing = async {
        let mut files = Vec::new();
        let mut listed = disk.disk().all_files(&disk.path(""));
        while let Some(file) = listed.next().await {
            files.push(file.map_err(|error| warned("listed", disk, "", &error))?);
            if files.len() >= most {
                break;
            }
        }

        Ok(files)
    };

    tokio::time::timeout(STANDS_STILL, listing)
        .await
        .unwrap_or(Err(Why::StoodStill))
}

#[cfg(test)]
mod tests {
    use laravel::storage::Bytes;

    use super::*;

    #[test]
    fn a_file_is_told_by_its_length_and_its_sum_whatever_pieces_it_came_in() {
        let (whole, in_two) = (Tallied::new(), Tallied::new());
        whole.piece(b"abc");
        in_two.piece(b"a");
        in_two.piece(b"bc");

        assert_eq!(whole.sum(), in_two.sum());
        // The first example of the standard that defines it.
        assert_eq!(
            whole.sum(),
            Sum {
                bytes: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned()
            }
        );
        in_two.piece(b"d");
        assert_ne!(whole.sum(), in_two.sum());
    }

    #[test]
    fn what_a_storage_says_is_known_by_its_code_and_said_in_our_own_words() {
        let said = |text: &'static str| Why::of(&laravel::Error::msg(text).context("the storage backend failed"));

        assert_eq!(said("service error: XMinioStorageFull"), Why::Full);
        assert_eq!(said("unhandled error (QuotaExceeded)"), Why::Full);
        assert_eq!(said("AccessDenied"), Why::Refused);
        assert_eq!(said("InvalidAccessKeyId"), Why::Refused);
        assert_eq!(said("NoSuchBucket"), Why::NoSuchBucket);
        assert_eq!(said("SlowDown"), Why::TooMuch);
        assert_eq!(said("the sky is falling"), Why::Failed);
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert_eq!(Why::of(&laravel::Error::from(full)), Why::Full);
    }

    #[tokio::test(start_paused = true, flavor = "current_thread")]
    async fn a_copying_is_given_up_when_no_piece_went_by_for_ten_minutes_and_not_while_pieces_do() {
        let begun = Instant::now();
        let slow = Tallied::new();
        let counts = slow.clone();
        // One piece every nine minutes, for an hour and a half: a long film over a slow line.
        let slowly = async {
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_secs(9 * 60)).await;
                counts.piece(&Bytes::from_static(b"piece"));
            }
        };
        assert!(slow.while_it_moves(slowly).await.is_some());
        assert_eq!(begun.elapsed(), Duration::from_secs(90 * 60));

        let begun = Instant::now();
        assert!(
            Tallied::new()
                .while_it_moves(std::future::pending::<()>())
                .await
                .is_none()
        );
        assert_eq!(begun.elapsed(), STANDS_STILL);
    }
}
