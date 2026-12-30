//! `media:leftovers`: what uploads that were never finished left behind is listed, and removed when asked.
//!
//! A leftover is a record of Spatie's library, for a file of this library, that no item belongs to and that is
//! older than a day. What the command must never take for one is asked here on every database, and that it
//! changes nothing where it isn't told to. What happens when an item arrives while a removal waits for the
//! record, and when two runs meet, takes two connections: `tests/waits/waits.py`. That a killed copy really
//! leaves such a record is `tests/waits/stops.py`'s.

mod common;

use std::sync::{Arc, Mutex};

use common::files;
use common::*;
use laravel::db;
use laravel::event::Event as Sent;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use spatie_medialibrary::{Media, MediaEvent, MediaLibrary, ModelRef};

/// A key as an upload's media is owned under one.
const A_KEY: i64 = 4_611_686_018_000_000_000;

/// The record of a file that Spatie's library stored for an upload that never came to its item, as the
/// `nth` upload of a test.
async fn left(nth: i64) -> laravel::Result<Media> {
    stored(ModelRef::new(otwdesign_media::OWNER, A_KEY + nth), "file").await
}

async fn stored(owner: ModelRef, collection: &str) -> laravel::Result<Media> {
    let library = laravel::resolve::<MediaLibrary>().await?;

    Ok(library
        .add_media_from_bytes(&owner, "left.pdf", files::pdf())
        .to_media_collection(collection, None)
        .await?)
}

/// `count` more records like `media`, written straight into Spatie's table, each owned under a key of its own
/// and with no file of its own. The keys they are owned under.
async fn many_like(media: &Media, count: i64) -> laravel::Result<Vec<i64>> {
    let owners: Vec<i64> = (1..=count).map(|nth| A_KEY + 1_000_000 + nth).collect();
    for some in owners.chunks(50) {
        let rows: Vec<_> = some
            .iter()
            .map(|owner| {
                db::values! {
                    owner_kind: otwdesign_media::OWNER,
                    owner_id: owner.to_string(),
                    collection_name: "file",
                    revision: 1_i64,
                    data: media.clone(),
                }
            })
            .collect();
        db::table("media").insert(rows).await?;
    }

    Ok(owners)
}

/// The items of files whose media are owned under `owners`.
async fn items_of(owners: &[i64]) -> laravel::Result<()> {
    let now = laravel::now().timestamp();
    for some in owners.chunks(50) {
        let rows: Vec<_> = some
            .iter()
            .map(|owner| {
                db::values! {
                    owner: *owner,
                    title: "One of many",
                    alt: "",
                    caption: "",
                    description: "",
                    file_name: "theirs.pdf",
                    mime_type: "application/pdf",
                    kind: "document",
                    size: 1_i64,
                    uploader_id: 1_i64,
                    month: 202_612,
                    created_at: now,
                    updated_at: now,
                }
            })
            .collect();
        db::table("media_items").insert(rows).await?;
    }

    Ok(())
}

/// The keys of Spatie's records, in order.
async fn records() -> Vec<i64> {
    db::table("media")
        .order_by(db::col("id").asc())
        .pluck("id")
        .await
        .expect("the records' keys")
}

/// The worker as the README says to start one, until nothing waits.
async fn work(app: &Application) {
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
}

/// Every statement but those of a transaction's beginning and end, from here on.
fn listened() -> Arc<Mutex<Vec<String>>> {
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let hears = Arc::clone(&heard);
    db::listen(move |query| {
        let sql = query.sql.trim_start().to_lowercase();
        if !["begin", "start", "commit", "rollback", "savepoint", "release", "set"]
            .iter()
            .any(|word| sql.starts_with(word))
        {
            hears.lock().unwrap().push(sql);
        }
    });

    heard
}

