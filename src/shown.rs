//! An item as a screen shows it: its file's address, and the addresses of its smaller sizes.

use laravel::config::filesystems::DiskConfig;
use otwdesign_admin::Attachment;
use spatie_medialibrary::{Media, MediaLibrary};

use crate::item::Item;
use crate::sizes::{self, SIZES};

/// Whether the disk named `disk` is a folder of this machine that the application serves
/// itself. Its addresses are then paths on this site, whatever host a request came in on.
fn served_here(disk: &str) -> bool {
    matches!(
        laravel::config::config().filesystems.disks.get(disk),
        Some(DiskConfig::Local(_))
    )
}

/// The part of an address after its scheme and host: `/storage/7/photo.jpg`.
fn path_of(address: &str) -> &str {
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

/// The site the library's files are served from, when it is not this one: the scheme, host
/// and port of the address a file on `disk` would have. The admin's pages may load pictures
/// from there, once they are told of it.
pub(crate) async fn origin_of(library: &MediaLibrary, disk: &str) -> laravel::Result<Option<String>> {
    if served_here(disk) {
        return Ok(None);
    }
    let address = laravel::storage::disk(disk)?.url("x").await?;
    let _ = library;
    let Some(after_scheme) = address.find("://").map(|at| at + 3) else {
        return Ok(None);
    };
    let end = address[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(address.len(), |at| after_scheme + at);

    Ok(Some(address[..end].to_ascii_lowercase()))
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

/// What an item is shown as: its file, and, for a picture, the sizes the worker has made of it
/// so far. A size that is not made yet is not among them; the picture itself always is.
pub(crate) async fn attachment(library: &MediaLibrary, item: &Facts<'_>, media: &Media) -> laravel::Result<Attachment> {
    let mut shown = Attachment::new(address(library, media, "").await?, item.file_name, item.mime_type)
        .title(item.title)
        .alt(item.alt);
    if let Some((width, height)) = item.picture {
        shown = shown.picture(width, height);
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
