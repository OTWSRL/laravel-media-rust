//! The package's own settings. Where files are kept, how large one may be and which queue
//! makes the smaller sizes are Spatie's settings, read by Spatie's media library: `MEDIA_DISK`,
//! `MEDIA_MAX_FILE_SIZE`, `MEDIA_QUEUE` and `MEDIA_QUEUE_CONNECTION`.

use laravel::config::Section;

/// What the application sets for its library.
#[derive(Debug, Clone, Section)]
pub struct MediaConfig {
    /// The most pixels a picture may have: its width times its height. A picture over it is
    /// refused when it is uploaded, and so is one that takes more than four bytes for each of
    /// these pixels when it is decoded. It is what a worker's memory grows with: the README's
    /// "Sizes" says how much a worker took at the default. Above 64,000,000 it is read as
    /// that: Spatie's media library decodes no larger picture.
    #[env("MEDIA_MAX_PIXELS", default = 40000000)]
    pub max_pixels: u64,
    /// Whether the worker has ImageMagick 7 (`magick`), which Spatie's media library needs to
    /// resize a GIF or a WebP. Without it such a picture is kept as it is and shown as it is at
    /// every size, and nothing is ever asked of a program outside the application.
    #[env("MEDIA_IMAGEMAGICK", default = false)]
    pub imagemagick: bool,
    /// The time zone the "All dates" filter counts months in, by its name in the time zone
    /// database, such as `Europe/Rome`. Empty, as it is unless it is set, it is the site's, which the
    /// admin's `ADMIN_TIMEZONE` names.
    #[env("MEDIA_TIMEZONE", default = "")]
    pub timezone: String,
    /// The services inside the operator's own network that a bucket may be on though they are
    /// not `https` or not on the public internet, each as a scheme, a host and a port, with
    /// commas between them: `http://minio:9000`. An administrator can then name one on the
    /// Media Settings screen; nothing else inside is ever connected to.
    #[env("MEDIA_STORAGE_TRUSTED", default = "")]
    pub storage_trusted: String,
    /// Networks of the operator's own that lie in public address space, with commas between
    /// them: `203.0.113.0/24`. A bucket's address that leads into one is refused, as one that
    /// leads into a private network is.
    #[env("MEDIA_STORAGE_INSIDE", default = "")]
    pub storage_inside: String,
    /// The buckets of the application's settings whose files are private, by the names of their
    /// disks, with commas between them: `s3`. Nobody opens such a file at the bucket's own
    /// address. Pages show it with an address on this site, which leads whoever asks to a signed
    /// one. Whether a bucket added on the Media Settings screen is private is set there.
    #[env("MEDIA_PRIVATE_DISKS", separator = ",")]
    pub private_disks: Vec<String>,
}
