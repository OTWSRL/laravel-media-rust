//! The library on SQLite: its files are kept on this server's disk, and in no bucket.
//!
//! Spatie's media library writes a file inside a database transaction of its own, and SQLite
//! lets one writer in at a time: with the files in a bucket every request that writes would
//! wait for each file's way there. So with its rows in SQLite the library takes no bucket for
//! new files. That the application does not start with one named in the environment is asked
//! of the example site as a program (`site/tests/start.rs`). Here: what the Media Settings
//! screen does there, and what becomes of a site that was moved to SQLite with a bucket chosen
//! on that screen: it starts, its uploads are refused with the reason until this server's disk
//! is chosen, and files that already lie in the bucket are still shown and can be deleted.
//!
//! These run where the tests run on SQLite, the quick check among them, and do nothing on the
//! three servers. The last part of the moved site needs the test store, as tests/bucket.rs
//! does: without its key that part says so and is left out.

mod common;

use std::fmt::Write;

use common::*;
use laravel::db;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_media::Item;
use spatie_medialibrary::{Media, MediaLibrary, ModelRef};

/// Where the test store is, as tests/bucket.rs finds it.
fn store() -> String {
    std::env::var("MEDIA_TEST_STORE_ADDRESS")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:9961".to_owned())
}

fn key_and_secret() -> Option<(String, String)> {
    let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let found = read("MEDIA_TEST_STORE_KEY").zip(read("MEDIA_TEST_STORE_SECRET"));
    assert!(
        found.is_some() || read("MEDIA_TEST_STORE_REQUIRED").is_none(),
        "the store's key and secret were asked for and are not set"
    );

    found
}

/// Whether the tests run on SQLite. On a server these tests have nothing to ask.
fn on_sqlite() -> bool {
    let sqlite = driver() == "sqlite";
    if !sqlite {
        eprintln!("Not SQLite: what the library does with a bucket on a server is asked by the other tests.");
    }

    sqlite
}

/// The host, whose operator named the test store as a service of their own.
fn with_the_store() -> Application {
    bare().with_env("MEDIA_STORAGE_TRUSTED", store()).create()
}

/// The three reasons the screen and every refusal give, and what to change.
const REASONS: [&str; 5] = [
    "The site's database is SQLite",
    "a site that runs as several copies",
    "lets one writer in at a time",
    "inside a database transaction",
    "PostgreSQL, MySQL or MariaDB",
];

/// What the page at `path` says after `after`, as text: what a refused form was told, what an
/// action said, and what a list's rows show.
async fn told(app: &Application, after: &TestResponse, path: &str) -> String {
    let props = page(app, after, path).await;
    let mut said = format!("{} {}", props["errors"], props["admin"]["notice"]);
    for row in props["rows"].as_array().into_iter().flatten() {
        let _ = write!(said, " {}", row["cells"]);
    }

    said
}

async fn act(app: &Application, session: &TestResponse, action: &str, id: &str) -> TestResponse {
    app.post("/admin/media-settings/bulk")
        .with_cookies_from(session)
        .form([("action", action), ("ids[]", id)])
        .await
}

/// A bucket's keys as a row keeps them, bound to the bucket they open.
#[derive(serde::Serialize)]
struct Keys<'a> {
    id: &'a str,
    secret: &'a str,
    opens: String,
}

/// A bucket as the site saved it while it ran on another database: a row this process never
/// wrote. It says that new files go to it when `current` does.
async fn saved_before(folder: &str, keys: Option<(&str, &str)>, current: bool) -> laravel::Result<i64> {
    let now = laravel::now().timestamp();
    let (endpoint, bucket, region) = (store(), "media-tests", "us-east-1");
    let sealed = match keys {
        Some((id, secret)) => laravel::crypt::encrypt(&Keys {
            id,
            secret,
            opens: format!("other|{endpoint}|{region}|{bucket}"),
        })?,
        None => "written by another copy".to_owned(),
    };
    db::table("media_storage")
        .insert(db::values! {
            kind: "bucket",
            service: "other",
            bucket: bucket,
            region: region,
            endpoint: endpoint.clone(),
            path_style: true,
            folder: folder,
            public_url: "",
            served_from: format!("{endpoint}/{bucket}/{folder}/"),
            keys: sealed,
            current: current.then_some(true),
            used: true,
            what: format!("{endpoint} {bucket} {folder}"),
            created_at: now,
            updated_at: now,
        })
        .await?;
    let id: Option<i64> = db::table("media_storage")
        .filter(db::col("folder").eq(folder))
        .value("id")
        .await?;

    Ok(id.expect("the row that was written"))
}

