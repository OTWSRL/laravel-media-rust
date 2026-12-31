//! The test store and what is done with it on the Media Settings screen, for the tests of a bucket that is added there.
//!
//! It is the MinIO of tests/databases.yml, on 127.0.0.1:9961, with the key and the secret in `MEDIA_TEST_STORE_KEY` and
//! `MEDIA_TEST_STORE_SECRET`. Without them each test says so and does nothing, unless `MEDIA_TEST_STORE_REQUIRED` is
//! set: then it fails.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

use super::{bare, driver, page};

/// The two buckets of the test store, which anyone may read by address.
pub const FIRST: &str = "media-tests";
pub const SECOND: &str = "media-stack";
/// The one that is closed to everyone but its keys.
pub const CLOSED: &str = "media-closed";

/// Where the store is: the test servers' own, unless a builder's own is named.
pub fn store() -> String {
    std::env::var("MEDIA_TEST_STORE_ADDRESS")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:9961".to_owned())
}

pub fn key_and_secret() -> Option<(String, String)> {
    let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let found = read("MEDIA_TEST_STORE_KEY").zip(read("MEDIA_TEST_STORE_SECRET"));
    assert!(
        found.is_some() || read("MEDIA_TEST_STORE_REQUIRED").is_none(),
        "the store's key and secret were asked for and are not set"
    );

    found
}

pub fn stored() -> bool {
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

/// A folder of a bucket for one test, so that tests side by side each see only their own files.
pub fn folder() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let moment = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());

    format!(
        "s{}-{}-{moment}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )
}

/// The host, whose operator named the test store as a service of their own.
pub fn with_the_store() -> Application {
    bare().with_env("MEDIA_STORAGE_TRUSTED", store()).create()
}

/// The same, with a worker's queue in the database.
pub fn with_the_store_and_a_queue() -> Application {
    with_a_queue().create()
}

pub fn with_a_queue() -> ApplicationBuilder {
    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", store())
        .with_env("QUEUE_CONNECTION", "database")
}

/// What a form for a bucket of the test store sends.
pub fn bucket_form(bucket: &str, folder: &str, key: &str, secret: &str) -> Vec<(&'static str, String)> {
    vec![
        ("service", "other".to_owned()),
        ("bucket", bucket.to_owned()),
        ("region", String::new()),
        ("endpoint", store()),
        ("path_style", "1".to_owned()),
        ("folder", folder.to_owned()),
        ("public_url", String::new()),
        ("key_id", key.to_owned()),
        ("secret", secret.to_owned()),
        ("use_now", "1".to_owned()),
    ]
}

/// A form's fields as the admin's page sends them. A password box's value goes as JSON text,
/// as the page sends it.
pub fn sent(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| {
            let value = if matches!(*key, "key_id" | "secret") && !value.is_empty() {
                serde_json::to_string(value).expect("a text")
            } else {
                value.clone()
            };

            (format!("values[{key}]"), value)
        })
        .collect()
}

pub async fn add(app: &Application, session: &TestResponse, pairs: &[(&str, String)]) -> TestResponse {
    app.post("/admin/media-settings")
        .with_cookies_from(session)
        .form(sent(pairs))
        .await
}

pub async fn change(app: &Application, session: &TestResponse, id: i64, pairs: &[(&str, String)]) -> TestResponse {
    app.put(format!("/admin/media-settings/{id}/edit"))
        .with_cookies_from(session)
        .form(sent(pairs))
        .await
}

pub async fn act(app: &Application, session: &TestResponse, action: &str, ids: &[&str]) -> TestResponse {
    let mut form = vec![("action".to_owned(), action.to_owned())];
    form.extend(ids.iter().map(|id| ("ids[]".to_owned(), (*id).to_owned())));

    app.post("/admin/media-settings/bulk")
        .with_cookies_from(session)
        .form(form)
        .await
}

/// "Store new files on this server's disk", ticked and saved on the disk's own screen.
pub async fn choose_the_disk(app: &Application, session: &TestResponse) -> TestResponse {
    app.put("/admin/media-settings/disk/edit")
        .with_cookies_from(session)
        .form(sent(&[("confirm", "1".to_owned())]))
        .await
}

