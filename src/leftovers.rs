//! `media:leftovers`: the records that Spatie's library keeps for files of uploads that were never
//! finished, and their removal.
//!
//! An upload is two transactions: Spatie's library stores the file and keeps its record, and then the
//! library's own item is written. Whatever ends the application or the database between the two leaves the
//! record, and mostly the file at its public address, with no item. No screen lists such a file. This
//! command goes by the two tables and by nothing else, and asks the store nothing: a file that no record
//! names is not its business but `media-library:clean`'s, Spatie's own.
//!
//! What it must never take for a leftover is a file of a library that is well. So it reads on the
//! connection that writes, where a replica that is behind can't make an item look absent. It leaves alone
//! whatever is younger than a day, which an upload on its way always is. It asks for the item again behind
//! a lock on the record, right before it removes that record. And since an emptied or an older table of
//! items makes every file look left over, it removes only a few without being told how many.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::console::{Command, Console, clap};
use laravel::db::{self, Transaction};
use laravel::model::Model;
use spatie_medialibrary::{Media, MediaLibrary, MediaRecord};

use crate::item::Item;
use crate::sizes::{OWNER, PLAIN, SIZES};
use crate::{actor, intake, place, screen};

/// How old a record without an item has to be, in seconds: a day. An upload writes its item within
/// minutes of its record, or takes the record back.
const OLD: i64 = 24 * 60 * 60;

/// How many are removed without being told a number.
const A_FEW: u64 = 100;

/// How many records one statement reads the keys of.
const A_PAGE: u64 = 1000;

/// The smallest key an upload's media is owned under, in practice. Such a key is a random number of 62 bits
/// (`written::owner_key`), so one in four thousand million is smaller. An application's own model may be called
/// `media_item` as well, and count its rows from one: those are not this package's to remove.
const SMALLEST_KEY: i64 = 1 << 30;

/// List the records left by uploads that were never finished, and remove them with --delete.
///
/// They are records of Spatie's media library for files of this library, older than a day, that no item
/// belongs to. The store is not looked at: media-library:clean finds files that no record names.
#[derive(clap::Parser)]
#[command(name = "media:leftovers")]
pub(crate) struct Leftovers {
    /// Remove them. A queue worker takes their files out of the store
    #[arg(long)]
    delete: bool,

    /// How many may be removed at most: needed for more than 100, and where the library has no item at all
    #[arg(long, value_name = "NUMBER", requires = "delete")]
    at_most: Option<u64>,
}

/// The key of a record, and the key its item would have it under.
#[derive(Debug, Clone, Copy)]
struct Left {
    record: i64,
    owner: i64,
}

/// What a look through the table found.
#[derive(Debug, Default)]
struct Found {
    count: u64,
    /// Those that were found, up to as many as may be removed.
    left: Vec<Left>,
    /// The keys of records that say something this program can't read.
    unread: Vec<i64>,
}

/// How the removal of one ended.
#[derive(Debug)]
enum Ended {
    /// It is removed. This is what it said, and whether its file lies in a storage that is no longer among
    /// the library's, where nothing here reaches it.
    Removed(Box<Media>, bool),
    /// Its item is there by now, or it says of itself that it is younger than it was.
    NotLeftOver,
    /// Someone else removed it first.
    Gone,
}

#[derive(Debug, db::FromRow)]
struct Keys {
    id: i64,
    owner_id: String,
}

#[derive(Debug, db::FromRow)]
struct Owner {
    owner: i64,
}

impl Command for Leftovers {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let allowed = self.at_most.unwrap_or(A_FEW);
        let found = look(console, allowed).await?;
        for record in &found.unread {
            console.error(format!(
                "{record} can't be read, and no item belongs to it. It is left as it is."
            ));
        }
        if found.count == 0 {
            console.info("Nothing is left over: every record older than a day has its item.");

            return Ok(u8::from(self.delete && !found.unread.is_empty()));
        }
        let why_not = if self.at_most.is_none() && !any_item().await? {
            Some("The library has no item at all.".to_owned())
        } else if found.count > allowed {
            Some(format!("That is more than {allowed}."))
        } else {
            None
        };
        let count = in_words(found.count);
        if let Some(why) = &why_not {
            let look_first = format!(
                "{why} A table of items (`{}`) that was emptied, or put back from an older backup, looks just like \
                 this, and then these are the library's files. Look first. To remove them after that, say how many: \
                 --delete --at-most {}",
                Item::META.table,
                found.count
            );
            if self.delete {
                console.error(format!("{count} left over. Nothing was removed. {look_first}"));

                return Ok(1);
            }
            console.info(format!("{count} left over."));
            console.warn(look_first);

            return Ok(0);
        }
        if !self.delete {
            console.info(format!(
                "{count} left over. To remove what is listed here, run this again with --delete."
            ));

            return Ok(0);
        }

