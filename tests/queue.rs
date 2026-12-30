//! The worker's part, with the queue in the database as an application of several copies has
//! it: an upload leaves work there and resizes nothing, the worker makes the sizes on a queue
//! of their own, and a deleted file's own files go with the worker's next job, whatever else
//! waits; the application's own work goes before the sizes.

mod common;

use std::fmt::{Debug, Write};
use std::sync::{Mutex, Once};

use common::files;
use common::*;
use laravel::testing::prelude::*;
use spatie_medialibrary::{Conversion, ImageProcessor};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Lets a worker take everything that is queued for the library, as the README says to start
/// one, and stop.
async fn work(app: &Application) {
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
}

/// The queue each waiting job is on, oldest first.
async fn waiting() -> Vec<String> {
    laravel::db::table("jobs")
        .order_by("id")
        .pluck("queue")
        .await
        .expect("the jobs")
}

/// Every warning the package logged, as `field=value` pairs.
static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Keeps the package's warnings, for the whole test binary: a job runs on whichever thread
/// takes it.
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
            && *metadata.level() == tracing::Level::WARN
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = String::new();
        event.record(&mut Line(&mut line));
        WARNINGS.lock().unwrap().push(line);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// One test at a time reads the warnings: each has a database of its own, where the first
/// media has the key 1.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Starts keeping the warnings, with none kept so far, for as long as what it returns is held.
async fn keep_the_warnings() -> tokio::sync::MutexGuard<'static, ()> {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| tracing::subscriber::set_global_default(Kept).expect("no other log is installed"));
    let held = ONE_AT_A_TIME.lock().await;
    WARNINGS.lock().unwrap().clear();

    held
}

/// The warnings logged so far that are about the media `id` and say `what`.
fn warned(id: i64, what: &str) -> Vec<String> {
    WARNINGS
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains(&format!("media={id} ")) && line.contains(what))
        .cloned()
        .collect()
}

#[laravel::test(app = queued)]
async fn an_upload_leaves_the_resizing_in_the_queue_and_a_worker_does_it(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    let id = uploaded(&app, &arts, "large.jpg", &files::jpeg_from_a_phone(1600, 1200, 1)).await;
    let media = media_of(id).await.expect("the media");
    // The request stored the picture and queued three sizes. It made none.
    assert_eq!(rows("jobs").await, 3);
    assert_eq!(stored_files().await, std::slice::from_ref(&media.original_path));
    assert!(media.generated_conversions.is_empty());
    assert_eq!(waiting().await, ["media-sizes"; 3]);
    // The library shows the picture meanwhile, with no smaller size to offer.
    let before = page(&app, &arts, "/admin/media").await;
    assert_eq!(before["rows"][0]["file"]["sizes"], serde_json::json!([]));
    // The dialog that chooses a file is told which are on their way.
    let (listed, again) = chosen_from(&app, &arts, id).await;
    assert_eq!(
        listed["sizes_to_come"],
        serde_json::json!(["thumbnail", "medium", "large"])
    );
    assert_eq!(again["sizes"], serde_json::json!([]));

    work(&app).await;

    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);
    let (listed, again) = chosen_from(&app, &arts, id).await;
    assert_eq!(listed["sizes_to_come"], serde_json::Value::Null);
    assert_eq!(again["sizes"].as_array().map(Vec::len), Some(3));
    assert_eq!(again, listed["file"]);
    let media = media_of(id).await.expect("the media");
    assert_eq!(media.generated_conversions.len(), 3);
    assert_eq!(stored_files().await.len(), 4);
    let after = page(&app, &arts, "/admin/media").await;
    let sizes: Vec<(u64, u64)> = after["rows"][0]["file"]["sizes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|size| (size["width"].as_u64().unwrap(), size["height"].as_u64().unwrap()))
        .collect();
    assert_eq!(sizes, [(150, 150), (300, 225), (1024, 768)]);
    for (size, measures) in [
        ("thumbnail", (150, 150)),
        ("medium", (300, 225)),
        ("large", (1024, 768)),
    ] {
        let bytes = stored_bytes(&media.generated_conversions[size]).await;
        assert_eq!(files::measures(&bytes), measures, "{size}");
    }

    Ok(())
}

