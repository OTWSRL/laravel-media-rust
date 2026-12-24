//! An upload is stored and recorded, or neither.
//!
//! An upload's file is stored by Spatie's media library alone, in Spatie's own transaction, and
//! the library's row for it, its item, is written afterwards, once its sender was asked again.
//! So there are moments at which the file is in the store and the item is not. What becomes of
//! the file when the item is then refused, and when Spatie's library itself fails once the
//! file is written, is asked here, on every database, with the moment made on purpose: the
//! test's host listens for the event Spatie's library sends when a file is added, which is
//! sent after the file is written and before Spatie's transaction is kept.
//!
//! What the database does to a file that is long on its way, and what a sender who hangs up
//! leaves, is asked of the three servers with a store that is slow (`tests/waits/slow.py`).

mod common;

use std::fmt::{Debug, Write};
use std::sync::{Mutex, Once};

use common::files;
use common::*;
use laravel::event::Event as Sent;
use laravel::testing::prelude::*;
use spatie_medialibrary::MediaEvent;
use spatie_permission::HasRoles;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Every warning and error the package logged, as `field=value` pairs.
static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Kept;

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl Subscriber for Kept {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event()
            && metadata.target().starts_with("otwdesign_media")
            && *metadata.level() <= tracing::Level::WARN
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = String::new();
        event.record(&mut Line(&mut line));
        LOGGED.lock().unwrap().push(line);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// The lines logged so far that hold `text`.
fn logged(text: &str) -> Vec<String> {
    LOGGED
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains(text))
        .cloned()
        .collect()
}

/// What the host does when Spatie's library has written a file and not yet kept it, by the
/// title of the file: the tests here run side by side, each with a title of its own.
async fn while_a_file_lies_written(event: Sent<MediaEvent>) -> laravel::Result<()> {
    if event.name != "media.added" {
        return Ok(());
    }
    match event.media.name.as_str() {
        // The sender is made a subscriber, who may not upload.
        "demoted-meanwhile" => {
            let art = Account::query()
                .filter(Account::name.eq("Art"))
                .first()
                .await?
                .expect("the sender");
            art.sync_roles(["subscriber"]).await?;
        }
        // Spatie's library fails after the file was written: its transaction is not kept.
        "fails-once-written" => return Err(laravel::Error::msg("something of the application's failed")),
        _ => {}
    }

    Ok(())
}

/// The host, listening for a file that was added. A worker's queue in the database, so that
/// what an upload queues waits there and nothing but the request itself removes a file.
fn listening() -> Application {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| tracing::subscriber::set_global_default(Kept).expect("no other log is installed"));

    bare()
        .with_env("QUEUE_CONNECTION", "database")
        .with_services(|app| {
            app.events().listen_at_dispatch(while_a_file_lies_written);
        })
        .create()
}

/// The worker as the README says to start one, until nothing waits.
async fn work(app: &Application) {
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
}

/// An upload asks who is sending in a transaction that begins after its file was written. A
/// sender who lost the right to upload while the file was being written is refused, on every
/// database, and nothing of the upload is left: no item, no record of Spatie's, and no file,
/// which the request removes itself while the removal it queued still waits.
#[laravel::test(app = listening)]
async fn an_upload_whose_sender_lost_the_right_while_its_file_was_written_is_refused_and_leaves_nothing(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    // A control: the same sender's file is taken while nothing becomes of them.
    let before = uploaded(&app, &arts, "taken.pdf", &files::pdf()).await;
    let kept = stored_files().await;
    assert_eq!(kept.len(), 1, "{kept:?}");

    // A picture, so that sizes are queued for it; and a file that is none.
    for (name, bytes) in [
        ("demoted-meanwhile.png", files::png(400, 300)),
        ("demoted-meanwhile.pdf", files::pdf()),
    ] {
        // The sender may upload when the request arrives, and when the admin asks again.
        let art = Account::query()
            .filter(Account::name.eq("Art"))
            .first()
            .await?
            .expect("the sender");
        art.sync_roles(["author"]).await?;
        let refused = upload(&app, &arts, name, &bytes).await;

        assert_eq!(refused.status().as_u16(), 403, "{name}: {}", refused.text());
        assert_eq!(rows("media_items").await, 1, "{name}: an item was kept");
        assert_eq!(rows("media").await, 1, "{name}: a record of Spatie's was kept");
        // The file is gone already, by the request's own removal: the worker has not run.
        assert_eq!(stored_files().await, kept, "{name}: a file was left in the store");
        assert!(rows("jobs").await >= 1, "{name}: the removal was not queued as well");
    }
    // What was queued ends with nothing made and nothing failed.
    work(&app).await;
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));
    assert_eq!(stored_files().await, kept, "the worker left a file");
    assert!(item(before).await.is_some(), "the file taken before is gone");
    assert_eq!(logged("could not be removed"), Vec::<String>::new());

    Ok(())
}

