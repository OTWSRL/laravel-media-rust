//! What others do between the steps of one file that `media:move` moves, and a run that ends at each of them.
//!
//! The run is the real one. It says each step it has reached, and there the test has somebody else come: whoever
//! deletes the file, saves its title, makes a size of it, or is a second run. A run that ends is one whose work is
//! dropped there, with nothing it could do any more, as when it is killed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::Value;

use super::common::log::{keep_the_log, logged};
use super::common::two_storages::*;
use super::common::{
    account_as, bare, bulk, driver, enter, files, item, media_of, page, rows, save, set_up_on_a_database_of_its_own,
    uploaded,
};
use super::{library, work};
use crate::claim::{Lost, Meanwhile, Run, Step, Taken};
use crate::copying::{NotCopied, Why};
use crate::elsewhere::Elsewhere;
use crate::jobs::{self, RemoveCopies};
use crate::moving::{self, Between, Disks, Ended, Stays, Stops};
use crate::place::AtThisMoment;
use crate::removing::{self, Keeps};

/// The two storages, one picture at the old one with no size made of it yet, and new files going to the new one.
struct Site {
    app: Application,
    ada: Arc<TestResponse>,
    photo: i64,
    _folders: Folders,
}

async fn site(app: &Application) -> laravel::Result<Site> {
    let folders = folders()?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = Arc::new(enter(app, "Ada").await);
    let photo = uploaded(app, &ada, "a photo.png", &files::png(400, 300)).await;
    new_files_go_to_public(false).await?;

    Ok(Site {
        app: app.clone(),
        ada,
        photo,
        _folders: folders,
    })
}

async fn from_to(from: &str) -> laravel::Result<Between> {
    let to = AtThisMoment::read().await?.new_files_go(&*library().await?).await?;

    Ok(Between::new(from.to_owned(), to))
}

/// A run whose claims last for `lasts` seconds.
fn run(lasts: i64) -> Run {
    Run::with_claims_of(lasts, Duration::from_secs(60), 0)
}

async fn moves(run: &Run, item: i64) -> laravel::Result<Ended> {
    let media = media_of(item).await.expect("the record");

    moving::moves(run, &mut from_to("public").await?, &media).await
}

async fn removes(run: &Run, item: i64) -> laravel::Result<removing::Ended> {
    let media = media_of(item).await.expect("the record");

    removing::removes_old(run, &mut from_to("public").await?, &media).await
}

fn is_moved(ended: &Ended, files: u64) -> bool {
    matches!(ended, Ended::Moved { copied, without, .. } if *copied == files && without.is_empty())
}

/// Somebody who comes once, when `step` is reached for the first time.
fn once_at<F>(step: Step, comes: impl Fn() -> F + Send + Sync + 'static) -> (Meanwhile, Arc<AtomicUsize>)
where
    F: Future<Output = ()> + Send + 'static,
{
    let came = Arc::new(AtomicUsize::new(0));
    let counts = Arc::clone(&came);
    let meanwhile: Meanwhile = Arc::new(move |reached| -> BoxFuture<'static, ()> {
        let first = reached == step
            && counts
                .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok();
        if first {
            comes().boxed()
        } else {
            std::future::ready(()).boxed()
        }
    });

    (meanwhile, came)
}

/// Runs `work`, a run that is told the step it reaches, and drops it when it reaches `step`: nothing of it is
/// done from there on.
async fn killed_at<T>(step: Step, run: Run, work: impl AsyncFnOnce(&Run) -> laravel::Result<T>) {
    let (reached, mut reaches) = tokio::sync::mpsc::unbounded_channel();
    let run = run.meeting(Arc::new(move |now| {
        if now == step {
            let _ = reached.send(());
            return std::future::pending().boxed();
        }

        std::future::ready(()).boxed()
    }));
    tokio::select! {
        ended = work(&run) => panic!("it ended before {step:?}: {}", ended.is_ok()),
        it = reaches.recv() => assert!(it.is_some()),
    }
}

