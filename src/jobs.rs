//! The worker's job for one size of one picture, on a lane of its own.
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

use laravel::container::Inject;
use spatie_medialibrary::{Conversion, Error, MediaLibrary};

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
