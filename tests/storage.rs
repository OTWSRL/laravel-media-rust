//! The Media Settings screen: who reaches it, which addresses it takes, that a bucket is saved
//! only when its test passes, that its keys are in no answer and no log, what a changed
//! application key does, and that a file stays where it was stored when new files go elsewhere.
//!
//! The tests of a bucket run against the MinIO of tests/databases.yml, on 127.0.0.1:9961, in
//! its two buckets, with the key and the secret in `MEDIA_TEST_STORE_KEY` and
//! `MEDIA_TEST_STORE_SECRET`, as tests/bucket.rs does. Without them each says so and does
//! nothing, unless `MEDIA_TEST_STORE_REQUIRED` is set: then it fails.

mod common;

use std::fmt::{Debug, Write as _};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};

use common::files;
use common::*;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::Request;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_admin::{Action, Column, ListQuery, Listing, RegistersAdmin, Resource, Values};
use serde_json::Value;
use spatie_medialibrary::{MediaLibrary, ModelRef};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// The two buckets of the test store, which anyone may read by address.
const FIRST: &str = "media-tests";
const SECOND: &str = "media-stack";

/// Where the store is: the test servers' own, unless a builder's own is named.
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

/// A folder of a bucket for one test, so that tests side by side each see only their own files.
fn folder() -> String {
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
fn with_the_store() -> Application {
    bare().with_env("MEDIA_STORAGE_TRUSTED", store()).create()
}

/// The same, with a worker's queue in the database.
fn with_the_store_and_a_queue() -> Application {
    with_a_queue().create()
}

fn with_a_queue() -> ApplicationBuilder {
    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", store())
        .with_env("QUEUE_CONNECTION", "database")
}

/// What a form for a bucket of the test store sends.
fn bucket_form(bucket: &str, folder: &str, key: &str, secret: &str) -> Vec<(&'static str, String)> {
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
fn sent(pairs: &[(&str, String)]) -> Vec<(String, String)> {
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

async fn add(app: &Application, session: &TestResponse, pairs: &[(&str, String)]) -> TestResponse {
    app.post("/admin/media-settings")
        .with_cookies_from(session)
        .form(sent(pairs))
        .await
}

async fn change(app: &Application, session: &TestResponse, id: i64, pairs: &[(&str, String)]) -> TestResponse {
    app.put(format!("/admin/media-settings/{id}/edit"))
        .with_cookies_from(session)
        .form(sent(pairs))
        .await
}

async fn act(app: &Application, session: &TestResponse, action: &str, ids: &[&str]) -> TestResponse {
    let mut form = vec![("action".to_owned(), action.to_owned())];
    form.extend(ids.iter().map(|id| ("ids[]".to_owned(), (*id).to_owned())));

    app.post("/admin/media-settings/bulk")
        .with_cookies_from(session)
        .form(form)
        .await
}

/// "Store new files on this server's disk", ticked and saved on the disk's own screen.
async fn choose_the_disk(app: &Application, session: &TestResponse) -> TestResponse {
    app.put("/admin/media-settings/disk/edit")
        .with_cookies_from(session)
        .form(sent(&[("confirm", "1".to_owned())]))
        .await
}

/// What the page at `path` says after `after`, as text: what a refused form was told, what an
/// action said, what a list's rows show and what a form's fields explain.
async fn told(app: &Application, after: &TestResponse, path: &str) -> String {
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
struct Kept {
    id: i64,
    kind: String,
    bucket: String,
    folder: String,
    public_url: String,
    served_from: String,
    keys: String,
    current: Option<bool>,
}

async fn kept() -> Vec<Kept> {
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
async fn bucket_added(app: &Application, session: &TestResponse, bucket: &str, folder: &str) -> i64 {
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
async fn fetched(address: &str) -> (u16, Vec<u8>) {
    let answer = laravel::http::client::get(address).await.expect("the store's answer");

    (answer.status().as_u16(), answer.bytes().to_vec())
}

/// Every file under `folder` of `bucket`, read with the store's own key.
async fn in_the_bucket(bucket: &str, folder: &str) -> Vec<String> {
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
async fn empty(bucket: &str, folder: &str) {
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

/// Every line the package and the admin logged, at every level: the level, where it was
/// written, and its `field=value` pairs.
static LOGGED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

struct KeepsTheLog;

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl Subscriber for KeepsTheLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event()
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = format!("{} {} ", event.metadata().level(), event.metadata().target());
        event.record(&mut Line(&mut line));
        // With the thread that wrote it: a test's requests are answered on the test's own thread.
        let thread = std::thread::current().name().unwrap_or_default().to_owned();
        LOGGED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((thread, line));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Keeps every line logged from here on, for the whole test binary.
fn keep_the_log() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| tracing::subscriber::set_global_default(KeepsTheLog).expect("no other log is installed"));
}

/// Every line that was logged, whichever test of this file made it be written: what is read
/// to find a secret in no line at all.
fn logged() -> Vec<String> {
    LOGGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(_, line)| line.clone())
        .collect()
}

/// The lines this test's own requests wrote. The tests of this file run side by side, each
/// with a database of its own in which the first person and the first storage have the key 1:
/// a line is another test's as soon as it is found by such a key alone.
fn logged_here() -> Vec<String> {
    let here = std::thread::current().name().unwrap_or_default().to_owned();
    LOGGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(thread, _)| *thread == here)
        .map(|(_, line)| line.clone())
        .collect()
}

/// Every query run since the last `take`.
#[derive(Clone, Default)]
struct Queries(Arc<Mutex<Vec<String>>>);

impl Queries {
    fn listen() -> Self {
        let queries = Self::default();
        let seen = queries.clone();
        db::listen(move |query| {
            seen.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(query.sql.clone());
        });

        queries
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .filter(|sql| {
                let sql = sql.trim_start().to_lowercase();
                ["select", "insert", "update", "delete"]
                    .iter()
                    .any(|verb| sql.starts_with(verb))
            })
            .collect()
    }
}

/// How many of `ran` read the saved places.
fn of_the_places(ran: &[String]) -> usize {
    ran.iter().filter(|sql| sql.contains("media_storage")).count()
}

#[laravel::test(app = create)]
async fn only_who_holds_the_capability_sees_the_screen_or_reaches_one_of_its_addresses(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    people().await?;
    // A role that holds everything of the library and not this: the capability decides, not
    // the library's own.
    role_with(
        "librarian",
        &[
            "access_admin",
            "upload_files",
            "edit_others_media",
            "delete_others_media",
        ],
    )
    .await?;
    account_as("Lib", "librarian").await?;
    // And one that holds this and nothing of the library.
    role_with("keeper", &["access_admin", "manage_media_settings"]).await?;
    account_as("Kay", "keeper").await?;

    assert!(
        held_by_role("administrator")
            .await?
            .contains(&"manage_media_settings".to_owned())
    );
    for role in ["editor", "author", "contributor", "subscriber"] {
        assert!(
            !held_by_role(role).await?.contains(&"manage_media_settings".to_owned()),
            "{role}"
        );
    }

    let form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    for (name, allowed) in [
        ("Ada", true),
        ("Kay", true),
        ("Eve", false),
        ("Art", false),
        ("Cy", false),
        ("Sue", false),
        ("Lib", false),
    ] {
        let session = enter(&app, name).await;
        // Under Media in the menu. For someone without the library, Media itself leads there.
        let menu = page(&app, &session, "/admin/profile").await["admin"]["menu"].clone();
        let item = menu
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["path"] == "media-settings")
            .map(|item| (item["label"].as_str().unwrap(), item["under"].as_str()));
        let expected = match name {
            "Ada" => Some(("Media Settings", Some("media"))),
            "Kay" => Some(("Media", None)),
            _ => None,
        };
        assert_eq!(item, expected, "{name}: {menu}");
        let expected = if allowed { 200 } else { 403 };
        for path in ["/admin/media-settings", "/admin/media-settings/new"] {
            let answer = visit(&app, &session, path).await;
            assert_eq!(answer.status().as_u16(), expected, "{name} GET {path}");
        }
        // Each change is refused before anything is read of it; someone allowed gets as far as
        // the screen's own rules, which refuse this bucket's address.
        let refused = |answer: &TestResponse| answer.status().as_u16() == 403;
        let added = add(&app, &session, &form).await;
        assert_eq!(refused(&added), !allowed, "{name} POST: {}", added.status());
        let changed = change(&app, &session, 1, &form).await;
        assert_eq!(refused(&changed), !allowed, "{name} PUT: {}", changed.status());
        for action in ["use", "test", "remove"] {
            // `environment` for the two that take it: nothing is changed by choosing what is
            // chosen already.
            let answer = act(&app, &session, action, &["environment"]).await;
            assert_eq!(refused(&answer), !allowed, "{name} {action}: {}", answer.status());
        }
        let edit = visit(&app, &session, "/admin/media-settings/1/edit").await;
        assert_eq!(edit.status().as_u16(), if allowed { 404 } else { 403 }, "{name} edit");
    }
    assert_eq!(rows("media_storage").await, 0);

    // Someone signed out reaches nothing.
    let nobody = app.get("/admin/media-settings").await;
    nobody.assert_redirect();
    app.post("/admin/media-settings")
        .form(sent(&form))
        .await
        .assert_redirect();

    Ok(())
}

#[laravel::test(app = create)]
async fn an_address_that_leads_inside_or_is_not_plain_https_is_refused_and_nothing_is_saved(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let queries = Queries::listen();

    // A name that leads inside and a name that stands for nothing are told the same.
    let inside = "could not be looked up, or it does not lead to the internet";
    for (address, said) in [
        ("http://storage.example.com", "has to begin with https://"),
        ("ftp://storage.example.com", "has to begin with https://"),
        ("//storage.example.com", "has to begin with https://"),
        ("https://127.0.0.1", "by a name"),
        ("https://127.0.0.1:9000", "by a name"),
        ("https://10.0.0.5", "by a name"),
        ("https://192.168.1.10", "by a name"),
        ("https://169.254.169.254", "by a name"),
        ("https://2130706433", "by a name"),
        ("https://0x7f.0.0.1", "by a name"),
        ("https://[::1]", "by a name"),
        ("https://[fd00:ec2::254]", "by a name"),
        ("https://[::ffff:169.254.169.254]", "by a name"),
        ("https://localhost", "by a name"),
        ("https://metadata", "by a name"),
        ("https://storage.example.com:8443", "may not name a port"),
        ("https://user:word@storage.example.com", "may not name a user"),
        ("https://storage.example.com/?x=1", "may not name a user"),
        ("https://storage.example.com/some/path", "nothing may follow the host"),
        ("https://storage.example.com/a/../b", "can't be read as an address"),
        // A name that every resolver this was run on answers with this machine's own address.
        ("https://storage.localhost", inside),
        // Not a name anyone registered: it stands for no address.
        ("https://no-such-host.invalid", inside),
    ] {
        let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = address.to_owned();
        let refused = add(&app, &adas, &form).await;
        refused.assert_redirect();
        let told = told(&app, &refused, "/admin/media-settings/new").await;
        assert!(told.contains(said), "{address}: {told}");
        assert!(!told.contains("a-secret-nobody-has"), "{address}: {told}");
    }
    // A name that leads inside and a name that stands for nothing are answered with the same
    // bytes: which names the server's resolver knows is nobody's to learn from this form.
    keep_the_log();
    let mut answers = Vec::new();
    for address in ["https://storage.localhost", "https://no-such-host.invalid"] {
        let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = address.to_owned();
        let refused = add(&app, &adas, &form).await;
        let shown = page(&app, &refused, "/admin/media-settings/new").await;
        answers.push((refused.status(), shown["errors"].to_string()));
    }
    assert_eq!(answers[0], answers[1]);
    assert!(answers[0].1.contains(inside), "{}", answers[0].1);
    // Which of the two it was is in the log, for whoever runs the site.
    let log = logged_here();
    for (host, which) in [
        (
            "storage.localhost",
            "its name leads to this server's own machine or network",
        ),
        ("no-such-host.invalid", "its name could not be looked up"),
    ] {
        assert!(
            log.iter().any(|line| line.starts_with("WARN ")
                && line.contains(&format!("host={host:?} "))
                && line.contains(which)),
            "{host}: no line says `{which}`"
        );
    }
    // The bucket is put in front of the host's name before the name is looked up: a bucket
    // can't make another host of an address.
    let mut form = bucket_form("storage", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    form[3].1 = "https://localhost.localdomain".to_owned();
    form[4].1 = String::new();
    let refused = add(&app, &adas, &form).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains(inside), "{said}");

    // The public address is held to the same rules, and to being a plain host and path.
    for (address, said) in [
        ("http://cdn.example.com", "has to begin with https://"),
        ("https://10.0.0.5/files", "by a name"),
        ("https://cdn.example.com:444", "may not name a port"),
        ("https://cdn.example.com/files?x=1", "may not name a user"),
        ("https://cdn.example.com/a b", "can't be read as an address"),
        ("https://cdn.example.com/a;b", "After the host's name"),
        ("https://cdn.example.com/%2e%2e/", "can't be read as an address"),
    ] {
        let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = "https://storage.example.com".to_owned();
        form[6].1 = address.to_owned();
        let refused = add(&app, &adas, &form).await;
        let told = told(&app, &refused, "/admin/media-settings/new").await;
        assert!(told.contains(said), "public {address}: {told}");
    }

    // What names the bucket is held to plain names too.
    for (field, value, said) in [
        (1, "My_Bucket", "A bucket's name"),
        (1, "evil.example.com", "A bucket's name"),
        (1, "a/../b", "A bucket's name"),
        (2, "eu-west-1.evil.example", "A region is"),
        (5, "../other", "A folder is"),
        (5, "a//b", "A folder is"),
        (5, "a b", "A folder is"),
    ] {
        let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = "https://storage.example.com".to_owned();
        form[4].1 = String::new();
        form[field].1 = value.to_owned();
        let refused = add(&app, &adas, &form).await;
        let told = told(&app, &refused, "/admin/media-settings/new").await;
        assert!(told.contains(said), "{value}: {told}");
    }
    // Amazon's own service takes no address: the address is Amazon's.
    let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    form[0].1 = "amazon".to_owned();
    form[2].1 = "eu-west-1".to_owned();
    form[3].1 = "https://storage.example.com".to_owned();
    let refused = add(&app, &adas, &form).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("Leave the address empty for Amazon S3")
    );

    assert_eq!(rows("media_storage").await, 0);
    // Nothing was written anywhere: no statement but reads touched the table.
    assert!(!queries.take().iter().any(|sql| {
        let sql = sql.to_lowercase();
        sql.contains("media_storage") && !sql.trim_start().starts_with("select")
    }));

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn a_bucket_is_saved_only_when_the_test_of_exactly_what_is_saved_passes(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();

    // A wrong secret: the first step.
    let refused = add(&app, &adas, &bucket_form(FIRST, &folder, &key, "not-the-secret-at-all")).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its first step"), "{said}");
    // A wrong key, with the right secret.
    let refused = add(&app, &adas, &bucket_form(FIRST, &folder, "not-the-key", &secret)).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("failed at its first step")
    );
    // A bucket that isn't there.
    let refused = add(&app, &adas, &bucket_form("no-such-bucket-here", &folder, &key, &secret)).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("failed at its first step")
    );
    // A public address that is another bucket's: the file is written and read with the keys,
    // and a browser would not find it. The third step.
    let mut elsewhere = bucket_form(FIRST, &folder, &key, &secret);
    elsewhere[6].1 = format!("{}/{SECOND}", store());
    let refused = add(&app, &adas, &elsewhere).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its third step"), "{said}");
    // It says what is needed, in words that fit whatever the cause: everyone has to be able to
    // read the files at the address they are served from.
    assert!(
        said.contains("readable by everyone at that address") && said.contains("can't be used in this version"),
        "{said}"
    );
    // One key without the other.
    let refused = add(&app, &adas, &bucket_form(FIRST, &folder, &key, "")).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("is required")
    );

    // Nothing was saved, and no test left its file behind.
    assert_eq!(rows("media_storage").await, 0);
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    // The right values: saved, taking new files, and again nothing left behind.
    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    let saved = kept().await;
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].kind.as_str(), saved[0].current), ("bucket", Some(true)));
    assert_eq!(saved[0].served_from, format!("{}/{FIRST}/{folder}/", store()));
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    // The same bucket and folder a second time is said to be there already.
    let again = add(&app, &adas, &bucket_form(FIRST, &folder, &key, &secret)).await;
    assert!(
        told(&app, &again, "/admin/media-settings/new")
            .await
            .contains("already among the storages")
    );

    // Changing it is tested the same way: a public address that doesn't serve the bucket is
    // not saved, and the row stays as it was.
    let mut wrong = bucket_form(FIRST, &folder, "", "");
    wrong[6].1 = format!("{}/{SECOND}", store());
    let refused = change(&app, &adas, id, &wrong).await;
    let said = told(&app, &refused, &format!("/admin/media-settings/{id}/edit")).await;
    assert!(said.contains("failed at its third step"), "{said}");
    assert_eq!(kept().await[0].public_url, "");
    // New keys that don't open it are not saved over the ones that do.
    let refused = change(
        &app,
        &adas,
        id,
        &bucket_form(FIRST, &folder, &key, "another-wrong-secret"),
    )
    .await;
    assert!(
        told(&app, &refused, &format!("/admin/media-settings/{id}/edit"))
            .await
            .contains("failed at its first step")
    );
    assert_eq!(kept().await[0].keys, saved[0].keys);
    // Which bucket it is can't be changed on its form, whatever is sent: only another storage
    // is another bucket.
    // The public address is the bucket's, as a content delivery network in front of it has
    // one: the folder is added to it.
    let mut moved = bucket_form(SECOND, "elsewhere", "", "");
    moved[6].1 = format!("{}/{FIRST}/", store());
    change(&app, &adas, id, &moved).await.assert_redirect();
    let now = kept().await;
    assert_eq!(
        (now[0].bucket.as_str(), now[0].folder.as_str()),
        (FIRST, folder.as_str())
    );
    assert_eq!(now[0].public_url, format!("{}/{FIRST}", store()));
    assert_eq!(now[0].served_from, format!("{}/{FIRST}/{folder}/", store()));
    assert_eq!(now[0].keys.len(), saved[0].keys.len());

    // "Test connection" says what it did, for the saved bucket as it is saved.
    let tested = act(&app, &adas, "test", &[&id.to_string()]).await;
    let said = notice(&app, &tested, "/admin/media-settings").await.to_string();
    assert!(said.contains("The connection works"), "{said}");
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn a_buckets_keys_are_in_no_answer_no_page_and_no_log(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    keep_the_log();
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let mut answers = Vec::new();
    let mut keep = |what: &str, answer: &TestResponse| {
        // What is looked at is the page itself, or a change's redirect: an answer that only tells
        // the open page to load a document (`409`) would hold no key whatever the page holds.
        assert!(
            matches!(answer.status().as_u16(), 200 | 302 | 303),
            "{what}: {}",
            answer.status()
        );
        let headers: String = answer
            .headers()
            .iter()
            .map(|(name, value)| format!("{name}: {}\n", value.to_str().unwrap_or_default()))
            .collect();
        answers.push((what.to_owned(), format!("{headers}\n{}", answer.text())));
    };

    // A refused form, with the secret typed: it goes back with messages and nothing typed.
    let mut wrong = bucket_form(FIRST, &folder, &key, &secret);
    wrong[6].1 = format!("{}/{SECOND}", store());
    let refused = add(&app, &adas, &wrong).await;
    keep("a refused form", &refused);
    keep(
        "the form after a refusal",
        &visit_itself(&app, &refused, "/admin/media-settings/new").await,
    );

    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    let edit = format!("/admin/media-settings/{id}/edit");
    keep("the list", &visit_itself(&app, &adas, "/admin/media-settings").await);
    keep("the form of a saved bucket", &visit_itself(&app, &adas, &edit).await);
    keep(
        "the list as a document",
        &app.get("/admin/media-settings").with_cookies_from(&adas).await,
    );
    keep("the form as a document", &app.get(&edit).with_cookies_from(&adas).await);
    keep("the library", &visit_itself(&app, &adas, "/admin/media").await);
    // A change that fails its test, with new keys typed.
    let refused = change(
        &app,
        &adas,
        id,
        &bucket_form(FIRST, &folder, &key, "a-wrong-secret-typed"),
    )
    .await;
    keep("a refused change", &refused);
    keep(
        "the form after a refused change",
        &visit_itself(&app, &refused, &edit).await,
    );
    // New files go where the environment says for a moment, so that choosing the bucket below
    // is a change.
    act(&app, &adas, "use", &["environment"]).await.assert_redirect();
    for action in ["test", "use"] {
        let done = act(&app, &adas, action, &[&id.to_string()]).await;
        keep(action, &done);
        keep(
            "the list after an action",
            &visit_itself(&app, &done, "/admin/media-settings").await,
        );
    }
    // An upload to the bucket, and its file's own screen.
    let item = uploaded(&app, &adas, "photo.png", &files::png(40, 30)).await;
    keep(
        "a file's screen",
        &visit_itself(&app, &adas, &format!("/admin/media/{item}/edit")).await,
    );

    for (what, answer) in &answers {
        assert!(!answer.contains(&secret), "{what} holds the secret");
        assert!(!answer.contains(&key), "{what} holds the access key");
        assert!(!answer.contains("a-wrong-secret-typed"), "{what} holds a typed secret");
    }
    // The form of a saved bucket says that a key is saved, by its last four characters.
    let form = &answers
        .iter()
        .find(|(what, _)| what == "the form of a saved bucket")
        .unwrap()
        .1;
    let shown: String = key.chars().skip(key.chars().count() - 4).collect();
    assert!(form.contains(&format!("••••••••{shown}")), "{form}");
    // The table holds neither as it was typed.
    let saved = kept().await;
    assert!(!saved[0].keys.contains(&secret) && !saved[0].keys.contains(&key));
    assert!(saved[0].keys.len() > 40);
    // No line of the log holds either, and the log did say what was done.
    let log = logged();
    // Each change of the places leaves a line at a level every log keeps, which names who made
    // it, what was changed and where files are now served from.
    let person: i64 = db::table("accounts").value("id").await?.expect("Ada");
    let served = format!("served_from={}/{FIRST}/{folder}/", store());
    for change in ["a storage was added", "where new files are stored was changed"] {
        assert!(
            log.iter().any(|line| line.starts_with("WARN ")
                && line.contains(change)
                && line.contains(&format!("actor={person} "))
                && line.contains(&format!("storage={id} "))
                && line.contains(&served)),
            "no line of a warning says `{change}` with who, what and where: {:?}",
            log.iter().filter(|line| line.contains(change)).collect::<Vec<_>>()
        );
    }
    assert!(
        log.iter().any(|line| line.contains("connection test failed")),
        "a failed test is in the log"
    );
    assert!(
        log.iter().any(|line| line.contains(" aws_")),
        "the storage client's own lines are among those looked at"
    );
    for line in &log {
        assert!(
            !line.contains(&secret),
            "the log holds the secret: {}",
            &line[..line.len().min(200)]
        );
        // The access key's ID is in no line of this package's or the admin's. The storage
        // client's own lines name it when the log is kept at debug level, as they do for a
        // bucket of the environment's: that is said in the README.
        assert!(
            !line.contains(" otwdesign_") || !line.contains(&key),
            "the package's log holds the access key: {}",
            &line[..line.len().min(200)]
        );
        assert!(
            !line.contains("a-wrong-secret-typed"),
            "the log holds a typed secret: {line}"
        );
    }
    empty(FIRST, &folder).await;

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn keys_saved_under_another_application_key_are_said_to_be_unreadable_and_are_asked_for_again(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    let before = uploaded(&app, &arts, "before.png", &files::png(40, 30)).await;
    let address = page(&app, &arts, "/admin/media").await["rows"][0]["file"]["url"]
        .as_str()
        .expect("the file's address")
        .to_owned();

    // The row as it is after the application's key was changed: what it holds was encrypted
    // with another key, and can't be read with this one.
    let other = laravel::crypt::Encrypter::new([7; 32], laravel::crypt::Cipher::Aes256Cbc)?;
    db::table("media_storage")
        .filter(db::col("id").eq(id))
        .update(db::values! { keys: other.encrypt_string("{\"id\":\"a\",\"secret\":\"b\",\"opens\":\"c\"}")? })
        .await?;

    // The screen says so, on the list and on the bucket's own form.
    let list = told(&app, &adas, "/admin/media-settings").await;
    assert!(list.contains("its keys can't be read"), "{list}");
    let form = told(&app, &adas, &format!("/admin/media-settings/{id}/edit")).await;
    assert!(form.contains("The saved keys can't be read"), "{form}");
    assert!(form.contains("APP_KEY"), "{form}");
    // An upload is refused, and nothing of it is kept. Someone who may not see the screen is
    // told that an administrator has to look, and nothing of why: that the application's key
    // was changed is the server's own business.
    keep_the_log();
    let refused = upload(&app, &arts, "after.png", &files::png(40, 30)).await;
    assert_eq!(
        refusal(&refused),
        "The file was not stored. The library's storage can't be used at the moment. An administrator has to look at \
         Media Settings."
    );
    // Whoever holds the screen is told the reason, in words they can act on.
    let refused = upload(&app, &adas, "after.png", &files::png(40, 30)).await;
    let said = refusal(&refused);
    assert!(
        said.contains("The keys of the library's storage can't be read") && said.contains("APP_KEY"),
        "{said}"
    );
    assert!(said.contains("Media Settings"), "{said}");
    // And the log has it, for whoever runs the site, with who was refused.
    assert!(
        logged_here().iter().any(|line| line.starts_with("WARN ")
            && line.contains("the library's storage can't be used at this moment")
            && line.contains("KeysUnreadable")),
        "the reason is in no line of the log"
    );
    assert_eq!(rows("media_items").await, 1);
    assert_eq!(rows("media").await, 1);
    // What was stored before is still listed with its address, and still served.
    let listed = page(&app, &arts, "/admin/media").await;
    assert_eq!(listed["rows"][0]["file"]["url"], address.as_str());
    assert_eq!(fetched(&address).await.0, 200);
    // The keys can't be kept as they are, and can't be tested or chosen.
    let kept_as_they_are = change(&app, &adas, id, &bucket_form(FIRST, &folder, "", "")).await;
    assert!(
        told(&app, &kept_as_they_are, &format!("/admin/media-settings/{id}/edit"))
            .await
            .contains("can't be kept")
    );
    for action in ["test", "use"] {
        let done = act(&app, &adas, action, &[&id.to_string()]).await;
        let said = notice(&app, &done, "/admin/media-settings").await.to_string();
        assert!(said.contains("keys can't be read"), "{action}: {said}");
    }
    // Keys moved here from another bucket's row are not this bucket's: a row whose bucket was
    // changed from outside the screen reads as unreadable too.
    let second = bucket_added(&app, &adas, SECOND, &folder).await;
    let theirs: String = db::table("media_storage")
        .filter(db::col("id").eq(second))
        .value("keys")
        .await?
        .expect("the second bucket's keys");
    db::table("media_storage")
        .filter(db::col("id").eq(id))
        .update(db::values! { keys: theirs })
        .await?;
    assert!(
        told(&app, &adas, "/admin/media-settings")
            .await
            .contains("its keys can't be read")
    );

    // Typed again, they are saved, and uploads go on.
    act(&app, &adas, "use", &[&second.to_string()]).await.assert_redirect();
    change(&app, &adas, id, &bucket_form(FIRST, &folder, &key, &secret))
        .await
        .assert_redirect();
    assert!(
        !told(&app, &adas, "/admin/media-settings")
            .await
            .contains("its keys can't be read")
    );
    act(&app, &adas, "use", &[&id.to_string()]).await.assert_redirect();
    uploaded(&app, &arts, "after.png", &files::png(40, 30)).await;
    assert!(item(before).await.is_some());
    empty(FIRST, &folder).await;
    empty(SECOND, &folder).await;

    Ok(())
}

/// The three changes of the library that go deepest: each asks the store, in a change that runs to its end by itself.
/// `tests/depth.rs` says why they are asked for on such a thread, and has those that need no store.
#[test]
fn a_storage_is_added_tested_and_chosen_with_room_left_on_a_threads_stack() -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    on_threads_with(LITTLE_STACK, async {
        let app = with_the_store();
        app.scope(async || {
            account_as("Ada", "administrator").await?;
            let adas = enter(&app, "Ada").await;
            let (key, secret) = key_and_secret().expect("the store's key");
            let mut form = bucket_form(FIRST, &folder(), &key, &secret);
            form.retain(|(name, _)| *name != "use_now");
            let adding = app.post("/admin/media-settings").with_cookies_from(&adas);
            on_its_own(adding.form(sent(&form))).await.assert_redirect();
            let [place] = &kept().await[..] else {
                panic!("one storage is added");
            };
            assert_eq!(place.current, None);
            for (action, says) in [("test", "The connection works"), ("use", "New files are stored there")] {
                let asking = app.post("/admin/media-settings/bulk").with_cookies_from(&adas);
                let done = on_its_own(asking.form([("action", action), ("ids[]", &place.id.to_string())])).await;
                let said = told(&app, &done, "/admin/media-settings").await;
                assert!(said.contains(says), "{action}: {said}");
            }
            assert_eq!(kept().await[0].current, Some(true));

            Ok(())
        })
        .await
    })
}

