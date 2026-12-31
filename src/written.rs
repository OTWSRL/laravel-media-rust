//! An upload's file, as Spatie's media library stores it, and how it is taken back when the
//! upload is not kept.
//!
//! Spatie's library adds a file in a transaction of its own: it writes the file's record, then
//! the file itself, and keeps both. This package opens no transaction around that, and holds
//! nothing of the database while the file is on its way to the store: no row and no connection.
//! The library's own row for the file, its item, is written afterwards, in a short transaction
//! that first asks who is sending. So there are two ends an upload can have with its file in
//! the store and no item:
//!
//! - The item is refused or can't be written. Spatie's library answered with the file's record
//!   by then: the record is deleted through Spatie's own function, and the file removed by the
//!   request itself ([`take_back`]). Where the database didn't say whether it kept the item, that
//!   is settled first ([`settled`]).
//! - Spatie's library fails after the file may have been written: the database ended its
//!   transaction while the file was on its way, as a limit on a transaction that is idle does.
//!   It then answers with no record, and its own look for one may fail with it. For that end
//!   the one path it was given is noted ([`NotesThePath`]), and removed ([`the_file_added`]).
//!   When the store does not let it be removed at that moment, a job of this package's own goes
//!   on trying ([`RemoveFile`]).
//!
//! Both remove files with the one function that removes them for a deletion the queue won't
//! take: [`place::remove_files`](crate::place::remove_files).

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use laravel::db;
use spatie_medialibrary::{Error, Media, MediaLibrary, MediaRecord, ModelRef, PathGenerator};

use crate::closed;
use crate::item::Item;
use crate::jobs::{self, RemoveFile};
use crate::{actor, place, screen};

/// The upload a task has in hand while Spatie's library adds its file: whose media it is, and
/// what Spatie's library was asked to write for it, once it has asked where.
struct InHand {
    /// The owner the upload's media is added under: a key made for this upload alone.
    owner: ModelRef,
    asked: Mutex<Option<Media>>,
}

tokio::task_local! {
    /// Set for as long as Spatie's library adds the file of the upload this task runs, and for
    /// no longer. It goes with the task and is in no place a second task can read.
    static IN_HAND: Arc<InHand>;
}

/// The library's path generator: Spatie's own, or the application's, with one thing added.
/// While an upload's file is being added, the path Spatie's library asks about for that
/// upload's media is noted with the upload's own task.
///
/// Who can make a path be noted: whoever may upload, one for each upload, and only for the
/// media of that upload: the one whose owner is the key made for it. What bounds it: one
/// record's worth of text for an upload, and a copy looks at and stores four uploads at once.
/// What releases it: the end of Spatie's adding, however it ends. What it costs an upload that
/// goes well: one copy of the record in memory until then, and no query.
pub(crate) struct NotesThePath(pub(crate) Arc<dyn PathGenerator>);

impl PathGenerator for NotesThePath {
    fn directory(&self, media: &Media) -> String {
        let directory = self.0.directory(media);
        // Outside an upload there is nothing in hand, and nothing is noted.
        let _ = IN_HAND.try_with(|upload| {
            if media.owner != upload.owner {
                return;
            }
            let mut asked = upload.asked.lock().unwrap_or_else(PoisonError::into_inner);
            // The first asking is for the file itself, right before it is written. What is asked
            // afterwards, for a size made inside the request, is about the same record.
            if asked.is_none() {
                let mut noted = media.clone();
                // As Spatie's library puts a new file's path together: the directory, the
                // record's own uuid, the file's name. `tests/refused.rs` holds the two to be the
                // same for a file that was stored.
                noted.original_path = format!("{directory}/{}/{}", media.uuid, media.file_name);
                *asked = Some(noted);
            }
        });

        directory
    }

    fn conversions_directory(&self, media: &Media) -> String {
        self.0.conversions_directory(media)
    }

    /// Spatie's library asks for it right before it writes each of a file's responsive images, and sends no event that
    /// could stop it. So where none may be written it is given no folder: it refuses a path that begins with a slash,
    /// before it writes anything, and its refusal says the path, and so why.
    fn responsive_directory(&self, media: &Media) -> String {
        closed::why_no_size_is_made(media).map_or_else(|| self.0.responsive_directory(media), |why| format!("/{why}"))
    }
}

