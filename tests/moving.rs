//! `media:move`: the library's files go from one storage to another while the site is used, and what is left at
//! the old one is removed when it is told so.
//!
//! Here the two storages are folders of this machine, so that this runs on every database: `public`, which new
//! files go to while the screen's "This server's disk" is chosen, and `archive`, which the environment names.
//! What a bucket does differently is asked in `tests/storage.rs`; what others do between the steps of one file,
//! in `src/hosted.rs`; a run that is killed, two at once, and a storage that is full or answers something else, in
//! `tests/waits/moves.py`.

mod common;

use common::files;
use common::two_storages::*;
use common::*;
use laravel::config::filesystems::{DiskConfig, LocalDisk};
use laravel::console::Signal;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use otwdesign_media::Item;
use serde_json::{Value, json};
use spatie_medialibrary::{Media, MediaLibrary, ModelRef};

/// The worker as the README says to start one, until nothing waits.
async fn work(app: &Application) {
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
}

/// What the row of the item `id` in Spatie's table says besides, for a test that changes it from outside.
async fn rewritten(media: &Media) -> laravel::Result<()> {
    db::table("media")
        .filter(db::col("id").eq(media.id))
        .update(db::values! { data: media.clone() })
        .await
        .map(drop)
}

const MOVE: &str = "media:move --from public --to archive";
const REMOVE: &str = "media:move --from public --to archive --remove-old";

/// A picture with its sizes and a document are moved: both places have the files then, the library names the
/// new ones and shows them from there, and nothing else of an item is changed. Run again there is nothing to
/// do. Told to, it removes the old files and only those, and nothing is left of the move anywhere.
#[laravel::test(app = two_storages)]
async fn files_are_moved_with_their_sizes_and_the_old_ones_go_when_it_is_told_so(
    app: Application,
) -> laravel::Result<()> {
    let _folders = folders()?;
    let place = new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let photo = uploaded(&app, &ada, "a photo.png", &files::png(400, 300)).await;
    let paper = uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
    work(&app).await;
    new_files_go_to_public(false).await?;
    let new_one = uploaded(&app, &ada, "a new one.pdf", &files::pdf()).await;
    let old = at("public").await;
    let (its_own, new_ones) = (media_of(photo).await.unwrap(), at("archive").await);
    assert_eq!(
        (old.len(), new_ones.len()),
        (4, 1),
        "a picture, its two sizes, a paper; and the new one"
    );
    assert_eq!(paths(&its_own).len(), 3);
    let items_before: Vec<Item> = Item::query().order_by(Item::id.asc()).get().await?;
    assert_eq!(items_before[0].storage, Some(place));
    app.travel(3.days());

    app.command("media:move")
        .await
        .assert_exit_code(0)
        .assert_output_contains("public")
        .assert_output_contains("archive")
        .assert_error_output_contains("media:move --from <STORAGE> --to archive");
    assert_eq!(at("archive").await, new_ones, "looking moved something");
    let moved = app.command(MOVE).await;

    moved
        .assert_exit_code(0)
        .assert_error_output_contains("Moving 2 files (")
        .assert_error_output_contains("and 2 smaller sizes from `public` to `archive`")
        .assert_error_output_contains("2 files moved, 4 counting their smaller sizes")
        .assert_error_output_contains(REMOVE);
    assert_eq!(at("public").await, old, "an old file was removed, or changed its place");
    let mut both = [old.clone(), new_ones.clone()].concat();
    both.sort();
    assert_eq!(at("archive").await, both);
    for path in &old {
        assert_eq!(
            bytes_at("archive", path).await,
            bytes_at("public", path).await,
            "{path}"
        );
    }
    let now = media_of(photo).await.unwrap();
    assert_eq!(
        (now.disk.as_str(), now.conversions_disk.as_str()),
        ("archive", "archive")
    );
    assert_eq!(
        (paths(&now), now.uuid, now.id),
        (paths(&its_own), its_own.uuid, its_own.id)
    );
    let said = elsewhere(photo).await.expect("the old files are named");
    assert_eq!(said["claim"], Value::Null, "{said}");
    let named = said["files"].as_array().unwrap();
    assert_eq!(named.len(), 3);
    for file in named {
        assert_eq!(
            (&file["disk"], file["sum"].as_str().unwrap().len()),
            (&json!("public"), 64),
            "{file}"
        );
    }
    let items: Vec<Item> = Item::query().order_by(Item::id.asc()).get().await?;
    for (before, after) in items_before.iter().zip(&items) {
        assert_eq!(after.storage, None);
        assert_eq!(
            after.updated_at, before.updated_at,
            "an item that is moved was not edited"
        );
        assert_eq!((&after.title, after.owner), (&before.title, before.owner));
    }
    assert!(
        elsewhere(new_one).await.is_none(),
        "one that was there already was touched"
    );
    let shown = otwdesign_media::attachment(photo).await?.expect("the picture is shown");
    let shown = serde_json::to_string(&shown)?;
    assert!(shown.contains("/archive/") && !shown.contains("/storage/"), "{shown}");
    let listed = page(&app, &enter(&app, "Ada").await, "/admin/media").await;
    assert_eq!(titles(&listed).len(), 3, "{listed}");

    app.command(MOVE)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("No file of the library lies at `public`")
        .assert_error_output_contains("Left there: 4 old files of files that were moved.");
    let removed = app.command(REMOVE).await;

    removed
        .assert_exit_code(0)
        .assert_error_output_contains("4 old files removed at `public`.");
    assert_eq!(at("public").await, Vec::<String>::new());
    assert_eq!(at("archive").await, both);
    for item in [photo, paper] {
        assert!(elsewhere(item).await.is_none());
    }
    app.command(REMOVE)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("0 old files removed");
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));

    Ok(())
}

