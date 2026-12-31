//! Files of the library that lie at another place than their record says.
//!
//! While the library's files are moved to another storage (`media:move`), a file lies at two places: at the
//! one its record names, which is the one it is shown from, and at another one, where it is being copied to
//! or was copied from. Whoever deletes the file has to remove both. So the other one is written into the
//! record itself, under one key of the attributes that Spatie's library keeps as it found them.
//!
//! It stands there and in no table of its own for the sake of every site that moves nothing: whoever deletes
//! a file has its record in hand already, and asks the database nothing to learn that there is no other copy.

use serde::{Deserialize, Serialize};
use spatie_medialibrary::Media;

/// The key of the record's attributes this is kept under.
const KEY: &str = "files_elsewhere";

/// One file at another place than its record says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Lies {
    /// The disk it lies on, named as a record names one.
    pub(crate) disk: String,
    pub(crate) path: String,
    /// The SHA-256 of the file as it was read here when it was copied, in hexadecimal digits. None for one that
    /// a copying was to write: nothing has counted on that yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sum: Option<String>,
    /// Whether it is the file itself, and not a smaller size of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) original: bool,
}

impl Lies {
    pub(crate) fn is_at(&self, disk: &str, path: &str) -> bool {
        self.disk == disk && self.path == path
    }
}

/// A run's claim on a record: nobody else copies its files or removes any of them until it is over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Claim {
    /// The run, by the name it made for itself.
    pub(crate) by: String,
    /// When it is over, in seconds since 1970.
    pub(crate) until: i64,
}

/// What a record says of its files at other places. Empty for a record that says nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Elsewhere {
    #[serde(default)]
    pub(crate) files: Vec<Lies>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) claim: Option<Claim>,
}

/// Why a record's word about its files elsewhere is no use: it isn't written as this module writes it.
#[derive(Debug)]
pub(crate) struct CantBeRead;

impl std::fmt::Display for CantBeRead {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "what the record says of its files at other places (`{KEY}`) can't be read"
        )
    }
}

impl std::error::Error for CantBeRead {}

impl Elsewhere {
    /// What the record says. It asks the database nothing.
    pub(crate) fn of(media: &Media) -> Result<Self, CantBeRead> {
        media.attributes.get(KEY).map_or_else(
            || Ok(Self::default()),
            |said| serde_json::from_value(said.clone()).map_err(|_| CantBeRead),
        )
    }

    /// Has the record say this, or nothing at all where there is nothing to say.
    pub(crate) fn said_by(&self, media: &mut Media) -> laravel::Result<()> {
        if self.files.is_empty() && self.claim.is_none() {
            media.attributes.remove(KEY);
        } else {
            media.attributes.insert(KEY.to_owned(), serde_json::to_value(self)?);
        }

        Ok(())
    }

    /// Until when somebody other than `run` has claimed the record at the moment `now`.
    pub(crate) fn held_from(&self, run: &str, now: i64) -> Option<i64> {
        self.claim
            .as_ref()
            .filter(|claim| claim.by != run && claim.until > now)
            .map(|claim| claim.until)
    }

    /// Adds the file at `path` of `disk`, unless it is named already.
    pub(crate) fn also(&mut self, disk: &str, path: &str) {
        if !self.files.iter().any(|lies| lies.is_at(disk, path)) {
            self.files.push(Lies {
                disk: disk.to_owned(),
                path: path.to_owned(),
                sum: None,
                original: false,
            });
        }
    }
}

/// One of the files a record names: where it is shown from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Named<'a> {
    pub(crate) disk: &'a str,
    pub(crate) path: &'a str,
    /// Whether it is the file itself, and not a smaller size of it.
    pub(crate) original: bool,
    /// What the library asks for it by: a size's name, and nothing for the file itself. Spatie's responsive images are
    /// asked for by none.
    pub(crate) size: Option<&'a str>,
}