/// The site as people see it: the picture is shown from `disk`, and the file is there.
async fn is_shown_from(site: &Site, disk: &str) {
    let media = media_of(site.photo).await.expect("the picture's record");
    assert_eq!(media.disk, disk);
    for path in paths(&media) {
        assert!(at(disk).await.contains(&path), "{path} is not at {disk}");
    }
    let listed = page(&site.app, &site.ada, "/admin/media").await.to_string();
    let folder = if disk == "public" { "/storage/" } else { "/archive/" };
    assert!(listed.contains(folder), "{listed}");
}

/// Nothing is left of the picture: no file at either place, no record, no item, no work that failed.
async fn nothing_is_left(when: &str) {
    assert_eq!(
        (at("public").await, at("archive").await),
        (Vec::new(), Vec::new()),
        "{when}"
    );
    assert_eq!((rows("media").await, rows("media_items").await), (0, 0), "{when}");
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0), "{when}");
}

/// The sizes a worker would make are made.
async fn sizes_are_made(site: &Site) {
    work(&site.app).await;
}

/// A run ends at each of its steps. The picture is shown all the while from where its record says, and the file is
/// there. The next run leaves the file alone for as long as the claim lasts, and then does what is left to do.
#[laravel::test(app = two_storages)]
async fn a_run_that_ends_at_any_step_leaves_a_picture_that_is_shown_and_the_next_goes_on(
    app: Application,
) -> laravel::Result<()> {
    let site = site(&app).await?;
    sizes_are_made(&site).await;
    for step in [Step::Claimed, Step::Copied] {
        let before = crate::claim::now();
        killed_at(step, run(180), async |run| moves(run, site.photo).await).await;
        let claimed_in = before..=crate::claim::now();
        is_shown_from(&site, "public").await;
        let said = elsewhere(site.photo).await.expect("it says where the copies lie");
        let named: Vec<&str> = said["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect();
        assert_eq!(named.len(), 3, "{step:?}: {said}");
        let until = said["claim"]["until"].as_i64().unwrap();
        assert!(
            claimed_in.contains(&(until - 180)),
            "{step:?}: until {until}, claimed in {claimed_in:?}"
        );
        for path in at("archive").await {
            assert!(named.contains(&path.as_str()), "{step:?}: nobody knows of {path}");
        }

        let next = moves(&run(180), site.photo).await?;

        assert!(matches!(next, Ended::Held(_)), "{step:?}: {next:?}");
        app.travel(181.seconds());
    }
    assert_eq!(at("archive").await.len(), 3, "the second run had copied them");

    killed_at(Step::TurnedOver, run(180), async |run| moves(run, site.photo).await).await;

    is_shown_from(&site, "archive").await;
    let said = elsewhere(site.photo).await.expect("the old files are named");
    assert_eq!(said["claim"], Value::Null, "a picture that is moved is held still");
    assert_eq!(moves(&run(180), site.photo).await?, Ended::NothingToDo);

    killed_at(Step::Checked, run(180), async |run| removes(run, site.photo).await).await;
    is_shown_from(&site, "archive").await;
    assert_eq!(at("public").await.len(), 3);
    assert!(matches!(
        removes(&run(180), site.photo).await?,
        removing::Ended::Held(_)
    ));
    app.travel(181.seconds());

    killed_at(Step::Removed, run(180), async |run| removes(run, site.photo).await).await;
    is_shown_from(&site, "archive").await;
    assert_eq!(at("public").await.len(), 0);
    assert!(elsewhere(site.photo).await.is_some());
    app.travel(181.seconds());
    assert_eq!(removes(&run(180), site.photo).await?, removing::Ended::Removed(3, None));
    assert!(elsewhere(site.photo).await.is_none());
    is_shown_from(&site, "archive").await;

    Ok(())
}

/// The picture is deleted at each step of a run that goes on. The run notices, and whatever it wrote is gone as
/// well, whichever of the two is the last to do something.
#[laravel::test(app = two_storages)]
async fn a_picture_that_is_deleted_while_it_is_moved_leaves_nothing_at_either_place(
    app: Application,
) -> laravel::Result<()> {
    let mut site = site(&app).await?;
    for step in [
        Step::Claimed,
        Step::Copied,
        Step::TurnedOver,
        Step::Checked,
        Step::Removed,
    ] {
        for a_worker_is_quick in [true, false] {
            let when = format!("{step:?}, {a_worker_is_quick}");
            if rows("media_items").await == 0 {
                site.photo = another(&site).await?;
            }
            sizes_are_made(&site).await;
            let deletes = {
                let (app, ada, photo) = (app.clone(), Arc::clone(&site.ada), site.photo);
                move || {
                    let (app, ada) = (app.clone(), Arc::clone(&ada));
                    async move {
                        bulk(&app, &ada, "delete", &[photo]).await.assert_redirect();
                        assert_eq!(rows("media").await, 0, "it was not deleted");
                        if a_worker_is_quick {
                            work(&app).await;
                        }
                    }
                }
            };
            let (meanwhile, came) = once_at(step, deletes);
            let removal = matches!(step, Step::Checked | Step::Removed);
            if removal {
                assert!(is_moved(&moves(&run(180), site.photo).await?, 3), "{when}");
                let ended = removes(&run(180).meeting(meanwhile), site.photo).await?;
                assert!(matches!(ended, removing::Ended::Removed(3, None)), "{when}: {ended:?}");
            } else {
                let ended = moves(&run(180).meeting(meanwhile), site.photo).await?;
                if step == Step::TurnedOver {
                    assert!(is_moved(&ended, 3), "{when}: {ended:?}");
                } else {
                    assert_eq!(ended, Ended::Gone, "{when}");
                }
            }
            assert_eq!(came.load(Ordering::SeqCst), 1, "{when}");
            work(&app).await;
            // Once more when the claim it had would be over: nothing is there then, and it is no error.
            app.travel(200.seconds());
            work(&app).await;
            nothing_is_left(&when).await;
        }
    }

    Ok(())
}

async fn another(site: &Site) -> laravel::Result<i64> {
    new_files_go_to_public(true).await?;
    let photo = uploaded(&site.app, &site.ada, "another photo.png", &files::png(400, 300)).await;
    new_files_go_to_public(false).await?;

    Ok(photo)
}

/// The worst case of a deletion: the run was killed before it could notice, and what it had written last came
/// after a worker had removed the copies. The worker removes them once more when the run's claim is over.
#[laravel::test(app = two_storages)]
async fn what_a_killed_run_wrote_of_a_picture_that_was_deleted_goes_when_its_claim_is_over(
    app: Application,
) -> laravel::Result<()> {
    let site = site(&app).await?;
    sizes_are_made(&site).await;
    killed_at(Step::Claimed, run(180), async |run| moves(run, site.photo).await).await;
    let media = media_of(site.photo).await.unwrap();
    bulk(&app, &site.ada, "delete", &[site.photo]).await.assert_redirect();
    work(&app).await;
    assert_eq!(rows("jobs").await, 1, "nothing waits for the end of the claim");
    // The last request of the run that is gone arrives now.
    laravel::storage::disk("archive")?
        .put(&media.original_path, "late")
        .await?;
    work(&app).await;
    assert_eq!(at("archive").await.len(), 1, "it was removed too early for this test");

    app.travel(181.seconds());
    work(&app).await;

    nothing_is_left("after the claim").await;

    Ok(())
}

/// The host with the two storages, and no worker: what is queued is done at once, whenever it was to be done.
fn two_storages_and_no_worker() -> Application {
    with_two_storages(bare()).with_env("QUEUE_CONNECTION", "sync").create()
}

/// The same where nothing removes them later. The log says where what the run wrote would lie, and Spatie's sweep over
/// that folder lists it and removes it, as the README tells.
#[laravel::test(app = two_storages_and_no_worker)]
async fn what_a_killed_run_wrote_is_named_in_the_log_where_nothing_can_remove_it_later(
    app: Application,
) -> laravel::Result<()> {
    keep_the_log();
    let site = site(&app).await?;
    let media = media_of(site.photo).await.unwrap();
    killed_at(Step::Claimed, run(180), async |run| moves(run, site.photo).await).await;
    bulk(&app, &site.ada, "delete", &[site.photo]).await.assert_redirect();
    laravel::storage::disk("archive")?
        .put(&media.original_path, "late")
        .await?;

    let said: Vec<String> = logged()
        .into_iter()
        .filter(|line| line.contains(&media.original_path) && line.contains("a copy may be left at the new storage"))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains(&format!("media={} ", media.id)) && said[0].contains("\"archive\""),
        "{said:?}"
    );
    let sweep = format!("media-library:clean archive --exclusive-prefix {}", media.id);
    let listed = app.command(&format!("{sweep} --dry-run --force")).await;
    listed.assert_successful().assert_output_contains(&media.original_path);
    assert_eq!(at("archive").await.len(), 1, "a dry run removed it");
    app.command(&format!("{sweep} --force")).await.assert_successful();
    nothing_is_left("after the sweep").await;

    Ok(())
}