/// Which place new files go to, by the table: its key, or none where the environment decides.
async fn new_files_go_to() -> Option<i64> {
    db::table("media_storage")
        .filter(db::col("current").eq(true))
        .value("id")
        .await
        .expect("the saved places")
}

/// A file of the library's that lies in the saved bucket, as one that was uploaded while the site ran on another
/// database: its record and its item.
async fn a_file_in(bucket: i64) -> laravel::Result<(Media, Item)> {
    let library = laravel::resolve::<MediaLibrary>().await?;
    let owner = 4_611_686_018_000_000_001_i64;
    let media = library
        .add_media_from_bytes(
            &ModelRef::new(otwdesign_media::OWNER, owner),
            "in-the-bucket.pdf",
            files::pdf(),
        )
        .using_name("In the bucket")
        .to_media_collection("file", Some(&format!("media-storage-{bucket}")))
        .await?;
    let item = create!(Item {
        owner: owner,
        title: "In the bucket",
        alt: "",
        caption: "",
        description: "",
        file_name: "in-the-bucket.pdf",
        mime_type: "application/pdf",
        kind: "document",
        size: i64::try_from(files::pdf().len()).unwrap_or(0),
        width: None::<i32>,
        height: None::<i32>,
        uploader_id: 2_i64,
        month: 202_612,
        storage: Some(bucket),
    })
    .await?;

    Ok((media, item))
}

