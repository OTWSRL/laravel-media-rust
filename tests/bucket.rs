//! The library with its files in a real S3-compatible store, as an application of several
//! copies keeps them: what is stored there, what the store then tells a browser each file is,
//! what a refusal leaves behind, and where the admin's pages are told pictures come from.
//!
//! These run against the MinIO of tests/databases.yml, on 127.0.0.1:9961, with the key and the
//! secret in `MEDIA_TEST_STORE_KEY` and `MEDIA_TEST_STORE_SECRET`: `./test-all.sh` asks the
//! store's container for them. Without them each test here says so and does nothing, unless
//! `MEDIA_TEST_STORE_REQUIRED` is set, as `./test-all.sh` sets it: then it fails.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};

use common::files::{self, SECRETS};
use common::*;
use laravel::testing::prelude::*;

/// Where the store is: the test servers' own. Whoever runs a second set of test servers beside
/// them names theirs in `MEDIA_TEST_STORE_ADDRESS`; `./test-all.sh` takes the name away, so that
/// a whole run always writes to, and deletes from, the store it asked for.
fn store() -> String {
    std::env::var("MEDIA_TEST_STORE_ADDRESS")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:9961".to_owned())
}
const BUCKET: &str = "media-tests";

fn key_and_secret() -> Option<(String, String)> {
    let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let found = read("MEDIA_TEST_STORE_KEY").zip(read("MEDIA_TEST_STORE_SECRET"));
    assert!(
        found.is_some() || read("MEDIA_TEST_STORE_REQUIRED").is_none(),
        "the store's key and secret were asked for and are not set"
    );

    found
}

/// A folder of the bucket for one test's application, so that tests side by side, and runs
/// one after another, each see only their own files.
fn folder() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let moment = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());

    format!(
        "t{}-{}-{moment}/",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )
}

/// The host, with its files in the store. Without the store's key it is the usual host, and
/// the test that asked for it does nothing.
fn in_a_bucket() -> Application {
    let Some((key, secret)) = key_and_secret() else {
        return create();
    };
    // With its rows in SQLite the application does not start with its files in a bucket: the
    // tests here then get the usual host, and do nothing.
    if driver() == "sqlite" {
        return create();
    }

    bare()
        .with_env("MEDIA_DISK", "s3")
        .with_env("AWS_ENDPOINT", store())
        .with_env("AWS_BUCKET", BUCKET)
        .with_env("AWS_USE_PATH_STYLE_ENDPOINT", "true")
        .with_env("AWS_DEFAULT_REGION", "us-east-1")
        .with_env("AWS_ACCESS_KEY_ID", &key)
        .with_env("AWS_SECRET_ACCESS_KEY", &secret)
        .with_env("AWS_PREFIX", folder())
        .create()
}

/// Whether the test has a store to run against.
fn stored() -> bool {
    let there = key_and_secret().is_some();
    if !there {
        eprintln!("No store: set MEDIA_TEST_STORE_KEY and MEDIA_TEST_STORE_SECRET, or run ./test-all.sh.");
    }
    // With its rows in SQLite the library keeps no file in a bucket: there these tests do
    // nothing, and the tests of that refusal run in their place.
    if there && driver() == "sqlite" {
        eprintln!("No bucket on SQLite: this test runs on PostgreSQL, MySQL and MariaDB.");
        return false;
    }

    there
}

/// Every file of this test's folder of the bucket.
async fn in_the_bucket() -> Vec<String> {
    use futures_util::StreamExt;

    let disk = laravel::storage::disk("s3").expect("the bucket's disk");
    let mut found: Vec<String> = disk
        .all_files("")
        .map(|file| file.expect("a file's path"))
        .collect()
        .await;
    found.sort();

    found
}

/// Removes what the test left in its folder of the bucket.
async fn empty_the_folder() {
    let disk = laravel::storage::disk("s3").expect("the bucket's disk");
    for path in in_the_bucket().await {
        disk.delete(&path).await.expect("a file of this test's own");
    }
}

/// What a visitor with no key gets at an address of the bucket: the status, the type the
/// store says the file is, and the file.
async fn fetched(address: &str) -> (u16, String, Vec<u8>) {
    let answer = laravel::http::client::get(address).await.expect("the store's answer");

    (
        answer.status().as_u16(),
        answer.header("content-type").unwrap_or_default().to_owned(),
        answer.bytes().to_vec(),
    )
}