        remove(console, &found).await
    }
}

/// `1 record is`, `12 records are`.
fn in_words(records: u64) -> String {
    format!("{records} {}", if records == 1 { "record is" } else { "records are" })
}

/// Whether the library has an item.
async fn any_item() -> laravel::Result<bool> {
    let first: Option<Owner> = db::table(Item::META.table)
        .use_write_connection()
        .select(["owner"])
        .first()
        .await?;

    Ok(first.is_some())
}

/// Goes through Spatie's table by its key, a page at a time, and says each record that is left over as it
/// is found. It asks one statement for a page and one for the page's items, and reads what a record says
/// only where no item was found.
async fn look(console: &mut Console, allowed: u64) -> laravel::Result<Found> {
    let collections: Vec<&str> = std::iter::once(PLAIN)
        .chain(SIZES.iter().map(|size| size.name))
        .collect();
    let mut found = Found::default();
    let mut after = 0;
    loop {
        let page: Vec<Keys> = db::table(MediaRecord::META.table)
            .use_write_connection()
            .filter(MediaRecord::owner_kind.eq(OWNER))
            .filter(MediaRecord::collection_name.is_in(collections.clone()))
            .filter(MediaRecord::id.gt(after))
            .order_by(MediaRecord::id.asc())
            .limit(A_PAGE)
            .select(["id", "owner_id"])
            .get()
            .await?;
        let Some(last) = page.last() else {
            return Ok(found);
        };
        after = last.id;
        let is_last = (page.len() as u64) < A_PAGE;
        let left = without_an_item(&page).await?;
        let mut said = read(&left.keys().copied().collect::<Vec<_>>()).await?;
        for (record, owner) in left {
            match said.remove(&record) {
                Some(Some(media)) if is_old(&media) => {
                    console.line(line(record, &media));
                    found.count += 1;
                    if found.count <= allowed {
                        found.left.push(Left { record, owner });
                    }
                }
                Some(None) => found.unread.push(record),
                // Younger than a day, or gone since its key was read.
                Some(Some(_)) | None => {}
            }
        }
        if is_last {
            return Ok(found);
        }
    }
}

/// Those of `page` that no item belongs to: the owner's key by the record's.
async fn without_an_item(page: &[Keys]) -> laravel::Result<BTreeMap<i64, i64>> {
    let mut left: BTreeMap<i64, i64> = page
        .iter()
        // The key of an owner is kept as JSON: a number is written as it is, and nothing else is an item's.
        .filter_map(|keys| {
            Some((
                keys.id,
                keys.owner_id.parse().ok().filter(|owner| *owner >= SMALLEST_KEY)?,
            ))
        })
        .collect();
    if left.is_empty() {
        return Ok(left);
    }
    // The table and not the model: a rule about which items a screen shows says nothing about which there are.
    let items: Vec<Owner> = db::table(Item::META.table)
        .use_write_connection()
        .filter(Item::owner.is_in(left.values().copied().collect::<Vec<_>>()))
        .select(["owner"])
        .get()
        .await?;
    let there: BTreeSet<i64> = items.into_iter().map(|item| item.owner).collect();
    left.retain(|_, owner| !there.contains(owner));

    Ok(left)
}

/// What the records `keys` say, by their keys: `None` for one that can't be read. One that is gone is not
/// among them.
async fn read(keys: &[i64]) -> laravel::Result<BTreeMap<i64, Option<Media>>> {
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
        Ok(read) => return Ok(read.into_iter().map(|record| (record.id, Some(record.data))).collect()),
        Err(error) if !cant_be_read(&error) => return Err(error),
        // One of them ends the reading of all: each is read by itself then.
        Err(_) => {}
    }
    let mut said = BTreeMap::new();
    for key in keys {
        match records(vec![*key]).await {
            Ok(read) => said.extend(read.into_iter().map(|record| (record.id, Some(record.data)))),
            Err(error) if cant_be_read(&error) => {
                said.insert(*key, None);
            }
            Err(error) => return Err(error),
        }
    }

    Ok(said)
}

/// Whether the database answered, and the answer isn't what a record says.
fn cant_be_read(error: &laravel::Error) -> bool {
    error
        .chain()
        .any(|cause| matches!(cause.downcast_ref(), Some(db::DatabaseError::ColumnDecode { .. })))
}