#[laravel::test(app = with_the_store)]
async fn a_file_stays_where_it_was_stored_when_new_files_go_elsewhere(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let (first_folder, second_folder) = (folder(), folder());
    let address_of = |list: &Value, title: &str| -> String {
        list["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["cells"]["title"] == title)
            .and_then(|row| row["file"]["url"].as_str())
            .unwrap_or_else(|| panic!("{title} is not listed with an address"))
            .to_owned()
    };

    // With nothing chosen, the environment decides: this host's is the `public` disk.
    let on_the_disk = uploaded(&app, &arts, "environment.png", &files::png(200, 160)).await;
    assert_eq!(item(on_the_disk).await.unwrap().storage, None);
    assert_eq!(media_of(on_the_disk).await.unwrap().disk, "public");

    // The first bucket: new files go there, each with its sizes beside it.
    let first = bucket_added(&app, &adas, FIRST, &first_folder).await;
    let in_first = uploaded(&app, &arts, "first.png", &files::png(200, 160)).await;
    assert_eq!(item(in_first).await.unwrap().storage, Some(first));
    let media = media_of(in_first).await.unwrap();
    assert_eq!(media.disk, format!("media-storage-{first}"));
    assert_eq!(media.conversions_disk, media.disk);
    assert_eq!(
        in_the_bucket(FIRST, &first_folder).await.len(),
        2,
        "the picture and its thumbnail"
    );

    // The second bucket: new files go there, and the first bucket's file stays and is served.
    let second = bucket_added(&app, &adas, SECOND, &second_folder).await;
    let in_second = uploaded(&app, &arts, "second.png", &files::png(200, 160)).await;
    assert_eq!(item(in_second).await.unwrap().storage, Some(second));
    assert_eq!(in_the_bucket(SECOND, &second_folder).await.len(), 2);
    assert_eq!(in_the_bucket(FIRST, &first_folder).await.len(), 2);
    let list = page(&app, &arts, "/admin/media").await;
    let (old, new) = (address_of(&list, "first"), address_of(&list, "second"));
    assert!(
        old.starts_with(&format!("{}/{FIRST}/{first_folder}/", store())),
        "{old}"
    );
    assert!(
        new.starts_with(&format!("{}/{SECOND}/{second_folder}/", store())),
        "{new}"
    );
    for address in [&old, &new] {
        let (status, bytes) = fetched(address).await;
        assert_eq!(status, 200, "{address}");
        assert_eq!(files::measures(&bytes), (200, 160), "{address}");
    }
    // The file of the disk is still served by this site, as a path of it.
    assert!(address_of(&list, "environment").starts_with("/storage/"));

    // This server's disk is not chosen by a click in the list: that says where it is chosen.
    let pointed = act(&app, &adas, "use", &["disk"]).await;
    let said = notice(&app, &pointed, "/admin/media-settings").await.to_string();
    assert!(said.contains("chosen on its own screen"), "{said}");
    assert_eq!(kept().await.iter().filter(|place| place.kind == "disk").count(), 0);
    assert_eq!(
        kept()
            .await
            .iter()
            .find(|place| place.current == Some(true))
            .map(|place| place.id),
        Some(second)
    );
    // On its own screen, with the box ticked.
    choose_the_disk(&app, &adas).await.assert_redirect();
    let chosen = uploaded(&app, &arts, "chosen-disk.png", &files::png(200, 160)).await;
    let disk_place = kept()
        .await
        .into_iter()
        .find(|place| place.kind == "disk")
        .expect("the disk's row");
    assert_eq!(item(chosen).await.unwrap().storage, Some(disk_place.id));
    assert_eq!(media_of(chosen).await.unwrap().disk, "public");
    // Chosen a second time, it is the same row.
    choose_the_disk(&app, &adas).await.assert_redirect();
    assert_eq!(kept().await.iter().filter(|place| place.kind == "disk").count(), 1);

    // The list says where new files go and how many files each place holds.
    let places = page(&app, &adas, "/admin/media-settings").await;
    let row = |id: &str| -> Value {
        places["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("no row {id}"))["cells"]
            .clone()
    };
    assert_eq!(row("environment")["files"], "1");
    assert_eq!(row("environment")["new"], "—");
    assert_eq!(row("disk")["files"], "1");
    assert!(row("disk")["new"].as_str().unwrap().starts_with("Stored here since "));
    assert_eq!(row(&first.to_string())["files"], "1");
    assert_eq!(row(&first.to_string())["new"], "—");
    assert_eq!(row(&second.to_string())["files"], "1");
    assert_eq!(
        row(&first.to_string())["served"],
        format!("{}/{FIRST}/{first_folder}/", store())
    );
    // No more than one place takes new files at any moment.
    assert_eq!(
        kept().await.iter().filter(|place| place.current == Some(true)).count(),
        1
    );

    // Back to the first bucket, and back to the environment.
    act(&app, &adas, "use", &[&first.to_string()]).await.assert_redirect();
    let back = uploaded(&app, &arts, "first-again.png", &files::png(20, 16)).await;
    assert_eq!(item(back).await.unwrap().storage, Some(first));
    act(&app, &adas, "use", &["environment"]).await.assert_redirect();
    assert_eq!(
        kept().await.iter().filter(|place| place.current == Some(true)).count(),
        0
    );
    let last = uploaded(&app, &arts, "environment-again.png", &files::png(20, 16)).await;
    assert_eq!(item(last).await.unwrap().storage, None);
    assert_eq!(media_of(last).await.unwrap().disk, "public");

    // A file deleted from the library is removed from the place that holds it.
    bulk(&app, &adas, "delete", &[in_first, back]).await.assert_redirect();
    assert_eq!(in_the_bucket(FIRST, &first_folder).await, Vec::<String>::new());
    assert_eq!(in_the_bucket(SECOND, &second_folder).await.len(), 2);

    // A storage that takes new files, or ever took them, is not removed: not the one that
    // holds a file, and not the one whose files were all deleted, whose removals may still wait.
    act(&app, &adas, "use", &[&second.to_string()]).await.assert_redirect();
    for id in [second, first] {
        let refused = act(&app, &adas, "remove", &[&id.to_string()]).await;
        let said = notice(&app, &refused, "/admin/media-settings").await.to_string();
        assert!(said.contains("or ever took them, is not removed"), "{id}: {said}");
    }
    assert_eq!(kept().await.len(), 3);
    // However long ago that was: no time makes a used storage one that was never used.
    act(&app, &adas, "use", &["environment"]).await.assert_redirect();
    let long_ago = laravel::now().timestamp().as_second() - 30 * 24 * 3600;
    db::table("media_storage")
        .update(db::values! { updated_at: laravel::time::Timestamp::from_second(long_ago)? })
        .await?;
    let refused = act(&app, &adas, "remove", &[&first.to_string()]).await;
    let said = notice(&app, &refused, "/admin/media-settings").await.to_string();
    assert!(said.contains("or ever took them, is not removed"), "{said}");
    assert_eq!(kept().await.len(), 3);
    // A bucket that was added and never took a file is removed.
    let (key, secret) = key_and_secret().expect("the store's key");
    let third_folder = folder();
    let mut unused = bucket_form(FIRST, &third_folder, &key, &secret);
    unused[9].1 = String::new();
    add(&app, &adas, &unused).await.assert_redirect();
    let third = kept().await.last().expect("the third bucket").id;
    assert_eq!(kept().await.len(), 4);
    // Not while a file names it, whatever wrote that: the row of a file is what counts.
    db::table("media_items")
        .filter(db::col("id").eq(in_second))
        .update(db::values! { storage: third })
        .await?;
    let refused = act(&app, &adas, "remove", &[&third.to_string()]).await;
    let said = notice(&app, &refused, "/admin/media-settings").await.to_string();
    assert!(said.contains("still holds files"), "{said}");
    db::table("media_items")
        .filter(db::col("id").eq(in_second))
        .update(db::values! { storage: second })
        .await?;
    keep_the_log();
    let before = logged_here().len();
    let removed = act(&app, &adas, "remove", &[&third.to_string()]).await;
    let said = notice(&app, &removed, "/admin/media-settings").await.to_string();
    assert!(said.contains("Storage removed"), "{said}");
    // A bucket's form saved, too: each leaves a line of a warning that says who and what, and
    // a changed bucket's line where its files are served from now and where they were before.
    let mut moved = bucket_form(FIRST, &first_folder, "", "");
    moved[6].1 = format!("{}/{FIRST}", store());
    change(&app, &adas, first, &moved).await.assert_redirect();
    let person: i64 = db::table("accounts")
        .filter(db::col("name").eq("Ada"))
        .value("id")
        .await?
        .expect("Ada");
    let log: Vec<String> = logged_here().into_iter().skip(before).collect();
    for (change, with) in [
        ("storages were removed", format!("storages=[{third}]")),
        ("a storage's settings were saved", format!("storage={first} ")),
    ] {
        assert!(
            log.iter().any(|line| line.starts_with("WARN ")
                && line.contains(change)
                && line.contains(&format!("actor={person} "))
                && line.contains(&with)),
            "no line of a warning says `{change}`"
        );
    }
    let served = format!("{}/{FIRST}/{first_folder}/", store());
    assert!(
        log.iter().any(|line| line.contains("a storage's settings were saved")
            && line.contains(&format!("served_from={served} "))
            && line.contains(&format!("served_from_before={served} "))),
        "the line of a changed bucket does not say where its files are served from"
    );
    let left: Vec<i64> = kept().await.iter().map(|place| place.id).collect();
    assert_eq!(left, [first, second, disk_place.id]);
    // The two rows that are no bucket's can't be removed at all.
    let refused = act(&app, &adas, "remove", &["environment"]).await;
    assert!(
        notice(&app, &refused, "/admin/media-settings")
            .await
            .to_string()
            .contains("Only a bucket")
    );
    // The second bucket's file is still listed and served.
    let list = page(&app, &arts, "/admin/media").await;
    assert_eq!(fetched(&address_of(&list, "second")).await.0, 200);

    empty(FIRST, &first_folder).await;
    empty(SECOND, &second_folder).await;

    Ok(())
}

/// The address the library shows the file `title` at.
async fn shown_at(app: &Application, session: &TestResponse, title: &str) -> String {
    let list = page(app, session, "/admin/media").await;

    list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["cells"]["title"] == title)
        .and_then(|row| row["file"]["url"].as_str())
        .unwrap_or_else(|| panic!("{title} is not listed with an address"))
        .to_owned()
}

/// A letter that shows a picture of this server's disk shows it in the bucket once the picture was moved there and the
/// letters are changed, and again on this server when it was taken home: by the bucket's own address, whichever of the
/// two schemes it was written with.
#[laravel::test]
async fn texts_are_given_a_buckets_addresses_and_this_servers_again() -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let letters = common::letters::Letters::default();
    let theirs = letters.clone();
    let app = with_a_queue()
        .with_services(move |app| {
            app.admin().texts(theirs.clone());
        })
        .create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        let photo = files::png(400, 300);
        uploaded(&app, &ada, "disk.png", &photo).await;
        let here = shown_at(&app, &ada, "disk").await;
        let in_folder = folder();
        let bucket = format!("media-storage-{}", bucket_added(&app, &ada, FIRST, &in_folder).await);
        let letter = |address: &str| format!("<img src=\"{address}\">, see {address}.");
        letters.are(&[&letter(&here)]);

        app.command(&format!("media:move --from public --to {bucket}"))
            .await
            .assert_exit_code(0);
        app.command(&format!("media:move --from public --to {bucket} --texts --replace"))
            .await
            .assert_exit_code(0);

        let there = shown_at(&app, &ada, "disk").await;
        assert!(there.starts_with(&store()), "{there}");
        assert_eq!(letters.now(), [letter(&there)]);
        assert_eq!(fetched(&there).await, (200, photo));

        // Home again. An address with the other scheme, or with none, is the bucket's all the same.
        db::table("media_storage")
            .update(db::values! { current: None::<bool> })
            .await?;
        let other = there.replacen("http://", "https://", 1);
        letters.are(&[
            &letter(&there),
            &letter(&other),
            &letter(other.trim_start_matches("https:")),
        ]);
        app.command(&format!("media:move --from {bucket} --to public"))
            .await
            .assert_exit_code(0);
        app.command(&format!("media:move --from {bucket} --to public --texts --replace"))
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("Changed: 6 addresses in 3 texts.");
        assert_eq!(shown_at(&app, &ada, "disk").await, here);
        assert_eq!(letters.now(), [letter(&here), letter(&here), letter(&here)]);
        empty(FIRST, &in_folder).await;

        Ok(())
    })
    .await
}