#[laravel::test(app = create)]
async fn on_sqlite_the_screen_adds_no_bucket_and_says_why(app: Application) -> laravel::Result<()> {
    if !on_sqlite() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;

    // The list says why, with the three reasons and what to change, and offers no way to a form.
    let list = page(&app, &adas, "/admin/media-settings").await;
    let said = told(&app, &adas, "/admin/media-settings").await;
    for reason in REASONS {
        assert!(said.contains(reason), "{reason}: {said}");
    }
    assert!(said.contains("No bucket is added here"), "{said}");
    assert!(!list.to_string().contains("media-settings/new"), "{list}");
    // The form for a new bucket is not there, and the route that takes one refuses it too.
    let form = visit(&app, &adas, "/admin/media-settings/new").await;
    assert_eq!(form.status().as_u16(), 404, "{}", form.text());
    let added = app
        .post("/admin/media-settings")
        .with_cookies_from(&adas)
        .form([
            ("values[service]", "other"),
            ("values[bucket]", "media-tests"),
            ("values[endpoint]", "https://storage.example.com"),
            ("values[path_style]", "1"),
            ("values[key_id]", "\"AKIAEXAMPLE\""),
            ("values[secret]", "\"a-long-secret\""),
            ("values[use_now]", "1"),
        ])
        .await;
    assert_eq!(added.status().as_u16(), 404, "{}", added.text());
    assert_eq!(rows("media_storage").await, 0, "a storage was saved");
    // "Test connection" is under every row, since the admin draws a list's actions for all its
    // rows alike. Under the row that only says why, it says that the row is no storage; under
    // the two storages that are the server's own, that there is nothing to test.
    for (row, kind, words) in [
        ("sqlite", "error", "Nothing was tested: this row is no storage."),
        (
            "environment",
            "success",
            "Nothing to test: this storage is the server's own",
        ),
        ("disk", "success", "Nothing to test: this storage is the server's own"),
        ("7", "error", "That storage is no longer there."),
        ("anything", "error", "That storage is no longer there."),
    ] {
        let tested = act(&app, &adas, "test", row).await;
        let notice = page(&app, &tested, "/admin/media-settings").await["admin"]["notice"].to_string();
        assert!(notice.contains(words) && notice.contains(kind), "{row}: {notice}");
    }

    // The files are kept on this server's disk, as they were: an upload is taken.
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "kept-here.pdf", &files::pdf()).await;
    assert_eq!(
        media_of(id).await.expect("the file's record").disk,
        "public",
        "the file went elsewhere"
    );

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn a_site_moved_to_sqlite_with_a_bucket_chosen_starts_refuses_uploads_and_is_put_right_on_the_screen(
    app: Application,
) -> laravel::Result<()> {
    if !on_sqlite() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let folder = format!("moved{}", laravel::str::random(12).to_lowercase());
    let keys = key_and_secret();
    let bucket = saved_before(
        &folder,
        keys.as_ref().map(|(key, secret)| (key.as_str(), secret.as_str())),
        true,
    )
    .await?;
    // The application started: this test's own requests are answered.
    let (adas, arts) = (enter(&app, "Ada").await, enter(&app, "Art").await);

    // An upload is refused, in the upload's own answer. Who may not see Media Settings is told
    // that an administrator has to look; an administrator is told why, and what to change.
    let refused = upload(&app, &arts, "not-stored.pdf", &files::pdf()).await;
    assert_eq!(
        refusal(&refused),
        "The file was not stored. The library's storage can't be used at the moment. An administrator has to look at \
         Media Settings."
    );
    let refused = refusal(&upload(&app, &adas, "not-stored.pdf", &files::pdf()).await);
    assert!(refused.starts_with("The file was not stored. "), "{refused}");
    for reason in REASONS {
        assert!(refused.contains(reason), "{reason}: {refused}");
    }
    assert!(
        refused.contains("Choose this server's disk under Media Settings"),
        "{refused}"
    );
    assert_eq!(
        (rows("media_items").await, rows("media").await),
        (0, 0),
        "something was kept"
    );
    assert_eq!(stored_files().await, Vec::<String>::new(), "a file was written");

    // The screen says what is so: at the top, and at the bucket's own row.
    let said = told(&app, &adas, "/admin/media-settings").await;
    assert!(
        said.contains("New files are set to go to a bucket, so no file is stored at the moment"),
        "{said}"
    );
    assert!(
        said.contains("Chosen, and no file is stored: the site's database is SQLite"),
        "{said}"
    );
    // "Store new files here" under the bucket is refused at its route, with the reason, and so
    // is one for a bucket that does not take new files.
    let other = saved_before(&format!("{folder}b"), None, false).await?;
    for asked in [bucket, other] {
        let chosen = act(&app, &adas, "use", &asked.to_string()).await;
        chosen.assert_redirect();
        let said = told(&app, &chosen, "/admin/media-settings").await;
        assert!(said.contains("Nothing was changed."), "{said}");
        assert!(said.contains("lets one writer in at a time"), "{said}");
        assert_eq!(new_files_go_to().await, Some(bucket), "the choice was changed");
    }
    // A saved bucket's connection can still be tested there: its old files are served from it.
    // The action is not refused for the database's sake: with the store's key it says that the
    // connection works, and without one that the keys can't be read.
    let tested = act(&app, &adas, "test", &bucket.to_string()).await;
    tested.assert_redirect();
    let said = notice(&app, &tested, "/admin/media-settings").await.to_string();
    assert!(!said.contains("SQLite"), "{said}");
    assert!(
        said.contains(if keys.is_some() {
            "The connection works"
        } else {
            "keys can't be read"
        }),
        "{said}"
    );

    // The administrator chooses this server's disk on its own screen, and uploads work.
    let chosen = app
        .put("/admin/media-settings/disk/edit")
        .with_cookies_from(&adas)
        .form([("values[confirm]", "1")])
        .await;
    chosen.assert_redirect();
    let here = new_files_go_to().await;
    assert!(here.is_some() && here != Some(bucket), "{here:?}");
    let id = uploaded(&app, &arts, "stored-here.pdf", &files::pdf()).await;
    assert_eq!(media_of(id).await.expect("the file's record").disk, "public");
    assert_eq!(stored_files().await.len(), 1, "{:?}", stored_files().await);
    let said = told(&app, &adas, "/admin/media-settings").await;
    assert!(!said.contains("so no file is stored at the moment"), "{said}");

    // A file that already lies in the bucket is still listed with its address there, and
    // deleted, its file with it. Without the store's key this part is left out.
    if keys.is_none() {
        eprintln!("No store: the file in the bucket is not asked about. Run ./test-all.sh.");
        return Ok(());
    }
    let library = laravel::resolve::<MediaLibrary>().await?;
    let (media, item) = a_file_in(bucket).await?;
    account_as("Eve", "editor").await?;
    let eves = enter(&app, "Eve").await;
    let list = page(&app, &eves, "/admin/media?mode=list").await;
    let row = list["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["cells"]["name"] == "in-the-bucket.pdf")
        .unwrap_or_else(|| panic!("the file in the bucket is not listed: {list}"))
        .clone();
    let address = row["file"]["url"].as_str().unwrap_or_default().to_owned();
    assert!(
        address.starts_with(&format!("{}/media-tests/{folder}/", store())),
        "{address}"
    );
    let fetched = laravel::http::client::get(&address).await?;
    assert_eq!(fetched.status().as_u16(), 200, "{address}");
    // Its own screen opens, and its title is saved, which Spatie's library is told too.
    let opened = page(&app, &eves, &format!("/admin/media/{}/edit", item.id)).await;
    assert_eq!(opened["values"]["file_url"], address.as_str(), "{opened}");
    save(&app, &eves, item.id, &[("title", "Still in the bucket")])
        .await
        .assert_redirect();
    assert_eq!(
        Item::find(item.id).await?.expect("the item").title,
        "Still in the bucket"
    );
    assert_eq!(library.find(media.id).await?.name, "Still in the bucket");
    let deleted = bulk(&app, &eves, "delete", &[item.id]).await;
    deleted.assert_redirect();
    assert!(
        notice(&app, &deleted, "/admin/media")
            .await
            .to_string()
            .contains("permanently deleted"),
        "the file was not deleted"
    );
    assert!(Item::find(item.id).await?.is_none(), "the item is still there");
    assert!(library.find(media.id).await.is_err(), "the record is still there");
    let gone = laravel::http::client::get(&address).await?;
    assert_eq!(
        gone.status().as_u16(),
        404,
        "the file is still in the bucket: {address}"
    );

    Ok(())
}

/// A site that was moved to SQLite takes its files home: from the bucket they lie in to this server's disk. The other
/// way round it is refused, for the reasons an upload is.
#[laravel::test(app = with_the_store)]
async fn a_site_moved_to_sqlite_takes_its_files_home_and_moves_none_to_a_bucket(
    app: Application,
) -> laravel::Result<()> {
    if !on_sqlite() {
        return Ok(());
    }
    let Some((key, secret)) = key_and_secret() else {
        eprintln!("No store: nothing is moved. Run ./test-all.sh.");
        return Ok(());
    };
    let _disk = laravel::storage::fake("public")?;
    let folder = format!("home{}", laravel::str::random(12).to_lowercase());
    let bucket = saved_before(&folder, Some((&key, &secret)), true).await?;
    let (media, item) = a_file_in(bucket).await?;

    let refused = app
        .command(&format!("media:move --from public --to media-storage-{bucket}"))
        .await;
    refused.assert_exit_code(1);
    for reason in REASONS {
        assert!(
            refused.error_output().contains(reason),
            "{reason}: {}",
            refused.error_output()
        );
    }
    db::table("media_storage")
        .update(db::values! { current: None::<bool> })
        .await?;
    app.command(&format!("media:move --from media-storage-{bucket} --to public"))
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("1 file moved");

    assert_eq!(stored_files().await, [media.original_path.as_str()]);
    let now = media_of(item.id).await.expect("the record");
    assert_eq!((now.disk.as_str(), now.name.as_str()), ("public", "In the bucket"));
    let old = format!("{}/media-tests/{folder}/{}", store(), media.original_path);
    assert_eq!(laravel::http::client::get(&old).await?.status().as_u16(), 200);
    app.command(&format!(
        "media:move --from media-storage-{bucket} --to public --remove-old"
    ))
    .await
    .assert_exit_code(0);
    assert_eq!(laravel::http::client::get(&old).await?.status().as_u16(), 404);
    assert_eq!(stored_files().await, [media.original_path]);

    Ok(())
}

/// An application's own provider of disks, which answers for every disk the environment names
/// with a bucket: a disk that is called `public` and is none of this server's.
struct ElsewhereWhateverTheName;

impl spatie_medialibrary::DiskProvider for ElsewhereWhateverTheName {
    fn pin<'a>(
        &'a self,
        name: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<String, spatie_medialibrary::Error>> {
        Box::pin(async move { Ok(name.to_owned()) })
    }

    fn resolve<'a>(
        &'a self,
        _: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<spatie_medialibrary::ResolvedDisk, spatie_medialibrary::Error>>
    {
        Box::pin(async move {
            let bucket = laravel::config::filesystems::S3Disk::new("a-bucket-of-no-store", "us-east-1")
                .credentials("a-key-for-no-store", "a-secret-for-no-store")
                .endpoint("https://storage.example.com")
                .path_style();

            Ok(spatie_medialibrary::ResolvedDisk::new(laravel::storage::build(bucket)?))
        })
    }
}

fn with_disks_of_its_own() -> Application {
    host(otwdesign_media::service_provider::<Account>().disk_provider(ElsewhereWhateverTheName)).create()
}

/// What a disk is called decides nothing. An application whose own provider of disks answers
/// with a bucket for the disk the environment names, here under the name `public`, starts on
/// SQLite, since that provider is not asked when the application starts; and each upload asks
/// it, finds a bucket, and is refused before anything is sent to any store.
#[laravel::test(app = with_disks_of_its_own)]
async fn a_bucket_behind_an_applications_own_provider_of_disks_is_refused_by_each_upload(
    app: Application,
) -> laravel::Result<()> {
    if !on_sqlite() {
        return Ok(());
    }
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;

    let refused = refusal(&upload(&app, &adas, "not-stored.pdf", &files::pdf()).await);

    assert!(refused.starts_with("The file was not stored. "), "{refused}");
    for reason in REASONS {
        assert!(refused.contains(reason), "{reason}: {refused}");
    }
    assert_eq!(
        (rows("media_items").await, rows("media").await),
        (0, 0),
        "something was kept"
    );

    Ok(())
}
