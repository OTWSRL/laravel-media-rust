//! The worker's jobs of this package's own: one size of one picture, on a lane of its own, and
//! the removal of a file that nothing names.
//!
//! Spatie's media library puts everything it queues on one queue: the sizes of new pictures,
//! and the removal of deleted files. Whoever uploads many pictures would then keep a deleted
//! file at its address until every one of their sizes is made. So a size is this package's own
//! job, handed to Spatie through its `conversion_job` hook, and it waits on [`SIZES_QUEUE`]. The
//! removals stay Spatie's own job on Spatie's queue (`MEDIA_QUEUE`), which a worker is told to
//! take first, and the sizes last, behind the application's own work:
//! `queue:work --queue=media,default,media-sizes`.
//!
//! The job does what Spatie's own does for a conversion, through Spatie's own function, and
//! differs in one thing: a picture that can't be decoded ends it. Trying such a picture again
//! gives the same answer, so nothing is retried and no failed job is kept; the picture stays in
//! the library, shown as it is.
//!
//! A removal of a deleted file is Spatie's own job, and it carries the file's record. An upload
//! that failed while its file was written has no record, and when the store does not let the
//! request remove what was written, [`RemoveFile`] goes on trying.

use laravel::config::queue::ConnectionConfig;
use laravel::container::Inject;
use laravel::time::Timestamp;
use spatie_medialibrary::{Conversion, Error, Media, MediaLibrary};

use crate::place;

/// The queue the sizes of pictures wait on. A worker takes it after Spatie's own queue, on
/// which the files of deleted items are removed, and after the application's own.
///
/// The name is fixed: the framework takes a job's queue as a word written in the program, and
/// Spatie's library sends a job of this kind to the job's own queue.
pub const SIZES_QUEUE: &str = "media-sizes";

/// One size of one picture, to be made by a worker: the job on [`SIZES_QUEUE`].
#[derive(laravel::queue::Queueable)]
pub struct MakeSize {
    /// The key of the picture's media in Spatie's table.
    pub media_id: i64,
    /// The size, as Spatie's library was told to make it.
    pub conversion: Conversion,
}

/// Whether what went wrong says the picture itself can't be decoded: the same file gives the
/// same answer however often it is tried. Only what has been seen to mean that is on the list
/// (`tests/queue.rs` provokes each); anything else may pass, and is tried again.
fn says_the_picture_cant_be_decoded(error: &Error) -> bool {
    match error {
        Error::Image(image) => matches!(
            image,
            // The picture's data isn't a picture of its format, or is one of a kind the decoder
            // doesn't decode: a PNG whose data is no picture, a JPEG of twelve bits a sample.
            image::ImageError::Decoding(_)
        ),
        _ => false,
    }
}

