//! The records of Spatie's media library as the package's commands read and write them: whole tables of them,
//! a page at a time, with those that can't be read told apart, and one of them by its key.
//!
//! Everything here is read on the connection that writes, or under a lock: a replica that is behind would have
//! a command act on what is no longer so.

use std::collections::BTreeMap;

use laravel::db::{self, Values};
use laravel::model::Model;
use spatie_medialibrary::{Media, MediaRecord};

#[derive(Debug, db::FromRow)]
struct Key {
    id: i64,
}

/// Up to `length` records after the key `after`, in the order of their keys: what each says, or `None` for one
/// that says something this program can't read.
pub(crate) async fn page(after: i64, length: u64) -> laravel::Result<Vec<(i64, Option<Media>)>> {
    let read = MediaRecord::query()
        .use_write_connection()
        .filter(MediaRecord::id.gt(after))
        .order_by(MediaRecord::id.asc())
        .limit(length)
        .get()
        .await;
    match read {
        Ok(read) => return Ok(read.into_iter().map(|record| (record.id, Some(of(record)))).collect()),
        Err(error) if !cant_be_read(&error) => return Err(error),
        // One of them ends the reading of all: their keys first then, and each by itself.
        Err(_) => {}
    }
    let keys: Vec<Key> = db::table(MediaRecord::META.table)
        .use_write_connection()
        .filter(MediaRecord::id.gt(after))
        .order_by(MediaRecord::id.asc())
        .limit(length)
        .select(["id"])
        .get()
        .await?;

    Ok(read_all(&keys.iter().map(|key| key.id).collect::<Vec<_>>())
        .await?
        .into_iter()
        .collect())
}

/// What the records `keys` say, by their keys: `None` for one that can't be read. One that is gone is not
/// among them.
pub(crate) async fn read_all(keys: &[i64]) -> laravel::Result<BTreeMap<i64, Option<Media>>> {
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let records = |keys: Vec<i64>| {
        MediaRecord::query()
            .use_write_connection()
            .filter(MediaRecord::id.is_in(keys))
            .get()
    };
    match records(keys.to_vec()).await {
        Ok(read) => return Ok(read.into_iter().map(|record| (record.id, Some(of(record)))).collect()),
        Err(error) if !cant_be_read(&error) => return Err(error),
        // One of them ends the reading of all: each is read by itself then.
        Err(_) => {}
    }
    let mut said = BTreeMap::new();
    for key in keys {
        match records(vec![*key]).await {
            Ok(read) => said.extend(read.into_iter().map(|record| (record.id, Some(of(record))))),
            Err(error) if cant_be_read(&error) => {
                said.insert(*key, None);
            }
            Err(error) => return Err(error),
        }
    }

    Ok(said)
}

/// Whether the database answered, and the answer isn't what a record says.
pub(crate) fn cant_be_read(error: &laravel::Error) -> bool {
    error
        .chain()
        .any(|cause| matches!(cause.downcast_ref(), Some(db::DatabaseError::ColumnDecode { .. })))
}

/// What a row says, with the revision the row itself has.
fn of(record: MediaRecord) -> Media {
    Media {
        revision: record.revision,
        ..record.data
    }
}

/// The record `id`, when it is still the one of the file `uuid`: a database may give a key out again.
pub(crate) async fn find(id: i64, uuid: &str) -> laravel::Result<Option<Media>> {
    let row = MediaRecord::query().filter(MediaRecord::id.eq(id));

    Ok(its(row.use_write_connection().get().await?.pop(), uuid))
}

/// The same, held until the transaction ends.
pub(crate) async fn held(id: i64, uuid: &str) -> laravel::Result<Option<Media>> {
    let row = MediaRecord::query().filter(MediaRecord::id.eq(id));

    Ok(its(row.lock_for_update().get().await?.pop(), uuid))
}

fn its(found: Option<MediaRecord>, uuid: &str) -> Option<Media> {
    found.map(of).filter(|media| media.uuid.to_string() == uuid)
}

/// Writes `media` in the place of the record it was read from, as Spatie's library writes one: with the next
/// revision, and only where the record still has the one that was read. Says whether it did. Whoever read the
/// record before sees by the revision that it was changed, and Spatie's library refuses their change.
pub(crate) async fn write(media: &mut Media) -> laravel::Result<bool> {
    let read = media.revision;
    media.revision = read + 1;
    let written = MediaRecord::query()
        .filter(MediaRecord::id.eq(media.id))
        .filter(MediaRecord::revision.eq(read))
        .update_values(Values::new().set("revision", media.revision).set("data", media.clone()))
        .await?;

    Ok(written == 1)
}

/// `text` without what a terminal would act on.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::printable;

    #[test]
    fn nothing_a_terminal_acts_on_is_printed() {
        assert_eq!(printable("7/ab/Größe 2.png"), "7/ab/Größe 2.png");
        assert_eq!(
            printable("a\u{1b}[2Kb\r\n\u{9b}c"),
            "a\u{fffd}[2Kb\u{fffd}\u{fffd}\u{fffd}c"
        );
    }
}