/// Whether a record is old enough for its upload to be over. One that says it was made in the future, by a
/// clock that has been put back since, is not.
fn is_old(media: &Media) -> bool {
    age(media) >= OLD
}

/// How long ago a record was made, in seconds.
pub(crate) fn age(media: &Media) -> i64 {
    laravel::now()
        .timestamp()
        .as_second()
        .saturating_sub(i64::try_from(media.created_at).unwrap_or(i64::MAX))
}

/// One that is left over, as the command lists it: its key, its age, its size and where its file lies.
fn line(record: i64, media: &Media) -> String {
    let days = age(media) / OLD;

    format!(
        "{record}  {days} {}  {}  {}  {}",
        if days == 1 { "day" } else { "days" },
        intake::in_words(media.size),
        printable(&media.disk),
        printable(&media.original_path)
    )
}

/// `text` without what a terminal would act on.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c })
        .collect()
}

/// Removes those that were found, each by itself, so that one that can't be removed keeps none of the others.
async fn remove(console: &mut Console, found: &Found) -> laravel::Result<u8> {
    let library = laravel::resolve::<MediaLibrary>().await?;
    let (mut removed, mut failed) = (0, found.unread.len());
    for left in &found.left {
        let record = left.record;
        match remove_one(&library, *left).await {
            Ok((Ended::Removed(media, out_of_reach), queued)) => {
                removed += 1;
                if out_of_reach {
                    console.warn(format!(
                        "{record} is removed. Its file is left where it is: its storage is no longer among the \
                         library's."
                    ));
                } else if !queued && let Err(why) = place::remove_files(&media).await {
                    failed += 1;
                    console.error(format!(
                        "{record} is removed, and its file could not be: it is left at {} on {}, and no record names it \
                         any more. {why}",
                        printable(&media.original_path),
                        printable(&media.disk)
                    ));
                }
            }
            Ok((Ended::Gone, _)) => console.info(format!("{record} was removed by someone else meanwhile.")),
            Ok((Ended::NotLeftOver, _)) => console.info(format!("{record} is not left over any more. It stays.")),
            Err(why) => {
                failed += 1;
                console.error(format!("{record} could not be removed: {why}"));
            }
        }
    }
    console.info(format!(
        "{removed} removed. A queue worker takes their files out of the store."
    ));
    if failed > 0 {
        console.error(format!("{failed} failed: see above."));
    }

    Ok(u8::from(failed > 0))
}

/// Removes one, in a transaction of its own, and says whether the removal of its files was queued. The record
/// is held by its key, as a deletion on the screen holds it, and what made it a leftover is asked once more
/// behind that. Spatie's own function then deletes it and queues the removal of its file and of each size.
async fn remove_one(library: &MediaLibrary, left: Left) -> laravel::Result<(Ended, bool)> {
    let queued = Arc::new(AtomicBool::new(false));
    let ended = actor::change_in_turn(None, actor::TAKES, async |transaction: &mut Transaction<'_>| {
        let Some(held) = screen::hold_media(&[left.owner], &[left.record], true).await?.pop() else {
            return Ok(Ended::Gone);
        };
        let item: Option<Owner> = db::table(Item::META.table)
            .filter(Item::owner.eq(left.owner))
            .select(["owner"])
            .first()
            .await?;
        if item.is_some() || !is_old(&held) {
            return Ok(Ended::NotLeftOver);
        }
        let out_of_reach = !screen::out_of_reach(std::slice::from_ref(&held)).await?.is_empty();
        library.delete_media(left.record).await?;
        screen::notes_the_queueing(transaction, &queued).await?;

        Ok(Ended::Removed(Box::new(held), out_of_reach))
    })
    .await?
    .said(|ended, kept| {
        if let Ended::Removed(media, _) = ended {
            tracing::info!(
                media = %left.record,
                disk = %media.disk,
                path = %media.original_path,
                kept,
                "Media: a file that no item belonged to was removed"
            );
        }
    })?;

    Ok((ended, queued.load(Ordering::Acquire)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_a_terminal_acts_on_is_printed() {
        assert_eq!(printable("7/ab/Größe 2.png"), "7/ab/Größe 2.png");
        assert_eq!(
            printable("a\u{1b}[2Kb\r\n\u{9b}c"),
            "a\u{fffd}[2Kb\u{fffd}\u{fffd}\u{fffd}c"
        );
    }
}