/// What is left over is listed with its key, its age, its size and where it lies, on the standard output and
/// alone there: a file with its record, and a record whose file is gone. The files that have their items aren't. It writes nothing and queues nothing,
/// and says so with 0. Told to, it removes what it lists, and a worker takes the files away.
#[laravel::test(app = queued)]
async fn what_is_left_over_is_listed_and_goes_when_it_is_told_to_remove_it(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let photo = uploaded(&app, &arts, "a photo.png", &files::png(400, 300)).await;
    work(&app).await;
    let theirs = stored_files().await;
    let (with_a_file, without_one) = (left(1).await?, left(2).await?);
    laravel::storage::disk("public")?
        .delete(&without_one.original_path)
        .await?;
    let (files_before, records_before) = (stored_files().await, records().await);
    app.travel(3.days());

    let heard = listened();
    let listed = app.command("media:leftovers").await;

    let statements = std::mem::take(&mut *heard.lock().unwrap());
    listed.assert_exit_code(0);
    for media in [&with_a_file, &without_one] {
        listed.assert_output_contains(&format!(
            "{}  3 days  {} B  public  {}",
            media.id,
            files::pdf().len(),
            media.original_path
        ));
    }
    listed.assert_error_output_contains("2 records are left over.");
    assert_eq!(listed.output().lines().count(), 2, "{}", listed.output());
    // One for the records' keys, one for the items, one for what the two that are left say, and one that asks
    // whether there is an item at all.
    assert_eq!(statements.len(), 4, "{statements:#?}");
    assert!(
        statements
            .iter()
            .all(|sql| sql.starts_with("select") && !sql.contains("for update")),
        "{statements:#?}"
    );
    assert_eq!((stored_files().await, records().await), (files_before, records_before));
    assert_eq!(rows("jobs").await, 0);

    let removed = app.command("media:leftovers --delete").await;

    removed.assert_exit_code(0);
    for media in [&with_a_file, &without_one] {
        removed.assert_output_contains(&media.original_path);
    }
    removed.assert_error_output_contains("2 removed.");
    assert_eq!(rows("jobs").await, 2);
    work(&app).await;
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));
    assert_eq!(stored_files().await, theirs);
    let media = media_of(photo).await.expect("the photo's media");
    assert_eq!(records().await, [media.id]);
    for command in ["media:leftovers", "media:leftovers --delete"] {
        let nothing = app.command(command).await;
        nothing.assert_exit_code(0);
        nothing.assert_error_output_contains("Nothing is left over");
    }

    Ok(())
}

/// A record younger than a day may be an upload's on its way, and one that says it was made later than now was
/// made by a clock that has been put back. Neither is listed, and neither is removed.
#[laravel::test(app = queued)]
async fn a_record_younger_than_a_day_is_nobodys_leftover(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
    let media = left(1).await?;
    let made = i64::try_from(media.created_at)?;
    let day = 24 * 60 * 60;

    for (now, is_left) in [
        (made - 7200, false),
        (made, false),
        (made + day - 1, false),
        (made + day, true),
    ] {
        app.travel_to(laravel::time::Timestamp::from_second(now)?);
        let listed = app.command("media:leftovers").await;
        listed.assert_exit_code(0);
        assert_eq!(
            listed.output().contains(&media.original_path),
            is_left,
            "{now}: {}",
            listed.output()
        );
        if !is_left {
            app.command("media:leftovers --delete").await.assert_exit_code(0);
            assert_eq!(records().await.len(), 2, "{now}");
        }
    }

    Ok(())
}

/// Only what this library stored is its to remove: not a record of the application's own models, nor one of a
/// model of theirs that is called `media_item` as well, by its own collection or by a key counted from one.
#[laravel::test(app = queued)]
async fn records_that_are_the_applications_own_are_left_alone(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
    for (kind, owner, collection) in [
        ("post", A_KEY + 1, "file"),
        ("media_item", 7, "file"),
        ("media_item", A_KEY + 2, "scans"),
    ] {
        stored(ModelRef::new(kind, owner), collection).await?;
    }
    stored(ModelRef::new("media_item", "4611686018000000009"), "file").await?;
    let before = (stored_files().await, records().await);
    app.travel(2.days());

    app.command("media:leftovers --delete --at-most 100000")
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("Nothing is left over");

    assert_eq!((stored_files().await, records().await), before);
    assert_eq!(rows("jobs").await, 0);

    Ok(())
}