/// What is saved, made or renamed while the files are on their way is not lost: a title is kept, a size that was
/// made meanwhile is copied as well, and a file that got another name is copied under that one.
#[laravel::test(app = two_storages)]
async fn what_others_change_while_a_picture_is_moved_is_kept_and_moved_as_well(
    app: Application,
) -> laravel::Result<()> {
    let mut site = site(&app).await?;
    for step in [Step::Claimed, Step::Copied] {
        if step == Step::Copied {
            site.photo = another(&site).await?;
        }
        let photo = site.photo;
        let id = media_of(photo).await.unwrap().id;
        let changes = {
            let (app, ada) = (app.clone(), Arc::clone(&site.ada));
            move || {
                let (app, ada) = (app.clone(), Arc::clone(&ada));
                async move {
                    save(&app, &ada, photo, &[("title", "Saved meanwhile"), ("alt", "A photo")])
                        .await
                        .assert_redirect();
                    work(&app).await;
                    library()
                        .await
                        .unwrap()
                        .rename_media(id, "renamed.png")
                        .await
                        .expect("it is renamed");
                }
            }
        };
        let (meanwhile, came) = once_at(step, changes);

        let ended = moves(&run(180).meeting(meanwhile), photo).await?;

        assert_eq!(came.load(Ordering::SeqCst), 1);
        assert!(matches!(ended, Ended::Moved { .. }), "{step:?}: {ended:?}");
        assert_eq!(item(photo).await.unwrap().title, "Saved meanwhile");
        let media = media_of(photo).await.unwrap();
        assert_eq!(media.name, "Saved meanwhile", "{step:?}");
        assert!(
            media.original_path.ends_with("/renamed.png"),
            "{step:?}: {}",
            media.original_path
        );
        assert_eq!(paths(&media).len(), 3, "{step:?}: a size that was made is lost");
        is_shown_from(&site, "archive").await;
        work(&app).await;
        assert_eq!(rows("failed_jobs").await, 0);
        // What was copied under the first name is no file of the record's: it is named as left over, and goes
        // with the old ones.
        assert!(matches!(
            removes(&run(180), photo).await?,
            removing::Ended::Removed(_, None)
        ));
        assert!(elsewhere(photo).await.is_none());
        is_shown_from(&site, "archive").await;
    }
    let mut shown = Vec::new();
    for item in crate::Item::query().get().await? {
        shown.extend(paths(&media_of(item.id).await.unwrap()));
    }
    shown.sort();
    assert_eq!((at("public").await, at("archive").await), (Vec::new(), shown));

    Ok(())
}