/// The file `id` as the dialog that chooses one reads it: its row in the list, and the file alone, as it
/// is asked for again.
async fn chosen_from(
    app: &Application,
    session: &laravel::testing::TestResponse,
    id: i64,
) -> (serde_json::Value, serde_json::Value) {
    let read = async |query: &str| {
        let answer = app
            .get(format!("/admin/media/pick{query}"))
            .with_cookies_from(session)
            .await;
        answer.assert_ok();

        answer.json()
    };
    let listed = read("").await;
    let row = listed["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"].as_str() == Some(&id.to_string()))
        .expect("the file's row")
        .clone();

    (row, read(&format!("?id={id}")).await["file"].clone())
}

/// A size is expected for an hour, and only of a picture that is large enough to have it.
#[laravel::test(app = queued)]
async fn a_size_is_said_to_be_on_its_way_for_an_hour_and_only_where_one_is_made(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let mut ids = Vec::new();
    for (name, bytes, to_come) in [
        ("tiny.png", files::png(100, 60), serde_json::Value::Null),
        ("paper.pdf", files::pdf(), serde_json::Value::Null),
        ("small.png", files::png(200, 100), serde_json::json!(["thumbnail"])),
        (
            "some.png",
            files::png(640, 480),
            serde_json::json!(["thumbnail", "medium"]),
        ),
    ] {
        let answer = upload(&app, &arts, name, &bytes).await;
        answer.assert_status(201);
        let row = answer.json()["row"].clone();
        assert_eq!(row["sizes_to_come"], to_come, "{name}, as its upload is answered");
        let id: i64 = row["id"].as_str().unwrap().parse().unwrap();
        let (listed, _) = chosen_from(&app, &arts, id).await;
        assert_eq!(listed["sizes_to_come"], to_come, "{name}, in the list");
        ids.push((id, name, to_come));
    }

    app.travel(59.minutes());
    for (id, name, to_come) in &ids {
        assert_eq!(
            chosen_from(&app, &arts, *id).await.0["sizes_to_come"],
            *to_come,
            "{name}"
        );
    }
    app.travel(2.minutes());
    for (id, name, _) in &ids {
        let (listed, _) = chosen_from(&app, &arts, *id).await;
        assert_eq!(
            listed["sizes_to_come"],
            serde_json::Value::Null,
            "{name}, an hour later"
        );
    }

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_deleted_files_own_files_go_with_the_workers_next_turn(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "medium.png", &files::png(640, 480)).await;
    let kept = uploaded(&app, &arts, "kept.png", &files::png(640, 480)).await;
    work(&app).await;
    assert_eq!(stored_files().await.len(), 6);

    bulk(&app, &arts, "delete", &[id]).await.assert_redirect();
    // The rows are gone at once. The files are the worker's to remove, and one job says which.
    assert!(item(id).await.is_none() && media_of(id).await.is_none());
    assert_eq!(waiting().await, ["media"]);
    assert_eq!(stored_files().await.len(), 6);

    work(&app).await;

    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);
    // Only the other file's own are left.
    let left = stored_files().await;
    let other = media_of(kept).await.expect("the other file's media");
    let mut theirs: Vec<String> = other.generated_conversions.values().cloned().collect();
    theirs.push(other.original_path.clone());
    theirs.sort();
    assert_eq!(left, theirs);

    Ok(())
}

/// Puts everything that waits in the queue there a second time. The framework does that to a job
/// whose insert was kept and whose answer was lost with its connection: it sends the insert again.
async fn queued_twice() -> laravel::Result<()> {
    laravel::db::query!(
        "insert into jobs (queue, payload, attempts, reserved_at, available_at, created_at)
         select queue, payload, attempts, reserved_at, available_at, created_at from jobs"
    )
    .statement()
    .await?;

    Ok(())
}

/// A job that waits twice is done twice, and the second time changes nothing: the sizes are
/// there once, a deleted file's own files are gone, the other file's are not, and nothing failed.
#[laravel::test(app = queued)]
async fn a_job_that_is_queued_twice_does_no_harm(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "medium.png", &files::png(640, 480)).await;
    let kept = uploaded(&app, &arts, "kept.png", &files::png(640, 480)).await;
    assert_eq!(waiting().await.len(), 4);
    queued_twice().await?;
    assert_eq!(waiting().await.len(), 8);

    work(&app).await;

    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));
    let sizes = media_of(kept)
        .await
        .expect("the kept file's media")
        .generated_conversions;
    assert_eq!(sizes.len(), 2);
    let with_both = stored_files().await;
    assert_eq!(with_both.len(), 6);

    bulk(&app, &arts, "delete", &[id]).await.assert_redirect();
    queued_twice().await?;
    assert_eq!(waiting().await, ["media"; 2]);

    work(&app).await;

    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));
    let media = media_of(kept).await.expect("the kept file's media");
    assert_eq!(media.generated_conversions, sizes);
    let mut left: Vec<String> = sizes.into_values().collect();
    left.push(media.original_path.clone());
    left.sort();
    assert_eq!(stored_files().await, left);

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_file_deleted_before_its_sizes_are_made_leaves_nothing_behind(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "gone.jpg", &files::jpeg(640, 480)).await;
    assert_eq!(rows("jobs").await, 2);

    // Deleted while its two sizes are still waiting in the queue.
    bulk(&app, &arts, "delete", &[id]).await.assert_redirect();
    work(&app).await;

    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);
    assert_eq!(rows("media").await, 0);
    assert_eq!(stored_files().await, Vec::<String>::new());

    Ok(())
}

