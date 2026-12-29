//! An item goes with its media, whoever deletes the media.
//!
//! Each item of the library owns one media in Spatie's library. The library's own deletion
//! takes both. Anything else that deletes the media leaves an item with no file: Spatie's
//! `media-library:clear` command, or an application's own call of Spatie's library. So the
//! package listens for the event Spatie's library sends when it has deleted a media, at the
//! moment it is sent and so inside the transaction that deletes the media, and removes the
//! item that owned it.
//!
//! The library's own deletion removes its items itself, all of them in one statement, and
//! says so for as long as it has Spatie's library delete their media: the listener then does
//! nothing, and a deletion runs the queries it ran before. An upload that is taken back says
//! nothing of the kind: its item is not there as far as anyone knows, and the listener looks.

use laravel::event::Event;
use otwdesign_admin::Boxes;
use spatie_medialibrary::{MediaEvent, ModelKey};

use crate::item::Item;
use crate::screen::SLUG;
use crate::sizes::OWNER;

/// The name Spatie's library gives the event it sends for a deleted media.
const DELETED: &str = "media.deleted";

tokio::task_local! {
    /// Set while the library's own deletion has Spatie's library delete its items' media.
    static THE_LIBRARY_IS_DELETING: ();
}

/// Runs `deleting`, in which the library deletes the media of items it removes itself.
///
/// What it runs is put on the heap: Spatie's deletion is a deep chain of calls, and kept on
/// the stack beside this mark it ran a program built without optimisation out of stack.
pub(crate) async fn by_the_library<T>(deleting: impl Future<Output = T>) -> T {
    THE_LIBRARY_IS_DELETING.scope((), Box::pin(deleting)).await
}

/// The item whose media was deleted, when the media was an item's: the key the media was
/// owned under, which the item keeps in `owner`.
fn orphaned(event: &MediaEvent) -> Option<i64> {
    if event.name != DELETED || event.media.owner.kind != OWNER {
        return None;
    }
    match event.media.owner.id {
        ModelKey::Integer(id) => Some(id),
        ModelKey::String(_) => None,
    }
}

/// The listener: removes the item a deleted media belonged to, unless the library is deleting
/// it itself. It runs for every event of Spatie's library about a media, and asks the
/// database nothing for any but this one.
pub(crate) async fn the_item_goes_too(event: Event<MediaEvent>) -> laravel::Result<()> {
    let Some(owner) = orphaned(&event) else {
        return Ok(());
    };
    if THE_LIBRARY_IS_DELETING.try_with(|()| ()).is_ok() {
        return Ok(());
    }
    // On the heap, for the same reason as in `by_the_library`: this runs deep inside Spatie's
    // own deletion. A media whose upload has not written its item yet removes nothing here.
    let removed = Box::pin(remove(owner)).await?;
    if removed > 0 {
        tracing::info!(media = %event.media.id, "Media: an item was removed with its media, which was not deleted on the library's screen");
    }

    Ok(())
}

/// Removes the item that owns the media known by `owner`, and has other packages delete what they keep for it. How many
/// there were: one, or none.
async fn remove(owner: i64) -> laravel::Result<u64> {
    let its = || Item::query().filter(Item::owner.eq(owner));
    // The item's key, which only they know it by.
    let known_as: Vec<i64> = if Boxes::is_extended(SLUG).await? {
        its().lock_for_update().pluck(Item::id).await?
    } else {
        Vec::new()
    };
    let removed = its().delete().await?;
    if !known_as.is_empty() {
        Boxes::gone(SLUG, known_as).await?;
    }

    Ok(removed)
}