#[laravel::queue::job(name = "media.size", queue = "media-sizes", tries = 3, backoff = 5.seconds())]
impl MakeSize {
    async fn handle(self, library: Inject<MediaLibrary>) -> laravel::Result<()> {
        match library.perform_conversion(self.media_id, &self.conversion).await {
            Ok(()) => Ok(()),
            // The file was deleted before its size was made, or while it was: Spatie's library
            // has by then removed what this job wrote, and nothing is left to do.
            Err(Error::NotFound(_)) => Ok(()),
            Err(error) if says_the_picture_cant_be_decoded(&error) => {
                tracing::warn!(
                    media = %self.media_id,
                    size = %self.conversion.name,
                    reason = %error,
                    "Media: a picture can't be decoded, so this size of it is not made; the picture is shown as it is"
                );
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// The removal of a file that an upload wrote and that no record names, on the queue Spatie's
/// own removals wait on.
///
/// It is queued when a store took an upload's file, the upload failed all the same, and the
/// store did not let the request remove the file at that moment. It carries what names the
/// file, and what its record would be known by if there were one.
///
/// Its tries reach over six hours and a half, so that a store which is away for a while has the
/// file taken from it when it is back. After the last it lies in `failed_jobs`, which names the
/// file, and `queue:retry` runs it again.
#[derive(Debug, laravel::queue::Queueable)]
pub(crate) struct RemoveFile {
    /// The key Spatie's table gave the record that was not kept.
    pub media_id: i64,
    /// The record's own uuid, which its file's path has in it.
    pub uuid: String,
    /// The disk the file lies on, as its record would name it.
    pub disk: String,
    /// Where it lies there.
    pub path: String,
}

impl RemoveFile {
    /// The removal of the file that `noted` was written for.
    pub(crate) fn of(noted: &Media) -> Self {
        Self {
            media_id: noted.id,
            uuid: noted.uuid.to_string(),
            disk: noted.disk.clone(),
            path: noted.original_path.clone(),
        }
    }
}

#[laravel::queue::job(
    name = "media.remove",
    tries = 8,
    backoff = [10.seconds(), 1.minutes(), 5.minutes(), 30.minutes(), 2.hours()]
)]
impl RemoveFile {
    /// Removes the file, unless a record names it. The request that queued this found none, or
    /// could not ask: it is asked again here, each time, before anything is removed. A database
    /// may have given the key to another upload's record meanwhile, as SQLite does, so a record
    /// is this file's by its uuid.
    async fn handle(self, library: Inject<MediaLibrary>) -> laravel::Result<()> {
        match library.find(self.media_id).await {
            Ok(kept) if kept.uuid.to_string() == self.uuid => {
                tracing::warn!(
                    media = %self.media_id,
                    "Media: a file that was to be removed has a record, and is left where it is"
                );

                return Ok(());
            }
            Ok(_) | Err(Error::NotFound(_)) => {}
            Err(unasked) => return Err(unasked.into()),
        }
        place::remove_file(&self.disk, &self.path).await?;
        tracing::info!(
            disk = %self.disk,
            path = %self.path,
            "Media: a file that an upload left in the store was removed"
        );

        Ok(())
    }
}

/// The removal of a deleted file's copies: those that `media:move` made of it, or left at the storage it was
/// moved from. The record named them ([`crate::elsewhere`]), and Spatie's own job knows nothing of them.
#[derive(Debug, Clone, PartialEq, Eq, laravel::queue::Queueable)]
pub(crate) struct RemoveCopies {
    /// The key the record had in Spatie's table.
    pub media_id: i64,
    /// The record's own uuid.
    pub uuid: String,
    /// The disk each lies on, as a record would name it, and where it lies there.
    pub files: Vec<(String, String)>,
    /// When they are removed once more, in seconds since 1970: a run that was copying the file when it was
    /// deleted may write until then, and may be gone before it noticed.
    pub again_at: Option<i64>,
}

impl RemoveCopies {
    pub(crate) fn of(media: &Media, files: Vec<(String, String)>, again_at: Option<i64>) -> Self {
        Self {
            media_id: media.id,
            uuid: media.uuid.to_string(),
            files,
            again_at,
        }
    }
}

#[laravel::queue::job(
    name = "media.copies",
    tries = 8,
    backoff = [10.seconds(), 1.minutes(), 5.minutes(), 30.minutes(), 2.hours()]
)]
impl RemoveCopies {
    /// Removes the files, unless the record is there: asked anew, as [`RemoveFile`] asks.
    async fn handle(self, library: Inject<MediaLibrary>) -> laravel::Result<()> {
        match library.find(self.media_id).await {
            Ok(kept) if kept.uuid.to_string() == self.uuid => {
                tracing::warn!(
                    media = %self.media_id,
                    "Media: the copies of a file that was deleted were to be removed, and its record is there: they \
                     are left where they are"
                );

                return Ok(());
            }
            Ok(_) | Err(Error::NotFound(_)) => {}
            Err(unasked) => return Err(unasked.into()),
        }
        let mut failed = None;
        for (disk, path) in &self.files {
            // One that can't be removed keeps none of the others.
            if let Err(why) = place::remove_file(disk, path).await {
                failed = Some(why);
            }
        }
        if let Some(why) = failed {
            return Err(why);
        }
        tracing::info!(
            media = %self.media_id,
            files = self.files.len(),
            "Media: the copies of a deleted file were removed"
        );
        let Some(at) = self.again_at else {
            return Ok(());
        };
        let (media, files) = (self.media_id, self.files.clone());
        let once_more = Self { again_at: None, ..self };
        let later = if keeps_nothing_for_later(&library) {
            Err(laravel::Error::msg("this queue does each job as it is queued"))
        } else {
            remove_copies_later(&library, once_more, Some(at)).await
        };
        if let Err(why) = later {
            tracing::warn!(
                media = %media,
                files = ?files,
                reason = %why,
                "Media: a file was deleted while it was moved, and the queue took no later removal of its copies. If \
                 the moving was killed at that very moment, a copy may be left at the new storage"
            );
        }

        Ok(())
    }
}

