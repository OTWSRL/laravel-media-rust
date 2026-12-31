//! Tests that need an application around them and something this crate keeps to itself. The
//! application is the one of `tests/common`, on the database `MEDIA_TEST_DATABASE_URL` names or on
//! SQLite in memory: they run on each of the four, and in the quick check.

// The helpers are written for the tests outside, which know this crate by its name.
#[path = "../tests/common/mod.rs"]
mod common;
mod moving;
mod one_place;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{Account, account_as, bare, driver, enter, files, form, rows, stored_files};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use laravel::container::Inject;
use laravel::db;
use laravel::model::create;
use laravel::prelude::Request;
use laravel::testing::prelude::*;
use otwdesign_admin::{RegistersAdmin, Resource};
use spatie_medialibrary::{Media, MediaLibrary, ModelRef};

use crate::actor::{self, NotNow};
use crate::item::Item;
use crate::jobs::{self, RemoveFile};
use crate::settings::Storage;
use crate::written::{self, Settled};
use crate::{OWNER, place};

/// The host, with a worker's queue in the database: what is queued waits there.
fn queued() -> Application {
    bare().with_env("QUEUE_CONNECTION", "database").create()
}

/// The worker as the README says to start one, until nothing waits.
async fn work(app: &Application) {
    app.command(&format!("{} --stop-when-empty --sleep=0", common::WORKER))
        .await
        .assert_successful();
}

async fn library() -> laravel::Result<Inject<MediaLibrary>> {
    laravel::resolve::<MediaLibrary>().await
}

/// A file as Spatie's library stores and records it for an upload, with no item for it yet.
async fn stored_with_no_item(owner: i64, name: &str) -> laravel::Result<Media> {
    Ok(library()
        .await?
        .add_media_from_bytes(&ModelRef::new(OWNER, owner), name, files::pdf())
        .to_media_collection("file", None)
        .await?)
}

/// An upload's item, kept.
async fn kept(owner: i64, title: &str) -> laravel::Result<Item> {
    create!(Item {
        owner: owner,
        title: title,
        alt: "",
        caption: "",
        description: "",
        file_name: "a-file.pdf",
        mime_type: "application/pdf",
        kind: "document",
        size: 15,
        uploader_id: 1,
        month: 202_612,
    })
    .await
}

/// An upload is taken back whose item is there all the same. The item goes with its record: none is
/// left in the library with no file behind it. And the request removes the file and the sizes a worker
/// has written down since the upload read the record, before any worker runs the removal it queued.
#[laravel::test(app = queued)]
async fn an_upload_that_is_taken_back_takes_along_its_sizes_and_an_item_that_was_kept_after_all(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    let library = library().await?;
    let (ours, theirs) = (written::owner_key(), written::owner_key());
    let media = library
        .add_media_from_bytes(&ModelRef::new(OWNER, ours), "taken-back.png", files::png(400, 300))
        .to_media_collection("medium", None)
        .await?;
    let beside = stored_with_no_item(theirs, "someone-elses.pdf").await?;
    work(&app).await;
    assert_eq!(
        stored_files().await.len(),
        4,
        "the picture, its two sizes, and the other file"
    );
    kept(ours, "Kept, and its answer lost").await?;
    kept(theirs, "Someone else's").await?;

    written::take_back(&library, &media, ours, 1).await;

    let listed: Vec<String> = Item::query().get().await?.into_iter().map(|item| item.title).collect();
    assert_eq!(listed, ["Someone else's"]);
    assert_eq!(rows("media").await, 1, "the record is still there");
    let left = std::slice::from_ref(&beside.original_path);
    assert_eq!(stored_files().await, left);
    assert_eq!(rows("jobs").await, 1, "its removal was not queued as well");
    // Taken back twice, it finds nothing to do and nothing wrong.
    written::take_back(&library, &media, ours, 1).await;
    work(&app).await;
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));
    assert_eq!(stored_files().await, left);

    Ok(())
}

/// Whether nobody may upload any more.
static REFUSES: AtomicBool = AtomicBool::new(false);

fn may_still() -> BoxFuture<'static, laravel::Result<()>> {
    async {
        if REFUSES.load(Ordering::SeqCst) {
            laravel::abort!(403);
        }

        Ok(())
    }
    .boxed()
}