/// Every file `media` names, the file itself first: that one, the sizes that were made of it, and Spatie's
/// responsive images. None of them twice.
pub(crate) fn named(media: &Media) -> Vec<Named<'_>> {
    let sizes = media
        .generated_conversions
        .iter()
        .map(|(size, path)| (Some(size.as_str()), path));
    let responsive = media
        .responsive_images
        .values()
        .flatten()
        .map(|image| (None, &image.path));
    let mut files = vec![Named {
        disk: &media.disk,
        path: &media.original_path,
        original: true,
        size: Some(""),
    }];
    for (size, path) in sizes.chain(responsive) {
        let disk = media.conversions_disk.as_str();
        if !files.iter().any(|named| named.disk == disk && named.path == path) {
            files.push(Named {
                disk,
                path,
                original: false,
                size,
            });
        }
    }

    files
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(attributes: &serde_json::Value) -> Media {
        let mut said = serde_json::json!({
            "id": 12,
            "uuid": "5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedb",
            "owner": { "kind": crate::sizes::OWNER, "id": 77 },
            "collection_name": "medium",
            "name": "a photo",
            "file_name": "a-photo.png",
            "mime_type": "image/png",
            "disk": "public",
            "conversions_disk": "sizes",
            "size": 12,
            "order_column": 1,
            "custom_properties": {},
            "manipulations": {},
            "original_path": "12/u/a-photo.png",
            "generated_conversions": { "medium": "12/c/medium.png", "thumbnail": "12/c/thumbnail.png" },
            "responsive_images": { "": [{ "path": "12/r/a.png", "width": 1, "height": 1 }] },
            "placeholders": {},
            "created_at": 1,
            "updated_at": 1,
        });
        said.as_object_mut()
            .expect("an object")
            .extend(attributes.as_object().expect("an object").clone());

        serde_json::from_value(said).expect("a record")
    }

    #[test]
    fn a_record_that_says_nothing_has_nothing_elsewhere_and_goes_on_saying_nothing() {
        let mut media = record(&serde_json::json!({ "an applications own": 7 }));
        let said = Elsewhere::of(&media).expect("nothing is said");
        assert_eq!(said, Elsewhere::default());
        said.said_by(&mut media).expect("it is written");
        assert_eq!(media, record(&serde_json::json!({ "an applications own": 7 })));
    }

    #[test]
    fn what_is_said_is_read_again_and_goes_when_there_is_nothing_left_to_say() {
        let mut media = record(&serde_json::json!({}));
        let mut said = Elsewhere::default();
        said.also("media-storage-7", "12/u/a-photo.png");
        said.also("media-storage-7", "12/u/a-photo.png");
        said.claim = Some(Claim {
            by: "one".to_owned(),
            until: 100,
        });
        said.said_by(&mut media).expect("it is written");
        // As it comes back from the database.
        let kept: Media = serde_json::from_str(&serde_json::to_string(&media).expect("text")).expect("a record");

        let read = Elsewhere::of(&kept).expect("it is read");

        assert_eq!(read, said);
        assert_eq!(read.files.len(), 1);
        assert_eq!(
            (read.held_from("one", 50), read.held_from("another", 50)),
            (None, Some(100))
        );
        assert_eq!(
            read.held_from("another", 100),
            None,
            "a claim that is over holds nobody"
        );
        Elsewhere::default().said_by(&mut media).expect("it is written");
        assert_eq!(media, record(&serde_json::json!({})));
    }

    #[test]
    fn what_is_not_written_as_it_is_written_here_is_no_word_of_no_files() {
        for not_ours in [
            serde_json::json!("7"),
            serde_json::json!({ "files": 7 }),
            serde_json::json!({ "files": [{ "disk": "public" }] }),
        ] {
            assert!(
                Elsewhere::of(&record(&serde_json::json!({ KEY: not_ours.clone() }))).is_err(),
                "{not_ours}"
            );
        }
    }

    #[test]
    fn a_record_names_its_file_first_and_then_what_was_made_of_it() {
        let media = record(&serde_json::json!({}));
        let files: Vec<_> = named(&media)
            .into_iter()
            .map(|named| (named.disk, named.path, named.original))
            .collect();
        assert_eq!(
            files,
            [
                ("public", "12/u/a-photo.png", true),
                ("sizes", "12/c/medium.png", false),
                ("sizes", "12/c/thumbnail.png", false),
                ("sizes", "12/r/a.png", false),
            ]
        );
    }
}