/// `media:move` takes the files from this server's disk to a bucket, and from one bucket to another. Each is then
/// served from its new address, and is what it was. The old bucket is emptied when it is told so, and is removed
/// on the screen once no upload can be on its way to it. No key is in what it says, or in a line of the log.
#[laravel::test(app = with_the_store_and_a_queue)]
async fn files_are_moved_to_a_bucket_and_to_another_and_the_emptied_one_is_removed(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    keep_the_log();
    let disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let work = async || {
        app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
            .await
            .assert_successful();
    };
    let photo = files::png(400, 300);
    let on_the_disk = uploaded(&app, &ada, "disk.png", &photo).await;
    let (first_folder, second_folder) = (folder(), folder());
    let first = bucket_added(&app, &ada, FIRST, &first_folder).await;
    let in_first = uploaded(&app, &ada, "first.png", &photo).await;
    work().await;
    let second = bucket_added(&app, &ada, SECOND, &second_folder).await;
    let (from, to) = (format!("media-storage-{first}"), format!("media-storage-{second}"));
    let mut said = Vec::new();

    for (from, title, storage) in [("public", "disk", None), (from.as_str(), "first", Some(first))] {
        let old = shown_at(&app, &ada, title).await;
        let moved = app.command(&format!("media:move --from {from} --to {to}")).await;
        moved
            .assert_exit_code(0)
            .assert_error_output_contains("1 file moved, 3 counting their smaller sizes");
        said.push(format!("{}{}", moved.output(), moved.error_output()));

        let item_of = if storage.is_none() { on_the_disk } else { in_first };
        assert_eq!(item(item_of).await.unwrap().storage, Some(second));
        let new = shown_at(&app, &ada, title).await;
        assert!(
            new.starts_with(&format!("{}/{SECOND}/{second_folder}/", store())),
            "{new}"
        );
        assert_eq!(fetched(&new).await, (200, photo.clone()));
        for path in media_of(item_of).await.unwrap().generated_conversions.values() {
            let (status, size) = fetched(&format!("{}/{SECOND}/{second_folder}/{path}", store())).await;
            assert_eq!((status, files::measures(&size).0 > 0), (200, true), "{path}");
        }
        // The old address goes on working until the old files are removed.
        if storage.is_some() {
            assert_eq!(fetched(&old).await, (200, photo.clone()));
        }
    }
    assert_eq!(in_the_bucket(FIRST, &first_folder).await.len(), 3);
    assert_eq!(in_the_bucket(SECOND, &second_folder).await.len(), 6);
    // Its own bucket's name on the screen as well as in the environment: the disk is the server's, and stays.
    app.command(&format!("media:move --from public --to {to} --remove-old"))
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("3 old files removed at `public`.");
    drop(disk);

    // Something lies in the bucket's folder that no record names: it is said, and the bucket stays.
    let mine = in_the_bucket(FIRST, &first_folder).await;
    assert_eq!(mine.len(), 3);
    put_into(FIRST, &first_folder, "a-strangers.txt").await;
    let remove = format!("media:move --from {from} --to {to} --remove-old");
    let removed = app.command(&remove).await;
    removed
        .assert_exit_code(0)
        .assert_error_output_contains("3 old files removed")
        .assert_error_output_contains("files lie in its folder that no record names, such as a-strangers.txt");
    said.push(format!("{}{}", removed.output(), removed.error_output()));
    assert_eq!(in_the_bucket(FIRST, &first_folder).await, ["a-strangers.txt"]);
    empty(FIRST, &first_folder).await;

    // New files went there until a moment ago.
    app.command(&remove)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("New files went there until less than an hour ago");
    let refused = act(&app, &ada, "remove", &[&first.to_string()]).await;
    let word = notice(&app, &refused, "/admin/media-settings").await.to_string();
    assert!(word.contains("with the command media:move"), "{word}");
    app.travel(61.minutes());
    // A file of the application's own is named there, and is gone: the storage stays for as long as its record does.
    let article = laravel::resolve::<MediaLibrary>()
        .await?
        .add_media_from_bytes(&ModelRef::new("Article", 987_654_i64), "theirs.pdf", files::pdf())
        .to_media_collection("file", Some(&from))
        .await?;
    empty(FIRST, &first_folder).await;
    app.command(&remove)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("stays on the Media Settings screen: 1 file is still named there.");
    let refused = act(&app, &ada, "remove", &[&first.to_string()]).await;
    refused.assert_redirect();
    assert_eq!(kept().await.len(), 2);
    db::table("media").filter(db::col("id").eq(article.id)).delete().await?;
    app.command(&remove)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("the storage can be removed on the Media Settings screen now");
    let ada = enter(&app, "Ada").await;
    act(&app, &ada, "remove", &[&first.to_string()]).await.assert_redirect();
    assert_eq!(kept().await.iter().map(|place| place.id).collect::<Vec<_>>(), [second]);

    // A key that opens nothing any more: nothing is moved, and neither the log nor the command says the key.
    let third_folder = folder();
    let third = bucket_added(&app, &ada, FIRST, &third_folder).await;
    let (key, secret) = key_and_secret().expect("the store's key");
    for (id, wrong) in [(third, "The storage"), (second, "could not be read:")] {
        let right = kept().await.into_iter().find(|place| place.id == id).unwrap().keys;
        db::table("media_storage")
            .filter(db::col("id").eq(id))
            .update(db::values! { keys: keys_that_open_nothing(&right)? })
            .await?;
        let failed = app
            .command(&format!("media:move --from {to} --to media-storage-{third}"))
            .await;
        failed
            .assert_exit_code(1)
            .assert_error_output_contains(&format!("{wrong} `media-storage-{id}` refused"));
        said.push(format!("{}{}", failed.output(), failed.error_output()));
        assert_eq!(media_of(in_first).await.unwrap().disk, to);
        db::table("media_storage")
            .filter(db::col("id").eq(id))
            .update(db::values! { keys: right })
            .await?;
    }
    assert_eq!(in_the_bucket(SECOND, &second_folder).await.len(), 6);
    for what in [
        "whether two storages are one place could not be found out",
        "a file could not be read",
    ] {
        assert!(
            logged_here()
                .iter()
                .any(|line| line.contains(what) && line.contains("InvalidAccessKeyId")),
            "what the storage said is not in the log"
        );
    }
    let ours = logged_here().into_iter().filter(|line| line.contains(" otwdesign_"));
    for line in said.into_iter().chain(ours) {
        for secret in [&key, &secret, &A_WRONG_KEY.to_owned(), &A_WRONG_SECRET.to_owned()] {
            assert!(!line.contains(secret.as_str()), "a key is said: {line}");
        }
    }
    empty(SECOND, &second_folder).await;
    empty(FIRST, &third_folder).await;

    Ok(())
}

const A_WRONG_KEY: &str = "AKIAWRONGWRONGWRONG1";
const A_WRONG_SECRET: &str = "a-wrong-secret-that-opens-nothing";

/// The sealed keys `of` a saved bucket, with a key and a secret that the service doesn't know.
fn keys_that_open_nothing(of: &str) -> laravel::Result<String> {
    let mut keys: Value = laravel::crypt::decrypt(of)?;
    keys["id"] = A_WRONG_KEY.into();
    keys["secret"] = A_WRONG_SECRET.into();

    laravel::crypt::encrypt(&keys)
}

/// Puts a small file into `folder` of `bucket`, with the store's own key.
async fn put_into(bucket: &str, folder: &str, name: &str) {
    use laravel::config::filesystems::S3Disk;

    let (key, secret) = key_and_secret().expect("the store's key");
    laravel::storage::build(
        S3Disk::new(bucket, "us-east-1")
            .endpoint(store())
            .path_style()
            .prefix(folder)
            .credentials(key, secret),
    )
    .expect("the bucket's disk")
    .put(name, "a stranger's")
    .await
    .expect("the file is written");
}

