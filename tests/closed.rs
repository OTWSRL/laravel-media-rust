//! A private file and its smaller sizes are private together: what would keep them apart stops the start, what was kept
//! apart before is said and can be closed, and until then no size is made in the open and no move takes more out of the
//! bucket.
//!
//! The bucket `s3` is one of the test store's that is closed to everyone but its keys, named by the environment.

mod common;

use std::panic::AssertUnwindSafe;

use common::letters::Letters;
use common::log::{keep_the_log, logged_here};
use common::store::*;
use common::two_storages::{at, bytes_at, elsewhere, new_files_go_to_public};
use common::*;
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use laravel::config::filesystems::{DiskConfig, LocalDisk};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_admin::RegistersAdmin;
use spatie_medialibrary::{DiskProvider, Error, MediaLibrary, ResolvedDisk};

use common::files;

/// What a worker is told.
fn worker() -> String {
    format!("{WORKER} --stop-when-empty --sleep=0")
}

/// `host` with a closed bucket of the environment's, where new files go. Without the store, and on SQLite, which keeps no
/// file in a bucket, it is the host alone: the tests then end at once.
fn in_a_closed_bucket(host: ApplicationBuilder) -> ApplicationBuilder {
    let Some((key, secret)) = key_and_secret().filter(|_| driver() != "sqlite") else {
        return host;
    };

    host.with_envs([
        ("MEDIA_DISK", "s3"),
        ("MEDIA_PRIVATE_DISKS", "s3"),
        ("AWS_BUCKET", CLOSED),
        ("AWS_DEFAULT_REGION", "us-east-1"),
        ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
    ])
    .with_env("AWS_ENDPOINT", store())
    .with_env("AWS_PREFIX", folder())
    .with_env("AWS_ACCESS_KEY_ID", key)
    .with_env("AWS_SECRET_ACCESS_KEY", secret)
}

fn closed() -> Application {
    in_a_closed_bucket(with_a_queue()).create()
}

/// Gives the choice of where new files go back to the environment.
async fn new_files_go_to_the_bucket() -> laravel::Result<()> {
    db::table("media_storage")
        .update(db::values! { current: None::<bool> })
        .await?;

    Ok(())
}

/// A photo as it may lie since before its bucket was private: the file in the bucket, and its smaller sizes on this
/// server's disk, for everyone. With `made`, the worker made them while it lay on the disk; without, they wait.
async fn with_its_sizes_in_the_open(
    app: &Application,
    session: &TestResponse,
    name: &str,
    made: bool,
) -> laravel::Result<i64> {
    new_files_go_to_public(true).await?;
    let id = uploaded(app, session, name, &files::png(1200, 900)).await;
    if made {
        app.command(&worker()).await.assert_successful();
    }
    let path = media_of(id).await.expect("the record").original_path;
    laravel::storage::disk("s3")?
        .put(&path, bytes_at("public", &path).await)
        .await?;
    laravel::storage::disk("public")?.delete(&path).await?;
    kept_apart(id, "s3", "public").await?;
    db::table("media_items")
        .filter(db::col("id").eq(id))
        .update(db::values! { storage: None::<i64> })
        .await?;
    new_files_go_to_the_bucket().await?;

    Ok(id)
}

/// What a move of the item `id` to this server's disk leaves there when it is killed.
async fn leaves_a_copy_in_the_open(id: i64) -> laravel::Result<()> {
    let mut media = media_of(id).await.expect("the record");
    let copy = serde_json::json!({ "files": [{ "disk": "public", "path": media.original_path }] });
    laravel::storage::disk("public")?
        .put(&media.original_path, files::pdf())
        .await?;
    media.attributes.insert("files_elsewhere".to_owned(), copy);
    db::table("media")
        .filter(db::col("id").eq(media.id))
        .update(db::values! { data: media })
        .await?;

    Ok(())
}

/// Where the record of the item `id` says its file and its sizes lie.
async fn lies_at(id: i64) -> (String, String) {
    let media = media_of(id).await.expect("the record");

    (media.disk, media.conversions_disk)
}

fn both_at(disk: &str) -> (String, String) {
    (disk.to_owned(), disk.to_owned())
}

/// Everything a command said.
async fn said(app: &Application, command: &str, code: u8) -> String {
    let ran = app.command(command).await;
    ran.assert_exit_code(code);

    format!("{}{}", ran.output(), ran.error_output())
}