/// There and back again: the way back copies over what is still there, and leaves nothing behind either.
#[laravel::test(app = two_storages)]
async fn files_go_there_and_back_again(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    let place = new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let photo = uploaded(&app, &ada, "a photo.png", &files::png(400, 300)).await;
    work(&app).await;
    let old = at("public").await;
    new_files_go_to_public(false).await?;
    app.command(MOVE).await.assert_exit_code(0);
    new_files_go_to_public(true).await?;

    app.command("media:move --from archive --to public")
        .await
        .assert_exit_code(0);

    let now = media_of(photo).await.unwrap();
    assert_eq!(
        (now.disk.as_str(), item(photo).await.unwrap().storage),
        ("public", Some(place))
    );
    let said = elsewhere(photo).await.expect("the files left at the archive are named");
    let disks: Vec<&str> = said["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["disk"].as_str().unwrap())
        .collect();
    assert_eq!(
        disks, ["archive"; 3],
        "a file the record shows is named as an old one: {said}"
    );
    app.command("media:move --from archive --to public --remove-old")
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("3 old files removed at `archive`.");
    assert_eq!((at("public").await, at("archive").await), (old, Vec::new()));
    assert!(elsewhere(photo).await.is_none());

    Ok(())
}

/// A file that is deleted after it was moved goes from both places, whoever deletes it: the library's screen, or
/// an application through Spatie's library.
#[laravel::test(app = two_storages)]
async fn whoever_deletes_a_file_that_was_moved_removes_its_old_files_too(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let on_the_screen = uploaded(&app, &ada, "one.png", &files::png(400, 300)).await;
    let by_an_application = uploaded(&app, &ada, "two.pdf", &files::pdf()).await;
    let stays = uploaded(&app, &ada, "three.pdf", &files::pdf()).await;
    work(&app).await;
    new_files_go_to_public(false).await?;
    app.command(MOVE).await.assert_exit_code(0);
    assert_eq!((at("public").await.len(), at("archive").await.len()), (5, 5));

    bulk(&app, &ada, "delete", &[on_the_screen]).await.assert_redirect();
    let theirs = media_of(by_an_application).await.unwrap().id;
    laravel::resolve::<MediaLibrary>().await?.delete_media(theirs).await?;
    assert_eq!(at("public").await.len(), 5, "a file was removed outside the queue");
    work(&app).await;

    let left = vec![media_of(stays).await.unwrap().original_path];
    assert_eq!((at("public").await, at("archive").await), (left.clone(), left));
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));

    Ok(())
}