#[laravel::test(app = with_the_store_and_a_queue)]
async fn a_worker_makes_the_sizes_in_the_place_the_picture_was_stored_in_and_reads_the_places_once_a_job(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (first_folder, second_folder) = (folder(), folder());
    let first = bucket_added(&app, &adas, FIRST, &first_folder).await;
    uploaded(&app, &adas, "waits.png", &files::png(400, 300)).await;
    assert_eq!(
        in_the_bucket(FIRST, &first_folder).await.len(),
        1,
        "only the picture, so far"
    );
    assert_eq!(rows("jobs").await, 2, "a thumbnail and a medium size wait");

    // New files go elsewhere before the worker gets to the picture: its sizes are still made
    // where the picture is.
    bucket_added(&app, &adas, SECOND, &second_folder).await;
    let queries = Queries::listen();
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    let ran = queries.take();
    assert_eq!(in_the_bucket(FIRST, &first_folder).await.len(), 3);
    assert_eq!(in_the_bucket(SECOND, &second_folder).await, Vec::<String>::new());
    // Each of the two jobs read the places once, however often it asked for the disk.
    assert_eq!(of_the_places(&ran), 2, "{ran:#?}");

    // The picture is deleted: its removal waits for a worker. The bucket holds no item any
    // more and takes no new files, and is not removed all the same: removed now, the worker
    // would find no keys to remove the files with, and they would stay at their addresses.
    let item: i64 = db::table("media_items").value("id").await?.expect("the item");
    bulk(&app, &adas, "delete", &[item]).await.assert_redirect();
    assert_eq!(rows("jobs").await, 1, "the removal waits");
    let refused = act(&app, &adas, "remove", &[&first.to_string()]).await;
    let said = notice(&app, &refused, "/admin/media-settings").await.to_string();
    assert!(said.contains("or ever took them, is not removed"), "{said}");
    assert!(kept().await.iter().any(|place| place.id == first));
    queries.take();
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    assert_eq!(of_the_places(&queries.take()), 1);
    assert_eq!(in_the_bucket(FIRST, &first_folder).await, Vec::<String>::new());
    assert_eq!(rows("failed_jobs").await, 0);

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn the_places_cost_one_query_where_files_are_used_and_none_anywhere_else(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let _queue = laravel::queue::fake();
    let on_the_disk = uploaded(&app, &adas, "disk.png", &files::png(40, 30)).await;
    let queries = Queries::listen();
    // The page asking for itself: its search, its paging, the redirect after a save.
    let count = |path: String| {
        let (app, adas, queries) = (&app, &adas, &queries);
        async move {
            queries.take();
            visit_itself(app, adas, &path).await.assert_ok();

            queries.take()
        }
    };
    // The same page come to from elsewhere inside the open page: how it was answered, too.
    let count_coming = |path: String| {
        let (app, adas, queries) = (&app, &adas, &queries);
        async move {
            queries.take();
            let answer = visit(app, adas, &path).await;

            (answer.status().as_u16(), queries.take())
        }
    };
    // The same page as a browser loads it anew: a whole document.
    let count_document = |path: String| {
        let (app, adas, queries) = (&app, &adas, &queries);
        async move {
            queries.take();
            document(app, adas, &path).await.assert_ok();

            queries.take()
        }
    };
    let others = ["/admin", "/admin/users", "/admin/profile", "/admin/media/new"];
    let mut before = Vec::new();
    for path in others {
        before.push(count(path.to_owned()).await.len());
    }
    // Whoever comes to one of the library's pages, inside the open page or by a document, has
    // the library asked where the buckets' pictures come from: the places, read once, also
    // where none is saved. It is the one query more than the page runs when it asks for itself.
    let library_pages = [
        "/admin/media".to_owned(),
        "/admin/media?mode=list".to_owned(),
        "/admin/media/new".to_owned(),
        format!("/admin/media/{on_the_disk}/edit"),
    ];
    for path in &library_pages {
        let itself = count(path.clone()).await;
        assert_eq!(of_the_places(&itself), 0, "{path}: {itself:#?}");
        let (status, come_to) = count_coming(path.clone()).await;
        assert_eq!(status, 200, "{path}");
        for ran in [come_to, count_document(path.clone()).await] {
            assert_eq!(of_the_places(&ran), 1, "{path}: {ran:#?}");
            assert_eq!(ran.len(), itself.len() + 1, "{path}: {ran:#?}");
        }
    }
    // A page that shows nothing of the library asks it nothing, however it is come to.
    for path in ["/admin", "/admin/users", "/admin/profile", "/admin/media-settings/new"] {
        let itself = count(path.to_owned()).await;
        let (status, come_to) = count_coming(path.to_owned()).await;
        assert_eq!(status, 200, "{path}");
        for ran in [come_to, count_document(path.to_owned()).await] {
            assert_eq!(ran.len(), itself.len(), "{path}: {ran:#?}");
            if !path.contains("media-settings") {
                assert_eq!(of_the_places(&ran), 0, "{path}");
            }
        }
    }
    // An upload reads the places once, to learn that none was chosen.
    queries.take();
    uploaded(&app, &adas, "disk-2.png", &files::png(40, 30)).await;
    assert_eq!(of_the_places(&queries.take()), 1);

    let folder = folder();
    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    queries.take();
    let in_the_bucket = uploaded(&app, &adas, "bucket.png", &files::png(40, 30)).await;
    let ran = queries.take();
    assert_eq!(of_the_places(&ran), 1, "{ran:#?}");

    // The library's pages, now that a file is in a place of the screen's: one query more.
    for path in [
        "/admin/media".to_owned(),
        "/admin/media?mode=list".to_owned(),
        "/admin/media/pick".to_owned(),
        format!("/admin/media/{in_the_bucket}/edit"),
    ] {
        let ran = count(path.clone()).await;
        assert_eq!(of_the_places(&ran), 1, "{path}: {ran:#?}");
    }
    // A page that shows only files of the environment's disk still reads none.
    assert_eq!(
        of_the_places(&count(format!("/admin/media/{on_the_disk}/edit")).await),
        0
    );
    // A coming to one of them inside the open page is told to load a document, for the admin's
    // own two and the one reading of the places, with nothing of the page run.
    for path in library_pages
        .iter()
        .chain([&format!("/admin/media/{in_the_bucket}/edit")])
    {
        let (status, ran) = count_coming(path.clone()).await;
        assert_eq!(
            (status, ran.len(), of_the_places(&ran)),
            (409, 3, 1),
            "{path}: {ran:#?}"
        );
    }
    // The document of a page that read the places to show a file reads them no second time to
    // name them: the same number of queries as when it asks for itself, and one reading.
    for path in [
        "/admin/media".to_owned(),
        "/admin/media?mode=list".to_owned(),
        format!("/admin/media/{in_the_bucket}/edit"),
    ] {
        let itself = count(path.clone()).await;
        let loaded = count_document(path.clone()).await;
        assert_eq!(of_the_places(&loaded), 1, "{path}: {loaded:#?}");
        assert_eq!(loaded.len(), itself.len(), "{path}: {loaded:#?}");
    }
    // A deletion of a file kept in a bucket asks whether the bucket's keys can be read before
    // any row goes: the places, once. A deletion of a file on the environment's disk reads none.
    let in_the_bucket_too = uploaded(&app, &adas, "bucket-2.png", &files::png(40, 30)).await;
    let on_the_disk_too = db::table("media_items")
        .filter(db::col("id").eq(on_the_disk))
        .value::<i64>("id")
        .await?
        .expect("the file on the disk");
    queries.take();
    bulk(&app, &adas, "delete", &[in_the_bucket_too])
        .await
        .assert_redirect();
    assert_eq!(of_the_places(&queries.take()), 1);
    bulk(&app, &adas, "delete", &[on_the_disk_too]).await.assert_redirect();
    assert_eq!(of_the_places(&queries.take()), 0);
    // The screen itself: the places, and how many files each holds. Its form: the places.
    let list = count("/admin/media-settings".to_owned()).await;
    assert_eq!(list.len(), 4, "{list:#?}");
    assert_eq!(count("/admin/media-settings/new".to_owned()).await.len(), 2);
    // The two places that are no bucket: the environment's screen reads nothing, and the
    // disk's reads the places, to show its box ticked when the disk takes new files.
    assert_eq!(
        count("/admin/media-settings/environment/edit".to_owned()).await.len(),
        2
    );
    assert_eq!(count("/admin/media-settings/disk/edit".to_owned()).await.len(), 3);
    assert_eq!(count(format!("/admin/media-settings/{id}/edit")).await.len(), 3);
    // Every other page runs what it ran before a place was saved, and reads no place.
    for (path, before) in others.iter().zip(before) {
        let ran = count((*path).to_owned()).await;
        assert_eq!(ran.len(), before, "{path}: {ran:#?}");
        assert_eq!(of_the_places(&ran), 0, "{path}");
    }
    // What a change of the places runs. The admin's own two; the places as the request reads
    // them, where the change looks at them before its test; then, in the change: every place
    // held, the places read again behind the hold, who is asking (their row and their grants),
    // and what is written. MySQL can't hand back a row it wrote, and reads it after it.
    let written_back = usize::from(driver() == "mysql");
    let (key, secret) = key_and_secret().expect("the store's key");
    let second_folder = self::folder();
    let mut unused = bucket_form(FIRST, &second_folder, &key, &secret);
    unused[9].1 = String::new();
    let changed = |what: &'static str, answer: TestResponse, budget: usize| {
        answer.assert_redirect();
        let ran = queries.take();
        assert_eq!(ran.len(), budget, "{what} ran:\n  {}", ran.join("\n  "));
    };
    queries.take();
    changed("a bucket added", add(&app, &adas, &unused).await, 8 + written_back);
    let second: i64 = db::table("media_storage")
        .filter(db::col("folder").eq(second_folder.clone()))
        .value("id")
        .await?
        .expect("the second bucket");
    queries.take();
    changed(
        "a bucket changed",
        change(&app, &adas, second, &bucket_form(FIRST, &second_folder, "", "")).await,
        8,
    );
    changed(
        "the environment chosen",
        act(&app, &adas, "use", &["environment"]).await,
        7,
    );
    changed("a bucket chosen", act(&app, &adas, "use", &[&id.to_string()]).await, 9);
    changed(
        "a bucket removed",
        act(&app, &adas, "remove", &[&second.to_string()]).await,
        8,
    );
    changed(
        "this server's disk chosen for the first time",
        choose_the_disk(&app, &adas).await,
        10 + written_back,
    );
    changed("a bucket tested", act(&app, &adas, "test", &[&id.to_string()]).await, 3);
    empty(FIRST, &folder).await;

    Ok(())
}

/// How many bytes an answer's status line and headers are on the wire.
fn head_bytes(answer: &TestResponse) -> usize {
    let lines: usize = answer
        .headers()
        .iter()
        .map(|(name, value)| name.as_str().len() + 2 + value.len() + 2)
        .sum();

    "HTTP/1.1 200 OK\r\n".len() + lines + 2
}

/// The picture sources an answer's content security policy names beside the application's own.
fn sources(answer: &TestResponse) -> Vec<String> {
    let policy = answer.header("content-security-policy").unwrap_or_default();
    let pictures = policy
        .split(';')
        .map(str::trim)
        .find(|directive| directive.starts_with("img-src"))
        .unwrap_or_default();

    pictures
        .split_whitespace()
        .filter(|source| source.starts_with("http"))
        .map(str::to_owned)
        .collect()
}

#[laravel::test(app = with_the_store)]
async fn a_saved_buckets_address_is_named_by_a_document_of_the_librarys_pages_and_by_no_other_answer(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let folder = folder();
    let source = format!("{}/{FIRST}/{folder}/", store());
    let sign_in_before = app.get("/admin/login").await;
    assert_eq!(
        sources(&document(&app, &adas, "/admin/media").await),
        Vec::<String>::new()
    );

    // Saved through the screen. The answer that saved it is an answer like any other: nothing
    // is learnt from it, and nothing turns it into a fresh load.
    let (key, secret) = key_and_secret().expect("the store's key");
    let version = admin_version(&app).await;
    let saved = app
        .post("/admin/media-settings")
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .with_cookies_from(&adas)
        .form(sent(&bucket_form(FIRST, &folder, &key, &secret)))
        .await;
    saved.assert_redirect();
    assert!(saved.header("x-inertia-location").is_none());
    assert_eq!(sources(&saved), Vec::<String>::new());
    assert!(
        notice(&app, &saved, "/admin/media-settings")
            .await
            .to_string()
            .contains("Storage added")
    );
    let item = uploaded(&app, &adas, "named.png", &files::png(40, 30)).await;

    // A document of each of the library's own pages names it, for pictures and nothing else.
    for path in [
        "/admin/media".to_owned(),
        "/admin/media?mode=list".to_owned(),
        "/admin/media/new".to_owned(),
        format!("/admin/media/{item}/edit"),
    ] {
        let answer = document(&app, &adas, &path).await;
        answer.assert_ok();
        assert_eq!(sources(&answer), std::slice::from_ref(&source), "{path}");
        let policy = answer.header("content-security-policy").unwrap_or_default();
        assert_eq!(policy.matches(&store()).count(), 1, "{path}: {policy}");
    }
    // No other answer does: a page drawn inside the open page, the answer that tells the open
    // page to load a document, the chooser's rows, the screen that saved it, the dashboard, the
    // sign-in page.
    for path in ["/admin/media", "/admin/media/pick", "/admin/media-settings", "/admin"] {
        let answer = visit_itself(&app, &adas, path).await;
        answer.assert_ok();
        assert_eq!(sources(&answer), Vec::<String>::new(), "{path}, asking for itself");
        let answer = visit(&app, &adas, path).await;
        answer.assert_status(if path == "/admin/media" { 409 } else { 200 });
        assert_eq!(sources(&answer), Vec::<String>::new(), "{path}, come to from elsewhere");
    }
    for path in ["/admin", "/admin/media-settings", "/admin/users", "/admin/profile"] {
        let answer = document(&app, &adas, path).await;
        assert_eq!(sources(&answer), Vec::<String>::new(), "a document of {path}");
    }
    // The sign-in page's headers are what they were with no place at all, to the byte.
    let sign_in_after = app.get("/admin/login").await;
    assert_eq!(
        sign_in_after.header("content-security-policy"),
        sign_in_before.header("content-security-policy")
    );
    assert_eq!(
        in_the_bucket(FIRST, &folder).await.len(),
        1,
        "the picture, too small for a size"
    );
    empty(FIRST, &folder).await;

    Ok(())
}

/// A screen of the application's own with formatted text, so with the "Add Media" button for
/// whoever may see the library, and nothing else of the library's. It has one letter, `7`.
struct Letters;

impl Resource for Letters {
    fn slug(&self) -> &str {
        "letters"
    }

    fn label(&self) -> &str {
        "Letters"
    }

    fn capability(&self, _: Action<'_>) -> &str {
        "write_letters"
    }

    fn columns(&self) -> Vec<Column> {
        vec![Column::new("title", "Title")]
    }

    fn creatable(&self) -> bool {
        true
    }

    fn editable(&self) -> bool {
        true
    }

    async fn fields(&self, _: &Request, _: Option<&str>) -> laravel::Result<Vec<otwdesign_admin::Field>> {
        Ok(vec![otwdesign_admin::Field::rich_text("body", "Body")])
    }

    async fn find(&self, _: &Request, id: &str) -> laravel::Result<Option<Values>> {
        Ok((id == "7").then(|| Values::from([("body".to_owned(), "<p>Dear all</p>".to_owned())])))
    }

    async fn list(&self, _: &Request, _: &ListQuery) -> laravel::Result<Listing> {
        Ok(Listing::default())
    }
}

/// The host whose operator named the test store, with a screen of its own that has formatted text.
fn with_the_store_and_letters() -> Application {
    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", store())
        .with_services(|app| {
            let admin = app.admin();
            admin.capability("write_letters", "Write letters");
            admin.resource(Letters);
        })
        .create()
}

/// That `answer` is the page itself, drawn inside the open page.
#[track_caller]
fn assert_drawn(answer: &TestResponse, path: &str) {
    assert_eq!(answer.status().as_u16(), 200, "{path}: {}", answer.text());
    assert!(answer.header("x-inertia-location").is_none(), "{path}");
    assert!(answer.json()["component"].is_string(), "{path}: {}", answer.text());
}

/// That `answer` tells the open page to load `path` as a document, with nothing of the page in it.
#[track_caller]
fn assert_sent_to_load(answer: &TestResponse, path: &str) {
    assert_eq!(answer.status().as_u16(), 409, "{path}: {}", answer.text());
    assert_eq!(answer.header("x-inertia-location"), Some(path));
    assert!(
        !answer.text().contains("\"component\""),
        "{path}: a page came with it: {}",
        answer.text()
    );
}