/// What `media:move` says of the disk `name` when smaller sizes of `files` go there, and `sizes` lie there. A file that
/// isn't a picture counts too: its record names the disk, and the command moves it.
fn open_at(name: &str, files: &str, sizes: &str) -> String {
    format!("`{name}` isn't private, and the smaller sizes, if any, of {files} go there. {sizes} there now:")
}

/// What a bucket of the environment's is set up with where nothing is sent to it.
fn made_up_keys() -> [(&'static str, &'static str); 4] {
    [
        ("AWS_BUCKET", "closed"),
        ("AWS_DEFAULT_REGION", "us-east-1"),
        ("AWS_ACCESS_KEY_ID", "AKIAEXAMPLEKEY"),
        ("AWS_SECRET_ACCESS_KEY", "a-secret-that-is-made-up"),
    ]
}

/// The start: the disk of the files and the disk of their sizes are private both, or neither is.
#[tokio::test]
async fn a_private_disk_for_the_one_half_of_a_picture_stops_the_start() {
    if driver() == "sqlite" {
        return;
    }
    let told = async |disk: &str, sizes: Option<&str>, private: &str| {
        let mut host = bare()
            .with_envs(made_up_keys())
            .with_env("MEDIA_DISK", disk)
            .with_env("MEDIA_PRIVATE_DISKS", private)
            .with_config(|config, _| {
                let other = config.filesystems.disks["s3"].clone();
                config.filesystems.disks.insert("other".to_owned(), other);
            });
        if let Some(sizes) = sizes {
            host = host.with_env("MEDIA_CONVERSIONS_DISK", sizes);
        }

        host.create().boot().await.map_err(|error| format!("{error:#}"))
    };
    for (disk, sizes, private, says) in [
        (
            "s3",
            "public",
            "s3",
            "MEDIA_PRIVATE_DISKS names `s3`, where the library's files go (MEDIA_DISK), and not `public`, where their \
             smaller sizes go (MEDIA_CONVERSIONS_DISK): everybody could open a private picture's sizes there. Leave \
             MEDIA_CONVERSIONS_DISK out, and the sizes lie beside their files, or set it to a bucket that \
             MEDIA_PRIVATE_DISKS names as well. Sizes that are at `public` already stay there until they are moved: \
             once the application starts, `media:move` says how.",
        ),
        (
            "s3",
            "other",
            "s3",
            "and not `other`, where their smaller sizes go (MEDIA_CONVERSIONS_DISK)",
        ),
        (
            "public",
            "s3",
            "other,s3",
            "MEDIA_PRIVATE_DISKS names `s3`, where the smaller sizes of pictures go (MEDIA_CONVERSIONS_DISK), and not \
             `public`, where the files themselves go (MEDIA_DISK): everybody could open a picture whose sizes are \
             private. Leave MEDIA_CONVERSIONS_DISK out, and the sizes lie beside their files, or set MEDIA_DISK to a \
             bucket that MEDIA_PRIVATE_DISKS names as well.",
        ),
    ] {
        let why = told(disk, Some(sizes), private)
            .await
            .expect_err("the application started");
        assert!(why.contains(says), "{disk}, {sizes}, {private}: {why}");
    }
    for (disk, sizes, private) in [
        // What the messages say to do.
        ("s3", None, "s3"),
        ("s3", Some("other"), "s3,other"),
        ("public", None, "s3"),
        // The same disk by its name, and neither private.
        ("s3", Some("s3"), "s3"),
        ("s3", Some("public"), "other"),
        ("public", Some("s3"), ""),
    ] {
        told(disk, sizes, private)
            .await
            .unwrap_or_else(|why| panic!("{disk}, {sizes:?}, {private}: {why}"));
    }
}