/// When Spatie's library fails once the file is written, the upload is answered in its own
/// JSON, with 503 and words to send the file again, and not with the error page; and nothing
/// of it is left.
#[laravel::test(app = listening)]
async fn an_upload_that_fails_once_its_file_was_written_is_told_to_send_it_again_and_leaves_nothing(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes) in [
        ("fails-once-written.png", files::png(400, 300)),
        ("fails-once-written.pdf", files::pdf()),
    ] {
        let failed = upload(&app, &arts, name, &bytes).await;

        assert_eq!(failed.status().as_u16(), 503, "{name}: {}", failed.text());
        assert_eq!(
            failed.json(),
            serde_json::json!({
                "row": null,
                "error": "The file was not stored: the site could not finish storing it. Send it again.",
            }),
            "{name}"
        );
        assert_nothing_stored().await;
    }
    // The same file, sent again when nothing fails, is taken.
    uploaded(&app, &arts, "sent-again.pdf", &files::pdf()).await;
    assert_eq!(stored_files().await.len(), 1);

    Ok(())
}

/// The path that would be removed for an upload that failed is the path Spatie's library
/// writes the file to: the package says so in its log when the two differ, for every upload,
/// and for none here.
#[laravel::test(app = listening)]
async fn the_path_noted_for_an_upload_is_the_path_its_file_is_written_to(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes) in [
        ("a photo.png", files::png(400, 300)),
        ("a-document.pdf", files::pdf()),
        ("Größe 2.jpg", files::jpeg(300, 200)),
    ] {
        let id = uploaded(&app, &arts, name, &bytes).await;
        let media = media_of(id).await.expect("the media");
        assert!(
            stored_files().await.contains(&media.original_path),
            "{name}: {}",
            media.original_path
        );
    }
    assert_eq!(logged("is not the path its file was written to"), Vec::<String>::new());

    Ok(())
}

/// A copy that is killed between Spatie's record of a file and the library's own item leaves
/// the file and the record, and no item. No screen lists it, and Spatie's own command removes
/// it by the record's key: the record at once, the file when the worker has run.
#[laravel::test(app = listening)]
async fn a_file_left_with_a_record_and_no_item_is_removed_by_spaties_own_command(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let kept = uploaded(&app, &arts, "kept.pdf", &files::pdf()).await;
    // What such a copy leaves: a file added through Spatie's library under the library's owner
    // kind and a key that no item has.
    let library = laravel::resolve::<spatie_medialibrary::MediaLibrary>().await?;
    let left = library
        .add_media_from_bytes(
            &spatie_medialibrary::ModelRef::new(otwdesign_media::OWNER, 4_611_686_018_000_000_002_i64),
            "left.pdf",
            files::pdf(),
        )
        .to_media_collection("file", None)
        .await?;
    assert_eq!(stored_files().await.len(), 2);
    // The library lists what has an item, and answers as ever.
    let list = page(&app, &arts, "/admin/media?mode=list").await;
    assert_eq!(titles(&list), ["kept"]);

    app.command(&format!("media-library:clear media_item --ids {} --force", left.id))
        .await
        .assert_successful();
    work(&app).await;

    assert!(library.find(left.id).await.is_err(), "the record is still there");
    let kept_media = media_of(kept).await.expect("the other file's media");
    assert_eq!(stored_files().await, [kept_media.original_path]);
    assert!(item(kept).await.is_some());
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));

    Ok(())
}