/// A key for the owner of one upload's media: a number nothing else has, made before anything
/// is asked of the database. Sixty-two bits of a random number; the table of items refuses a
/// second item with the same.
pub(crate) fn owner_key() -> i64 {
    const SIXTY_TWO_BITS: u128 = (1 << 62) - 1;

    loop {
        let key = i64::try_from(laravel::str::uuid().as_u128() & SIXTY_TWO_BITS).unwrap_or(0);
        if key != 0 {
            return key;
        }
    }
}

/// What became of the file Spatie's library was asked to add.
pub(crate) enum Added {
    /// It is stored and recorded.
    Kept(Box<Media>),
    /// It is not: this is why. Nothing of it is in the store that this could remove.
    NotKept(laravel::Error),
}

/// Runs `adding`, in which Spatie's library adds the file of an upload whose media is owned by
/// `owner`, with nothing of this package's around it, and says what became of the file.
///
/// When Spatie's library fails after it asked where the file goes, the file may be in the
/// store with no record. Spatie's library is then asked for the record, with nothing held:
///
/// - It has it, and it is this upload's: the transaction was kept, and what failed came after
///   it, such as a size made inside the request. The file is stored and recorded.
/// - It has none, or one of another upload under a key the database gave out again: the one
///   path it was given is removed from the store. A file that is not there is no error.
/// - It can't be asked: the path is removed all the same. A file left at a public address with
///   nothing that names it is the worse of the two ways to be wrong, and the log says both.
pub(crate) async fn the_file_added(
    library: &MediaLibrary,
    owner: ModelRef,
    adding: impl Future<Output = Result<Media, Error>>,
) -> Added {
    let upload = Arc::new(InHand {
        owner,
        asked: Mutex::new(None),
    });
    let added = IN_HAND.scope(Arc::clone(&upload), adding).await;
    let asked = upload.asked.lock().unwrap_or_else(PoisonError::into_inner).take();
    let failed = match added {
        Ok(media) => {
            // What was noted is what a failed upload would have removed. It is the path the
            // file was written to, unless Spatie's library puts a path together another way
            // than this package was written for: said then, where it is first seen.
            if asked.is_some_and(|asked| asked.original_path != media.original_path) {
                tracing::error!(
                    media = %media.id,
                    "Media: the path noted for an upload is not the path its file was written to. A file whose \
                     upload fails after it was written would be left in the store"
                );
            }

            return Added::Kept(Box::new(media));
        }
        Err(failed) => failed,
    };
    let Some(asked) = asked else {
        // It failed before it asked where the file goes: nothing was written.
        return Added::NotKept(failed.into());
    };
    match library.find(asked.id).await {
        Ok(kept) if is_this_uploads(&kept, &asked) => {
            tracing::warn!(
                media = %kept.id,
                reason = %failed,
                "Media: a file was stored and recorded; work that follows its storing failed"
            );

            return Added::Kept(Box::new(kept));
        }
        Ok(_) | Err(Error::NotFound(_)) => {}
        Err(unasked) => {
            tracing::error!(
                media = %asked.id,
                reason = %unasked,
                "Media: after a file could not be stored, the database could not be asked whether its record was kept. \
                 The file is removed from the store; a record of it that was kept names a file that is gone"
            );
        }
    }
    if let Err(left) = place::remove_files(&asked).await {
        match jobs::remove_later(library, RemoveFile::of(&asked)).await {
            Ok(()) => tracing::warn!(
                disk = %asked.disk,
                path = %asked.original_path,
                reason = %left,
                "Media: a file could not be stored, and what was written of it could not be removed from the store at \
                 this moment: its removal is queued"
            ),
            Err(unqueued) => tracing::error!(
                disk = %asked.disk,
                path = %asked.original_path,
                reason = %left,
                queue = %unqueued,
                "Media: a file could not be stored, and what was written of it could not be removed from the store: it \
                 is left there, at its address, with nothing that names it"
            ),
        }
    }

    Added::NotKept(failed.into())
}

/// Whether the record `found` under a key is the one `asked` was noted for. A database may give
/// a key out again once the transaction that took it is undone, as SQLite does: the record
/// found there may then be another upload's, kept while this one failed. A record is this
/// upload's by its uuid, which Spatie's library makes for each file it adds.
fn is_this_uploads(found: &Media, asked: &Media) -> bool {
    found.uuid == asked.uuid
}

/// What became of an upload's item whose change ended with nobody knowing whether it is kept.
#[derive(Debug)]
pub(crate) enum Settled {
    /// It is there, since then or since now.
    Kept(Box<Item>),
    /// It isn't there and won't be, and why it isn't now.
    NotKept(laravel::Error),
    /// The database couldn't be asked, or didn't say this time either.
    NobodyKnows(laravel::Error),
}