/// Sizes of a private photo that were made before its disk was private. `media:move` says that they are open and how
/// to close that, and what it prints does it when it is followed: the sizes go to the bucket, the texts that show them
/// are given the address on this site, and nothing is left in the open.
#[laravel::test]
async fn sizes_that_lie_in_the_open_are_said_and_can_be_closed_as_it_is_printed() -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let letters = Letters::default();
    let theirs = letters.clone();
    let app = in_a_closed_bucket(with_a_queue())
        .with_services(move |app| {
            app.admin().texts(theirs.clone());
        })
        .create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
        let nothing = said(&app, "media:move", 0).await;
        assert!(!nothing.contains("isn't private"), "{nothing}");
        let photo = with_its_sizes_in_the_open(&app, &ada, "a photo.png", true).await?;
        let list = page(&app, &ada, "/admin/media").await;
        let medium = list["rows"][0]["file"]["sizes"][1]["url"].as_str().unwrap().to_owned();
        assert!(medium.starts_with("/storage/"), "{medium}");
        let letter = format!("<img src=\"{medium}\">");
        letters.are(&[&letter]);
        let steps = [
            "media:move --from public --to s3",
            "media:move --from public --to s3 --texts --replace",
            "media:move --from public --to s3 --remove-old",
        ];

        let before = said(&app, "media:move", 0).await;

        assert!(
            before.contains(&open_at("public", "1 private file", "3 are")),
            "{before}"
        );
        for step in steps {
            assert!(before.contains(step), "{step}: {before}");
        }
        for (step, open) in steps.into_iter().zip([3, 3, 0]) {
            let ran = said(&app, step, 0).await;
            assert_eq!(stored_files().await.len(), open, "{step}");
            // It goes on being said for as long as it is so, by the command that was run and by the list.
            let old = format!("`public` isn't private, and {open} old files of private ones are there:");
            let listed = said(&app, "media:move", 0).await;
            assert_eq!(listed.contains(&old), open > 0, "{step}: {listed}");
            assert_eq!(
                ran.contains(&old),
                open > 0 && !step.contains("--texts"),
                "{step}: {ran}"
            );
            assert_eq!(listed.contains("isn't private"), open > 0, "{step}: {listed}");
            // Nothing is left to move by then, and what lies in the open is said all the same.
            let again = said(&app, steps[0], 0).await;
            assert!(
                again.contains("No file of the library lies at `public`"),
                "{step}: {again}"
            );
            assert_eq!(again.contains(&old), open > 0, "{step}: {again}");
        }
        assert_eq!(lies_at(photo).await, both_at("s3"));
        assert!(elsewhere(photo).await.is_none());
        let media = media_of(photo).await.expect("the record");
        let medium = format!(
            "/media/file-{}/{}/medium/{}",
            media.id,
            media.uuid,
            media.generated_conversions["medium"].rsplit('/').next().unwrap()
        );
        assert_eq!(letters.now(), [format!("<img src=\"{medium}\">")]);
        let to = app.get(medium.as_str()).await.header("location").unwrap().to_owned();
        assert!(to.starts_with(&format!("{}/{CLOSED}/", store())), "{to}");
        assert_eq!(fetched(&to).await.0, 200);

        Ok(())
    })
    .await
}

/// A size that is made after the disk of its file was named private. Where it would lie in the open it is not made,
/// whoever asks for it, and why is said; once the record was moved as it is printed, the worker's job is run again and
/// the sizes lie beside their file.
#[laravel::test(app = closed)]
async fn nobody_makes_a_size_of_a_private_file_in_the_open(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let photo = with_its_sizes_in_the_open(&app, &ada, "a photo.png", false).await?;
    let id = media_of(photo).await.expect("the record").id;
    let why = format!(
        "no smaller size of the file {id} is made: the file is private, and its sizes would lie at `public`, which \
         isn't. `media:move` says how to bring them together."
    );
    assert_eq!(rows("jobs").await, 3);

    for _ in 0..3 {
        app.command(&worker()).await.assert_successful();
        app.travel(1.minutes());
    }
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 3));
    let reasons: Vec<String> = db::table("failed_jobs").pluck("error").await?;
    assert!(reasons.iter().all(|reason| reason.contains(&why)), "{reasons:?}");
    let regenerate = format!("media-library:regenerate --ids {id} --force");
    for command in [
        regenerate.clone(),
        format!("{regenerate} --only-missing"),
        format!("{regenerate} --only none --with-responsive-images"),
    ] {
        let told = said(&app, &command, 1).await;
        assert!(told.contains(&why), "{command}: {told}");
    }
    let library = laravel::resolve::<MediaLibrary>().await?;
    let refused = library.generate_responsive_images(id, "").await;
    assert!(refused.is_err_and(|error| error.to_string().contains(&why)));
    assert_eq!(stored_files().await, Vec::<String>::new());
    assert!(
        media_of(photo)
            .await
            .expect("the record")
            .generated_conversions
            .is_empty()
    );

    // None was made, and the next would lie in the open: that is said too, and can be mended.
    let listed = said(&app, "media:move", 0).await;
    assert!(
        listed.contains(&open_at("public", "1 private file", "None is")),
        "{listed}"
    );
    assert!(listed.contains("media:move --from public --to s3"), "{listed}");
    let moved = said(&app, "media:move --from public --to s3", 0).await;
    assert!(moved.contains("1 file moved"), "{moved}");
    app.command("queue:retry all").await.assert_successful();
    app.command(&worker()).await.assert_successful();

    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));
    let media = media_of(photo).await.expect("the record");
    assert_eq!(media.generated_conversions.len(), 3);
    assert_eq!(at("s3").await.len(), 4);
    library.generate_responsive_images(id, "").await?;
    assert!(at("s3").await.len() > 4);
    assert_eq!(stored_files().await, Vec::<String>::new());
    let listed = said(&app, "media:move", 0).await;
    assert!(!listed.contains("isn't private"), "{listed}");

    Ok(())
}