/// A size whose job had begun before the picture was turned over is not lost: Spatie's library sees that the
/// picture lies elsewhere by now, and the job makes the size there.
#[laravel::test(app = two_storages)]
async fn a_size_that_is_made_after_a_picture_was_moved_is_made_at_the_new_place(
    app: Application,
) -> laravel::Result<()> {
    let site = site(&app).await?;
    assert!(is_moved(&moves(&run(180), site.photo).await?, 1));

    sizes_are_made(&site).await;

    let media = media_of(site.photo).await.unwrap();
    assert_eq!((paths(&media).len(), at("public").await.len()), (3, 1));
    assert_eq!(at("archive").await, paths(&media));

    Ok(())
}

/// Somebody has new files go elsewhere while the command runs. It moves nothing more to where they went before, and removes
/// nothing at the storage they go to now.
#[laravel::test(app = two_storages)]
async fn nothing_goes_where_new_files_do_not_go_any_more(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    let mut between = from_to("public").await?;
    let media = media_of(site.photo).await.expect("the record");
    let elsewhere = Stops::NewFilesGoElsewhere("public".to_owned());
    new_files_go_to_public(true).await?;

    let ended = moving::moves(&run(180), &mut between, &media).await?;

    assert_eq!(ended, Ended::Stops(elsewhere.clone()));
    assert!(at("archive").await.is_empty());
    is_shown_from(&site, "public").await;

    // The same of the old files, once the picture was moved.
    new_files_go_to_public(false).await?;
    assert!(is_moved(&moving::moves(&run(180), &mut between, &media).await?, 1));
    new_files_go_to_public(true).await?;
    let media = media_of(site.photo).await.expect("the record");

    let ended = removing::removes_old(&run(180), &mut between, &media).await?;

    assert_eq!(ended, removing::Ended::Stops(elsewhere));
    assert!(at("public").await.contains(&media.original_path));

    Ok(())
}