/// The queue takes no removal here: its table isn't there. The request that deletes a file which lies at two places
/// removes it from both itself. On a server the table's absence ends a test's own transaction, so there it has a
/// database of its own.
#[laravel::test]
async fn with_the_queue_away_whoever_deletes_a_file_removes_it_from_both_places() -> laravel::Result<()> {
    let without_a_queue =
        |host: ApplicationBuilder| with_two_storages(host).with_env("DB_QUEUE_TABLE", "no_such_table");
    let app = if driver() == "sqlite" {
        without_a_queue(bare()).create()
    } else {
        set_up_on_a_database_of_its_own("media_moved_unqueued", without_a_queue).await?
    };
    app.scope(async || {
        let _folders = folders()?;
        new_files_go_to_public(true).await?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        let paper = uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
        new_files_go_to_public(false).await?;
        app.command(MOVE).await.assert_exit_code(0);
        assert_eq!((at("public").await.len(), at("archive").await.len()), (1, 1));

        bulk(&app, &ada, "delete", &[paper]).await.assert_redirect();

        assert_eq!((rows("media").await, rows("media_items").await), (0, 0));
        assert_eq!((at("public").await, at("archive").await), (Vec::new(), Vec::new()));

        Ok(())
    })
    .await
}

/// A file that isn't at the old place stays in the library as it was, and is said. A picture of which only a
/// smaller size is missing is moved, and the command that makes it again is said and works.
#[laravel::test(app = two_storages)]
async fn a_file_that_is_missing_is_said_and_one_without_a_size_is_moved(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let missing = uploaded(&app, &ada, "one.png", &files::png(400, 300)).await;
    let without_a_size = uploaded(&app, &ada, "two.png", &files::png(400, 300)).await;
    work(&app).await;
    new_files_go_to_public(false).await?;
    let (gone, sizeless) = (
        media_of(missing).await.unwrap(),
        media_of(without_a_size).await.unwrap(),
    );
    let public = laravel::storage::disk("public")?;
    public.delete(&gone.original_path).await?;
    public.delete(&sizeless.generated_conversions["medium"]).await?;

    let moved = app.command(MOVE).await;

    let again = format!("media-library:regenerate --ids {} --only-missing --force", sizeless.id);
    moved
        .assert_exit_code(1)
        .assert_error_output_contains(&format!(
            "{}  {} is not at `public`. Put the file back there, or delete it from the library.",
            gone.id, gone.original_path
        ))
        .assert_error_output_contains("is moved, without 1 of its smaller sizes")
        .assert_error_output_contains(&again)
        .assert_error_output_contains("1 file that could not be moved. See above.");
    assert_eq!(media_of(missing).await.unwrap().disk, "public");
    let now = media_of(without_a_size).await.unwrap();
    assert_eq!(now.disk, "archive");
    assert!(!at("archive").await.contains(&now.generated_conversions["medium"]));
    app.command(&again).await.assert_successful();
    work(&app).await;
    let now = media_of(without_a_size).await.unwrap();
    assert!(at("archive").await.contains(&now.generated_conversions["medium"]));
    // The picture itself is put back, and the next run takes it along.
    public.put(&gone.original_path, files::png(400, 300)).await?;
    app.command(MOVE).await.assert_exit_code(0);
    app.command(REMOVE).await.assert_exit_code(0);
    assert_eq!(at("public").await, Vec::<String>::new());

    Ok(())
}