/// Files of the application's own models are its own: their sizes go where it sends them.
#[laravel::test(app = closed)]
async fn sizes_of_the_applications_own_models_are_its_own(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    let library = laravel::resolve::<MediaLibrary>().await?;
    let theirs = library
        .add_media_from_bytes(
            &spatie_medialibrary::ModelRef::new("Article", 987_654_i64),
            "theirs.png",
            files::png(1200, 900),
        )
        .storing_conversions_on_disk("public")
        .to_media_collection("covers", Some("s3"))
        .await?;

    library.generate_responsive_images(theirs.id, "").await?;

    assert!(!stored_files().await.is_empty());
    let listed = said(&app, "media:move", 0).await;
    assert!(!listed.contains("isn't private"), "{listed}");

    Ok(())
}

/// The sizes of a private file are at the storage that is emptied, and new files go to an open one. The private file is
/// not taken along to the open: it is left, and why is said. Once new files go to a private storage, it is closed.
#[laravel::test(app = closed)]
async fn a_private_file_is_not_taken_along_to_the_open(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let photo = with_its_sizes_in_the_open(&app, &ada, "a photo.png", true).await?;
    new_files_go_to_public(true).await?;
    let paper = uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
    let in_folder = folder();
    let open = format!("media-storage-{}", bucket_added(&app, &ada, SECOND, &in_folder).await);
    let in_closed = at("s3").await;
    let media = media_of(photo).await.expect("the record");

    let listed = said(&app, "media:move", 0).await;
    let moved = said(&app, &format!("media:move --from public --to {open}"), 1).await;

    let first = "have new files go to a private storage first";
    for told in [&listed, &moved] {
        assert!(
            told.contains(&format!("New files go to `{open}`, which isn't private either")),
            "{told}"
        );
        assert!(told.contains(first), "{told}");
    }
    assert!(
        moved.contains(&format!(
            "{}  {}: the file itself is at `s3`, which is private, and `{open}` isn't. It is left alone.",
            media.id, media.original_path
        )),
        "{moved}"
    );
    // The open paper is moved, and of the private photo nothing was.
    assert_eq!(lies_at(paper).await, both_at(&open));
    assert_eq!(lies_at(photo).await, ("s3".to_owned(), "public".to_owned()));
    assert_eq!(in_the_bucket(SECOND, &in_folder).await.len(), 1);
    assert_eq!(at("s3").await, in_closed);

    new_files_go_to_the_bucket().await?;
    said(&app, "media:move --from public --to s3", 0).await;
    said(&app, "media:move --from public --to s3 --remove-old", 0).await;
    assert_eq!(lies_at(photo).await, both_at("s3"));
    assert_eq!(stored_files().await, Vec::<String>::new());

    Ok(())
}