/// Whoever comes to a page of the library, or to another screen's form that shows its files, is
/// given a whole document once a bucket is saved, so that its policy names the bucket before
/// anything is drawn. A page that asks for itself is drawn where it stands. It runs on every
/// database: on the three servers the bucket is one of the test store's, saved on the screen and
/// holding a file; on SQLite, where the library adds none, its row is written as a site leaves it
/// that was moved there.
#[laravel::test(app = with_the_store_and_letters)]
async fn a_coming_to_a_page_that_shows_a_buckets_files_is_a_document_and_a_page_asking_for_itself_is_drawn(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    role_with("writer", &["access_admin", "upload_files", "write_letters"]).await?;
    account_as("Wes", "writer").await?;
    role_with("correspondent", &["access_admin", "write_letters"]).await?;
    account_as("Cor", "correspondent").await?;
    let (adas, wess, cors) = (
        enter(&app, "Ada").await,
        enter(&app, "Wes").await,
        enter(&app, "Cor").await,
    );
    // Forty files on the disk, a page of the library: with one more there is a second page.
    let _queue = laravel::queue::fake();
    let mut own = 0;
    for number in 0..40 {
        own = uploaded(&app, &wess, &format!("file-{number}.pdf"), &files::pdf()).await;
    }
    let edit = format!("/admin/media/{own}/edit");
    let librarys = [
        "/admin/media",
        "/admin/media?mode=list",
        "/admin/media?mode=list&s=file",
        "/admin/media/new",
        edit.as_str(),
    ];
    let letters = ["/admin/letters/new", "/admin/letters/7/edit"];

    // With no place saved each of them is drawn, inside the open page and as a document, and
    // names nothing.
    for path in librarys.into_iter().chain(letters) {
        assert_drawn(&visit(&app, &wess, path).await, path);
        assert_drawn(&visit_itself(&app, &wess, path).await, path);
        let loaded = document(&app, &wess, path).await;
        loaded.assert_ok();
        assert_eq!(sources(&loaded), Vec::<String>::new(), "{path}");
    }

    let folder = folder();
    let (place, source) = if stored() {
        let place = bucket_added(&app, &adas, FIRST, &folder).await;
        (place, format!("{}/{FIRST}/{folder}/", store()))
    } else {
        let source = format!("https://cdn.example.com/{folder}/");
        (planted("files", &folder, &source, None).await?, source)
    };
    let last = uploaded(&app, &wess, "file-40.pdf", &files::pdf()).await;
    if stored() {
        assert_eq!(item(last).await.expect("the file").storage, Some(place));
    }

    // Come to from another page of the admin, or with no word of where from: a load of exactly
    // that address, and the document that follows names the bucket.
    for path in librarys.into_iter().chain(letters) {
        for from in [None, Some("/admin"), Some("/admin/media/pick"), Some("/admin/letters")] {
            assert_sent_to_load(&visit_from(&app, &wess, path, from).await, path);
        }
        let loaded = document(&app, &wess, path).await;
        loaded.assert_ok();
        assert_eq!(sources(&loaded), std::slice::from_ref(&source), "{path}");
    }
    // An address too long to be named in an answer's header is drawn inside the open page.
    let long = format!("/admin/media?s={}", "a".repeat(600));
    assert_drawn(&visit(&app, &wess, &long).await, "a long search");
    // The page asking for itself, by its search, its paging and its views: drawn, a second page
    // of files too.
    for path in librarys
        .into_iter()
        .chain(letters)
        .chain(["/admin/media?paged=2", "/admin/media?mode=list&paged=2"])
    {
        let answer = visit_itself(&app, &wess, path).await;
        assert_drawn(&answer, path);
        if path.contains("paged=2") {
            assert_eq!(titles(&answer.json()["props"]).len(), 1, "{path}");
        }
    }
    // The redirect that follows a save leads back to the form, which is drawn with the save's word.
    let saved = save(&app, &wess, own, &[("title", "Renamed")]).await;
    saved.assert_redirect();
    assert_eq!(saved.header("location"), Some(edit.as_str()));
    let form = visit_itself(&app, &saved, &edit).await;
    assert_drawn(&form, &edit);
    assert!(form.text().contains("Media file updated."), "{}", form.text());
    // A file deleted on its own screen leads to the list, another page: a document, which has the
    // word of the deletion.
    let deleted = bulk(&app, &wess, "delete", &[last]).await;
    deleted.assert_redirect();
    assert_eq!(deleted.header("location"), Some("/admin/media"));
    let gone_from = format!("/admin/media/{last}/edit");
    let sent = visit_from(&app, &deleted, "/admin/media", Some(&gone_from)).await;
    assert_sent_to_load(&sent, "/admin/media");
    let list = document(&app, &deleted, "/admin/media").await;
    assert!(
        list.text().contains("permanently deleted"),
        "the deletion's word is lost"
    );

    // Someone who may open the form and may not see the library: the form is drawn, and nothing
    // in it, its headers included, says that there is a bucket or where. The library's own pages
    // refuse them, and tell them to load nothing.
    let site = source.split_once("://").expect("an address").1;
    let host = site.split('/').next().expect("a host");
    for path in letters {
        let (come_to, itself) = (visit(&app, &cors, path).await, visit_itself(&app, &cors, path).await);
        assert_drawn(&come_to, path);
        assert_drawn(&itself, path);
        for answer in [come_to, itself, document(&app, &cors, path).await] {
            answer.assert_ok();
            assert_eq!(sources(&answer), Vec::<String>::new(), "{path}");
            let told = format!("{:?}\n{}", answer.headers(), answer.text());
            for word in [host, folder.as_str()] {
                assert!(!told.contains(word), "{path} says {word}");
            }
        }
    }
    for path in librarys {
        let refused = visit(&app, &cors, path).await;
        assert_eq!(refused.status().as_u16(), 403, "{path}");
        assert!(refused.header("x-inertia-location").is_none(), "{path}");
    }
    if stored() {
        empty(FIRST, &folder).await;
    }

    Ok(())
}

/// What another screen's form with formatted text runs, on every database: the admin's own two,
/// and the reading of the places when someone who may see the library comes to it from elsewhere.
#[laravel::test(app = with_the_store_and_letters)]
async fn a_form_that_shows_the_librarys_files_reads_the_places_for_who_may_see_the_library_and_comes_from_elsewhere(
    app: Application,
) -> laravel::Result<()> {
    role_with("writer", &["access_admin", "upload_files", "write_letters"]).await?;
    account_as("Wes", "writer").await?;
    role_with("correspondent", &["access_admin", "write_letters"]).await?;
    account_as("Cor", "correspondent").await?;
    let (wess, cors) = (enter(&app, "Wes").await, enter(&app, "Cor").await);
    let queries = Queries::listen();
    // How many queries the last request ran, and how many of them read the places.
    let ran = || {
        let ran = queries.take();

        (ran.len(), of_the_places(&ran))
    };
    for saved in [false, true] {
        if saved {
            planted("files", "site", "https://cdn.example.com/site/", None).await?;
        }
        for path in ["/admin/letters/new", "/admin/letters/7/edit"] {
            ran();
            let come_to = visit(&app, &wess, path).await;
            assert_eq!(come_to.status().as_u16(), if saved { 409 } else { 200 }, "{path}");
            assert_eq!(ran(), (3, 1), "{path}, come to by a writer, a bucket saved: {saved}");
            document(&app, &wess, path).await.assert_ok();
            assert_eq!(ran(), (3, 1), "{path}, a writer's document, a bucket saved: {saved}");
            visit_itself(&app, &wess, path).await.assert_ok();
            assert_eq!(ran(), (2, 0), "{path}, asking for itself, a bucket saved: {saved}");
            visit(&app, &cors, path).await.assert_ok();
            document(&app, &cors, path).await.assert_ok();
            assert_eq!(ran(), (4, 0), "{path}, for a correspondent, a bucket saved: {saved}");
        }
    }

    Ok(())
}

#[laravel::test(app = create)]
async fn what_a_page_names_is_what_the_table_says_when_it_is_asked_and_nothing_is_kept_of_it(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let sign_in_before = app.get("/admin/login").await;
    let head = |answer: &TestResponse| -> usize {
        answer
            .headers()
            .iter()
            .filter(|(name, _)| *name != "set-cookie" && *name != "date")
            .map(|(name, value)| name.as_str().len() + value.len() + 4)
            .sum()
    };

    // A place saved through another copy: this process is told nothing, and a document of a
    // library page loaded through it names the place at once, with no request in between.
    let id = planted("files", "site", "https://cdn.example.com/c0/site/", None).await?;
    assert_eq!(
        sources(&document(&app, &adas, "/admin/media").await),
        ["https://cdn.example.com/c0/site/"]
    );
    // Its public address changed eighteen times, each time through another copy: every change
    // is named by the next document, and an address no place has any more is named by none.
    for change in 1..=18 {
        let address = format!("https://cdn.example.com/c{change}/site/");
        db::table("media_storage")
            .filter(db::col("id").eq(id))
            .update(db::values! { served_from: address.clone() })
            .await?;
        assert_eq!(
            sources(&document(&app, &adas, "/admin/media").await),
            std::slice::from_ref(&address),
            "change {change}"
        );
        assert_eq!(
            sources(&document(&app, &adas, "/admin/media/new").await),
            [address],
            "change {change}, the upload screen"
        );
    }
    // Twelve places, the most there are, each with an address of a bucket and a folder: all named.
    for number in 1..12 {
        planted(
            "files",
            &format!("f{number:02}"),
            &format!("https://storage.example.com/files/f{number:02}/"),
            None,
        )
        .await?;
    }
    assert_eq!(sources(&document(&app, &adas, "/admin/media").await).len(), 12);
    // Twelve is the most there are: a thirteenth is refused at its form, before anything is
    // sent anywhere.
    let mut thirteenth = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    thirteenth[3].1 = "https://storage.example.com".to_owned();
    let refused = add(&app, &adas, &thirteenth).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("keeps at most 12 storages"), "{said}");
    assert_eq!(rows("media_storage").await, 12);
    // The place gone from the table: gone from the next document.
    db::table("media_storage").delete().await?;
    assert_eq!(
        sources(&document(&app, &adas, "/admin/media").await),
        Vec::<String>::new()
    );
    // An address written into the table from outside that a policy can't name is named nowhere,
    // and takes no page with it.
    for hostile in [
        "https://cdn.example.com/a; script-src *",
        "https://cdn.example.com/ https://evil.example",
        "https://cdn.example.com/\r\nx-evil: 1",
        "javascript:alert(1)",
        "",
    ] {
        db::table("media_storage").delete().await?;
        planted("files", "site", hostile, None).await?;
        let answer = document(&app, &adas, "/admin/media").await;
        answer.assert_ok();
        assert_eq!(sources(&answer), Vec::<String>::new(), "{hostile:?}");
        assert!(answer.header("x-evil").is_none());
        let policy = answer.header("content-security-policy").unwrap_or_default();
        assert!(!policy.contains("evil") && !policy.contains("script-src *"), "{policy}");
    }
    // A row of a kind the program does not know that says new files go to it: no file is stored
    // anywhere, and whoever holds the screen is told that it is the row.
    db::table("media_storage").delete().await?;
    let unknown = planted("files", "site", "", Some(true)).await?;
    db::table("media_storage")
        .filter(db::col("id").eq(unknown))
        .update(db::values! { kind: "tape" })
        .await?;
    let refused = upload(&app, &adas, "nowhere.png", &files::png(20, 16)).await;
    assert!(
        refusal(&refused).contains("holds a row that can't be read"),
        "{}",
        refused.text()
    );
    assert_eq!(rows("media_items").await, 0);
    assert_eq!(stored_files().await, Vec::<String>::new());
    db::table("media_storage").delete().await?;
    // Whatever the table held meanwhile, the sign-in page's headers never changed: the same
    // policy, and the same number of bytes.
    let sign_in_after = app.get("/admin/login").await;
    assert_eq!(
        sign_in_after.header("content-security-policy"),
        sign_in_before.header("content-security-policy")
    );
    assert_eq!(head(&sign_in_after), head(&sign_in_before));

    Ok(())
}

/// A stand-in for a public address that is not what it says: it answers every request either
/// with a redirect to the test store, where the file really is, or with an answer that never ends.
struct StandIn {
    port: u16,
    asked: Arc<std::sync::atomic::AtomicUsize>,
    /// How many bytes of answers were taken from it.
    sent: Arc<std::sync::atomic::AtomicUsize>,
}

fn stand_in(endless: bool) -> StandIn {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port of this machine");
    let port = listener.local_addr().expect("the port").port();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let taken = Arc::clone(&sent);
    let store = store();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (counted, taken, store) = (Arc::clone(&counted), Arc::clone(&taken), store.clone());
            std::thread::spawn(move || {
                let mut request = [0_u8; 2048];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                counted.fetch_add(1, Ordering::SeqCst);
                if endless {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\n\r\n");
                    let chunk = [b'x'; 4096];
                    for _ in 0..200_000 {
                        if stream.write_all(&chunk).is_err() {
                            break;
                        }
                        taken.fetch_add(chunk.len(), Ordering::SeqCst);
                    }
                } else {
                    let _ = stream.write_all(
                        format!("HTTP/1.1 302 Found\r\nlocation: {store}{path}\r\ncontent-length: 0\r\n\r\n")
                            .as_bytes(),
                    );
                }
            });
        }
    });

    StandIn { port, asked, sent }
}

static REDIRECTS: std::sync::OnceLock<StandIn> = std::sync::OnceLock::new();
static NEVER_ENDS: std::sync::OnceLock<StandIn> = std::sync::OnceLock::new();

fn with_a_public_address_that_redirects() -> Application {
    let redirects = REDIRECTS.get_or_init(|| stand_in(false));

    bare()
        .with_env(
            "MEDIA_STORAGE_TRUSTED",
            format!("{}, http://127.0.0.1:{}", store(), redirects.port),
        )
        .create()
}

#[laravel::test(app = with_a_public_address_that_redirects)]
async fn a_public_address_that_answers_with_a_redirect_is_not_followed(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let redirects = REDIRECTS.get().expect("the stand-in");

    // The address redirects each request to where the file really is: followed, the test
    // would pass. It is not followed, wherever it leads.
    let mut form = bucket_form(FIRST, &folder, &key, &secret);
    form[6].1 = format!("http://127.0.0.1:{}/{FIRST}", redirects.port);
    let refused = add(&app, &adas, &form).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its third step"), "{said}");
    assert_eq!(redirects.asked.load(Ordering::SeqCst), 1, "the address was asked once");
    assert_eq!(rows("media_storage").await, 0);
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    Ok(())
}

fn with_a_public_address_that_never_ends() -> Application {
    let never_ends = NEVER_ENDS.get_or_init(|| stand_in(true));

    bare()
        .with_env(
            "MEDIA_STORAGE_TRUSTED",
            format!("{}, http://127.0.0.1:{}", store(), never_ends.port),
        )
        .create()
}

#[laravel::test(app = with_a_public_address_that_never_ends)]
async fn an_answer_longer_than_the_test_file_is_not_read_to_its_end(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let never_ends = NEVER_ENDS.get().expect("the stand-in");

    // 800 MB are on offer. The test reads a little more than the file is long and stops.
    let mut form = bucket_form(FIRST, &folder, &key, &secret);
    form[6].1 = format!("http://127.0.0.1:{}/{FIRST}", never_ends.port);
    let refused = add(&app, &adas, &form).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its third step"), "{said}");
    // What was taken from the address is what lay in the connection's buffers, not the answer.
    let taken = never_ends.sent.load(Ordering::SeqCst);
    assert!(
        taken < 16 * 1024 * 1024,
        "{taken} bytes were read of an answer that never ends"
    );
    assert_eq!(rows("media_storage").await, 0);
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = create)]
async fn no_two_places_take_new_files_and_no_two_rows_are_one_place_whatever_writes_the_table(
    app: Application,
) -> laravel::Result<()> {
    let _ = &app;
    let now = laravel::now().timestamp();
    let place = |bucket: &'static str, what: &'static str, current: Option<bool>| {
        db::table("media_storage").insert(db::values! {
            kind: "bucket",
            service: "other",
            bucket: bucket,
            region: "us-east-1",
            endpoint: "https://storage.example.com",
            path_style: true,
            folder: "",
            public_url: "",
            served_from: "",
            keys: "",
            current: current,
            what: what,
            created_at: now,
            updated_at: now,
        })
    };
    // Any number of places take none, and one takes them.
    place("first", "https://storage.example.com first ", None).await?;
    place("second", "https://storage.example.com second ", None).await?;
    place("third", "https://storage.example.com third ", Some(true)).await?;
    // A second one is refused by the table itself, on every database.
    assert!(
        place("fourth", "https://storage.example.com fourth ", Some(true))
            .await
            .is_err()
    );
    // And so is a second row that says it is a place there already is.
    assert!(
        place("first", "https://storage.example.com first ", None)
            .await
            .is_err()
    );
    assert_eq!(rows("media_storage").await, 3);
    // A row says that it was never used until a change says otherwise.
    let used: Vec<bool> = db::table("media_storage").pluck("used").await?;
    assert_eq!(used, [false, false, false]);

    Ok(())
}

