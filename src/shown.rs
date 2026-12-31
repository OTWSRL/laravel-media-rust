//! An item as a screen shows it: its file's address, and the addresses of its smaller sizes.

use laravel::config::filesystems::DiskConfig;
use otwdesign_admin::Attachment;
use spatie_medialibrary::{Media, MediaLibrary};

use crate::item::Item;
use crate::leftovers::age;
use crate::sizes::{self, SIZES};

/// Whether the disk named `disk` is a folder of this machine that the application serves
/// itself. Its addresses are then paths on this site, whatever host a request came in on.
pub(crate) fn served_here(disk: &str) -> bool {
    matches!(
        laravel::config::config().filesystems.disks.get(disk),
        Some(DiskConfig::Local(_))
    )
}

/// The part of an address after its scheme and host: `/storage/7/photo.jpg`.
pub(crate) fn path_of(address: &str) -> &str {
    let after_scheme = address.find("://").map_or(0, |at| at + 3);

    address[after_scheme..]
        .find('/')
        .map_or("/", |at| &address[after_scheme + at..])
}

/// The address of a stored file, or of one of its sizes. For a disk the application serves
/// itself it is a path on this site: the framework writes such an address with the host the
/// request claimed, which belongs in no page and no stored text.
async fn address(library: &MediaLibrary, media: &Media, size: &str) -> laravel::Result<String> {
    let disk = if size.is_empty() {
        &media.disk
    } else {
        &media.conversions_disk
    };
    let address = library.get_url(media, size).await?;

    Ok(if served_here(disk) {
        path_of(&address).to_owned()
    } else {
        address
    })
}

/// Where the library's files on `disk` are served from, when it is not this site: the address
/// of the folder they lie in, as the disk itself writes a file's address. For a bucket that is
/// addressed by a path it is the bucket's own folder, and the folder under it when the disk
/// keeps its files under one: `https://storage.example.com/my-bucket/site/`. The admin's pages
/// may load pictures from there, once they are told of it.
pub(crate) async fn served_from(disk: &str) -> laravel::Result<Option<String>> {
    if served_here(disk) {
        return Ok(None);
    }
    // The address of a file named `x` at the top of the disk, without that name. An address
    // that doesn't end in the name is handed on as it is, for the admin to judge.
    let address = laravel::storage::disk(disk)?.url("x").await?;

    Ok(Some(address.strip_suffix('x').unwrap_or(&address).to_owned()))
}

/// What a screen shows of an item, whichever of its rows were read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts<'a> {
    pub(crate) title: &'a str,
    pub(crate) alt: &'a str,
    pub(crate) file_name: &'a str,
    pub(crate) mime_type: &'a str,
    /// A picture's width and height, when the item is one.
    pub(crate) picture: Option<(u32, u32)>,
}

impl<'a> Facts<'a> {
    pub(crate) fn of(item: &'a Item) -> Self {
        Self {
            title: &item.title,
            alt: &item.alt,
            file_name: &item.file_name,
            mime_type: &item.mime_type,
            picture: if item.is_picture() { item.measures() } else { None },
        }
    }
}

/// The item's file at `url`, in no smaller size. Without one it is a file that is there and
/// can't be reached: a form that keeps it shows it by its name.
pub(crate) fn at(url: String, item: &Facts<'_>) -> Attachment {
    let shown = Attachment::new(url, item.file_name, item.mime_type)
        .title(item.title)
        .alt(item.alt);

    match item.picture {
        Some((width, height)) => shown.picture(width, height),
        None => shown,
    }
}

/// What an item is shown as: its file, and, for a picture, the sizes the worker has made of it
/// so far. A size that is not made yet is not among them; the picture itself always is.
pub(crate) async fn attachment(library: &MediaLibrary, item: &Facts<'_>, media: &Media) -> laravel::Result<Attachment> {
    let mut shown = at(address(library, media, "").await?, item);
    if item.picture.is_some() {
        for size in SIZES {
            if media.has_generated_conversion(size.name)
                && let Some((width, height)) = sizes::measured(media, size.name)
            {
                shown = shown.size(
                    size.name,
                    size.label,
                    address(library, media, size.name).await?,
                    width,
                    height,
                );
            }
        }
    }

    Ok(shown)
}

/// How long after an upload its smaller sizes are still expected of the worker, in seconds. One that
/// is missing after that may have failed for good, or have no worker: nobody waits for it any more.
const EXPECTED: i64 = 60 * 60;

/// The names of the sizes that a worker was told to make of a picture and that are not there yet,
/// while they can still be expected. Read from the picture's own row: no question more.
pub(crate) fn sizes_to_come(media: &Media) -> Vec<&'static str> {
    if age(media) >= EXPECTED {
        return Vec::new();
    }

    SIZES
        .iter()
        .map(|size| size.name)
        .filter(|name| sizes::measured(media, name).is_some() && !media.has_generated_conversion(name))
        .collect()
}

/// The same, or nothing for a file that lies in a place which is no longer among the
/// library's: no address can be written for such a file, and asking Spatie's library for one
/// would fail the whole page. The page shows the item without its file.
pub(crate) async fn attachment_if_reachable(
    library: &MediaLibrary,
    item: &Facts<'_>,
    media: &Media,
) -> laravel::Result<Option<Attachment>> {
    if !crate::place::reachable(&media.disk).await? || !crate::place::reachable(&media.conversions_disk).await? {
        return Ok(None);
    }
    match attachment(library, item, media).await {
        Ok(shown) => Ok(Some(shown)),
        // A place whose row is there, and of which no disk can be made all the same: a row
        // written from outside the screen may say anything. Its files are shown without their
        // file, as those of a place that is gone, and the log says why.
        Err(error) if crate::place::place_of(&media.disk).is_some() => {
            // The reason may repeat what the row holds, which may be anything: one line of a
            // bounded length, with nothing in it that ends a line.
            let reason: String = error.to_string().chars().take(300).collect();
            tracing::warn!(
                disk = %media.disk,
                reason = %reason.escape_debug(),
                "Media: no address could be written for a file kept in a storage of the Media Settings screen"
            );

            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::path_of;

    #[test]
    fn an_address_on_this_site_is_its_path() {
        assert_eq!(path_of("http://evil.example/storage/7/a.jpg"), "/storage/7/a.jpg");
        assert_eq!(
            path_of("https://site.example:8443/storage/a%20b.jpg?v=3"),
            "/storage/a%20b.jpg?v=3"
        );
        assert_eq!(path_of("/storage/7/a.jpg"), "/storage/7/a.jpg");
        assert_eq!(path_of("http://site.example"), "/");
    }
}