/// The last look before old files go has no storage to ask for one of them. What nobody looked at counts as not there:
/// without the file itself nothing is removed, and without a size that size's old file stays.
#[laravel::test(app = two_storages)]
async fn an_old_file_stays_when_the_storage_of_the_new_one_was_not_asked(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    sizes_are_made(&site).await;
    let (run, mut between) = (run(180), from_to("public").await?);
    assert!(is_moved(&moves(&run, site.photo).await?, 3));
    let media = media_of(site.photo).await.expect("the record");
    let said = Elsewhere::of(&media)?;
    let looked = between.looks().await?.expect("both storages can be used");
    let mut all = Disks::new();
    for name in ["public", "archive"] {
        let found = between.disk(&looked, name).await?.expect("it can be used");
        all.insert(name.to_owned(), found);
    }
    let without = |name: &str| {
        let mut disks = all.clone();
        disks.remove(name);
        disks
    };
    let alike = BTreeSet::new();

    let done = removing::checks_and_removes(&run, &between, &without("archive"), &alike, &media, &said).await;
    let not_asked = Keeps::NoDisk(media.original_path.clone(), "archive".to_owned());
    assert_eq!((done.removed.len(), done.keeps), (0, Some(not_asked)));

    let done = removing::checks_and_removes(&run, &between, &without("public"), &alike, &media, &said).await;
    assert!(
        matches!(&done.keeps, Some(Keeps::NoDisk(_, disk)) if disk == "public"),
        "{done:?}"
    );
    assert_eq!((done.removed.len(), at("public").await.len()), (0, 3));

    // The sizes lie at a third place, which nobody asked: only the old file of the picture itself goes.
    let mut its_sizes_elsewhere = media.clone();
    its_sizes_elsewhere.conversions_disk = "a third".to_owned();
    let done = removing::checks_and_removes(&run, &between, &all, &alike, &its_sizes_elsewhere, &said).await;
    assert!(
        matches!(&done.keeps, Some(Keeps::NoDisk(_, disk)) if disk == "a third"),
        "{done:?}"
    );
    let original = BTreeSet::from([("public".to_owned(), media.original_path.clone())]);
    assert_eq!((done.removed, at("public").await.len()), (original, 2));

    Ok(())
}

/// The library's own row of a picture is deleted while it is copied, by something that leaves Spatie's record there: it
/// is no file of the library's any more, and is left where it was. Its record names the copies, so that they go with it.
#[laravel::test(app = two_storages)]
async fn a_picture_that_is_no_longer_the_librarys_is_left_where_it_was(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    let media = media_of(site.photo).await.expect("the record");
    let photo = site.photo;
    let (meanwhile, came) = once_at(Step::Copied, move || async move {
        laravel::db::table("media_items")
            .filter(laravel::db::col("id").eq(photo))
            .delete()
            .await
            .expect("its row is deleted");
    });

    let ended = moves(&run(180).meeting(meanwhile), site.photo).await?;

    assert_eq!(came.load(Ordering::SeqCst), 1, "they didn't meet");
    assert_eq!(ended, Ended::NoItem);
    let now = library().await?.find(media.id).await?;
    assert_eq!((&*now.disk, &now.original_path), ("public", &media.original_path));
    assert_eq!(at("public").await, paths(&media));
    assert_eq!(at("archive").await, paths(&media));
    library().await?.delete_media(now.id).await?;
    work(&app).await;
    assert!(at("public").await.is_empty() && at("archive").await.is_empty());

    Ok(())
}