#[laravel::test(app = create)]
async fn an_open_session_alone_changes_nothing_of_where_files_are_kept(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    use laravel::time::ToSpan;

    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    // Signing in was typing the password. A quarter of an hour on, it wasn't typed lately.
    app.travel(16.minutes());
    let form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    for (what, answer) in [
        ("a new bucket", add(&app, &adas, &form).await),
        ("a changed bucket", change(&app, &adas, 1, &form).await),
        ("a storage, chosen", act(&app, &adas, "use", &["environment"]).await),
        ("this server's disk, chosen", choose_the_disk(&app, &adas).await),
        ("a test", act(&app, &adas, "test", &["disk"]).await),
        ("a removal", act(&app, &adas, "remove", &["1"]).await),
        (
            "the form",
            app.get("/admin/media-settings/new").with_cookies_from(&adas).await,
        ),
        (
            "a place's screen",
            app.get("/admin/media-settings/disk/edit")
                .with_cookies_from(&adas)
                .await,
        ),
    ] {
        assert_eq!(answer.header("location"), Some("/admin/confirm"), "{what}");
    }
    assert_eq!(rows("media_storage").await, 0);

    Ok(())
}

/// What a stand-in of this file does with a request.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Plays {
    /// A storage service that refuses whatever it is asked.
    Refuses,
    /// A storage service that takes a file, and then answers no reading of it: a deletion it
    /// does.
    TakesThenStalls,
    /// A public address in front of the test store's first bucket, as a content delivery
    /// network is one: whatever path it is asked at, it hands on the file of this test's folder.
    HandsOn,
    /// A storage service that does what it is asked, each time after four and a half seconds.
    WorksSlowly,
    /// A storage service that does what it is asked, at once.
    Works,
}

/// One request a stand-in was sent: its method, its path and the host it was sent to, and how
/// many transactions the application that sent it had open when it arrived, where a test counts
/// them.
#[derive(Debug, Clone)]
struct Asked {
    method: String,
    path: String,
    host: String,
    open: i32,
}

/// A stand-in on a port of this machine, with every request it was sent and the files it holds.
struct Listens {
    port: u16,
    asked: Arc<Mutex<Vec<Asked>>>,
    holds: Arc<Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
}

impl Listens {
    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn holds(&self) -> Vec<String> {
        self.holds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }
}

/// The file the test store holds at `path`, asked for with no key, as an answer to hand on.
fn from_the_store(path: &str) -> Vec<u8> {
    use std::io::{Read, Write};

    let at = store().replace("http://", "");
    let mut answer = Vec::new();
    if let Ok(mut stream) = std::net::TcpStream::connect(&at) {
        let _ = stream.write_all(format!("GET {path} HTTP/1.0\r\nHost: {at}\r\n\r\n").as_bytes());
        let _ = stream.read_to_end(&mut answer);
    }

    answer
}

fn listens(plays: Plays) -> Listens {
    listens_beside(plays, Arc::new(std::sync::atomic::AtomicI32::new(0)))
}

/// The same, noting with each request what `open` says at the moment the request has arrived.
fn listens_beside(plays: Plays, open: Arc<std::sync::atomic::AtomicI32>) -> Listens {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port of this machine");
    let port = listener.local_addr().expect("the port").port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let holds = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
    let (all, held) = (Arc::clone(&asked), Arc::clone(&holds));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (all, held, open) = (Arc::clone(&all), Arc::clone(&held), Arc::clone(&open));
            std::thread::spawn(move || {
                // One request for each connection: its head, and as much body as it declares.
                let mut read = Vec::new();
                let mut buffer = [0_u8; 8192];
                let head_ends = loop {
                    if let Some(at) = read.windows(4).position(|window| window == b"\r\n\r\n") {
                        break at;
                    }
                    match stream.read(&mut buffer) {
                        Ok(count) if count > 0 && read.len() < 64 * 1024 => read.extend_from_slice(&buffer[..count]),
                        _ => return,
                    }
                };
                let head = String::from_utf8_lossy(&read[..head_ends]).into_owned();
                let mut lines = head.lines();
                let mut first = lines.next().unwrap_or_default().split_whitespace();
                let (method, target) = (
                    first.next().unwrap_or_default().to_owned(),
                    first.next().unwrap_or("/").to_owned(),
                );
                let header = |name: &str| {
                    head.lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, value)| value.trim().to_owned())
                };
                let length: usize = header("content-length")
                    .and_then(|length| length.parse().ok())
                    .unwrap_or(0);
                while read.len() < head_ends + 4 + length.min(1024 * 1024) {
                    match stream.read(&mut buffer) {
                        Ok(count) if count > 0 => read.extend_from_slice(&buffer[..count]),
                        _ => break,
                    }
                }
                let path = target.split('?').next().unwrap_or("/").to_owned();
                all.lock().unwrap_or_else(PoisonError::into_inner).push(Asked {
                    method: method.clone(),
                    path: path.clone(),
                    host: header("host").unwrap_or_default(),
                    open: open.load(Ordering::SeqCst),
                });
                let empty =
                    |status: &str| format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                match (plays, method.as_str()) {
                    (Plays::Refuses, _) => {
                        let _ = stream.write_all(empty("500 Internal Server Error").as_bytes());
                    }
                    (Plays::WorksSlowly | Plays::Works, method) => {
                        if plays == Plays::WorksSlowly {
                            std::thread::sleep(std::time::Duration::from_millis(4500));
                        }
                        let body = read[(head_ends + 4).min(read.len())..].to_vec();
                        let mut files = held.lock().unwrap_or_else(PoisonError::into_inner);
                        let answer = match method {
                            "PUT" => {
                                files.insert(path, body);
                                b"HTTP/1.1 200 OK\r\netag: \"taken\"\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                                    .to_vec()
                            }
                            "GET" => match files.get(&path) {
                                Some(file) => {
                                    let mut answer = format!(
                                        "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                                        file.len()
                                    )
                                    .into_bytes();
                                    answer.extend_from_slice(file);
                                    answer
                                }
                                None => empty("404 Not Found").into_bytes(),
                            },
                            "DELETE" => {
                                files.remove(&path);
                                b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n".to_vec()
                            }
                            _ => empty("405 Method Not Allowed").into_bytes(),
                        };
                        drop(files);
                        let _ = stream.write_all(&answer);
                    }
                    (Plays::TakesThenStalls, "PUT") => {
                        held.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .insert(path, Vec::new());
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\netag: \"taken\"\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        );
                    }
                    (Plays::TakesThenStalls, "DELETE") => {
                        held.lock().unwrap_or_else(PoisonError::into_inner).remove(&path);
                        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
                    }
                    // A reading is never answered: the connection stays open until its sender leaves.
                    (Plays::TakesThenStalls, _) => {
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(60)));
                        while matches!(stream.read(&mut buffer), Ok(count) if count > 0) {}
                    }
                    (Plays::HandsOn, "GET") => {
                        // The folders of this file's tests begin with `s<this process>-`.
                        let mark = format!("/s{}-", std::process::id());
                        let answer = match path.find(&mark) {
                            Some(at) => from_the_store(&format!("/{FIRST}{}", &path[at..])),
                            None => empty("404 Not Found").into_bytes(),
                        };
                        let _ = stream.write_all(&answer);
                    }
                    (Plays::HandsOn, _) => {
                        let _ = stream.write_all(empty("405 Method Not Allowed").as_bytes());
                    }
                }
            });
        }
    });

    Listens { port, asked, holds }
}

static HANDS_ON: std::sync::OnceLock<Listens> = std::sync::OnceLock::new();
static REFUSES: std::sync::OnceLock<Listens> = std::sync::OnceLock::new();
static STALLS: std::sync::OnceLock<Listens> = std::sync::OnceLock::new();
static SLOW: std::sync::OnceLock<Listens> = std::sync::OnceLock::new();

fn with_a_public_address_in_front() -> Application {
    let hands_on = HANDS_ON.get_or_init(|| listens(Plays::HandsOn));

    bare()
        .with_env(
            "MEDIA_STORAGE_TRUSTED",
            format!("{}, http://127.0.0.1:{}", store(), hands_on.port),
        )
        .create()
}

/// What the form for a new bucket says of a storage service that is added.
const TRUSTED_LIKE_THE_DATABASE: &str = "trusted as the site's database is";

#[laravel::test(app = with_a_public_address_in_front)]
async fn a_place_is_saved_only_when_its_address_fits_beside_the_others_in_one_answer(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let hands_on = HANDS_ON.get().expect("the stand-in");
    let base = folder();
    let sign_in_before = app.get("/admin/login").await;
    // Eleven places, each with a public address of some 290 characters and a folder of some
    // 190, as someone would save them who wants the header of every page too long for the
    // proxy in front: each passes its test, since the address does serve the folder.
    let long = |number: usize| {
        let step = format!("p{number:02}{}", "x".repeat(60));
        let public = format!("http://127.0.0.1:{}/{}", hands_on.port, [step.as_str(); 4].join("/"));
        let folder = format!("{base}/f{number:02}{}", "y".repeat(150));
        let mut form = bucket_form(FIRST, &folder, &key, &secret);
        form[6].1 = public;
        form[9].1 = String::new();

        form
    };
    let mut saved = 0;
    let mut refused_with = String::new();
    for number in 0..11 {
        let answer = add(&app, &adas, &long(number)).await;
        if rows("media_storage").await == saved + 1 {
            saved += 1;
        } else {
            refused_with = told(&app, &answer, "/admin/media-settings/new").await;
            break;
        }
    }
    // Not all eleven fit what one answer names: the first that does not is refused at the
    // form, with the reason, and nothing of it is saved.
    assert_eq!(saved, 2, "of eleven, two fit what one answer names");
    assert!(
        refused_with.contains("too long to be named beside the other storages' addresses"),
        "{refused_with}"
    );
    assert_eq!(rows("media_storage").await, saved);
    // Every place that was saved is named by a document of a library page: none is left out.
    let named = sources(&document(&app, &adas, "/admin/media").await);
    assert_eq!(named.len() as u64, saved, "{named:?}");
    // The sign-in page's headers are what they were with no place at all.
    let sign_in_after = app.get("/admin/login").await;
    assert_eq!(
        sign_in_after.header("content-security-policy"),
        sign_in_before.header("content-security-policy")
    );
    // A short one still fits beside them, and a saved one can't be changed to one that does not.
    let short_folder = format!("{base}/short");
    let mut short = bucket_form(FIRST, &short_folder, &key, &secret);
    short[9].1 = String::new();
    add(&app, &adas, &short).await.assert_redirect();
    assert_eq!(rows("media_storage").await, saved + 1);
    // This is the longest a page's headers get with saved storages: each of them is named, they
    // fill what one answer names to its last hundred bytes, and the whole of the answer's
    // headers still fits the smallest buffer a proxy has by default for them, nginx's 4,096.
    let fullest = document(&app, &adas, "/admin/media").await;
    let named = sources(&fullest);
    let taken: usize = named.iter().map(|source| source.len() + 1).sum();
    assert_eq!(named.len() as u64, saved + 1, "{named:?}");
    assert!((924..=1024).contains(&taken), "{taken} bytes: {named:?}");
    assert!(head_bytes(&fullest) < 4096, "{} bytes of headers", head_bytes(&fullest));
    let id = kept().await.last().expect("the short one").id;
    let mut longer = bucket_form(FIRST, &short_folder, "", "");
    longer[6].1 = long(11)[6].1.clone();
    let refused = change(&app, &adas, id, &longer).await;
    let said = told(&app, &refused, &format!("/admin/media-settings/{id}/edit")).await;
    assert!(said.contains("too long to be named beside the other"), "{said}");
    assert_eq!(kept().await.last().expect("the short one").public_url, "");

    // A public address and a folder that each fit their box, and are too long together, are
    // told that, and not that the address can't be read.
    let mut together = bucket_form(FIRST, &format!("{base}/{}", "z".repeat(150)), &key, &secret);
    together[6].1 = format!(
        "http://127.0.0.1:{}/{}",
        hands_on.port,
        vec!["q".repeat(60); 7].join("/")
    );
    assert!(together[6].1.len() < 500 && together[5].1.len() < 200);
    let refused = add(&app, &adas, &together).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(
        said.contains("too long") && said.contains("characters together") && !said.contains("can't be read"),
        "{said}"
    );
    assert_eq!(rows("media_storage").await, saved + 1);
    assert_eq!(in_the_bucket(FIRST, &base).await, Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = create)]
async fn what_adding_a_service_means_is_said_on_the_form_that_adds_one_and_on_no_other_page(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let id = planted("files", "site", "https://cdn.example.com/site/", None).await?;
    let data = |path: String| {
        let (app, adas) = (&app, &adas);
        async move { page(app, adas, &path).await.to_string() }
    };

    let form = data("/admin/media-settings/new".to_owned()).await;
    assert!(form.contains(TRUSTED_LIKE_THE_DATABASE), "{form}");
    assert!(form.contains("use memory without bound"), "{form}");
    for path in [
        "/admin/media-settings".to_owned(),
        format!("/admin/media-settings/{id}/edit"),
        "/admin/media-settings/disk/edit".to_owned(),
        "/admin/media-settings/environment/edit".to_owned(),
        "/admin/media".to_owned(),
        "/admin/media/new".to_owned(),
        "/admin".to_owned(),
    ] {
        assert!(!data(path.clone()).await.contains(TRUSTED_LIKE_THE_DATABASE), "{path}");
    }

    Ok(())
}

/// What the disk's own screen says of choosing this server's disk.
const LOST_WITH_THE_CONTAINER: &str = "is not found by the other copies and is lost with the container";

#[laravel::test(app = create)]
async fn this_servers_disk_is_chosen_on_its_own_screen_and_only_while_it_can_be_written(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    use std::os::unix::fs::PermissionsExt;

    let disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let data = |path: &'static str| {
        let (app, adas) = (&app, &adas);
        async move { page(app, adas, path).await.to_string() }
    };

    // What choosing it means is asked on its own screen, and on no other page.
    let screen = data("/admin/media-settings/disk/edit").await;
    assert!(screen.contains(LOST_WITH_THE_CONTAINER), "{screen}");
    for path in [
        "/admin/media-settings",
        "/admin/media-settings/new",
        "/admin/media-settings/environment/edit",
        "/admin/media",
    ] {
        assert!(!data(path).await.contains(LOST_WITH_THE_CONTAINER), "{path}");
    }
    // A click in the list chooses nothing, and neither does the screen saved with its box empty.
    let pointed = act(&app, &adas, "use", &["disk"]).await;
    let said = notice(&app, &pointed, "/admin/media-settings").await.to_string();
    assert!(said.contains("chosen on its own screen"), "{said}");
    let unticked = app
        .put("/admin/media-settings/disk/edit")
        .with_cookies_from(&adas)
        .form(sent(&[("confirm", String::new())]))
        .await;
    let said = told(&app, &unticked, "/admin/media-settings/disk/edit").await;
    assert!(said.contains("Tick the box"), "{said}");
    assert_eq!(rows("media_storage").await, 0);

    // A disk that can't be written at this moment is not chosen, and where new files go stays
    // as it was: with the environment.
    let root = disk
        .path("probe")?
        .and_then(|file| file.parent().map(std::path::Path::to_path_buf))
        .expect("the fake disk's folder");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555))?;
    let refused = choose_the_disk(&app, &adas).await;
    let said = told(&app, &refused, "/admin/media-settings/disk/edit").await;
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755))?;
    assert!(said.contains("could not be written to this server's disk"), "{said}");
    assert_eq!(
        kept().await.iter().filter(|place| place.current == Some(true)).count(),
        0
    );
    let before = uploaded(&app, &arts, "before.png", &files::png(20, 16)).await;
    assert_eq!(item(before).await.expect("the item").storage, None);

    // Written again, it is chosen, and the test's own file is not left on it.
    choose_the_disk(&app, &adas).await.assert_redirect();
    let chosen = kept().await;
    assert_eq!(
        chosen
            .iter()
            .map(|place| (place.kind.as_str(), place.current))
            .collect::<Vec<_>>(),
        [("disk", Some(true))]
    );
    assert!(
        !stored_files().await.iter().any(|file| file.contains("storage-test-")),
        "{:?}",
        stored_files().await
    );
    let after = uploaded(&app, &arts, "after.png", &files::png(20, 16)).await;
    assert_eq!(item(after).await.expect("the item").storage, Some(chosen[0].id));
    // Its screen then shows the box ticked.
    assert_eq!(
        page(&app, &adas, "/admin/media-settings/disk/edit").await["values"]["confirm"],
        "1"
    );

    Ok(())
}