/// A storage that takes one file after the other not: the command says each, and stops after three. What it was to move
/// is where it was, and the next run moves it.
#[laravel::test(app = two_storages)]
async fn a_storage_that_fails_again_and_again_ends_the_command(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let mut papers = Vec::new();
    for nth in 0..5 {
        let paper = uploaded(&app, &ada, &format!("{nth}.pdf"), &files::pdf()).await;
        papers.push(media_of(paper).await.unwrap());
    }
    new_files_go_to_public(false).await?;
    let archive = laravel::storage::disk("archive")?;
    // A file stands where each one's folder has to be.
    for paper in &papers {
        archive.put(&paper.id.to_string(), "in the way").await?;
    }

    let stopped = app.command(MOVE).await;

    stopped
        .assert_exit_code(1)
        .assert_error_output_contains("0 files moved")
        .assert_error_output_contains("3 files failed one after the other: see above. If it is the storage `archive`");
    let tried = |paper: &Media| stopped.error_output().contains(&paper.original_path);
    assert_eq!(
        papers.iter().map(tried).collect::<Vec<_>>(),
        [true, true, true, false, false],
        "{}",
        stopped.error_output()
    );
    for paper in &papers {
        assert_eq!(library_disk(paper).await?, "public");
        archive.delete(&paper.id.to_string()).await?;
    }
    app.command(MOVE)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("5 files moved");

    Ok(())
}

/// The disk that the record of `media` names now.
async fn library_disk(media: &Media) -> laravel::Result<String> {
    let library = laravel::resolve::<MediaLibrary>().await?;

    Ok(library.find(media.id).await?.disk)
}