/// The database didn't say whether it kept an upload's item. It is written once more, and that says it: the item that is
/// there is the upload's, one that isn't is made then, and whoever may not upload any more has none.
#[laravel::test(app = queued)]
async fn whether_an_item_is_kept_is_settled_by_writing_it_again() -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    let ours = written::owner_key();
    let its_file = stored_with_no_item(ours, "ours.pdf").await?.id;
    let first = kept(ours, "Kept, and its answer lost").await?;
    let Settled::Kept(found) =
        written::settled(ours, its_file, &|| kept(ours, "Written again").boxed(), &may_still).await
    else {
        panic!("the item is there");
    };
    assert_eq!(
        (found.id, found.title.as_str()),
        (first.id, "Kept, and its answer lost")
    );

    let lost = written::owner_key();
    let its_file = stored_with_no_item(lost, "lost.pdf").await?.id;
    let Settled::Kept(made) =
        written::settled(lost, its_file, &|| kept(lost, "Written again").boxed(), &may_still).await
    else {
        panic!("nothing is in its way");
    };
    assert_eq!(made.owner, lost);
    assert_eq!(rows("media_items").await, 2);

    let theirs = written::owner_key();
    let its_file = stored_with_no_item(theirs, "theirs.pdf").await?.id;
    REFUSES.store(true, Ordering::SeqCst);
    let refused = written::settled(theirs, its_file, &|| kept(theirs, "Written again").boxed(), &may_still).await;
    REFUSES.store(false, Ordering::SeqCst);
    let Settled::NotKept(why) = refused else {
        panic!("it was refused");
    };
    assert_eq!(why.status().as_u16(), 403);
    assert_eq!(rows("media_items").await, 2);

    // It was kept, and somebody deleted it since, with its record and its file: it isn't made again without them.
    let deleted = written::owner_key();
    let its_file = stored_with_no_item(deleted, "deleted.pdf").await?.id;
    let item = kept(deleted, "Deleted since").await?;
    db::table("media_items")
        .filter(db::col("id").eq(item.id))
        .delete()
        .await?;
    library().await?.delete_media(its_file).await?;
    let gone = written::settled(
        deleted,
        its_file,
        &|| kept(deleted, "Written again").boxed(),
        &may_still,
    )
    .await;
    assert!(matches!(gone, Settled::NotKept(_)), "it stays deleted");
    assert_eq!(rows("media_items").await, 2);

    // A database that can't be asked says nothing.
    let away = || async { Err(laravel::Error::msg("the database is away")) }.boxed();
    assert!(matches!(
        written::settled(written::owner_key(), its_file, &away, &may_still).await,
        Settled::NobodyKnows(_)
    ));

    Ok(())
}

/// Its commit is on its way still: whoever writes it again waits for that, at the database, and has what comes of it. SQLite's
/// one writer has no such moment.
#[laravel::test]
async fn an_item_whose_commit_is_on_its_way_is_waited_for() -> laravel::Result<()> {
    if driver() == "sqlite" {
        return Ok(());
    }
    let app = common::on_a_database_of_its_own("media_on_its_way").await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        for is_kept in [true, false] {
            let late = written::owner_key();
            let its_file = stored_with_no_item(late, "late.pdf").await?.id;
            let first = db::transaction(async |_| {
                kept(late, "On its way").await?;
                laravel::task::sleep(1.seconds()).await;
                if !is_kept {
                    laravel::abort!(500, "it never arrived");
                }

                Ok(())
            });
            let again = async {
                laravel::task::sleep(300.milliseconds()).await;

                written::settled(late, its_file, &|| kept(late, "Written again").boxed(), &may_still).await
            };
            let (_, Settled::Kept(item)) = tokio::join!(first, again) else {
                panic!("it is there, or nothing is in its way");
            };
            assert_eq!(item.title, if is_kept { "On its way" } else { "Written again" });
        }

        Ok(())
    })
    .await
}

/// The number of the connection this is asked on, and the words that end it from another one.
async fn how_to_end_this_connection() -> laravel::Result<String> {
    let postgres = driver() == "postgres";
    let asked = if postgres {
        "select pg_backend_pid()::bigint"
    } else {
        "select cast(connection_id() as signed)"
    };
    let number: Option<(i64,)> = db::default_connection()?.query(asked).select_one_as().await?;
    let number = number.expect("a number").0;

    Ok(if postgres {
        format!("select pg_terminate_backend({number})")
    } else {
        format!("kill {number}")
    })
}