/// What the page at `path` says after `after`, as text: what a refused form was told, what an
/// action said, what a list's rows show and what a form's fields explain.
pub async fn told(app: &Application, after: &TestResponse, path: &str) -> String {
    let props = page(app, after, path).await;
    let mut said = format!("{} {}", props["errors"], props["admin"]["notice"]);
    for row in props["rows"].as_array().into_iter().flatten() {
        let _ = write!(said, " {}", row["cells"]);
    }
    for field in props["fields"].as_array().into_iter().flatten() {
        let _ = write!(said, " {}", field["help"]);
    }

    said
}

/// The saved places, as the table has them.
#[derive(Debug, Clone, db::FromRow)]
pub struct Kept {
    pub id: i64,
    pub kind: String,
    pub bucket: String,
    pub folder: String,
    pub public_url: String,
    pub served_from: String,
    pub keys: String,
    pub current: Option<bool>,
}

pub async fn kept() -> Vec<Kept> {
    db::table("media_storage")
        .select((
            "id",
            "kind",
            "bucket",
            "folder",
            "public_url",
            "served_from",
            "keys",
            "current",
        ))
        .order_by("id")
        .get()
        .await
        .expect("the saved places")
}

/// Adds a bucket of the test store that takes new files, and answers with its key.
pub async fn bucket_added(app: &Application, session: &TestResponse, bucket: &str, folder: &str) -> i64 {
    let (key, secret) = key_and_secret().expect("the store's key");
    let before: Vec<i64> = kept().await.iter().map(|place| place.id).collect();
    let added = add(app, session, &bucket_form(bucket, folder, &key, &secret)).await;
    added.assert_redirect();
    let new: Vec<Kept> = kept()
        .await
        .into_iter()
        .filter(|place| !before.contains(&place.id))
        .collect();
    assert_eq!(
        new.len(),
        1,
        "no storage was added: {}",
        told(app, &added, "/admin/media-settings/new").await
    );

    new[0].id
}

/// What a visitor with no key gets at an address: the status and the file.
pub async fn fetched(address: &str) -> (u16, Vec<u8>) {
    let answer = laravel::http::client::get(address).await.expect("the store's answer");

    (answer.status().as_u16(), answer.bytes().to_vec())
}

/// Every file under `folder` of `bucket`, read with the store's own key.
pub async fn in_the_bucket(bucket: &str, folder: &str) -> Vec<String> {
    use futures_util::StreamExt;
    use laravel::config::filesystems::S3Disk;

    let (key, secret) = key_and_secret().expect("the store's key");
    let disk = laravel::storage::build(
        S3Disk::new(bucket, "us-east-1")
            .endpoint(store())
            .path_style()
            .prefix(folder)
            .credentials(key, secret),
    )
    .expect("the bucket's disk");
    let mut found: Vec<String> = disk
        .all_files("")
        .map(|file| file.expect("a file's path"))
        .collect()
        .await;
    found.sort();

    found
}

/// Removes what a test left in its folder of a bucket.
pub async fn empty(bucket: &str, folder: &str) {
    use laravel::config::filesystems::S3Disk;

    let (key, secret) = key_and_secret().expect("the store's key");
    let disk = laravel::storage::build(
        S3Disk::new(bucket, "us-east-1")
            .endpoint(store())
            .path_style()
            .prefix(folder)
            .credentials(key, secret),
    )
    .expect("the bucket's disk");
    for path in in_the_bucket(bucket, folder).await {
        disk.delete(&path).await.expect("a file of this test's own");
    }
}

/// What the form sends for a bucket whose files are private.
pub fn private_form(bucket: &str, folder: &str) -> Vec<(&'static str, String)> {
    let (key, secret) = key_and_secret().expect("the store's key");
    let mut form = bucket_form(bucket, folder, &key, &secret);
    form.push(("private", "1".to_owned()));

    form
}

/// Adds the closed bucket, which takes new files from then on.
pub async fn closed_added(app: &Application, session: &TestResponse, folder: &str) -> i64 {
    let added = add(app, session, &private_form(CLOSED, folder)).await;
    added.assert_redirect();
    let said = told(app, &added, "/admin/media-settings/new").await;

    kept()
        .await
        .iter()
        .rev()
        .find(|place| place.bucket == CLOSED && place.folder == folder)
        .unwrap_or_else(|| panic!("no storage was added: {said}"))
        .id
}