/// Nothing old is removed on the word of a record: a file that is gone from its new place, or is another one
/// there, keeps its old one, and so does a smaller size.
#[laravel::test(app = two_storages)]
async fn an_old_file_stays_while_its_new_one_is_not_what_was_copied(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let mut pictures = Vec::new();
    for name in ["gone.png", "other.png", "size.png", "well.png"] {
        pictures.push(uploaded(&app, &ada, name, &files::png(400, 300)).await);
    }
    work(&app).await;
    new_files_go_to_public(false).await?;
    app.command(MOVE).await.assert_exit_code(0);
    let archive = laravel::storage::disk("archive")?;
    let mut records = Vec::new();
    for picture in &pictures {
        records.push(media_of(*picture).await.unwrap());
    }
    archive.delete(&records[0].original_path).await?;
    // As long as it was, and another one.
    let mut other = bytes_at("archive", &records[1].original_path).await;
    *other.last_mut().unwrap() ^= 1;
    archive.put(&records[1].original_path, other).await?;
    archive.delete(&records[2].generated_conversions["thumbnail"]).await?;

    let removed = app.command(REMOVE).await;

    removed
        .assert_exit_code(1)
        .assert_error_output_contains(&format!(
            "{} is not at its new place. Its old file stays.",
            records[0].original_path
        ))
        .assert_error_output_contains(&format!(
            "{} is not at its new place what it was at the old one. Its old file stays.",
            records[1].original_path
        ))
        .assert_error_output_contains("The old files of 3 files stay: see above.");
    let mut stay = [paths(&records[0]), paths(&records[1])].concat();
    stay.push(records[2].generated_conversions["thumbnail"].clone());
    stay.sort();
    assert_eq!(at("public").await, stay);
    // What stays is still named, so that whoever deletes the file removes it.
    assert_eq!(
        elsewhere(pictures[0]).await.unwrap()["files"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        elsewhere(pictures[2]).await.unwrap()["files"].as_array().unwrap().len(),
        1
    );
    assert!(elsewhere(pictures[3]).await.is_none());

    Ok(())
}

/// Two names of one folder: nothing is copied over itself, the records take the new name, and there is no old
/// file that could be removed.
#[laravel::test(app = one_folder_with_two_names)]
async fn a_storage_that_is_the_old_one_under_another_name_only_gives_the_records_its_name(
    app: Application,
) -> laravel::Result<()> {
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let photo = uploaded(&app, &ada, "a photo.png", &files::png(400, 300)).await;
    work(&app).await;
    let files = at("public").await;
    assert_eq!(files.len(), 3);
    new_files_go_to_public(false).await?;

    app.command(MOVE)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("1 file moved, 0 counting their smaller sizes");

    assert_eq!(media_of(photo).await.unwrap().disk, "archive");
    assert!(elsewhere(photo).await.is_none());
    assert_eq!(at("archive").await, files, "something was left there, or removed");
    // Even where a record says that the file is an old one as well, it isn't removed.
    let mut media = media_of(photo).await.unwrap();
    let as_old: Vec<Value> = paths(&media)
        .iter()
        .map(|path| json!({ "disk": "public", "path": path }))
        .collect();
    media
        .attributes
        .insert("files_elsewhere".to_owned(), json!({ "files": as_old }));
    rewritten(&media).await?;
    app.command(REMOVE)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("0 old files removed");
    assert_eq!(at("archive").await, files);
    assert!(elsewhere(photo).await.is_none(), "it is named as an old file still");

    Ok(())
}

fn one_folder_with_two_names() -> Application {
    let folder = std::env::temp_dir().join(format!("media-one-folder-{}", laravel::str::random(16)));

    with_two_storages(bare())
        .with_config(move |config, _| {
            for name in ["public", "archive"] {
                let one = LocalDisk::new(folder.clone()).mount(format!("/{name}")).public();
                config.filesystems.disks.insert(name.to_owned(), DiskConfig::Local(one));
            }
        })
        .create()
}

/// It moves files to where new files go and nowhere else, from a storage there is, and says so.
#[laravel::test(app = two_storages)]
async fn files_are_moved_to_where_new_files_go_and_from_a_storage_there_is(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(false).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
    let files = at("archive").await;

    for (typed, said) in [
        (
            "media:move --from archive --to public",
            "New files go to `archive`, and files are moved to where new files go",
        ),
        (
            "media:move --from archive --to archive",
            "`archive` is where new files go already.",
        ),
        (
            "media:move --from nowhere --to archive",
            "There is no storage called `nowhere`. media:move without options lists them.",
        ),
        (
            "media:move --from media-storage-987654 --to archive",
            "The storage `media-storage-987654` can't be used. The storage is no longer among the library's storages.",
        ),
    ] {
        for also in ["", " --remove-old"] {
            app.command(&format!("{typed}{also}"))
                .await
                .assert_exit_code(1)
                .assert_error_output_contains(said);
        }
    }
    // One of the two alone is no storage to move to or from.
    app.command("media:move --from archive").await.assert_exit_code(2);
    app.command("media:move --remove-old").await.assert_exit_code(2);
    assert_eq!((at("archive").await, at("public").await), (files, Vec::new()));

    Ok(())
}

/// What isn't the library's, or isn't finished, is left alone: the files of the application's own models, a file
/// whose upload has written no item, and a row that can't be read. All of it is said.
#[laravel::test(app = two_storages)]
async fn what_is_not_the_librarys_or_can_not_be_read_is_left_alone_and_said(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let library = laravel::resolve::<MediaLibrary>().await?;
    let stored = async |owner: ModelRef| {
        library
            .add_media_from_bytes(&owner, "left.pdf", files::pdf())
            .to_media_collection("file", Some("public"))
            .await
    };
    let theirs = stored(ModelRef::new("Article", 987_654_i64)).await?;
    let unfinished = stored(ModelRef::new(otwdesign_media::OWNER, 4_611_686_018_000_000_001_i64)).await?;
    let unreadable = uploaded(&app, &ada, "unreadable.pdf", &files::pdf()).await;
    let paper = uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
    let row = media_of(unreadable).await.unwrap().id;
    db::table("media")
        .filter(db::col("id").eq(row))
        .update(db::values! { data: json!({ "id": row }) })
        .await?;
    new_files_go_to_public(false).await?;

    let moved = app.command(MOVE).await;

    moved
        .assert_exit_code(1)
        .assert_error_output_contains("1 file moved")
        .assert_error_output_contains(&format!(
            "1 row of the table of files can't be read, and nothing is known of their files: {row}"
        ))
        .assert_error_output_contains("1 file of uploads that aren't finished");
    let archived = vec![media_of(paper).await.unwrap().original_path];
    assert_eq!(at("archive").await, archived);
    for media in [theirs, unfinished] {
        assert_eq!(library.find(media.id).await?.disk, "public");
        assert!(at("public").await.contains(&media.original_path));
    }

    Ok(())
}

/// The library has files and Spatie's table has none of their records, as where an application gave Spatie's library a table
/// of its own: that is said, and not that there is nothing to move.
#[laravel::test(app = two_storages)]
async fn files_whose_records_are_in_another_table_are_said(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    app.command(MOVE)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("No file of the library lies at `public`: there is nothing to move.");
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
    new_files_go_to_public(false).await?;
    db::table("media").delete().await?;

    app.command(MOVE)
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("The library has 1 file, and none of their records is in the table `media`.");

    Ok(())
}

/// Smaller sizes on a disk of their own: they go to where new ones go, from wherever they lie, and each old file
/// is removed by the name of the storage it lies at.
#[laravel::test(app = with_a_disk_for_sizes)]
async fn smaller_sizes_are_moved_from_and_to_a_disk_of_their_own(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    let _sizes = laravel::storage::fake("sizes")?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let photo = uploaded(&app, &ada, "a photo.png", &files::png(400, 300)).await;
    work(&app).await;
    assert_eq!(at("public").await.len(), 3);
    new_files_go_to_public(false).await?;

    app.command(MOVE).await.assert_exit_code(0);

    let media = media_of(photo).await.unwrap();
    assert_eq!(
        (media.disk.as_str(), media.conversions_disk.as_str()),
        ("archive", "sizes")
    );
    assert_eq!((at("archive").await.len(), at("sizes").await.len()), (1, 2));
    app.command(REMOVE).await.assert_exit_code(0);
    // And back to one folder.
    new_files_go_to_public(true).await?;
    app.command("media:move --from archive --to public")
        .await
        .assert_exit_code(0);
    let media = media_of(photo).await.unwrap();
    assert_eq!(
        (media.disk.as_str(), media.conversions_disk.as_str()),
        ("public", "public")
    );
    assert_eq!(at("public").await.len(), 3);
    for (from, left) in [("archive", 2), ("sizes", 0)] {
        app.command(&format!("media:move --from {from} --to public --remove-old"))
            .await
            .assert_exit_code(0);
        assert_eq!(at("sizes").await.len(), left, "after {from}");
    }
    assert_eq!(at("archive").await, Vec::<String>::new());
    assert!(elsewhere(photo).await.is_none());

    Ok(())
}

fn with_a_disk_for_sizes() -> Application {
    with_two_storages(bare())
        .with_env("MEDIA_CONVERSIONS_DISK", "sizes")
        .with_config(|config, _| {
            let folder = LocalDisk::new("storage/app/sizes").mount("/sizes").public();
            config
                .filesystems
                .disks
                .insert("sizes".to_owned(), DiskConfig::Local(folder));
        })
        .create()
}

/// Told to stop, it stops, lets go of the file it was at, and says how to go on. Nothing is half moved.
#[laravel::test(app = two_storages)]
async fn told_to_stop_it_stops_and_leaves_nothing_half_done(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let mut papers = Vec::new();
    for nth in 1..=3 {
        papers.push(uploaded(&app, &ada, &format!("paper {nth}.pdf"), &files::pdf()).await);
    }
    new_files_go_to_public(false).await?;

    let stopped = app.command(MOVE).sends_signal(Signal::Terminate).await;

    stopped
        .assert_exit_code(130)
        .assert_error_output_contains("Stopped, as asked.")
        .assert_error_output_contains("Run this again to go on.");
    let mut still_there = 0;
    for paper in &papers {
        let media = media_of(*paper).await.unwrap();
        still_there += usize::from(media.disk == "public");
        let said = elsewhere(*paper).await.unwrap_or_default();
        assert_eq!(said["claim"], Value::Null, "the file is held still: {said}");
    }
    assert!(still_there > 0, "it moved everything before it stopped");
    app.command(MOVE).await.assert_exit_code(0);
    for paper in papers {
        assert_eq!(media_of(paper).await.unwrap().disk, "archive");
    }

    Ok(())
}

/// What the run before this one, or beside it, says of the file it is at.
fn claimed(media: &mut Media, seconds: i64) {
    let until = laravel::now().timestamp().as_second() + seconds;
    media.attributes.insert(
        "files_elsewhere".to_owned(),
        json!({ "files": [], "claim": { "by": "another run", "until": until } }),
    );
}

/// Another run is at a file. This one looks at it again and again for as long as the other may be gone, and no longer:
/// it ends when the other has moved the file, when somebody has deleted it, and when the other says again that it is at
/// it; and it moves the file itself as soon as the other has let go of it. That the two met is said by the run.
#[laravel::test(app = two_storages)]
async fn a_file_that_another_run_is_at_is_waited_for_only_while_that_run_may_be_gone(
    app: Application,
) -> laravel::Result<()> {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Meanwhile {
        Moved,
        Deleted,
        HeldStill,
        LetGo,
    }
    let _folders = folders()?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    for (what, code, says) in [
        (Meanwhile::Moved, 0, "0 files moved"),
        (Meanwhile::Deleted, 0, "0 files moved"),
        (
            Meanwhile::HeldStill,
            1,
            "Another run of this command is moving 1 file at this moment.",
        ),
        (Meanwhile::LetGo, 0, "1 file moved"),
    ] {
        new_files_go_to_public(true).await?;
        let paper = uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
        new_files_go_to_public(false).await?;
        let mut media = media_of(paper).await.unwrap();
        claimed(&mut media, 170);
        rewritten(&media).await?;

        let meanwhile = async {
            tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            match what {
                Meanwhile::Moved => {
                    media.attributes.remove("files_elsewhere");
                    media.disk = "archive".to_owned();
                    media.conversions_disk = "archive".to_owned();
                }
                Meanwhile::Deleted => {
                    db::table("media").filter(db::col("id").eq(media.id)).delete().await?;
                    db::table("media_items")
                        .filter(db::col("id").eq(paper))
                        .delete()
                        .await?;
                    return Ok(());
                }
                Meanwhile::HeldStill => claimed(&mut media, 230),
                Meanwhile::LetGo => drop(media.attributes.remove("files_elsewhere")),
            }

            rewritten(&media).await
        };
        let both = async { tokio::join!(app.command(MOVE), meanwhile) };
        let ended = tokio::time::timeout(std::time::Duration::from_secs(30), both).await;

        let (run, changed) = ended.unwrap_or_else(|_| panic!("{what:?}: the run goes on for ever"));
        changed?;
        run.assert_exit_code(code)
            .assert_error_output_contains("Another run was at a file when it ended, or still is.")
            .assert_error_output_contains(says);
        if what == Meanwhile::HeldStill {
            claimed(&mut media, -1);
            rewritten(&media).await?;
            app.command(MOVE)
                .await
                .assert_exit_code(0)
                .assert_error_output_contains("1 file moved");
        }
    }

    Ok(())
}