/// A table of items that was emptied, or put back from an older backup, makes a library's files look left over.
/// So more than a hundred are removed only when it is said how many may go, and by fewer than there are nothing
/// goes at all: not the first hundred either, or a run a day would take the library away.
#[laravel::test(app = queued)]
async fn more_than_a_hundred_are_removed_only_when_told_how_many(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
    let first = left(1).await?;
    many_like(&first, 100).await?;
    app.travel(2.days());
    assert_eq!(records().await.len(), 102);

    for refused in ["media:leftovers --delete", "media:leftovers --delete --at-most 100"] {
        let run = app.command(refused).await;
        run.assert_exit_code(1);
        run.assert_error_output_contains("101 records are left over. Nothing was removed.");
        run.assert_error_output_contains("`media_items`");
        run.assert_error_output_contains("--delete --at-most 101");
        assert_eq!((records().await.len(), rows("jobs").await), (102, 0), "{refused}");
    }
    app.command("media:leftovers").await.assert_exit_code(0);

    let run = app.command("media:leftovers --delete --at-most 101").await;
    run.assert_exit_code(0);
    run.assert_error_output_contains("101 removed.");
    assert_eq!(records().await.len(), 1);

    // A hundred is no more than a hundred.
    let first = left(1).await?;
    many_like(&first, 99).await?;
    app.travel(4.days());
    app.command("media:leftovers --delete").await.assert_exit_code(0);
    assert_eq!(records().await.len(), 1);

    Ok(())
}

/// In a library without one item every file looks left over, so there it asks to be told a number however few
/// there are.
#[laravel::test(app = queued)]
async fn a_library_without_an_item_loses_nothing_without_a_number(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
    let theirs = stored_files().await;
    app.travel(2.days());
    // As when its table is emptied by mistake.
    db::table("media_items").delete().await?;

    app.command("media:leftovers")
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("1 record is left over.")
        .assert_error_output_contains("The library has no item at all.");
    let refused = app.command("media:leftovers --delete").await;
    refused.assert_exit_code(1);
    refused.assert_error_output_contains("1 record is left over. Nothing was removed. The library has no item at all.");
    assert_eq!(
        (rows("media").await, rows("jobs").await, stored_files().await),
        (1, 0, theirs)
    );

    app.command("media:leftovers --delete --at-most 1")
        .await
        .assert_exit_code(0);
    assert_eq!(rows("media").await, 0);

    Ok(())
}

/// Spatie's library, or something of the application's that listens to it, refuses the deletion of one.
fn refusing() -> Application {
    bare()
        .with_env("QUEUE_CONNECTION", "database")
        .with_services(|app| {
            app.events().listen_at_dispatch(async |event: Sent<MediaEvent>| {
                if event.name == "media.deleted" && event.media.file_name == "refused.pdf" {
                    return Err(laravel::Error::msg("the application keeps this one"));
                }

                Ok(())
            });
        })
        .create()
}

/// One that can't be removed and one that can't be read are named and stay as they are; the others go, and the
/// run says that not all of it was done.
#[laravel::test(app = refusing)]
async fn one_that_cant_be_removed_or_read_keeps_none_of_the_others(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let kept = uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
    let kept = media_of(kept).await.expect("the media").id;
    let mut some = Vec::new();
    for nth in 1..=4 {
        some.push(left(nth).await?);
    }
    let [first, mut refused, unread, last] = <[Media; 4]>::try_from(some).expect("four");
    refused.file_name = "refused.pdf".to_owned();
    db::table("media")
        .filter(db::col("id").eq(refused.id))
        .update(db::values! { data: refused.clone() })
        .await?;
    db::table("media")
        .filter(db::col("id").eq(unread.id))
        .update(db::values! { data: serde_json::json!({ "id": "something else" }) })
        .await?;
    app.travel(2.days());

    let listed = app.command("media:leftovers").await;
    listed.assert_exit_code(0);
    listed.assert_error_output_contains(&format!("{} can't be read", unread.id));
    listed.assert_error_output_contains("3 records are left over.");

    let run = app.command("media:leftovers --delete").await;
    run.assert_exit_code(1);
    run.assert_error_output_contains(&format!("{} can't be read", unread.id));
    run.assert_error_output_contains(&format!("{} could not be removed", refused.id));
    run.assert_error_output_contains("2 removed.");
    let there = records().await;
    assert_eq!(there, [kept, refused.id, unread.id]);
    assert!(!there.contains(&first.id) && !there.contains(&last.id));
    // The removal of the two that went, and nothing of the one whose deletion was undone.
    assert_eq!(rows("jobs").await, 2);

    Ok(())
}