#[laravel::test(app = in_a_bucket)]
async fn a_photo_goes_to_the_bucket_and_is_served_from_there_as_what_it_is(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    let sent = files::jpeg_from_a_phone(640, 480, 6);
    let taken = upload(&app, &arts, "From My Phone.JPG", &sent).await;
    assert_eq!(taken.status().as_u16(), 201, "{}", taken.text());
    let file = taken.json()["row"]["file"].clone();
    let address = file["url"].as_str().expect("the file's address").to_owned();
    // The address is the bucket's, in this application's folder of it, under the stored name.
    assert!(address.starts_with(&format!("{}/{BUCKET}/t", store())), "{address}");
    assert!(address.ends_with("/from-my-phone.jpg"), "{address}");

    // Anyone can fetch it there, and is told it is a JPEG. What they get holds nothing of the
    // camera's record but which way up the photo is.
    let (status, kind, bytes) = fetched(&address).await;
    assert_eq!((status, kind.as_str()), (200, "image/jpeg"));
    for secret in SECRETS {
        assert!(!files::holds(&bytes, secret), "the bucket serves {secret}");
    }
    assert_eq!(files::orientation(&bytes), 6);
    assert_eq!(files::pixels(&bytes), files::pixels(&sent));

    // Its sizes were made by the queue's work and lie beside it, each a JPEG too.
    let list = page(&app, &arts, "/admin/media").await;
    let sizes = list["rows"][0]["file"]["sizes"].as_array().expect("sizes").clone();
    assert_eq!(sizes.len(), 2, "{sizes:?}");
    for size in &sizes {
        let (status, kind, bytes) = fetched(size["url"].as_str().unwrap()).await;
        assert_eq!((status, kind.as_str()), (200, "image/jpeg"), "{}", size["name"]);
        assert_eq!(
            files::measures(&bytes),
            (
                size["width"].as_u64().unwrap() as u32,
                size["height"].as_u64().unwrap() as u32
            )
        );
    }
    assert_eq!(in_the_bucket().await.len(), 3);

    // The admin's pages are told that pictures come from this application's folder of the
    // bucket, by its path, and nothing else does: the store's host is every bucket's.
    let policy = app
        .get("/admin/login")
        .await
        .header("content-security-policy")
        .unwrap_or_default()
        .to_owned();
    let folder = address[format!("{}/{BUCKET}/", store()).len()..]
        .split('/')
        .next()
        .expect("the application's folder of the bucket");
    assert!(
        policy.contains(&format!("img-src 'self' data: {}/{BUCKET}/{folder}/;", store())),
        "{policy}"
    );
    assert_eq!(policy.matches("http").count(), 1, "{policy}");

    // Deleted, it is gone from the bucket with its sizes.
    let id: i64 = taken.json()["row"]["id"].as_str().unwrap().parse().unwrap();
    bulk(&app, &arts, "delete", &[id]).await.assert_redirect();
    assert_eq!(in_the_bucket().await, Vec::<String>::new());
    assert_eq!(fetched(&address).await.0, 404);

    Ok(())
}

#[laravel::test(app = in_a_bucket)]
async fn the_bucket_tells_a_browser_what_each_file_is_by_its_ending_and_never_a_page(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes, said) in [
        ("a.jpg", files::jpeg(20, 20), "image/jpeg"),
        ("a.jpeg", files::jpeg(20, 20), "image/jpeg"),
        ("a.png", files::png_with_notes(20, 20, 3), "image/png"),
        ("a.gif", files::gif(20, 20), "image/gif"),
        ("a.webp", files::webp_with_notes(20, 20, 1), "image/webp"),
        ("a.pdf", files::pdf(), "application/pdf"),
        ("a.wav", files::wav(), "audio/"),
        (
            "a.docx",
            files::docx(),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
    ] {
        let taken = upload(&app, &arts, name, &bytes).await;
        assert_eq!(taken.status().as_u16(), 201, "{name}: {}", taken.text());
        let address = taken.json()["row"]["file"]["url"].as_str().unwrap().to_owned();
        let (status, kind, served) = fetched(&address).await;
        assert_eq!(status, 200, "{name}");
        assert!(kind.starts_with(said), "{name} is served as {kind}");
        // Whatever it is, it is not something a browser reads as a page or runs.
        for runs in ["html", "xml", "svg", "javascript", "text/"] {
            assert!(
                !kind.contains(runs) || kind.contains("openxmlformats"),
                "{name} is served as {kind}"
            );
        }
        for secret in SECRETS {
            assert!(!files::holds(&served, secret), "{name} is served with {secret}");
        }
    }
    empty_the_folder().await;

    Ok(())
}

#[laravel::test(app = in_a_bucket)]
async fn a_refused_upload_leaves_nothing_in_the_bucket(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes) in [
        ("page.html", files::html()),
        ("drawing.svg", files::svg()),
        ("page.jpg", files::html()),
        ("drawing.png", files::svg()),
        ("photo.png", files::jpeg(20, 20)),
        ("shell.php.jpg", files::jpeg(20, 20)),
        ("both.gif", files::page_that_begins_as_a_gif()),
        ("both.jpg", files::page_that_begins_as_a_jpeg()),
        ("claims.png", files::png_claiming(20_000, 20_000)),
        ("empty.pdf", Vec::new()),
        ("archive.zip", files::zip()),
    ] {
        let refused = upload(&app, &arts, name, &bytes).await;
        assert_eq!(refused.status().as_u16(), 422, "{name}: {}", refused.text());
    }
    assert_eq!(in_the_bucket().await, Vec::<String>::new());
    assert_eq!(rows("media_items").await, 0);
    assert_eq!(rows("media").await, 0);
    // The bucket hands out a file to whoever knows its address, and its list to nobody.
    let (status, _, _) = fetched(&format!("{}/{BUCKET}/?list-type=2", store())).await;
    assert_eq!(status, 403);

    Ok(())
}