/// A private file goes on to another private storage, and its sizes, which were in the open, with it. The old ones are
/// at a third storage, which the command was told nothing of: they are said, and removed as it is printed, where a text
/// still shows one of them too.
#[laravel::test]
async fn old_sizes_in_the_open_are_said_wherever_their_file_was_moved_to() -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let letters = Letters::default();
    let theirs = letters.clone();
    let app = in_a_closed_bucket(with_a_queue())
        .with_services(move |app| {
            app.admin().texts(theirs.clone());
        })
        .create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        let photo = with_its_sizes_in_the_open(&app, &ada, "a photo.png", true).await?;
        let in_folder = folder();
        let list = page(&app, &ada, "/admin/media").await;
        let medium = list["rows"][0]["file"]["sizes"][1]["url"].as_str().unwrap().to_owned();
        assert!(medium.starts_with("/storage/"), "{medium}");
        letters.are(&[&medium]);
        let second = format!("media-storage-{}", closed_added(&app, &ada, &in_folder).await);
        let replace = format!("media:move --from public --to {second} --texts --replace");
        let remove = format!("media:move --from public --to {second} --remove-old");

        for arguments in ["", " --remove-old"] {
            let ran = said(&app, &format!("media:move --from s3 --to {second}{arguments}"), 0).await;

            assert!(
                ran.contains("`public` isn't private, and 3 old files of private ones are there:"),
                "{arguments}: {ran}"
            );
            let (first, then) = (ran.find(&replace), ran.find(&remove));
            assert!(first.is_some() && first < then, "{arguments}: {ran}");
            assert_eq!(stored_files().await.len(), 3);
        }
        assert_eq!(lies_at(photo).await, both_at(&second));
        assert_eq!(in_the_bucket(CLOSED, &in_folder).await.len(), 4);

        // By itself the second keeps the files: a text still shows one of them.
        said(&app, &remove, 1).await;
        assert_eq!(stored_files().await.len(), 3);
        said(&app, &replace, 0).await;
        assert!(letters.now()[0].starts_with("/media/file-"), "{:?}", letters.now());
        let removed = said(&app, &remove, 0).await;

        assert!(removed.contains("3 old files removed at `public`"), "{removed}");
        assert!(!removed.contains("isn't private"), "{removed}");
        assert_eq!(stored_files().await, Vec::<String>::new());

        Ok(())
    })
    .await
}

/// The command removes the old files at the storage it was told, of every file that lies elsewhere by now. Those that a
/// file left at the storage where new files go stay, since nobody asked for them.
#[laravel::test(app = closed)]
async fn old_files_are_removed_at_the_storage_that_is_named(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let photo = with_its_sizes_in_the_open(&app, &ada, "a photo.png", true).await?;
    let original = media_of(photo).await.expect("the record").original_path;
    let second = format!("media-storage-{}", closed_added(&app, &ada, &folder()).await);
    said(&app, &format!("media:move --from s3 --to {second}"), 0).await;
    new_files_go_to_the_bucket().await?;

    let removed = said(&app, "media:move --from public --to s3 --remove-old", 0).await;

    assert!(removed.contains("3 old files removed at `public`"), "{removed}");
    assert_eq!(stored_files().await, Vec::<String>::new());
    assert_eq!(lies_at(photo).await, both_at(&second));
    assert_eq!(at("s3").await, [original]);

    Ok(())
}

/// A private file was on its way to the open when the move was killed, and nobody goes on with it. Its copies there are
/// said, and removed as it is printed, where new files go back to the bucket, and where they go to another storage.
#[laravel::test(app = closed)]
async fn copies_of_a_move_to_the_open_that_was_given_up_are_said_and_can_go(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let paper = uploaded(&app, &ada, "a paper.pdf", &files::pdf()).await;
    let other = format!("media-storage-{}", closed_added(&app, &ada, &folder()).await);

    for (to, chosen) in [(&other, true), (&"s3".to_owned(), false)] {
        if !chosen {
            new_files_go_to_the_bucket().await?;
        }
        leaves_a_copy_in_the_open(paper).await?;
        let remove = format!("media:move --from public --to {to} --remove-old");
        let listed = said(&app, "media:move", 0).await;
        assert!(
            listed.contains("`public` isn't private, and 1 old file of private ones is there:"),
            "{listed}"
        );
        assert!(listed.contains(&remove), "{listed}");

        said(&app, &remove, 0).await;

        assert_eq!(stored_files().await, Vec::<String>::new(), "{to}");
        assert_eq!(lies_at(paper).await, both_at("s3"));
        assert!(elsewhere(paper).await.is_none());
    }

    Ok(())
}