/// A file in a bucket whose keys can't be read at this moment is not forgotten: its record is the only thing
/// that names it. One in a bucket that is no longer the library's can be reached by nothing: its record goes,
/// and that the file stays is said.
#[laravel::test(app = queued)]
async fn a_file_whose_bucket_cant_be_used_now_keeps_its_record(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
    let place = planted("theirs", "media", "https://storage.example.com/theirs/media", None).await?;
    let (mut locked, mut gone) = (left(1).await?, left(2).await?);
    for (media, place) in [(&mut locked, place), (&mut gone, place + 1000)] {
        media.disk = format!("media-storage-{place}");
        media.conversions_disk = media.disk.clone();
        db::table("media")
            .filter(db::col("id").eq(media.id))
            .update(db::values! { data: media.clone() })
            .await?;
    }
    app.travel(2.days());

    let run = app.command("media:leftovers --delete").await;

    run.assert_exit_code(1);
    run.assert_error_output_contains(&format!("{} could not be removed", locked.id));
    run.assert_error_output_contains(&format!("{} is removed. Its file is left where it is", gone.id));
    run.assert_error_output_contains("1 removed.");
    let there = records().await;
    assert!(there.contains(&locked.id) && !there.contains(&gone.id), "{there:?}");

    Ok(())
}

/// The table is read a page of a thousand keys at a time: two statements for each, whatever is in it, and what
/// a record says is read only where there is no item for it.
#[laravel::test(app = queued)]
async fn a_large_library_is_read_by_the_page(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let first = uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
    let media = media_of(first).await.expect("the media");
    let owners = many_like(&media, 1499).await?;
    items_of(&owners).await?;
    app.travel(2.days());
    let heard = listened();

    app.command("media:leftovers")
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("Nothing is left over");
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()).len(), 4);

    // One in the second page.
    let last = left(1).await?;
    app.travel(2.days());
    heard.lock().unwrap().clear();
    app.command("media:leftovers")
        .await
        .assert_exit_code(0)
        .assert_output_contains(&last.original_path)
        .assert_error_output_contains("1 record is left over.");
    assert_eq!(heard.lock().unwrap().len(), 6);

    Ok(())
}

/// The queue takes the removal of the files once the record is gone for good, and here it doesn't: its table
/// isn't there. The files would stay at their addresses with nothing that names them, so the command removes
/// them itself. On a server the table's absence ends a test's own transaction, so there it has a database of
/// its own.
#[laravel::test]
async fn files_whose_removal_the_queue_didnt_take_are_removed_by_the_command() -> laravel::Result<()> {
    let without_a_queue = |host: ApplicationBuilder| {
        host.with_env("QUEUE_CONNECTION", "database")
            .with_env("DB_QUEUE_TABLE", "no_such_table")
    };
    let app = if driver() == "sqlite" {
        without_a_queue(bare()).create()
    } else {
        set_up_on_a_database_of_its_own("media_unqueued", without_a_queue).await?
    };
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Art", "author").await?;
        let arts = enter(&app, "Art").await;
        uploaded(&app, &arts, "theirs.pdf", &files::pdf()).await;
        let theirs = stored_files().await;
        let left = left(1).await?;
        app.travel(2.days());

        app.command("media:leftovers --delete")
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("1 removed.");

        assert!(!records().await.contains(&left.id));
        assert_eq!(stored_files().await, theirs);

        Ok(())
    })
    .await
}

/// Where the application reads from a copy of its database, a copy that is behind has the record and not yet its
/// item. The command asks where the application writes.
#[laravel::test]
async fn an_item_that_a_copy_of_the_database_hasnt_heard_of_yet_is_there() -> laravel::Result<()> {
    let folder = tempfile::tempdir()?;
    let file = |name: &str| format!("sqlite://{}?mode=rwc", folder.path().join(name).display());
    let app = host_on(&file("written.sqlite"), otwdesign_media::service_provider::<Account>())
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DB_READ_HOSTS", file("read.sqlite"))
        .create();
    let _disk = app
        .scope(async || {
            app.command("migrate --force").await.assert_exit_code(0);
            let disk = laravel::storage::fake("public")?;
            left(1).await?;
            db::default_connection()?
                .query("vacuum into ?")
                .bind(folder.path().join("read.sqlite").display().to_string())
                .statement()
                .await?;
            items_of(&[A_KEY + 1]).await?;

            Ok::<_, laravel::Error>(disk)
        })
        .await?;
    app.travel(2.days());

    // Another run of the application, which has written nothing itself.
    app.scope(async || {
        assert_eq!(
            (rows("media").await, rows("media_items").await),
            (1, 0),
            "the copy isn't behind"
        );
        app.command("media:leftovers")
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("Nothing is left over");

        Ok(())
    })
    .await
}