/// The order the worker is told to take the queues in is a list of what waits for what, for the
/// whole application: its own queued work, its mail and its notices, is on `default`. Behind
/// the sizes it would wait for every picture anyone uploads. So the sizes come last: with a
/// dozen of them waiting, a job of the application's own is the worker's next, and a deleted
/// file's removal still goes before both.
#[laravel::test(app = queued)]
async fn the_applications_own_work_is_the_workers_next_job_however_many_sizes_wait(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let arts = enter(&app, "Art").await;
    let eves = enter(&app, "Eve").await;
    let doomed = uploaded(&app, &eves, "doomed.pdf", &files::pdf()).await;
    let path = media_of(doomed).await.expect("the media").original_path;
    // A dozen sizes wait: an author's six pictures, of two sizes each.
    let picture = files::png(320, 200);
    for number in 0..6 {
        uploaded(&app, &arts, &format!("mine-{number}.png"), &picture).await;
    }
    assert_eq!(waiting().await, ["media-sizes"; 12]);
    // A job of the application's own stands in: the two newest jobs there are, put on the
    // queue the application's own work waits on, where they are the last to have arrived.
    let newest: Vec<i64> = laravel::db::table("jobs").order_by("id").pluck("id").await?;
    for id in &newest[10..] {
        laravel::db::table("jobs")
            .filter(laravel::db::col("id").eq(*id))
            .update(laravel::db::values! { queue: "default" })
            .await?;
    }
    assert_eq!(waiting().await[10..], ["default", "default"]);

    // One job, and no more: it is the application's own, and every size still waits.
    app.command(&format!("{WORKER} --max-jobs=1 --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    assert_eq!(
        waiting().await,
        [&["media-sizes"; 10][..], &["default"][..]].concat(),
        "the worker's next job was not the application's own"
    );

    // A file is deleted: its removal is the next job, before the application's own.
    bulk(&app, &eves, "delete", &[doomed]).await.assert_redirect();
    assert!(stored_files().await.contains(&path));
    app.command(&format!("{WORKER} --max-jobs=1 --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    assert!(
        !stored_files().await.contains(&path),
        "the deleted file is still in the store after the worker's next job"
    );
    assert_eq!(waiting().await, [&["media-sizes"; 10][..], &["default"][..]].concat());

    work(&app).await;
    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);

    Ok(())
}

/// The order is written where a site copies it from: the README, the example stack's worker,
/// and the package's own text. Each names the order the tests here run the worker in, and none
/// names the sizes before the application's own work.
#[test]
fn the_order_of_the_queues_is_the_same_wherever_it_is_written() {
    let order = WORKER.split_once("--queue=").expect("the worker's queues").1;
    assert_eq!(order, "media,default,media-sizes");
    for (file, text) in [
        ("README.md", include_str!("../README.md")),
        ("tests/stack/compose.yml", include_str!("stack/compose.yml")),
        ("src/jobs.rs", include_str!("../src/jobs.rs")),
        ("tests/waits/waits.py", include_str!("waits/waits.py")),
    ] {
        assert!(
            text.contains(&format!("--queue={order}")),
            "{file} doesn't name the order"
        );
        let named: Vec<&str> = text
            .match_indices("--queue=")
            .map(|(at, _)| {
                text[at + 8..]
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == ',' || c == '-'))
                    .next()
                    .unwrap_or_default()
            })
            .collect();
        for queues in named {
            assert!(
                queues == order || queues == "media-sizes",
                "{file} names the queues as `{queues}`"
            );
        }
    }
}