/// The removal of a deleted picture's copies comes, and its record is there: a deletion that the database undid, say.
/// Nothing is removed. Once the record is gone, the same removal takes them.
#[laravel::test(app = two_storages)]
async fn copies_stay_while_their_record_is_there(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    let media = media_of(site.photo).await.expect("the record");
    let library = library().await?;
    let kept = laravel::storage::disk("public")?;
    let copies = RemoveCopies::of(&media, vec![("public".to_owned(), media.original_path.clone())], None);

    jobs::remove_copies_later(&library, copies.clone(), None).await?;
    work(&app).await;
    assert!(kept.exists(&media.original_path).await?);

    let photo = kept.get(&media.original_path).await?;
    library.delete_media(media.id).await?;
    work(&app).await;
    kept.put(&media.original_path, photo).await?;
    jobs::remove_copies_later(&library, copies, None).await?;
    work(&app).await;
    assert!(kept.missing(&media.original_path).await?);

    Ok(())
}

/// Somebody saves a record between its reading and its writing: what was read before is not written over what they
/// saved.
#[laravel::test(app = two_storages)]
async fn a_record_that_was_changed_since_it_was_read_is_not_written(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    let mut read = media_of(site.photo).await.expect("the record");
    let mut theirs = read.clone();
    theirs.name = "Theirs".to_owned();
    assert!(crate::records::write(&mut theirs).await?);
    read.name = "Ours".to_owned();

    assert!(!crate::records::write(&mut read).await?);

    let now = media_of(site.photo).await.expect("the record");
    assert_eq!((&*now.name, now.revision), ("Theirs", theirs.revision));

    Ok(())
}

/// The length of a file that takes a while to copy, and how much of it there is once its copying has begun.
const LONG: u64 = 48 * 1024 * 1024;
const SOME: u64 = 1024 * 1024;

/// Where the file at `path` of the disk `name` lies on this machine.
fn on_the_disk(name: &str, path: &str) -> laravel::Result<PathBuf> {
    Ok(laravel::storage::disk(name)?
        .path(path)?
        .expect("a disk of this machine"))
}

/// The length of the longest file below `folder` at this moment.
fn longest_in(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };

    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(of) if of.is_dir() => longest_in(&entry.path()),
            Ok(of) => of.len(),
            Err(_) => 0,
        })
        .max()
        .unwrap_or(0)
}