fn with_an_open_disk_for_sizes() -> Application {
    with_a_queue()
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

/// The environment names an open disk for sizes, and new files go to a private storage of the Media Settings screen: the
/// sizes go there too. Nothing that an editor saves of a file makes another.
#[laravel::test(app = with_an_open_disk_for_sizes)]
async fn a_private_storage_of_the_screen_takes_the_sizes_along(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let (_disk, _sizes) = (laravel::storage::fake("public")?, laravel::storage::fake("sizes")?);
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let in_folder = folder();
    let storage = format!("media-storage-{}", closed_added(&app, &ada, &in_folder).await);

    let photo = uploaded(&app, &ada, "a photo.png", &files::png(1200, 900)).await;
    app.command(&worker()).await.assert_successful();

    let made = in_the_bucket(CLOSED, &in_folder).await;
    assert_eq!((lies_at(photo).await, made.len()), (both_at(&storage), 4));
    let pairs = [
        ("title", "Another"),
        ("alt", "A"),
        ("caption", "B"),
        ("description", "C"),
    ];
    save(&app, &ada, photo, &pairs).await.assert_redirect();
    assert_eq!(rows("jobs").await, 0);
    assert_eq!(in_the_bucket(CLOSED, &in_folder).await, made);
    assert!(at("public").await.is_empty() && at("sizes").await.is_empty());

    // It goes on to another private storage of the screen's. What was left in the open is said there too, though the
    // environment names no private disk.
    leaves_a_copy_in_the_open(photo).await?;
    let second = format!("media-storage-{}", closed_added(&app, &ada, &folder()).await);
    let moved = said(&app, &format!("media:move --from {storage} --to {second}"), 0).await;
    assert!(
        moved.contains("`public` isn't private, and 1 old file of private ones is there:"),
        "{moved}"
    );
    // A record that says so of a storage of the screen and an open disk gets no size there either.
    kept_apart(photo, &second, "public").await?;
    let library = laravel::resolve::<MediaLibrary>().await?;
    let id = media_of(photo).await.expect("the record").id;
    let refused = library.generate_responsive_images(id, "").await;
    assert!(refused.is_err_and(|error| error.to_string().contains("no smaller size of the file")));

    Ok(())
}

/// An application's own provider of disks, which answers for the library's two disks with names of its own.
struct ForEachTenant;

impl DiskProvider for ForEachTenant {
    fn pin<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<String, Error>> {
        Box::pin(async move { Ok(format!("tenant-{name}")) })
    }

    fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<ResolvedDisk, Error>> {
        Box::pin(async move {
            let name = name.trim_start_matches("tenant-");

            Ok(ResolvedDisk::new(laravel::storage::disk(name)?))
        })
    }
}

fn with_the_sizes_of_tenants_apart() -> Application {
    with_tenants("tenant-files").create()
}

/// Files and sizes on two open disks, and `private` named as private.
fn with_tenants(private: &str) -> ApplicationBuilder {
    host(otwdesign_media::service_provider::<Account>().disk_provider(ForEachTenant))
        .with_env("MEDIA_CONVERSIONS_DISK", "public")
        .with_env("MEDIA_DISK", "files")
        .with_env("MEDIA_PRIVATE_DISKS", private)
        .with_config(|config, _| {
            let folder = LocalDisk::new("storage/app/files").mount("/files").public();
            config
                .filesystems
                .disks
                .insert("files".to_owned(), DiskConfig::Local(folder));
        })
}

/// The start doesn't judge the environment's two names where an application's own provider answers with others.
#[tokio::test]
async fn an_applications_own_provider_is_not_judged_by_the_environments_names() {
    if driver() == "sqlite" {
        return;
    }
    let host = with_tenants("files")
        .with_envs(made_up_keys())
        .with_config(|config, _| {
            let bucket = config.filesystems.disks["s3"].clone();
            config.filesystems.disks.insert("files".to_owned(), bucket);
        });

    host.create().boot().await.expect("it starts");
}

/// Which disks an application's own provider answers with isn't known at the start. Where it would keep a private file's
/// sizes in the open, no picture is stored, and the log says why.
#[laravel::test(app = with_the_sizes_of_tenants_apart)]
async fn an_applications_own_provider_keeps_no_private_file_apart_from_its_sizes(
    app: Application,
) -> laravel::Result<()> {
    keep_the_log();
    let (_disk, _files) = (laravel::storage::fake("public")?, laravel::storage::fake("files")?);
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;

    let answer = AssertUnwindSafe(upload(&app, &ada, "a photo.png", &files::png(1200, 900)))
        .catch_unwind()
        .await
        .expect("an answer");

    assert_eq!(answer.status().as_u16(), 503, "{}", answer.text());
    assert!(at("files").await.is_empty());
    assert_nothing_stored().await;
    let why = "the application's own provider of disks keeps the library's files at `tenant-files`, which \
               MEDIA_PRIVATE_DISKS names, and their smaller sizes at `tenant-public`, which it doesn't. Both have to be \
               private, or neither";
    let log = logged_here();
    assert!(log.iter().any(|line| line.contains(why)), "{log:#?}");
    let moved = said(&app, "media:move", 1).await;
    assert!(moved.contains(why), "{moved}");

    Ok(())
}