/// One person's pictures wait on the queue of the sizes. A file someone deletes meanwhile is
/// gone from the store with the worker's very next job: its removal waits on another queue,
/// which the worker takes first.
#[laravel::test(app = queued)]
async fn a_deleted_files_removal_is_the_workers_next_job_however_many_sizes_wait(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let arts = enter(&app, "Art").await;
    let eves = enter(&app, "Eve").await;
    let doomed = uploaded(&app, &eves, "doomed.pdf", &files::pdf()).await;
    let path = media_of(doomed).await.expect("the media").original_path;
    // Forty sizes wait: an author's twenty pictures, of two sizes each.
    let picture = files::png(320, 200);
    for number in 0..20 {
        uploaded(&app, &arts, &format!("mine-{number}.png"), &picture).await;
    }
    assert_eq!(rows("jobs").await, 40);

    bulk(&app, &eves, "delete", &[doomed]).await.assert_redirect();
    assert!(item(doomed).await.is_none());
    assert!(
        stored_files().await.contains(&path),
        "the file went before the worker ran"
    );
    assert_eq!(rows("jobs").await, 41);

    // One job, and no more.
    app.command(&format!("{WORKER} --max-jobs=1 --stop-when-empty --sleep=0"))
        .await
        .assert_successful();

    assert!(
        !stored_files().await.contains(&path),
        "the deleted file is still in the store after the worker's first job"
    );
    // Every size still waits: none was made before the removal.
    assert_eq!(waiting().await, ["media-sizes"; 40]);
    assert_eq!(stored_files().await.len(), 20);

    work(&app).await;
    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);
    assert_eq!(stored_files().await.len(), 60);

    Ok(())
}

/// A picture whose header is true and whose data no decoder makes a picture of is taken at the
/// door, which reads headers. Its sizes can't be made, now or on any later try: each job ends
/// at once, with a line in the log, and leaves nothing waiting and nothing failed.
#[laravel::test(app = queued)]
async fn a_picture_no_decoder_can_decode_ends_its_jobs_at_once_and_leaves_none_failed(
    app: Application,
) -> laravel::Result<()> {
    let _warnings = keep_the_warnings().await;
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes, sizes) in [
        // A PNG with a true header and no picture in its data.
        ("no-picture.png", files::png_whose_data_is_no_picture(400, 300), 2),
        // A PNG whose data ends before its picture does.
        (
            "short.png",
            files::png_with_data(400, 300, 8, 2, &[0x78, 0x9c, 0x03, 0, 0, 0, 0, 0x01]),
            2,
        ),
        // A JPEG of twelve bits a sample, as libjpeg-turbo writes one: no decoder here reads it.
        ("twelve.jpg", files::fixture("twelve.jpg"), 2),
    ] {
        let id = uploaded(&app, &arts, name, &bytes).await;
        assert_eq!(rows("jobs").await, sizes, "{name}");

        // One pass of a worker that stops when nothing is ready: a job that failed and waits
        // to be tried again would still be in the table.
        work(&app).await;

        assert_eq!(rows("jobs").await, 0, "{name}: a job waits to be tried again");
        assert_eq!(rows("failed_jobs").await, 0, "{name}: a job was kept as failed");
        // The picture stays, as it is, with no sizes; and each size said why once.
        let media = media_of(id).await.expect("the media is still there");
        assert!(media.generated_conversions.is_empty(), "{name}");
        assert_eq!(
            stored_files()
                .await
                .iter()
                .filter(|path| **path == media.original_path)
                .count(),
            1
        );
        let said = warned(media.id, "can't be decoded");
        assert_eq!(said.len() as u64, sizes, "{name}: {said:?}");
        assert!(item(id).await.is_some(), "{name}");
    }

    Ok(())
}

/// A processor that fails as a store or a database that is away fails: with an error that
/// says nothing about the picture.
struct Away;

impl ImageProcessor for Away {
    fn supports(&self, _: &str) -> bool {
        true
    }

    fn convert(&self, _: &[u8], _: &str, _: &Conversion) -> spatie_medialibrary::Result<Vec<u8>> {
        Err(spatie_medialibrary::Error::Io(std::io::Error::other(
            "the store is away",
        )))
    }
}

fn away() -> otwdesign_media::MediaServiceProvider<Account> {
    otwdesign_media::service_provider::<Account>().library(|library| {
        library.image_processor(Away);
    })
}

fn queued_and_away() -> Application {
    host(away()).with_env("QUEUE_CONNECTION", "database").create()
}