/// The second answer can be lost as the first was. A file is taken back only where its item isn't there for sure.
#[laravel::test]
async fn an_item_whose_second_answer_is_lost_too_is_nobody_s_to_take_back() -> laravel::Result<()> {
    if driver() == "sqlite" {
        return Ok(());
    }
    let app = common::on_a_database_of_its_own("media_answers_lost").await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        let ours = written::owner_key();
        let its_file = stored_with_no_item(ours, "ours.pdf").await?.id;
        let (asks, mut asked) = tokio::sync::mpsc::channel::<String>(1);
        let is_cut = Arc::new(tokio::sync::Notify::new());
        let cuts = Arc::clone(&is_cut);
        // It began before the change, so it is in no transaction.
        let other = laravel::task::spawn(async move {
            let words = asked.recv().await.expect("the words");
            db::default_connection()?
                .query(db::AssertSqlSafe(words))
                .unprepared()
                .await?;
            cuts.notify_one();

            Ok::<_, laravel::Error>(())
        });
        // The last thing before the end of the change: from here on only that end can fail.
        let cut_off = || {
            async {
                asks.send(how_to_end_this_connection().await?)
                    .await
                    .expect("it listens");
                is_cut.notified().await;

                Ok(())
            }
            .boxed()
        };
        let settled = written::settled(ours, its_file, &|| kept(ours, "Written again").boxed(), &cut_off).await;
        assert!(matches!(settled, Settled::NobodyKnows(_)), "{settled:?}");
        other.await.expect("it ran")?;

        Ok(())
    })
    .await
}

/// Its file's record stays for as long as the item is on its way: nobody takes that away in between.
#[laravel::test]
async fn the_record_of_a_file_is_held_until_its_item_is_kept() -> laravel::Result<()> {
    if driver() == "sqlite" {
        return Ok(());
    }
    let app = common::on_a_database_of_its_own("media_record_held").await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        let ours = written::owner_key();
        let its_file = stored_with_no_item(ours, "ours.pdf").await?.id;
        let takes_it = async move || {
            let record = db::table("media").filter(db::col("id").eq(its_file));

            record.lock_for_update().no_wait().value::<i64>("id").await
        };
        let (now, tries) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let (is_now, has_tried) = (Arc::clone(&now), Arc::clone(&tries));
        // It began before the change, so it is in no transaction.
        let other = laravel::task::spawn(async move {
            is_now.notified().await;
            let had = takes_it().await;
            has_tried.notify_one();

            had
        });
        let meanwhile = || {
            async {
                now.notify_one();
                tries.notified().await;

                Ok(())
            }
            .boxed()
        };
        let settled = written::settled(ours, its_file, &|| kept(ours, "Written again").boxed(), &meanwhile).await;
        assert!(matches!(settled, Settled::Kept(_)), "{settled:?}");
        let had = other
            .await
            .expect("it ran")
            .map_err(|error| error.to_string().to_lowercase());
        assert!(had.as_ref().is_err_and(|error| error.contains("lock")), "{had:?}");
        assert_eq!(takes_it().await?, Some(its_file), "it is anybody's again");

        Ok(())
    })
    .await
}

/// The removal of a file that an upload left in the store: a worker removes the one file it
/// names, and leaves it when a record names it.
#[laravel::test(app = queued)]
async fn a_removal_that_was_queued_removes_its_one_file_and_none_that_a_record_names(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    let library = library().await?;
    let recorded = stored_with_no_item(written::owner_key(), "recorded.pdf").await?;
    let beside = stored_with_no_item(written::owner_key(), "beside.pdf").await?;
    // What an upload leaves whose record was not kept: its file, and the path that was noted. The
    // database gave the record's key to another upload's record meanwhile, as SQLite does.
    let mut left = beside.clone();
    left.uuid = serde_json::from_str("\"5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedb\"")?;
    left.original_path = format!("{}/{}/left.pdf", beside.id, left.uuid);
    laravel::storage::disk("public")?
        .put(&left.original_path, files::pdf())
        .await?;
    assert_eq!(stored_files().await.len(), 3);

    jobs::remove_later(&library, RemoveFile::of(&recorded)).await?;
    jobs::remove_later(&library, RemoveFile::of(&left)).await?;
    // It waits where Spatie's own removals wait, and carries what names the file and no more.
    let waiting = db::table("jobs").select(["queue", "payload"]).get::<Waiting>().await?;
    assert_eq!(waiting.len(), 2);
    for waiting in &waiting {
        assert_eq!(waiting.queue, library.config.queue_name);
        assert!(waiting.payload.contains("media.remove"), "{}", waiting.payload);
        assert!(!waiting.payload.contains("application/pdf"), "{}", waiting.payload);
    }
    work(&app).await;

    let mut files = stored_files().await;
    files.sort();
    let mut wanted = vec![recorded.original_path.clone(), beside.original_path.clone()];
    wanted.sort();
    assert_eq!(files, wanted);
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));

    // Run again, as a job may be, it finds nothing and fails for nothing.
    jobs::remove_later(&library, RemoveFile::of(&left)).await?;
    work(&app).await;
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));

    Ok(())
}