fn with_a_service_that_refuses() -> Application {
    let refuses = REFUSES.get_or_init(|| listens(Plays::Refuses));

    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", format!("http://127.0.0.1:{}", refuses.port))
        .create()
}

#[laravel::test(app = with_a_service_that_refuses)]
async fn a_service_of_the_operators_own_is_reached_at_the_address_they_named_and_at_no_other_host(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let refuses = REFUSES.get().expect("the stand-in");
    let origin = format!("http://127.0.0.1:{}", refuses.port);
    let form = |in_the_path: bool| {
        let mut form = bucket_form("other-service", "h", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = origin.clone();
        form[4].1 = if in_the_path { "1" } else { "" }.to_owned();
        form[6].1 = format!("{origin}/x");

        form
    };

    // The bucket in front of the host would be `other-service.127.0.0.1`: a host whoever runs
    // the site did not name. Refused at the form, with the reason, and nothing is sent anywhere.
    let refused = add(&app, &adas, &form(false)).await;
    let shown = page(&app, &refused, "/admin/media-settings/new").await;
    // Said at the box that decides it.
    assert!(
        shown["errors"]["path_style"]
            .as_str()
            .unwrap_or_default()
            .contains("tick \"The bucket is part of the path\""),
        "{}",
        shown["errors"]
    );
    assert_eq!(refuses.asked().len(), 0, "{:?}", refuses.asked());
    assert_eq!(rows("media_storage").await, 0);

    // With the bucket in the path the service is asked, at the address that was named, to the
    // letter: every request names that host, and the bucket is the first step of its path.
    let refused = add(&app, &adas, &form(true)).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its first step"), "{said}");
    let asked = refuses.asked();
    assert!(!asked.is_empty(), "the service was never asked");
    for request in &asked {
        assert_eq!(request.host, format!("127.0.0.1:{}", refuses.port), "{request:?}");
        assert!(request.path.starts_with("/other-service/h/"), "{request:?}");
    }

    // A row that says otherwise, written from outside the screen, is used for nothing: an
    // upload is refused before anything is sent, and a saved bucket can't be changed to it.
    let id = planted("other-service", "h", "", Some(true)).await?;
    db::table("media_storage")
        .filter(db::col("id").eq(id))
        .update(db::values! { endpoint: origin.clone(), path_style: false })
        .await?;
    let before = refuses.asked().len();
    let refused = upload(&app, &arts, "photo.png", &files::png(20, 16)).await;
    assert!(refusal(&refused).contains("can't be used at the moment"));
    let unticked = change(&app, &adas, id, &form(false)).await;
    let said = told(&app, &unticked, &format!("/admin/media-settings/{id}/edit")).await;
    assert!(said.contains("tick \\\"The bucket is part of the path\\\""), "{said}");
    assert_eq!(refuses.asked().len(), before, "{:?}", refuses.asked());

    Ok(())
}

fn with_a_service_that_stalls() -> Application {
    let stalls = STALLS.get_or_init(|| listens(Plays::TakesThenStalls));

    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", format!("http://127.0.0.1:{}", stalls.port))
        .create()
}

#[laravel::test(app = with_a_service_that_stalls)]
async fn a_test_that_is_cut_says_that_it_took_too_long_and_still_removes_its_file(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let stalls = STALLS.get().expect("the stand-in");
    let origin = format!("http://127.0.0.1:{}", stalls.port);
    let mut form = bucket_form("takes-then-stalls", "h", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    form[3].1 = origin.clone();
    form[6].1 = String::new();

    // The service takes the test's file and then answers no reading of it.
    let began = std::time::Instant::now();
    let refused = add(&app, &adas, &form).await;
    let took = began.elapsed();
    // The person is answered by the screen, in its own words, well inside the thirty seconds a
    // request has: not by the framework's bare refusal.
    refused.assert_redirect();
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("took too long and was stopped"), "{said}");
    assert!(took < std::time::Duration::from_secs(14), "{took:?}");
    // The file was written, the reading was sent once and cut when one attempt's time was over,
    // whatever the storage client would have tried next, and the file was removed.
    let asked: Vec<String> = stalls.asked().iter().map(|asked| asked.method.clone()).collect();
    assert_eq!(asked.iter().filter(|method| *method == "PUT").count(), 1, "{asked:?}");
    assert_eq!(asked.iter().filter(|method| *method == "GET").count(), 1, "{asked:?}");
    assert!(asked.contains(&"DELETE".to_owned()), "{asked:?}");
    assert_eq!(stalls.holds(), Vec::<String>::new(), "the test's file was left");
    assert_eq!(rows("media_storage").await, 0);

    Ok(())
}

fn with_a_service_that_is_slow() -> Application {
    let slow = SLOW.get_or_init(|| listens(Plays::WorksSlowly));

    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", format!("http://127.0.0.1:{}", slow.port))
        .create()
}

#[laravel::test(app = with_a_service_that_is_slow)]
async fn a_test_whose_steps_each_end_in_time_and_take_too_long_together_is_stopped_and_removes_its_file(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let slow = SLOW.get().expect("the stand-in");
    let mut form = bucket_form("works-slowly", "h", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    form[3].1 = format!("http://127.0.0.1:{}", slow.port);
    form[6].1 = String::new();

    // The service does everything it is asked, each time after four and a half seconds: no step
    // takes longer than one attempt may, and the three together take longer than the test may.
    let began = std::time::Instant::now();
    let refused = add(&app, &adas, &form).await;
    let took = began.elapsed();
    refused.assert_redirect();
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    // Stopped when the steps' time was over, with the third step on its way: the bucket is not
    // saved, though that step would have passed a second and a half later.
    assert!(said.contains("took too long and was stopped"), "{said}");
    assert_eq!(rows("media_storage").await, 0);
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    // Its file was written and read, and is removed in the time the removal has of its own.
    let asked: Vec<String> = slow.asked().iter().map(|asked| asked.method.clone()).collect();
    assert_eq!(asked, ["PUT", "GET", "GET", "DELETE"], "{asked:?}");
    assert_eq!(slow.holds(), Vec::<String>::new(), "the test's file was left");

    Ok(())
}

/// A file uploaded into a new place of the test store's first bucket, as `session`: the
/// place's key and the item's.
async fn a_file_in_a_place_of_its_own(app: &Application, adas: &TestResponse, name: &str, folder: &str) -> (i64, i64) {
    let place = bucket_added(app, adas, FIRST, folder).await;
    let item = uploaded(app, adas, name, &files::png(200, 160)).await;

    (place, item)
}

/// The keys of a place as they are after the application's key was changed: encrypted with
/// another key.
async fn keys_made_unreadable(place: i64) -> laravel::Result<()> {
    let other = laravel::crypt::Encrypter::new([7; 32], laravel::crypt::Cipher::Aes256Cbc)?;
    db::table("media_storage")
        .filter(db::col("id").eq(place))
        .update(db::values! { keys: other.encrypt_string("{\"id\":\"a\",\"secret\":\"b\",\"opens\":\"c\"}")? })
        .await?;

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn a_file_whose_place_is_gone_unknown_or_unreadable_takes_the_library_from_nobody(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    keep_the_log();
    account_as("Ada", "administrator").await?;
    account_as("Eve", "editor").await?;
    let adas = enter(&app, "Ada").await;
    let eves = enter(&app, "Eve").await;
    let base = folder();
    let on_the_disk = uploaded(&app, &adas, "on-the-disk.png", &files::png(200, 160)).await;
    let (gone_place, gone) = a_file_in_a_place_of_its_own(&app, &adas, "gone.png", &format!("{base}/gone")).await;
    let (unknown_place, unknown) =
        a_file_in_a_place_of_its_own(&app, &adas, "unknown.png", &format!("{base}/unknown")).await;
    let (no_keys_place, no_keys) =
        a_file_in_a_place_of_its_own(&app, &adas, "no-keys.png", &format!("{base}/no-keys")).await;
    let (unread_place, unread) =
        a_file_in_a_place_of_its_own(&app, &adas, "unread.png", &format!("{base}/unread")).await;
    let (no_disk_place, no_disk) =
        a_file_in_a_place_of_its_own(&app, &adas, "no-disk.png", &format!("{base}/no-disk")).await;
    let (_, fine) = a_file_in_a_place_of_its_own(&app, &adas, "fine.png", &format!("{base}/fine")).await;
    act(&app, &adas, "use", &["environment"]).await.assert_redirect();
    let address = |list: &Value, title: &str| -> Option<String> {
        list["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["cells"]["title"] == title)
            .unwrap_or_else(|| panic!("{title} is not listed"))["file"]["url"]
            .as_str()
            .map(str::to_owned)
    };
    let gone_at = address(&page(&app, &eves, "/admin/media").await, "gone").expect("an address");

    // Each of the five, as a table written from outside the screen or a restored dump leaves it:
    // the place's row deleted, its kind one the program doesn't know, its keys unreadable, a row
    // the program can't read at all (it has no date), and a row that reads well and of which no
    // disk can be made (its public address is no address).
    db::table("media_storage")
        .filter(db::col("id").eq(gone_place))
        .delete()
        .await?;
    db::table("media_storage")
        .filter(db::col("id").eq(unknown_place))
        .update(db::values! { kind: "tape" })
        .await?;
    keys_made_unreadable(no_keys_place).await?;
    db::table("media_storage")
        .filter(db::col("id").eq(no_disk_place))
        .update(db::values! { public_url: "not an address\nERROR forged line" })
        .await?;
    db::table("media_storage")
        .filter(db::col("id").eq(unread_place))
        .update(db::values! { updated_at: None::<laravel::time::Timestamp> })
        .await?;

    // Every page of the library answers an editor, with every file on it. A file that can't be
    // reached is drawn with its title and its name, and says so; the others are drawn as ever.
    for path in ["/admin/media", "/admin/media?mode=list", "/admin/media/pick"] {
        let answer = visit_itself(&app, &eves, path).await;
        assert_eq!(answer.status().as_u16(), 200, "{path}: {}", answer.text());
        let list = if path.ends_with("pick") {
            answer.json()
        } else {
            answer.json()["props"].clone()
        };
        assert_eq!(list["rows"].as_array().expect("rows").len(), 7, "{path}");
        for title in ["on-the-disk", "fine", "no-keys"] {
            assert!(address(&list, title).is_some(), "{path}: {title} has no address");
        }
        for title in ["gone", "unknown", "unread", "no-disk"] {
            assert_eq!(address(&list, title), None, "{path}: {title}");
            let row = list["rows"]
                .as_array()
                .expect("rows")
                .iter()
                .find(|row| row["cells"]["title"] == title)
                .expect("the row");
            assert!(
                row["cells"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("the file can't be reached"),
                "{path}: {row}"
            );
        }
    }
    for item in [on_the_disk, gone, unknown, no_keys, unread, no_disk, fine] {
        for load in [true, false] {
            let path = format!("/admin/media/{item}/edit");
            let answer = if load {
                document(&app, &eves, &path).await
            } else {
                visit_itself(&app, &eves, &path).await
            };
            assert_eq!(answer.status().as_u16(), 200, "{path}");
        }
    }
    let screen = page(&app, &eves, &format!("/admin/media/{gone}/edit")).await;
    assert!(
        screen["values"]["file_url"]
            .as_str()
            .unwrap_or_default()
            .contains("can't be reached"),
        "{screen}"
    );
    // Why no address could be written for the fifth is a line of the log, one line whatever the
    // row holds.
    let said: Vec<String> = logged_here()
        .into_iter()
        .filter(|line| line.contains("no address could be written for a file"))
        .collect();
    assert!(
        said.iter()
            .any(|line| line.starts_with("WARN ") && line.contains(&format!("disk=media-storage-{no_disk_place} "))),
        "{said:?}"
    );
    assert!(said.iter().all(|line| !line.contains('\n')), "{said:?}");
    // So do the screen of the places and an application's own reading of a file.
    visit(&app, &adas, "/admin/media-settings").await.assert_ok();
    assert!(otwdesign_media::attachment(gone).await?.is_none());
    assert!(otwdesign_media::attachment(fine).await?.is_some());

    // While a row can't be read, no file is stored anywhere: the row may be the one that says
    // where new files go.
    let refused = upload(&app, &eves, "meanwhile.png", &files::png(20, 16)).await;
    assert_eq!(
        refusal(&refused),
        "The file was not stored. The library's storage can't be used at the moment. An administrator has to look at \
         Media Settings."
    );
    // And nothing of the places is changed beside it: no place chosen, added, changed or removed.
    let cant_be_read = "the table of storages holds a row that can't be read";
    let places_before = kept().await.len();
    let (key, secret) = key_and_secret().expect("the store's key");
    let fine_place = self::item(fine).await.expect("the item").storage.expect("its place");
    for what in [
        "the environment chosen",
        "a bucket removed",
        "a bucket added",
        "a bucket changed",
        "this server's disk chosen",
    ] {
        // One after the other: what a change was told is shown by the next page, once.
        let (answer, path) = match what {
            "the environment chosen" => (
                act(&app, &adas, "use", &["environment"]).await,
                "/admin/media-settings".to_owned(),
            ),
            "a bucket removed" => (
                act(&app, &adas, "remove", &[&fine_place.to_string()]).await,
                "/admin/media-settings".to_owned(),
            ),
            "a bucket added" => (
                add(&app, &adas, &bucket_form(FIRST, &format!("{base}/new"), &key, &secret)).await,
                "/admin/media-settings/new".to_owned(),
            ),
            "a bucket changed" => (
                change(&app, &adas, fine_place, &bucket_form(FIRST, "", &key, &secret)).await,
                format!("/admin/media-settings/{fine_place}/edit"),
            ),
            _ => (
                choose_the_disk(&app, &adas).await,
                "/admin/media-settings/disk/edit".to_owned(),
            ),
        };
        let said = told(&app, &answer, &path).await;
        assert!(said.contains(cant_be_read), "{what}: {said}");
    }
    assert_eq!(kept().await.len(), places_before);
    assert_eq!(
        kept().await.iter().filter(|place| place.current == Some(true)).count(),
        0
    );

    // A file whose place can be used again some day is not deleted while it can't be: its keys
    // unreadable, or its row. Nothing is deleted, the answer is no error, and the person is
    // told who can look, and nothing of why.
    for (item, place) in [(no_keys, no_keys_place), (unread, unread_place)] {
        let refused = bulk(&app, &eves, "delete", &[item, fine]).await;
        refused.assert_redirect();
        assert_eq!(
            notice(&app, &refused, "/admin/media").await["message"],
            "Nothing was deleted. The library's storage can't be used at the moment. An administrator has to look at \
             Media Settings."
        );
        assert!(self::item(item).await.is_some() && self::item(fine).await.is_some());
        assert!(media_of(item).await.is_some() && media_of(fine).await.is_some());
        assert!(
            logged_here().iter().any(|line| line.starts_with("WARN ")
                && line.contains("the library's storage can't be used at this moment")
                && line.contains(&format!("storage=Some({place})"))),
            "the log does not say which storage"
        );
    }
    // Whoever holds the screen is told why.
    let refused = bulk(&app, &adas, "delete", &[no_keys]).await;
    let said = notice(&app, &refused, "/admin/media").await.to_string();
    assert!(
        said.contains("Nothing was deleted.") && said.contains("APP_KEY"),
        "{said}"
    );
    assert_eq!(rows("media_items").await, 7);

    // A file whose place nothing can ever reach again can be deleted from the library, by the
    // action every row has: it is gone from the lists, the answer says that the file itself is
    // left, and so does the log.
    for item in [gone, unknown] {
        let deleted = bulk(&app, &eves, "delete", &[item]).await;
        deleted.assert_redirect();
        let said = notice(&app, &deleted, "/admin/media").await.to_string();
        assert!(
            said.contains("permanently deleted") && said.contains("are still at their addresses"),
            "{said}"
        );
        assert!(self::item(item).await.is_none() && media_of(item).await.is_none());
    }
    assert_eq!(fetched(&gone_at).await.0, 200, "the file of the place that is gone");
    assert!(
        logged_here().iter().any(|line| line.starts_with("WARN ")
            && line.contains("whose storage is no longer among the library's")
            && line.contains(&format!("storages=[{gone_place}]"))),
        "the log does not say that a file was left"
    );
    assert_eq!(rows("media_items").await, 5);
    empty(FIRST, &base).await;

    Ok(())
}

#[laravel::test(app = with_the_store_and_a_queue)]
async fn a_deletion_asks_first_whether_the_files_place_can_be_used_where_a_worker_removes_files_too(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let folder = folder();
    let place = bucket_added(&app, &adas, FIRST, &folder).await;
    let item = uploaded(&app, &arts, "kept.pdf", &files::pdf()).await;
    let address = page(&app, &arts, "/admin/media").await["rows"][0]["file"]["url"]
        .as_str()
        .expect("the file's address")
        .to_owned();
    keys_made_unreadable(place).await?;
    let waiting = rows("jobs").await;

    // The author deletes the file. With a worker's queue the rows would go and the removal
    // would fail in the queue, the file left at its address for good: so nothing is deleted.
    let refused = bulk(&app, &arts, "delete", &[item]).await;
    refused.assert_redirect();
    assert!(
        notice(&app, &refused, "/admin/media")
            .await
            .to_string()
            .contains("Nothing was deleted.")
    );
    assert!(self::item(item).await.is_some() && media_of(item).await.is_some());
    assert_eq!(rows("jobs").await, waiting, "a removal was queued");
    assert_eq!(rows("failed_jobs").await, 0);
    assert_eq!(fetched(&address).await.0, 200);

    // The keys typed again, and the row then written from outside so that its bucket would be
    // put in front of the host's name, which the rules refuse for a service of the operator's
    // own: nothing is deleted either, and whoever holds the screen is told that it is the address.
    let (key, secret) = key_and_secret().expect("the store's key");
    change(&app, &adas, place, &bucket_form(FIRST, &folder, &key, &secret))
        .await
        .assert_redirect();
    db::table("media_storage")
        .filter(db::col("id").eq(place))
        .update(db::values! { path_style: false })
        .await?;
    let refused = bulk(&app, &adas, "delete", &[item]).await;
    let said = notice(&app, &refused, "/admin/media").await.to_string();
    assert!(
        said.contains("Nothing was deleted.")
            && said.contains("The address of the library's storage can't be used now"),
        "{said}"
    );
    assert!(self::item(item).await.is_some());
    assert_eq!(rows("jobs").await, waiting, "a removal was queued");
    db::table("media_storage")
        .filter(db::col("id").eq(place))
        .update(db::values! { path_style: true })
        .await?;
    bulk(&app, &arts, "delete", &[item]).await.assert_redirect();
    assert!(self::item(item).await.is_none());
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());
    assert_eq!(rows("failed_jobs").await, 0);

    // A file whose place is no longer in the table is deleted from the library, here too, and
    // the answer says that the file itself is left: no request removes it, and no worker can.
    let gone_folder = format!("{folder}-gone");
    let gone_place = bucket_added(&app, &adas, FIRST, &gone_folder).await;
    let gone = uploaded(&app, &arts, "gone.pdf", &files::pdf()).await;
    db::table("media_storage")
        .filter(db::col("id").eq(gone_place))
        .delete()
        .await?;
    let deleted = bulk(&app, &arts, "delete", &[gone]).await;
    let said = notice(&app, &deleted, "/admin/media").await.to_string();
    assert!(
        said.contains("permanently deleted") && said.contains("are still at their addresses"),
        "{said}"
    );
    assert!(self::item(gone).await.is_none());
    assert_eq!(in_the_bucket(FIRST, &gone_folder).await.len(), 1);
    empty(FIRST, &gone_folder).await;

    Ok(())
}

/// The host, whose operator named the test store as a service of their own by a name.
fn with_the_store_by_its_name() -> Application {
    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", store().replace("127.0.0.1", "localhost"))
        .create()
}

#[laravel::test(app = with_the_store_by_its_name)]
async fn a_row_that_puts_the_bucket_in_front_of_a_named_host_writes_no_address_into_a_page(
    app: Application,
) -> laravel::Result<()> {
    if !stored() || !store().contains("127.0.0.1") {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let by_name = store().replace("127.0.0.1", "localhost");
    let mut form = bucket_form(FIRST, &folder, &key, &secret);
    form[3].1 = by_name.clone();
    add(&app, &adas, &form).await.assert_redirect();
    let place = kept().await.last().expect("the bucket").id;
    uploaded(&app, &adas, "named.pdf", &files::pdf()).await;
    let listed = page(&app, &adas, "/admin/media").await;
    assert!(
        listed["rows"][0]["file"]["url"]
            .as_str()
            .unwrap_or_default()
            .starts_with(&format!("{by_name}/{FIRST}/{folder}/")),
        "{listed}"
    );

    // The row as something outside the screen wrote it: the bucket in front of the host's name.
    // The storage client would write the file's address at `media-tests.localhost`, a host
    // nobody named. No page writes that address: the file is shown as one that can't be reached.
    db::table("media_storage")
        .filter(db::col("id").eq(place))
        .update(db::values! { path_style: false })
        .await?;
    for path in ["/admin/media", "/admin/media?mode=list", "/admin/media/pick"] {
        let answer = visit_itself(&app, &adas, path).await;
        answer.assert_ok();
        assert!(!answer.text().contains(&format!("{FIRST}.localhost")), "{path}");
        assert!(answer.text().contains("the file can't be reached"), "{path}");
    }
    assert!(sources(&document(&app, &adas, "/admin/media").await).len() <= 1);
    db::table("media_storage")
        .filter(db::col("id").eq(place))
        .update(db::values! { path_style: true })
        .await?;
    empty(FIRST, &folder).await;

    Ok(())
}

/// Makes the place `id` one whose address no longer leads to the internet, as a name does that
/// was public when the bucket was saved and stands for an address inside afterwards: the row
/// names a host that every resolver this was run on answers with this machine's own address,
/// with keys that are this row's own.
async fn led_inside(id: i64, bucket: &str) -> laravel::Result<()> {
    let endpoint = "https://storage.localhost";
    let keys = laravel::crypt::encrypt(serde_json::json!({
        "id": "AKIAEXAMPLEKEY",
        "secret": "a-secret-nobody-has",
        "opens": format!("other|{endpoint}|us-east-1|{bucket}"),
    }))?;
    db::table("media_storage")
        .filter(db::col("id").eq(id))
        .update(db::values! { endpoint: endpoint, keys: keys })
        .await?;

    Ok(())
}

/// Without a public address of its own a bucket has one host for both, and one look answers for the other.
#[laravel::test(app = with_the_store)]
async fn the_service_and_the_public_address_are_each_asked_where_they_lead_before_anything_is_sent(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    keep_the_log();
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let (inside, fine) = ("https://storage.localhost".to_owned(), store());
    for (service, public, said) in [
        (
            &inside,
            format!("{fine}/{FIRST}"),
            "did not start. The service's address:",
        ),
        (&fine, inside.clone(), "did not start. The public address:"),
    ] {
        let folder = folder();
        let mut form = bucket_form(FIRST, &folder, &key, &secret);
        form[3].1 = service.clone();
        form[6].1 = public;
        let before = logged_here().len();
        let refused = add(&app, &adas, &form).await;
        let told = told(&app, &refused, "/admin/media-settings/new").await;
        assert!(told.contains(said), "{service}: {told}");

        let since = logged_here().split_off(before);
        assert!(it_was_said_why(&since), "{since:#?}");
        let sent = since
            .iter()
            .find(|line| !line.contains(" otwdesign_") && line.contains(&folder));
        assert_eq!(sent, None, "{service}");
    }
    assert_eq!(rows("media_storage").await, 0);

    Ok(())
}

/// Whether the log says of the place of [`led_inside`] why it wasn't asked.
fn it_was_said_why(log: &[String]) -> bool {
    log.iter().any(|line| {
        line.contains("an address was not asked: its name leads to this server's own machine or network")
            && line.contains("storage.localhost")
    })
}

/// Whether a line of the storage client's own, or of what it connects with, names `host`: it
/// does when the client was handed a request for that host.
fn the_storage_client_was_sent_to(host: &str, since: usize) -> Vec<String> {
    logged()
        .into_iter()
        .skip(since)
        .filter(|line| !line.contains(" otwdesign_") && !line.contains(" laravel::queue") && line.contains(host))
        .map(|line| line.chars().take(200).collect())
        .collect()
}

#[laravel::test(app = with_the_store)]
async fn a_removal_inside_a_request_is_sent_to_no_place_whose_address_leads_inside(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    keep_the_log();
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let folder = folder();
    let place = bucket_added(&app, &adas, FIRST, &folder).await;
    let item = uploaded(&app, &arts, "kept.pdf", &files::pdf()).await;
    led_inside(place, FIRST).await?;
    let before = logged_here().len();

    // Here queued work is run where it is queued: the removal runs inside the request, once
    // the rows are gone for good. It asks first whether the place may be connected to at this
    // moment, and so does the request when it then removes the files itself. Neither sends
    // anything to the address.
    let deleted = bulk(&app, &arts, "delete", &[item]).await;
    // The rows are gone and can't be brought back: the person is answered, and told what is so.
    deleted.assert_redirect();
    let said = notice(&app, &deleted, "/admin/media").await.to_string();
    assert!(
        said.contains("permanently deleted") && said.contains("are still at their addresses"),
        "{said}"
    );
    assert!(self::item(item).await.is_none());
    let log: Vec<String> = logged_here().into_iter().skip(before).collect();
    assert!(
        log.iter().any(|line| line.starts_with("ERROR ")
            && line.contains("could not be removed from its storage")
            && line.contains("is not connected to: Address(NotOutside)")
            && line.contains(&format!("disk=media-storage-{place} "))),
        "{log:#?}"
    );
    assert!(it_was_said_why(&log), "{log:#?}");
    assert_eq!(
        the_storage_client_was_sent_to("storage.localhost", before),
        Vec::<String>::new()
    );
    empty(FIRST, &folder).await;

    Ok(())
}

#[laravel::test(app = with_the_store_and_a_queue)]
async fn a_workers_removal_is_sent_to_no_place_whose_address_leads_inside(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    keep_the_log();
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let folder = folder();
    let place = bucket_added(&app, &adas, FIRST, &folder).await;
    let item = uploaded(&app, &adas, "kept.pdf", &files::pdf()).await;
    bulk(&app, &adas, "delete", &[item]).await.assert_redirect();
    assert_eq!(rows("jobs").await, 1, "the removal waits for a worker");
    // The name led to the internet when the file was deleted, and leads inside when the worker
    // gets to the removal.
    led_inside(place, FIRST).await?;
    let before = logged_here().len();
    let _ = app.command(&format!("{WORKER} --stop-when-empty --sleep=0")).await;

    // The job asked whether the place may be connected to, was told no, and failed with that:
    // it is kept to be tried again, and nothing was sent to the address.
    let log: Vec<String> = logged_here().into_iter().skip(before).collect();
    assert!(
        log.iter().any(|line| line.contains("The job failed")
            && line.contains(&format!(
                "the storage `media-storage-{place}` is not connected to: Address(NotOutside)"
            ))),
        "{log:#?}"
    );
    assert!(it_was_said_why(&log), "{log:#?}");
    assert_eq!(rows("jobs").await + rows("failed_jobs").await, 1, "the removal is kept");
    assert_eq!(
        the_storage_client_was_sent_to("storage.localhost", before),
        Vec::<String>::new()
    );
    empty(FIRST, &folder).await;

    Ok(())
}

/// Spatie's sweep is told a bucket that was added on the screen by the name Spatie's table has for
/// it. It goes over the folder it is given, inside the bucket's own: the file whose record is gone
/// is removed, and the file of an item is not.
#[laravel::test(app = with_the_store)]
async fn spaties_sweep_goes_over_an_added_bucket_by_its_name_in_the_table(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let folder = folder();
    let place = bucket_added(&app, &adas, FIRST, &folder).await;
    let kept = uploaded(&app, &adas, "kept.pdf", &files::pdf()).await;
    let kept = media_of(kept).await.expect("the media");
    let left = uploaded(&app, &adas, "left.pdf", &files::pdf()).await;
    let left = media_of(left).await.expect("the media");
    db::table("media").filter(db::col("id").eq(left.id)).delete().await?;
    assert_eq!(kept.disk, format!("media-storage-{place}"));
    assert_eq!(in_the_bucket(FIRST, &folder).await.len(), 2);

    for media in [&kept, &left] {
        app.command(&format!(
            "media-library:clean media-storage-{place} --exclusive-prefix={} --force",
            media.id
        ))
        .await
        .assert_successful();
    }

    assert_eq!(in_the_bucket(FIRST, &folder).await, [kept.original_path]);
    empty(FIRST, &folder).await;

    Ok(())
}

/// A storage service of this test's own, which does what it is asked, and beside it the count
/// of transactions the application has open: kept by the statements it sends, and read by the
/// service when a request has arrived.
static COUNTED: std::sync::OnceLock<(Listens, Arc<std::sync::atomic::AtomicI32>)> = std::sync::OnceLock::new();

fn with_a_service_that_counts() -> Application {
    let (works, _) = COUNTED.get_or_init(|| {
        let open = Arc::new(std::sync::atomic::AtomicI32::new(0));

        (listens_beside(Plays::Works, Arc::clone(&open)), open)
    });

    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", format!("http://127.0.0.1:{}", works.port))
        .create()
}

/// A write to a store that is made inside a database transaction is in neither: the database
/// can end the transaction while the store keeps what was written, and the transaction holds
/// its connection and its rows for as long as the store takes. So the library asks a store for
/// nothing while a transaction of its own is open, at any of its doors: a bucket added, changed,
/// tested and chosen on the Media Settings screen, and a file deleted. An upload's file is
/// written inside one transaction, which is Spatie's own around its own write, and inside no
/// second one of the library's around that.
///
/// The service here is a stand-in that notes, for each request it gets, how many transactions
/// the application has open at that moment, by the statements the application has sent.
#[laravel::test(app = with_a_service_that_counts)]
async fn no_store_is_asked_inside_a_transaction_of_the_librarys(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (works, open) = COUNTED.get().expect("the stand-in");
    let counted = Arc::clone(open);
    db::listen(move |query| {
        let sql = query.sql.trim_start().to_lowercase();
        // The words the framework opens and closes a transaction with, an inner one too.
        if sql.starts_with("begin") || sql.starts_with("savepoint laravel_savepoint_") {
            counted.fetch_add(1, Ordering::SeqCst);
        } else if sql.starts_with("commit")
            || sql.starts_with("rollback")
            || sql.starts_with("release savepoint laravel_savepoint_")
        {
            counted.fetch_sub(1, Ordering::SeqCst);
        }
    });
    // What the service was asked since `from`, each with the transactions open when it arrived.
    let since = |from: usize| -> Vec<(String, i32)> {
        works.asked()[from..]
            .iter()
            .map(|asked| (asked.method.clone(), asked.open))
            .collect()
    };
    let outside = |what: &str, asked: &[(String, i32)], least: usize| {
        assert!(asked.len() >= least, "{what}: the service was asked {asked:?}");
        assert!(
            asked.iter().all(|(_, open)| *open == 0),
            "{what}: the service was asked inside a transaction: {asked:?}"
        );
    };

    // A bucket added: the test of what is saved writes, reads, reads again and deletes.
    let mut form = bucket_form("counted", "c", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    form[3].1 = format!("http://127.0.0.1:{}", works.port);
    let from = works.asked().len();
    add(&app, &adas, &form).await.assert_redirect();
    let id = kept().await.first().map(|place| place.id).unwrap_or_else(|| {
        panic!("the bucket was not saved: {:?}", since(from));
    });
    outside("a bucket added", &since(from), 4);
    // The bucket changed, tested, and chosen for new files.
    let from = works.asked().len();
    change(
        &app,
        &adas,
        id,
        &[
            ("path_style", "1".to_owned()),
            ("public_url", String::new()),
            ("key_id", String::new()),
            ("secret", String::new()),
        ],
    )
    .await
    .assert_redirect();
    outside("a bucket changed", &since(from), 4);
    let from = works.asked().len();
    act(&app, &adas, "test", &[&id.to_string()]).await.assert_redirect();
    outside("\"Test connection\"", &since(from), 4);
    let from = works.asked().len();
    act(&app, &adas, "use", &[&id.to_string()]).await.assert_redirect();
    outside("\"Store new files here\"", &since(from), 4);
    assert_eq!(kept().await[0].current, Some(true), "the bucket was not chosen");

    // An upload: its file is written with one transaction open, Spatie's own, and no second.
    let from = works.asked().len();
    let file = uploaded(&app, &adas, "counted.pdf", &files::pdf()).await;
    let written = since(from);
    assert_eq!(
        written,
        [("PUT".to_owned(), 1)],
        "an upload's file was not written inside Spatie's transaction alone"
    );
    // A deletion: the file is removed once the deletion's transaction is kept.
    let from = works.asked().len();
    bulk(&app, &adas, "delete", &[file]).await.assert_redirect();
    assert!(item(file).await.is_none(), "the file was not deleted");
    let removed = since(from);
    assert!(
        removed.iter().any(|(method, _)| method == "DELETE"),
        "the file was not removed: {removed:?}"
    );
    outside("a deletion", &removed, 1);
    assert_eq!(works.holds(), Vec::<String>::new(), "a file was left with the service");

    Ok(())
}