/// What may pass is tried again: only a picture that can't be decoded ends its job.
#[laravel::test(app = queued_and_away)]
async fn a_size_that_fails_for_another_reason_is_tried_again(app: Application) -> laravel::Result<()> {
    let _warnings = keep_the_warnings().await;
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "fine.png", &files::png(400, 300)).await;
    let media = media_of(id).await.expect("the media");
    assert_eq!(rows("jobs").await, 2);

    work(&app).await;

    // Both jobs are still there, each tried once and waiting for its next try.
    let attempts: Vec<i64> = laravel::db::table("jobs").order_by("id").pluck("attempts").await?;
    assert_eq!(attempts, [1, 1]);
    assert_eq!(rows("failed_jobs").await, 0);
    assert!(warned(media.id, "can't be decoded").is_empty());

    Ok(())
}

fn in_the_request_and_away() -> Application {
    host(away()).create()
}

/// Where the queue is `sync`, a size is made inside the upload's request, after the file is
/// stored and recorded. When that fails, the file is in the library all the same, and the
/// person is told so: not that the upload failed.
#[laravel::test(app = in_the_request_and_away)]
async fn an_upload_whose_file_is_kept_is_answered_as_kept_when_work_after_it_fails(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    let taken = upload(&app, &arts, "kept.png", &files::png(400, 300)).await;

    assert_eq!(taken.status().as_u16(), 201, "{}", taken.text());
    let id: i64 = taken.json()["row"]["id"].as_str().unwrap().parse().unwrap();
    let media = media_of(id).await.expect("the media");
    assert!(item(id).await.is_some());
    assert_eq!(stored_files().await, std::slice::from_ref(&media.original_path));

    Ok(())
}

/// And a picture that can't be decoded is no failure there either: it is taken, and shown as it is.
#[laravel::test(app = create)]
async fn with_the_sync_queue_a_picture_that_cant_be_decoded_is_taken_like_any_other(
    app: Application,
) -> laravel::Result<()> {
    let _warnings = keep_the_warnings().await;
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    let taken = upload(
        &app,
        &arts,
        "no-picture.png",
        &files::png_whose_data_is_no_picture(400, 300),
    )
    .await;

    assert_eq!(taken.status().as_u16(), 201, "{}", taken.text());
    let list = page(&app, &arts, "/admin/media").await;
    assert_eq!(titles(&list), ["no-picture"]);
    assert_eq!(list["rows"][0]["file"]["sizes"], serde_json::json!([]));
    assert_eq!(rows("failed_jobs").await, 0);

    Ok(())
}

/// Spatie's own console command for clearing media works on Spatie's table and knows nothing of
/// the library's rows. Run against the library's items it removes their files and Spatie's
/// rows, and each item goes with its media: no item is left that has no file.
#[laravel::test(app = queued)]
async fn an_item_goes_with_its_media_when_spaties_own_command_deletes_it(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let cleared = uploaded(&app, &arts, "cleared.pdf", &files::pdf()).await;
    let picture = uploaded(&app, &arts, "cleared.png", &files::png(400, 300)).await;

    app.command("media-library:clear media_item --force")
        .await
        .assert_successful();
    // The items went in the transaction that took their media: before any worker has run.
    assert!(item(cleared).await.is_none() && item(picture).await.is_none());
    assert_eq!(rows("media_items").await, 0);
    work(&app).await;

    assert!(media_of(cleared).await.is_none() && media_of(picture).await.is_none());
    assert_eq!(stored_files().await, Vec::<String>::new());
    assert_eq!(rows("failed_jobs").await, 0);
    let list = page(&app, &arts, "/admin/media?mode=list").await;
    assert_eq!(titles(&list), Vec::<String>::new());

    // One media deleted through Spatie's library by the application's own code, and not through
    // the library's screen: its item goes, and no other.
    let kept = uploaded(&app, &arts, "kept.pdf", &files::pdf()).await;
    let gone = uploaded(&app, &arts, "gone.pdf", &files::pdf()).await;
    let library = laravel::resolve::<spatie_medialibrary::MediaLibrary>().await?;
    library
        .delete_media(media_of(gone).await.expect("the media").id)
        .await
        .map_err(laravel::Error::from)?;
    assert!(item(gone).await.is_none());
    assert!(item(kept).await.is_some() && media_of(kept).await.is_some());

    // A media of the application's own, of another kind of owner that happens to have the key
    // an item has: deleted, it takes no item with it.
    let theirs = library
        .add_media_from_bytes(
            &spatie_medialibrary::ModelRef::new("article", kept),
            "theirs.pdf",
            files::pdf(),
        )
        .to_media_collection("default", None)
        .await
        .map_err(laravel::Error::from)?;
    library.delete_media(theirs.id).await.map_err(laravel::Error::from)?;
    assert!(item(kept).await.is_some() && media_of(kept).await.is_some());

    Ok(())
}
