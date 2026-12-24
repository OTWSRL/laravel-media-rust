//! An item of the library: one uploaded file, as WordPress keeps one attachment for each.

use laravel::model::model;
use laravel::time::Timestamp;

/// The table the library's items live in.
pub const TABLE: &str = "media_items";

/// One file of the library.
///
/// The row holds what the library's screens show, search and sort by. The file itself, and the
/// smaller sizes of a picture, belong to Spatie's media library: each item owns one media
/// there, under the owner kind [`OWNER`](crate::OWNER) and the key the item keeps in
/// [`owner`](Self::owner). An application reads an item's addresses with
/// [`attachment`](crate::attachment).
#[model(table = "media_items")]
pub struct Item {
    /// The item's key.
    pub id: i64,
    /// The key Spatie's media library keeps the item's media under: with the owner kind
    /// [`OWNER`](crate::OWNER) it names the media's owner there. It is a number made for the
    /// upload, and not the item's own key: an upload's file is stored first, by Spatie's
    /// library, and its item is written once the file is there. No two items have the same.
    pub owner: i64,
    /// The title, as plain text. It starts as the file's name without its ending.
    pub title: String,
    /// The text that stands in for a picture where it can't be seen.
    pub alt: String,
    /// A caption, as plain text.
    pub caption: String,
    /// A description, as plain text.
    pub description: String,
    /// The name the file is stored under: lowercase letters, digits, `-` and `_`, one dot and
    /// an ending from the list of types the library takes.
    pub file_name: String,
    /// The file's type, such as `image/jpeg`: what its ending stands for, which its content
    /// was checked to be.
    pub mime_type: String,
    /// What the "All media items" filter goes by: `image`, `audio`, `video`, `document` or
    /// `spreadsheet`.
    pub kind: String,
    /// The stored file's size in bytes.
    pub size: i64,
    /// A picture's width in pixels, as a browser draws it.
    pub width: Option<i32>,
    /// A picture's height in pixels.
    pub height: Option<i32>,
    /// The key of the application's user who uploaded it.
    pub uploader_id: i64,
    /// The year and month it was uploaded in, in the application's time zone, as 202612.
    pub month: i32,
    /// The place that holds the file, when an administrator chose one on the Media Settings
    /// screen: its key there. Empty for a file stored where the environment said.
    pub storage: Option<i64>,
    /// When it was uploaded.
    pub created_at: Timestamp,
    /// When it was last saved.
    pub updated_at: Timestamp,
}

impl Item {
    /// Whether the item is a picture.
    #[must_use]
    pub fn is_picture(&self) -> bool {
        self.kind == crate::Kind::Image.name()
    }

    /// The picture's width and height, when both are known and real.
    #[must_use]
    pub fn measures(&self) -> Option<(u32, u32)> {
        measures(self.width, self.height)
    }
}

/// A width and a height as a picture's measures, when both are there and neither is nothing.
pub(crate) fn measures(width: Option<i32>, height: Option<i32>) -> Option<(u32, u32)> {
    let side = |side: Option<i32>| side.and_then(|side| u32::try_from(side).ok()).filter(|side| *side > 0);

    Some((side(width)?, side(height)?))
}