/// Whether the queue that Spatie's library puts its own removals on is `sync`: a job is done as it is queued there,
/// whenever it was to be done.
fn keeps_nothing_for_later(library: &MediaLibrary) -> bool {
    let queues = &laravel::config::config().queue;
    let connection = library.config.queue_connection.as_ref().unwrap_or(&queues.default);

    matches!(queues.connections.get(connection), Some(ConnectionConfig::Sync))
}

/// Puts `removal` on the queue Spatie's library puts its own removals on, to be done at once or not before
/// `at`, in seconds since 1970.
pub(crate) async fn remove_copies_later(
    library: &MediaLibrary,
    removal: RemoveCopies,
    at: Option<i64>,
) -> laravel::Result<()> {
    let mut queued = laravel::queue::dispatch(removal).on_queue(&library.config.queue_name);
    if let Some(connection) = &library.config.queue_connection {
        queued = queued.on_connection(connection);
    }
    if let Some(at) = at {
        queued = queued.delay(Timestamp::from_second(at)?);
    }

    queued.await.map(drop)
}

/// Puts `removal` on the queue Spatie's library puts its own removals on.
pub(crate) async fn remove_later(library: &MediaLibrary, removal: RemoveFile) -> laravel::Result<()> {
    let mut queued = laravel::queue::dispatch(removal).on_queue(&library.config.queue_name);
    if let Some(connection) = &library.config.queue_connection {
        queued = queued.on_connection(connection);
    }

    queued.await.map(drop)
}

/// Hands Spatie's library this package's job for every size it queues.
pub(crate) fn register(library: &mut MediaLibrary) {
    library.conversion_job(|media_id, conversion| MakeSize { media_id, conversion });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sizes_wait_on_a_queue_of_their_own() {
        use laravel::queue::Job;

        assert_eq!(MakeSize::options().queue, Some(SIZES_QUEUE));
        assert_ne!(SIZES_QUEUE, spatie_medialibrary::Config::default().queue_name);
    }

    #[test]
    fn only_what_was_seen_to_mean_a_picture_cant_be_decoded_ends_a_job() {
        // What may pass is tried again: the store, the database, a row that changed meanwhile.
        for passes in [
            Error::Io(std::io::Error::other("the store didn't answer")),
            Error::Conflict(7),
            Error::Invalid("anything".into()),
            Error::Conversion("a thread stopped".into()),
            Error::Download("no answer".into()),
            Error::Image(image::ImageError::IoError(std::io::Error::other("read"))),
            Error::Image(image::ImageError::Limits(image::error::LimitError::from_kind(
                image::error::LimitErrorKind::InsufficientMemory,
            ))),
            Error::Framework("the database went away".into()),
        ] {
            assert!(!says_the_picture_cant_be_decoded(&passes), "{passes}");
        }
    }
}