/// The picture is deleted while its file is on its way, and a worker removes what the record named before the copy is
/// there. What the run writes after that it removes itself, and leaves it to no later job: the `sync` queue has none.
#[laravel::test(app = two_storages)]
async fn a_run_removes_what_it_wrote_after_the_picture_was_deleted(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    let path = media_of(site.photo).await.expect("the record").original_path;
    let new = on_the_disk("archive", "")?;
    std::fs::File::create(on_the_disk("public", &path)?)?.set_len(LONG)?;
    let deletes = async {
        for _ in 0..20_000 {
            if longest_in(&new) > SOME {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        bulk(&app, &site.ada, "delete", &[site.photo]).await.assert_redirect();
        work(&app).await;
        longest_in(&new)
    };
    let run = run(180);

    let (ended, copied) = futures_util::join!(moves(&run, site.photo), deletes);

    assert_eq!(ended?, Ended::Gone);
    assert!(
        (SOME..LONG).contains(&copied),
        "they didn't meet: {copied} bytes were copied when the worker had gone"
    );
    assert!(at("public").await.is_empty() && at("archive").await.is_empty());

    Ok(())
}

/// Somebody cuts the file at the old place while it is read there. What came of it is no file of the library's: the
/// record stays where it is, though the copy holds just what was read.
#[laravel::test(app = two_storages)]
async fn a_file_that_gets_shorter_while_it_is_read_is_not_moved(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    let path = media_of(site.photo).await.expect("the record").original_path;
    let (old, new) = (on_the_disk("public", &path)?, on_the_disk("archive", "")?);
    std::fs::File::create(&old)?.set_len(LONG)?;
    let cuts = std::thread::spawn(move || {
        for _ in 0..20_000 {
            let copied = longest_in(&new);
            // The small file that finds out whether the two storages are one place comes first.
            if copied > SOME {
                std::fs::File::options()
                    .write(true)
                    .open(&old)
                    .and_then(|file| file.set_len(LONG - 1))
                    .expect("cutting it");
                return copied;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        0
    });

    let ended = moves(&run(180), site.photo).await?;

    let copied = cuts.join().expect("whoever cuts it");
    assert!(
        (1..LONG).contains(&copied),
        "they didn't meet: {copied} bytes were copied when it was cut"
    );
    let why = NotCopied::Unread(Why::Failed);
    assert_eq!(ended, Ended::Stays(Stays::NotCopied(path, why)));
    is_shown_from(&site, "public").await;

    Ok(())
}

/// Two runs at once: the second leaves the file the first is at alone, at every step, and finds nothing to do
/// once it is moved. The same for the removal of the old files.
#[laravel::test(app = two_storages)]
async fn a_second_run_leaves_the_file_of_the_first_alone(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    sizes_are_made(&site).await;
    let met: Arc<Mutex<Vec<(Step, String)>>> = Arc::default();
    let second: Meanwhile = {
        let (photo, met) = (site.photo, Arc::clone(&met));
        Arc::new(move |step| {
            let met = Arc::clone(&met);
            async move {
                let moving = moves(&run(180), photo).await.expect("the second run");
                let removing = removes(&run(180), photo).await.expect("the second removal");
                met.lock().unwrap().push((step, format!("{moving:?}, {removing:?}")));
            }
            .boxed()
        })
    };

    let ended = moves(&run(180).meeting(second), site.photo).await?;

    assert!(is_moved(&ended, 3), "{ended:?}");
    let met = std::mem::take(&mut *met.lock().unwrap());
    let (steps, answers): (Vec<Step>, Vec<String>) = met.into_iter().unzip();
    assert_eq!(steps, [Step::Claimed, Step::Copied, Step::TurnedOver]);
    for answer in &answers[..2] {
        assert!(answer.starts_with("Held(") && answer.ends_with("NotMoved"), "{answer}");
    }
    assert_eq!(answers[2], "NothingToDo, Removed(3, None)");
    is_shown_from(&site, "archive").await;
    assert_eq!(at("public").await, Vec::<String>::new());

    Ok(())
}

/// A run whose claim ran out while it was at a file, and whose file another run took and finished, does nothing
/// more to it: neither with the copy it made nor with the record.
#[laravel::test(app = two_storages)]
async fn a_run_that_lost_its_file_to_another_leaves_it_to_that_one(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    sizes_are_made(&site).await;
    let photo = site.photo;
    let takes_over = {
        let app = app.clone();
        move || {
            let app = app.clone();
            async move {
                app.travel(181.seconds());
                killed_at(Step::Claimed, run(180), async |run| moves(run, photo).await).await;
            }
        }
    };
    let (meanwhile, came) = once_at(Step::Copied, takes_over);

    let ended = moves(&run(180).meeting(meanwhile), photo).await?;

    assert_eq!(came.load(Ordering::SeqCst), 1);
    assert!(matches!(ended, Ended::Held(_)), "{ended:?}");
    is_shown_from(&site, "public").await;
    assert!(
        elsewhere(photo).await.unwrap()["claim"].is_object(),
        "it took the other's claim away"
    );

    Ok(())
}

/// The old files of a picture are to be removed while it is on its way back: they are the ones it will be shown
/// from. Whichever of the two came first, the other one waits.
#[laravel::test(app = two_storages)]
async fn old_files_are_not_removed_while_the_picture_is_moved_back_to_them(app: Application) -> laravel::Result<()> {
    let site = site(&app).await?;
    sizes_are_made(&site).await;
    let photo = site.photo;
    assert!(is_moved(&moves(&run(180), photo).await?, 3));
    let back = move || async move {
        new_files_go_to_public(true).await.unwrap();
        let media = media_of(photo).await.unwrap();
        let ended = moving::moves(&run(180), &mut from_to("archive").await.unwrap(), &media).await;
        assert!(matches!(ended, Ok(Ended::Held(_))), "{ended:?}");
        new_files_go_to_public(false).await.unwrap();
    };
    let (meanwhile, came) = once_at(Step::Checked, back);
    assert_eq!(
        removes(&run(180).meeting(meanwhile), photo).await?,
        removing::Ended::Removed(3, None)
    );
    assert_eq!(came.load(Ordering::SeqCst), 1);
    is_shown_from(&site, "archive").await;

    // The other way round: the picture is being moved back when the removal comes for the files.
    new_files_go_to_public(true).await?;
    let removes_them = move || async move {
        new_files_go_to_public(false).await.unwrap();
        let ended = removes(&run(180), photo).await;
        assert!(
            matches!(ended, Ok(removing::Ended::Nothing | removing::Ended::Held(_))),
            "{ended:?}"
        );
        new_files_go_to_public(true).await.unwrap();
    };
    let (meanwhile, came) = once_at(Step::Copied, removes_them);
    let media = media_of(photo).await.unwrap();
    let ended = moving::moves(&run(180).meeting(meanwhile), &mut from_to("archive").await?, &media).await?;
    assert!(is_moved(&ended, 3), "{ended:?}");
    assert_eq!(came.load(Ordering::SeqCst), 1);
    is_shown_from(&site, "public").await;

    Ok(())
}

/// A long film: the run says again and again that it is still at it, and a second run goes on leaving it alone.
/// When its claim is taken away it gives the work up, and when the picture is deleted it learns that as well. What
/// two do at one moment needs two connections: on a server it has a database of its own.
#[laravel::test]
async fn a_run_says_that_it_is_still_at_a_long_file_and_gives_up_what_is_no_longer_its_own() -> laravel::Result<()> {
    let app = if driver() == "sqlite" {
        two_storages()
    } else {
        set_up_on_a_database_of_its_own("media_long_moves", with_two_storages).await?
    };
    app.scope(async || {
        let site = site(&app).await?;
        let photo = media_of(site.photo).await.expect("the record");
        let (id, uuid) = (photo.id, photo.uuid.to_string());
        let claims = async |run: &Run| match run.claims(id, &uuid, |_, _| true).await {
            Ok(Taken::Claimed(media)) => *media,
            other => panic!("{other:?}"),
        };
        let long = Run::with_claims_of(3, Duration::from_millis(500), 1);
        let media = claims(&long).await;
        let looks = async {
            tokio::time::sleep(Duration::from_millis(4500)).await;

            moves(&run(180), site.photo).await
        };
        let (kept, second) = tokio::join!(
            long.while_it_is_ours(&media, tokio::time::sleep(Duration::from_secs(5))),
            looks
        );
        assert_eq!(kept, Ok(()), "a claim of three seconds was not renewed for five");
        assert!(matches!(second?, Ended::Held(_)));
        long.lets_go(id, &uuid, |_| {}).await?;

        // Its claim is another's.
        let media = claims(&long).await;
        let forever = std::future::pending::<()>;
        let taken = async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            app.travel(10.seconds());
            claims(&run(180)).await
        };
        let (lost, _) = tokio::join!(long.while_it_is_ours(&media, forever()), taken);
        assert_eq!(lost, Err(Lost::Claim));

        // The picture is deleted.
        app.travel(200.seconds());
        let media = claims(&long).await;
        let deleted = async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            library().await?.delete_media(id).await?;

            Ok::<_, laravel::Error>(())
        };
        let (lost, deleted) = tokio::join!(long.while_it_is_ours(&media, forever()), deleted);
        deleted?;
        assert_eq!(lost, Err(Lost::Gone));

        Ok(())
    })
    .await
}
