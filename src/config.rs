//! The package's own settings. Where files are kept, how large one may be and which queue
//! makes the smaller sizes are Spatie's settings, read by Spatie's media library: `MEDIA_DISK`,
//! `MEDIA_MAX_FILE_SIZE`, `MEDIA_QUEUE` and `MEDIA_QUEUE_CONNECTION`.

use laravel::config::Section;

/// What the application sets for its library.
#[derive(Debug, Clone, Section)]
pub struct MediaConfig {
    /// The most pixels a picture may have: its width times its height. A picture over it is
    /// refused when it is uploaded. Resizing one holds it in a worker's memory at about four
    /// bytes a pixel, so this is what bounds a worker's memory: 160 MB at the default.
    #[env("MEDIA_MAX_PIXELS", default = 40000000)]
    pub max_pixels: u64,
    /// Whether the worker has ImageMagick 7 (`magick`), which Spatie's media library needs to
    /// resize a GIF or a WebP. Without it such a picture is kept as it is and shown as it is at
    /// every size, and nothing is ever asked of a program outside the application.
    #[env("MEDIA_IMAGEMAGICK", default = false)]
    pub imagemagick: bool,
    /// The time zone the "All dates" filter counts months in, by its name in the time zone
    /// database, such as `Europe/Rome`.
    #[env("MEDIA_TIMEZONE", default = "UTC")]
    pub timezone: String,
}
