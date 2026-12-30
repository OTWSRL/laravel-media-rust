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
use std::sync::{Arc, Mutex, Once};

use common::files;
use common::*;
use laravel::event::Event as Sent;
use laravel::testing::prelude::*;
use spatie_medialibrary::{DefaultPathGenerator, MediaEvent, MediaLibrary, ModelRef};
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

/// The files a sweep of Spatie's is run over are given a folder of the library's own.
fn in_a_folder_of_the_librarys_own() -> Application {
    let paths = DefaultPathGenerator {
        prefix: "library".into(),
    };

    host(otwdesign_media::service_provider::<Account>().path_generator(paths)).create()
}

/// A file that Spatie's library stored and recorded for an upload that never came to its item.
async fn left_with_a_record() -> laravel::Result<spatie_medialibrary::Media> {
    let library = laravel::resolve::<MediaLibrary>().await?;
    let owner = ModelRef::new(otwdesign_media::OWNER, 4_611_686_018_000_000_002_i64);

    Ok(library
        .add_media_from_bytes(&owner, "left.pdf", files::pdf())
        .to_media_collection("file", None)
        .await?)
}

/// Puts a file straight into the store, with nothing that names it.
async fn put(path: &str) -> laravel::Result<String> {
    laravel::storage::disk("public")?.put(path, files::pdf()).await?;

    Ok(path.to_owned())
}

/// What is in the store now and wasn't among `before`, and what was and isn't.
async fn moved_since(before: &[String]) -> (Vec<String>, Vec<String>) {
    let now = stored_files().await;
    let missing = |from: &[String], of: &[String]| from.iter().filter(|file| !of.contains(file)).cloned().collect();

    (missing(&now, before), missing(before, &now))
}

/// Files that no record names go by Spatie's own sweep, in a folder that holds the library's
/// files and nothing else: the picture's own file and its sizes stay, a file whose record has no
/// item stays, and what lies outside the folder isn't looked at. With `--dry-run` nothing goes.
#[laravel::test(app = in_a_folder_of_the_librarys_own)]
async fn spaties_sweep_removes_what_no_record_names_from_a_folder_of_the_librarys_own(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    uploaded(&app, &arts, "a photo.png", &files::png(400, 300)).await;
    left_with_a_record().await?;
    let named = stored_files().await;
    assert_eq!(named.len(), 4, "{named:?}");
    assert!(named.iter().all(|file| file.starts_with("library/")), "{named:?}");
    // What an upload leaves that is cut before its record is kept, and a worker that is cut
    // before it wrote a size down; and, outside the folder, a file from before it was set and a
    // file of somebody else's.
    let cut = put("library/99/0c5b/cut.pdf").await?;
    let size = put("library/1/conversions/0c5b/a-photo-medium.png").await?;
    for outside in ["7/0c5b/from-before.pdf", "librarys-neighbour/theirs.pdf", "theirs.pdf"] {
        put(outside).await?;
    }
    let before = stored_files().await;

    app.command("media-library:clean public --exclusive-prefix=library --dry-run --force")
        .await
        .assert_successful();
    assert_eq!(moved_since(&before).await, (vec![], vec![]));
    app.command("media-library:clean public --exclusive-prefix=library --force")
        .await
        .assert_successful();

    let (came, mut went) = moved_since(&before).await;
    went.sort();
    assert_eq!((came, went), (vec![], vec![size, cut]));

    Ok(())
}

/// As the library comes its files have no such folder. The sweep takes no empty prefix and no
/// name for the top of the disk, and goes over one record's folder at a time.
#[laravel::test(app = create)]
async fn as_the_library_comes_spaties_sweep_goes_over_one_records_folder_at_a_time(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "a photo.png", &files::png(400, 300)).await;
    let media = media_of(id).await.expect("the media");
    let (here, elsewhere) = (
        put(&format!("{}/0c5b/cut.pdf", media.id)).await?,
        put("99/0c5b/cut.pdf").await?,
    );
    let before = stored_files().await;
    assert_eq!(before.len(), 5, "{before:?}");

    for refused in ["", ".", "/", "./"] {
        app.command(&format!(
            "media-library:clean public --exclusive-prefix={refused} --force"
        ))
        .await
        .assert_failed();
    }
    app.command("media-library:clean public --exclusive-prefix=* --force")
        .await;
    assert_eq!(moved_since(&before).await, (vec![], vec![]));
    app.command(&format!(
        "media-library:clean public --exclusive-prefix={} --force",
        media.id
    ))
    .await
    .assert_successful();
    assert_eq!(moved_since(&before).await, (vec![], vec![here]));
    assert!(stored_files().await.contains(&elsewhere));

    Ok(())
}

/// Spatie's sweep doesn't ask how old a file is. An upload whose file is written and whose record
/// isn't kept yet loses its file to it, and is answered as done: the README says to stop the site
/// first. It takes two connections, so SQLite in memory has no such moment.
#[laravel::test]
async fn spaties_sweep_removes_the_file_of_an_upload_on_its_way() -> laravel::Result<()> {
    if driver() == "sqlite" {
        eprintln!("One connection here: this test runs on PostgreSQL, MySQL and MariaDB.");
        return Ok(());
    }
    let (written, may_go_on) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    let (says, waits) = (Arc::clone(&written), Arc::clone(&may_go_on));
    let app = set_up_on_a_database_of_its_own("media_swept", |host| {
        host.with_services(move |app| {
            app.events().listen_at_dispatch(move |event: Sent<MediaEvent>| {
                let (says, waits) = (Arc::clone(&says), Arc::clone(&waits));
                async move {
                    if event.name == "media.added" {
                        says.notify_one();
                        waits.notified().await;
                    }

                    Ok(())
                }
            });
        })
    })
    .await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Art", "author").await?;
        let arts = enter(&app, "Art").await;
        let sweep = async {
            written.notified().await;
            let [file] = &stored_files().await[..] else {
                panic!("the file isn't written: nothing was tested");
            };
            let folder = file.split('/').next().expect("a folder");
            app.command(&format!(
                "media-library:clean public --exclusive-prefix={folder} --force"
            ))
            .await
            .assert_successful();
            assert_eq!(stored_files().await, Vec::<String>::new());
            may_go_on.notify_one();
        };
        let pdf = files::pdf();
        let (answer, ()) = tokio::join!(upload(&app, &arts, "on-its-way.pdf", &pdf), sweep);

        assert_eq!(answer.status().as_u16(), 201, "{}", answer.text());
        assert_eq!((rows("media_items").await, rows("media").await), (1, 1));
        assert_eq!(stored_files().await, Vec::<String>::new());

        Ok(())
    })
    .await
}