#[derive(db::FromRow)]
struct Waiting {
    queue: String,
    payload: String,
}

/// `POST {admin}/direct/storage`: hands a form straight to the Media Settings screen's `create`,
/// past the admin's own answer for a screen that adds nothing.
async fn direct_create(request: Request) -> laravel::Result<String> {
    let sent = request.parse::<common::Sent>()?;

    Ok(
        match Storage::<Account>::new().create(&request, &sent.into_values()).await? {
            Ok(id) => format!("added {id}"),
            Err(invalid) => format!("refused {invalid:?}"),
        },
    )
}

fn with_a_way_past_the_admins_answer() -> Application {
    bare()
        .with_services(|app| {
            app.admin().routes(|route| {
                route.post("/direct/storage", direct_create);
            });
        })
        .create()
}

/// The screen's own refusal of a bucket on SQLite, asked with nothing in front of it: the form's
/// other rules come after it, and it says why before it reads what was sent.
#[laravel::test(app = with_a_way_past_the_admins_answer)]
async fn on_sqlite_the_screens_own_door_refuses_a_bucket_whoever_opens_it(app: Application) -> laravel::Result<()> {
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let answered = app
        .post("/admin/direct/storage")
        .with_cookies_from(&adas)
        .form(form(&[("service", "other"), ("bucket", "UPPER")]))
        .await;
    answered.assert_ok();
    let said = answered.text();
    if driver() == "sqlite" {
        assert!(
            said.contains("Nothing was changed.") && said.contains("The site's database is SQLite"),
            "{said}"
        );
    } else {
        // The control: elsewhere the form is read, and refused for its bucket's name.
        assert!(said.contains("A bucket's name is 3 to 63 lowercase letters"), "{said}");
    }
    assert_eq!(rows(place::TABLE).await, 0);

    Ok(())
}

/// A site whose rows are in a file of SQLite's, which waits a twentieth of a second for its one
/// writer: whatever database the other tests run on.
static FOLDER: Mutex<Option<tempfile::TempDir>> = Mutex::new(None);

fn on_a_file_of_sqlites() -> Application {
    let mut folder = FOLDER.lock().unwrap();
    let folder = folder.get_or_insert_with(|| tempfile::tempdir().expect("a folder"));

    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "sqlite")
        .with_env(
            "DATABASE_URL",
            format!(
                "sqlite://{}/busy.sqlite?mode=rwc&busy_timeout=50",
                folder.path().display()
            ),
        )
        .create()
}

/// SQLite lets one writer in at a time. A change that finds another one there waits for as long as it has, however short
/// the connection waits by itself: it is made once the other is through, or ends with nothing changed and is told to try
/// again.
#[laravel::test(app = on_a_file_of_sqlites)]
async fn a_change_waits_for_sqlites_writer_for_as_long_as_it_has(_: Application) -> laravel::Result<()> {
    let tries = Mutex::new(0);
    let counts = async |_: &mut db::Transaction<'_>| {
        *tries.lock().unwrap() += 1;

        Ok(())
    };
    let writer = db::begin().await?;
    let busy = actor::change_in_turn(None, 2, counts)
        .await
        .expect_err("a second writer was let in");
    let why = actor::not_now(&busy);
    assert!(
        matches!(why, Some(NotNow::BeingChanged | NotNow::OutOfTime)),
        "{why:?}: {busy}"
    );
    assert_eq!(*tries.lock().unwrap(), 0, "the change was begun");

    let began = std::time::Instant::now();
    let ends = async {
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;

        writer.rollback().await
    };
    let (ended, made) = tokio::join!(ends, actor::change_in_turn(None, actor::TAKES, counts));
    ended?;
    made?.said(|(), kept| assert_eq!(kept, None))?;
    assert_eq!(*tries.lock().unwrap(), 1);
    assert!(began.elapsed().as_secs() >= 6);
    // The folder is removed with this.
    FOLDER.lock().unwrap().take();

    Ok(())
}