/// Settles whether an upload's item is kept, where the database didn't say it at the end of the
/// change ([`NotKnown`](otwdesign_admin::NotKnown)): that commit may have been made, may never have
/// arrived, and may still be on its way.
///
/// The item is written once more. The table refuses a second item of the same `owner`, so the
/// database itself has this one wait until the first change is over, and then refuses it where the
/// first is there. `may_still` asks whether its sender may, and does so once the item is written:
/// from then on the first isn't there and never will be, whatever is answered. It may have been there,
/// though, and been deleted since. Spatie's record of the file, `media`, went with it then, and no item
/// is made again without its file.
///
/// It waits as long as any change does, and holds nothing afterwards.
pub(crate) async fn settled<'a>(
    owner: i64,
    media: i64,
    writes: &(dyn Fn() -> BoxFuture<'a, laravel::Result<Item>> + Sync),
    may_still: &(dyn Fn() -> BoxFuture<'a, laravel::Result<()>> + Sync),
) -> Settled {
    let is_written = AtomicBool::new(false);
    let again = actor::change_in_turn(None, actor::TAKES, async |_| {
        is_written.store(false, Ordering::Relaxed);
        let item = writes().await?;
        // Read under a lock: MySQL and MariaDB answer any other read as of before the wait.
        let record = MediaRecord::query().filter(MediaRecord::id.eq(media)).shared_lock();
        let may = match record.first().await {
            Ok(Some(_)) => may_still().await,
            Ok(None) => Err(laravel::Error::msg(
                "it was deleted while nobody knew whether it was kept",
            )),
            Err(unasked) => Err(unasked),
        };
        // From here on its end is the commit's to say again.
        is_written.store(may.is_err(), Ordering::Relaxed);

        may.map(|()| item)
    })
    .await
    .and_then(|made| made.said(screen::is_uploaded));
    match again {
        Ok(item) => Settled::Kept(Box::new(item)),
        Err(refused) if is_written.load(Ordering::Relaxed) => Settled::NotKept(refused),
        Err(there) if db::is_unique_violation(&there) => {
            let first = Item::query().filter(Item::owner.eq(owner)).use_write_connection();
            match first.first().await {
                Ok(Some(item)) => {
                    screen::is_uploaded(&item, None);

                    Settled::Kept(Box::new(item))
                }
                Ok(None) => Settled::NobodyKnows(there),
                Err(unasked) => Settled::NobodyKnows(unasked),
            }
        }
        Err(unasked) => Settled::NobodyKnows(unasked),
    }
}

/// How long an upload may take to be taken back, in seconds.
const TAKES_BACK: u16 = 30;

/// Takes back a file that Spatie's library stored and recorded for an upload that is not kept:
/// its sender was refused when the file was written, or the item could not be written. `owner`
/// is the key its media is owned under.
///
/// The record is deleted through Spatie's own function, which also queues the removal of the
/// file and of every size a worker has made of it meanwhile. It is held by its key first, in a
/// transaction that does this and nothing else, as a deletion holds it and for the same reason:
/// see [`screen::hold_media`]. Then, with no transaction open, the file and the sizes the
/// record named while it was held are removed here, by the work that runs to its end, so that
/// they are gone whatever the queue does.
///
/// The deletion is not said to be the library's own. The item was refused or could not be
/// written, as far as this knows. Were it there all the same, the listener for a deleted media
/// would find it, and remove it with the record.
///
/// It waits for longer than a change that somebody asked for: a record that something else holds
/// past that is left without its file, and the log names it.
pub(crate) async fn take_back(library: &MediaLibrary, media: &Media, owner: i64, actor: i64) {
    // What the record names once it is held, kept beside the change's answer: the files go
    // whatever that is.
    let named = Mutex::new(media.clone());
    let deleted = actor::change_in_turn(None, TAKES_BACK, async |_| {
        if let Some(held) = screen::hold_media(&[owner], &[media.id], true).await?.pop() {
            *named.lock().unwrap_or_else(PoisonError::into_inner) = held;
        }
        library.delete_media(media.id).await?;

        Ok(())
    })
    .await
    .and_then(|made| made.said(|(), _| ()));
    match deleted {
        Ok(()) => {}
        // Something else deleted it first, its files with it.
        Err(gone) if matches!(gone.downcast_ref(), Some(Error::NotFound(_))) => {}
        Err(left) => {
            tracing::error!(
                actor = %actor,
                media = %media.id,
                reason = %left,
                "Media: an upload was not kept, and the record Spatie's library made of its file could not be deleted"
            );
        }
    }
    let named = named.into_inner().unwrap_or_else(PoisonError::into_inner);
    if let Err(left) = place::remove_files(&named).await {
        tracing::error!(
            actor = %actor,
            media = %media.id,
            disk = %media.disk,
            reason = %left,
            "Media: an upload was not kept, and its file could not be removed from the store: it is left there, at \
             its address"
        );
    }
}

#[cfg(test)]
mod tests {
    use spatie_medialibrary::DefaultPathGenerator;

    use super::*;

    /// A record as Spatie's library has it when it asks where the file goes: with its key, its
    /// uuid and its name, and no path yet.
    fn record(id: i64, owner: i64, uuid: &str, file_name: &str) -> Media {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "uuid": uuid,
            "owner": { "kind": crate::sizes::OWNER, "id": owner },
            "collection_name": "file",
            "name": "a file",
            "file_name": file_name,
            "mime_type": "application/pdf",
            "disk": "public",
            "conversions_disk": "public",
            "size": 12,
            "order_column": 1,
            "custom_properties": {},
            "manipulations": {},
            "original_path": "",
            "generated_conversions": {},
            "responsive_images": {},
            "placeholders": {},
            "created_at": 1,
            "updated_at": 1,
        }))
        .expect("a record")
    }

    const OURS: &str = "5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedb";
    const THEIRS: &str = "9e9ff609-cff1-4dd8-bcb9-fae339871dab";

    #[tokio::test(flavor = "current_thread")]
    async fn the_path_noted_is_the_first_one_asked_about_for_the_uploads_own_media_and_no_other() {
        let paths = NotesThePath(Arc::new(DefaultPathGenerator::default()));
        let upload = Arc::new(InHand {
            owner: ModelRef::new(crate::sizes::OWNER, 77_i64),
            asked: Mutex::new(None),
        });
        let asked = IN_HAND
            .scope(Arc::clone(&upload), async {
                // Another owner's media is asked about first, as an application's own listener
                // may ask while this upload's file is added: nothing of it is noted.
                assert_eq!(paths.directory(&record(3, 76, THEIRS, "theirs.pdf")), "3");
                assert_eq!(
                    paths.conversions_directory(&record(3, 76, THEIRS, "theirs.pdf")),
                    "3/conversions"
                );
                // Then the upload's own, and once more for a size of it under another name.
                assert_eq!(paths.directory(&record(4, 77, OURS, "ours.pdf")), "4");
                assert_eq!(paths.directory(&record(4, 77, OURS, "ours-thumbnail.pdf")), "4");
                assert_eq!(paths.directory(&record(5, 76, THEIRS, "later.pdf")), "5");

                upload.asked.lock().unwrap().take()
            })
            .await
            .expect("the upload's path was not noted");

        assert_eq!(asked.original_path, format!("4/{OURS}/ours.pdf"));
        assert_eq!((asked.id, asked.disk.as_str()), (4, "public"));
        // Outside an upload nothing is in hand, and asking notes nothing anywhere.
        assert_eq!(paths.directory(&record(4, 77, OURS, "ours.pdf")), "4");
        assert!(IN_HAND.try_with(|_| ()).is_err());
    }

    #[test]
    fn a_record_is_an_uploads_own_by_its_uuid_and_not_by_a_key_the_database_gave_out_again() {
        let asked = record(7, 77, OURS, "ours.pdf");

        assert!(is_this_uploads(&record(7, 77, OURS, "ours.pdf"), &asked));
        // The same key, and even the same owner and name: another upload's record.
        assert!(!is_this_uploads(&record(7, 77, THEIRS, "ours.pdf"), &asked));
        assert!(!is_this_uploads(&record(7, 78, THEIRS, "theirs.pdf"), &asked));
    }

    #[test]
    fn a_key_for_an_uploads_owner_is_a_positive_number_of_at_most_sixty_two_bits() {
        let keys: std::collections::BTreeSet<i64> = (0..2000).map(|_| owner_key()).collect();

        assert_eq!(keys.len(), 2000, "two uploads were given one key");
        assert!(keys.iter().all(|key| *key > 0 && *key < (1 << 62)));
    }
}
